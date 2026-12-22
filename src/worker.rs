//! The worker thread: turns captured input into recordings, and edits into finished audio for the
//! audio thread.

use crate::engine::{Chunk, Engine, Playback, Queues, Segment};
use crate::model::{Clip, Document, Source};
use crate::render::{self, Curves, Warp};
use crate::resample;
use crate::shared::{lock, Live, Shared};
use rtrb::{Consumer, Producer, RingBuffer};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// How often to look for something to do.
const TICK: Duration = Duration::from_millis(10);
/// Room for a few seconds of capture.
const CAPTURE_CHUNKS: usize = 2048;
/// Quieter than this (-90 dB) at the ends of a recording is cut off.
const SILENCE: f32 = 3e-5;
/// Silence to leave at the ends.
const MARGIN_S: f32 = 0.1;

type Audio = Arc<Vec<Vec<f32>>>;

/// Runs the worker for as long as it exists.
pub struct Worker {
    quit: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Start the worker, and make the engine it feeds.
    pub fn start(shared: Arc<Shared>) -> (Self, Engine) {
        let (captured, chunks) = RingBuffer::new(CAPTURE_CHUNKS);
        let (playback, playback_out) = RingBuffer::new(2);
        // One more than can be on the way, so the audio thread always has room.
        let (trash, trash_out) = RingBuffer::new(4);
        let engine = Engine::new(shared.clone(), Queues { captured, playback: playback_out, trash });
        let quit = Arc::new(AtomicBool::new(false));
        let mut state = State {
            shared,
            chunks,
            playback,
            trash: trash_out,
            recording: None,
            rendered: None,
            unsent: None,
            phrases: HashMap::new(),
            converted: HashMap::new(),
        };
        let stop = quit.clone();
        let thread = std::thread::Builder::new()
            .name("pitch-correct worker".into())
            .spawn(move || {
                while !stop.load(SeqCst) {
                    state.tick();
                    std::thread::sleep(TICK);
                }
            })
            .ok();
        (Self { quit, thread }, engine)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.quit.store(true, SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Recording {
    start: i64,
    rate: f32,
    audio: [Vec<f32>; 2],
}

struct State {
    shared: Arc<Shared>,
    chunks: Consumer<Chunk>,
    playback: Producer<Arc<Playback>>,
    trash: Consumer<Arc<Playback>>,
    recording: Option<Recording>,
    /// Revision and sample rate of the last render.
    rendered: Option<(u64, f32)>,
    /// Finished, but the queue was full.
    unsent: Option<(u64, Arc<Playback>)>,
    /// Rendered phrases by clip and content.
    phrases: HashMap<(u64, u64), Audio>,
    /// Recordings converted to the host's sample rate, by clip and rate.
    converted: HashMap<(u64, u32), Audio>,
}

impl State {
    fn tick(&mut self) {
        while self.trash.pop().is_ok() {}
        while let Ok(chunk) = self.chunks.pop() {
            self.record(&chunk);
        }

        let rate = self.shared.sample_rate.load(Relaxed);
        let (revision, doc) = {
            let session = self.shared.session();
            let revision = self.shared.revision();
            let stale = self.rendered != Some((revision, rate));
            (revision, stale.then(|| session.doc.clone()))
        };
        if let Some(doc) = doc {
            self.unsent = Some((revision, Arc::new(self.render(&doc, rate))));
            self.rendered = Some((revision, rate));
        }
        if let Some((revision, playback)) = self.unsent.take() {
            match self.playback.push(playback) {
                Ok(()) => self.shared.set_published(revision),
                Err(rtrb::PushError::Full(playback)) => self.unsent = Some((revision, playback)),
            }
        }
        if !self.shared.is_pending() {
            if let Some((start, end)) = self.shared.take_preview() {
                self.shared.play(start, Some(end));
            }
        }
    }

    fn record(&mut self, chunk: &Chunk) {
        if chunk.len == 0 {
            if let Some(r) = self.recording.take() {
                self.finish(r);
            }
            return;
        }
        let r = self.recording.get_or_insert_with(|| {
            let rate = self.shared.sample_rate.load(Relaxed);
            *lock(&self.shared.live) = Live { start_s: chunk.start as f64 / rate as f64, peaks: Vec::new() };
            Recording { start: chunk.start, rate, audio: Default::default() }
        });
        // Chunks that got lost leave a gap.
        let at = (chunk.start - r.start).max(0) as usize;
        for (audio, new) in r.audio.iter_mut().zip(&chunk.audio) {
            audio.resize(at, 0.0);
            audio.extend_from_slice(&new[..chunk.len]);
        }
        let mut live = lock(&self.shared.live);
        let step = (Live::STEP_S * r.rate as f64) as usize;
        let total = r.audio[0].len();
        while (live.peaks.len() + 1) * step <= total {
            let from = live.peaks.len() * step;
            let peak = r.audio.iter().flat_map(|a| &a[from..from + step]).fold(0.0f32, |m, x| m.max(x.abs()));
            live.peaks.push(peak);
        }
    }

    fn finish(&mut self, r: Recording) {
        let loud = |i: &usize| r.audio.iter().any(|a| a[*i].abs() > SILENCE);
        let len = r.audio[0].len();
        let (first, last) = ((0..len).find(loud), (0..len).rev().find(loud));
        match first.zip(last) {
            Some((first, last)) => {
                let margin = (MARGIN_S * r.rate) as usize;
                let range = first.saturating_sub(margin)..(last + margin).min(len);
                let start = r.start + range.start as i64;
                let channels = r.audio.iter().map(|a| a[range.clone()].to_vec()).collect();
                let source = Arc::new(Source::new(channels, r.rate));
                // Saving is on the host's main thread, so have the slow part ready.
                source.encoded();
                let clip = Clip::new(source, start);
                let notes = clip.notes.len();
                self.shared.add_clip(clip);
                self.shared.notify(match notes {
                    0 => "Captured, but found no sung notes in it".into(),
                    1 => "Captured 1 note".into(),
                    n => format!("Captured {n} notes"),
                });
            }
            None => self.shared.notify("Nothing but silence came in. Is the plugin on the vocal's track?"),
        }
        lock(&self.shared.live).peaks.clear();
    }

    fn render(&mut self, doc: &Document, rate: f32) -> Playback {
        let mut out = Playback::default();
        let mut phrases = HashMap::new();
        let mut converted = HashMap::new();
        for clip in &doc.clips {
            let warp = Warp::new(clip);
            let parts = render::phrases(clip, &warp);
            let missing: Vec<_> = parts.iter().filter(|p| !self.phrases.contains_key(&(clip.id, p.key))).collect();
            if !missing.is_empty() {
                let curves = Curves::new(clip);
                for (p, audio) in missing.iter().zip(in_parallel(&missing, |p| render::render(&clip.source, &curves, &warp, p))) {
                    self.phrases.insert((clip.id, p.key), Arc::new(audio));
                }
            }
            let mut segments = Vec::new();
            for p in &parts {
                let audio = &self.phrases[&(clip.id, p.key)];
                phrases.insert((clip.id, p.key), audio.clone());
                segments.push(Segment { start: clip.start + p.out_start, audio: audio.clone() });
            }

            let from = clip.sample_rate();
            if from == rate {
                out.spans.push((clip.start, clip.start + clip.source.len() as i64));
                out.edited.extend(segments);
                // The recording is the same every time; only copy it once.
                let original = self
                    .converted
                    .remove(&(clip.id, rate.to_bits()))
                    .unwrap_or_else(|| Arc::new(clip.source.channels.clone()));
                converted.insert((clip.id, rate.to_bits()), original.clone());
                out.original.push(Segment { start: clip.start, audio: original });
            } else {
                let start = (clip.start_s() * rate as f64).round() as i64;
                let whole: Vec<Vec<f32>> = (0..clip.source.channels.len())
                    .map(|c| segments.iter().flat_map(|s| s.audio[c].iter().copied()).collect())
                    .collect();
                let edited = in_parallel(&whole, |c| resample::convert(c, from, rate));
                let original = self.converted.remove(&(clip.id, rate.to_bits())).unwrap_or_else(|| {
                    Arc::new(in_parallel(&clip.source.channels, |c| resample::convert(c, from, rate)))
                });
                converted.insert((clip.id, rate.to_bits()), original.clone());
                out.spans.push((start, start + original[0].len() as i64));
                out.edited.push(Segment { start, audio: Arc::new(edited) });
                out.original.push(Segment { start, audio: original });
            }
        }
        self.phrases = phrases;
        self.converted = converted;
        out
    }
}

/// Map over `items` on all but one of the cores, leaving that one for the host.
fn in_parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).saturating_sub(1).clamp(1, items.len().max(1));
    if threads == 1 {
        return items.iter().map(f).collect();
    }
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Relaxed);
                let Some(item) = items.get(i) else { break };
                *lock(&results[i]) = Some(f(item));
            });
        }
    });
    results.into_iter().filter_map(|r| r.into_inner().ok().flatten()).collect()
}

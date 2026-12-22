//! The audio thread. Records the input into a queue while capturing, and otherwise plays finished
//! audio at the host's position in the song. It never allocates, frees or waits (except when the
//! host is bouncing offline, where waiting for the worker is the right thing to do).

use crate::shared::{Shared, NO_SEEK};
use rtrb::{Consumer, Producer};
use std::sync::atomic::Ordering::{Relaxed, SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Samples per captured chunk.
pub const CHUNK: usize = 256;
/// Work in blocks of at most this much.
const BLOCK: usize = 512;
/// Hosts round their song position, so it can wobble a little from block to block. Anything up to
/// this many samples is still the same spot.
const JITTER: i64 = 128;
/// Cross-fades at the edges of recordings, and when an edit arrives.
const FADE_S: f32 = 0.006;
/// Longest wait for the worker when bouncing.
const MAX_WAIT: Duration = Duration::from_secs(60);

/// A piece of captured input.
pub struct Chunk {
    /// Position in the song of the first sample.
    pub start: i64,
    /// How many samples are used. 0 marks the end of a recording.
    pub len: usize,
    pub audio: [[f32; CHUNK]; 2],
}

impl Chunk {
    fn end() -> Self {
        Self { start: 0, len: 0, audio: [[0.0; CHUNK]; 2] }
    }
}

/// Finished audio at a position in the song.
#[derive(Clone)]
pub struct Segment {
    pub start: i64,
    /// One or two channels.
    pub audio: Arc<Vec<Vec<f32>>>,
}

impl Segment {
    fn end(&self) -> i64 {
        self.start + self.audio.first().map_or(0, |c| c.len()) as i64
    }
}

/// Everything there is to play. Made by the worker.
#[derive(Default)]
pub struct Playback {
    /// In order, not overlapping.
    pub edited: Vec<Segment>,
    pub original: Vec<Segment>,
    /// Where the recordings are.
    pub spans: Vec<(i64, i64)>,
}

type Stereo = [[f32; BLOCK]; 2];

/// Copy what's at `pos..pos + len` to `out`; silence where there's nothing.
fn read(segments: &[Segment], pos: i64, len: usize, out: &mut Stereo) {
    out.iter_mut().for_each(|c| c[..len].fill(0.0));
    let end = pos + len as i64;
    let first = segments.partition_point(|s| s.end() <= pos);
    for s in segments[first..].iter().take_while(|s| s.start < end) {
        let (a, b) = (s.start.max(pos), s.end().min(end));
        for (c, out) in out.iter_mut().enumerate() {
            let Some(audio) = s.audio.get(c).or(s.audio.first()) else { continue };
            out[(a - pos) as usize..(b - pos) as usize]
                .copy_from_slice(&audio[(a - s.start) as usize..(b - s.start) as usize]);
        }
    }
}

/// What the host says about this block.
#[derive(Clone, Copy, Default)]
pub struct Host {
    pub playing: bool,
    /// Song position in samples, if the host knows.
    pub position: Option<i64>,
    /// Bouncing, faster or slower than real time.
    pub offline: bool,
    /// There is no host: our own transport is the only one.
    pub standalone: bool,
    /// Play the original instead of the edits.
    pub bypass: bool,
}

/// Follows the host's position without its rounding errors.
#[derive(Default)]
struct Timeline {
    next: Option<i64>,
}

impl Timeline {
    /// Returns the position to use and whether the host jumped there.
    fn follow(&mut self, position: i64, len: usize) -> (i64, bool) {
        let (at, jumped) = match self.next {
            Some(next) if (next - position).abs() <= JITTER => (next, false),
            _ => (position, true),
        };
        self.next = Some(at + len as i64);
        (at, jumped)
    }
}

/// The audio thread's ends of the queues.
pub struct Queues {
    pub captured: Producer<Chunk>,
    pub playback: Consumer<Arc<Playback>>,
    /// Audio the audio thread is done with, as it can't free memory itself.
    pub trash: Producer<Arc<Playback>>,
}

pub struct Engine {
    shared: Arc<Shared>,
    queues: Queues,
    fade_step: f32,
    timeline: Timeline,

    playback: Arc<Playback>,
    /// What was playing before the last edit, while fading over.
    previous: Option<Arc<Playback>>,
    /// 0 is all `previous`, 1 is all `playback`.
    fade: f32,
    /// 0 is edited, 1 is the original.
    original: f32,

    chunk: Chunk,
    /// Where the next captured sample should be, while capturing.
    capture_next: Option<i64>,

    cursor: i64,
    audition_gain: f32,

    /// The worker didn't answer during a bounce, so stop waiting for it.
    gave_up: bool,
    wet: Stereo,
    other: Stereo,
    cover: [f32; BLOCK],
}

impl Engine {
    pub fn new(shared: Arc<Shared>, queues: Queues) -> Self {
        Self {
            shared,
            queues,
            fade_step: 1.0,
            timeline: Timeline::default(),
            playback: Arc::default(),
            previous: None,
            fade: 1.0,
            original: 0.0,
            chunk: Chunk::end(),
            capture_next: None,
            cursor: 0,
            audition_gain: 0.0,
            gave_up: false,
            wet: [[0.0; BLOCK]; 2],
            other: [[0.0; BLOCK]; 2],
            cover: [0.0; BLOCK],
        }
    }

    pub fn set_sample_rate(&mut self, rate: f32) {
        self.fade_step = 1.0 / (FADE_S * rate);
        self.shared.sample_rate.store(rate, SeqCst);
    }

    pub fn reset(&mut self) {
        self.timeline.next = None;
    }

    /// Process one or two channels in place.
    pub fn process(&mut self, channels: &mut [&mut [f32]], host: Host) {
        if host.offline {
            let started = Instant::now();
            while self.shared.is_pending() && !self.gave_up {
                std::thread::sleep(Duration::from_millis(1));
                self.gave_up = started.elapsed() > MAX_WAIT;
            }
        }
        let len = channels.iter().map(|c| c.len()).min().unwrap_or(0);
        let mut done = 0;
        while done < len {
            let n = BLOCK.min(len - done);
            let position = host.position.map(|p| p + done as i64);
            self.block(channels, done..done + n, Host { position, ..host });
            done += n;
        }
    }

    fn block(&mut self, channels: &mut [&mut [f32]], at: std::ops::Range<usize>, host: Host) {
        let len = at.len();
        self.receive(host.offline);

        // Whose transport, and where is it?
        let seek = self.shared.seek.swap(NO_SEEK, SeqCst);
        if seek != NO_SEEK {
            self.cursor = seek;
        }
        let host_position = host.position.filter(|_| host.playing);
        let (position, jumped) = match host_position {
            Some(p) => {
                // The host takes over from our own playback.
                self.shared.audition.store(false, SeqCst);
                self.audition_gain = 0.0;
                self.timeline.follow(p, len)
            }
            None => {
                self.timeline.next = None;
                (self.cursor, seek != NO_SEEK)
            }
        };
        let auditioning = host_position.is_none() && self.shared.audition.load(SeqCst);
        let rolling = host_position.is_some() || (auditioning && host.standalone);
        self.shared.host_playing.store(host_position.is_some(), Relaxed);
        self.shared.position.store(position, Relaxed);

        self.capture(channels, at.clone(), position, jumped, rolling, host.offline);
        let capturing = self.capture_next.is_some();

        // While capturing you hear the input.
        if host_position.is_some() && !capturing {
            self.play(channels, at.clone(), position, host.bypass, false);
            self.cursor = position + len as i64;
        } else if host_position.is_some() {
            self.cursor = position + len as i64;
        } else if auditioning || self.audition_gain > 0.0 {
            if !capturing {
                self.play(channels, at.clone(), position, host.bypass, true);
            }
            if auditioning {
                self.cursor += len as i64;
                let song_end = self.playback.spans.last().map_or(0, |s| s.1);
                let end = self.shared.audition_end.load(SeqCst).min(if capturing { i64::MAX } else { song_end });
                if self.cursor >= end && !(host.standalone && self.shared.armed.load(SeqCst)) {
                    self.shared.audition.store(false, SeqCst);
                }
            }
        }
    }

    /// Take the worker's latest audio, and hand back what's no longer needed.
    fn receive(&mut self, offline: bool) {
        if self.fade >= 1.0 {
            if let Some(old) = self.previous.take() {
                if let Err(rtrb::PushError::Full(old)) = self.queues.trash.push(old) {
                    self.previous = Some(old);
                    return;
                }
            }
            if let Ok(new) = self.queues.playback.pop() {
                self.previous = Some(std::mem::replace(&mut self.playback, new));
                // A bounce starts with the finished edit, not with a fade into it.
                self.fade = if offline { 1.0 } else { 0.0 };
            }
        }
    }

    fn play(&mut self, channels: &mut [&mut [f32]], at: std::ops::Range<usize>, pos: i64, bypass: bool, audition: bool) {
        let len = at.len();
        read(&self.playback.edited, pos, len, &mut self.wet);
        if self.fade < 1.0 {
            if let Some(previous) = &self.previous {
                read(&previous.edited, pos, len, &mut self.other);
                for c in 0..2 {
                    for i in 0..len {
                        let x = (self.fade + i as f32 * self.fade_step).min(1.0);
                        self.wet[c][i] = self.other[c][i] + (self.wet[c][i] - self.other[c][i]) * x;
                    }
                }
            }
            self.fade = (self.fade + len as f32 * self.fade_step).min(1.0);
        }

        // Fade in and out at the edges of recordings.
        self.cover[..len].fill(0.0);
        for &(start, end) in self.playback.spans.iter().filter(|s| s.0 < pos + len as i64 && s.1 > pos) {
            for (i, c) in self.cover[..len].iter_mut().enumerate() {
                let p = pos + i as i64;
                if p >= start && p < end {
                    *c = (((p - start + 1).min(end - p)) as f32 * self.fade_step).min(1.0);
                }
            }
        }

        // When the host plays, its input *is* the original.
        let compare = self.original > 0.0 || bypass;
        if compare && audition {
            read(&self.playback.original, pos, len, &mut self.other);
        }
        let mono = channels.len() == 1;
        for i in 0..len {
            let target = if bypass { 1.0 } else { 0.0 };
            self.original += (target - self.original).clamp(-self.fade_step, self.fade_step);
            let gain = if audition { if self.shared.audition.load(Relaxed) { 1.0 } else { 0.0 } } else { 1.0 };
            self.audition_gain += (gain - self.audition_gain).clamp(-self.fade_step, self.fade_step);
            let cover = self.cover[i];
            for (c, out) in channels.iter_mut().enumerate().take(2) {
                let out = &mut out[at.start + i];
                let pick = |b: &Stereo| if mono { 0.5 * (b[0][i] + b[1][i]) } else { b[c][i] };
                let wet = pick(&self.wet);
                let wet = if !compare {
                    wet
                } else {
                    let original = if audition { pick(&self.other) } else { *out };
                    wet + (original - wet) * self.original
                };
                *out = if audition { *out + wet * cover * self.audition_gain } else { *out + (wet - *out) * cover };
            }
        }
        if !audition {
            self.audition_gain = 0.0;
        }
    }

    fn capture(
        &mut self,
        channels: &[&mut [f32]],
        at: std::ops::Range<usize>,
        position: i64,
        jumped: bool,
        rolling: bool,
        offline: bool,
    ) {
        let armed = self.shared.armed.load(SeqCst);
        if let Some(next) = self.capture_next {
            let looped = jumped && position < next;
            if !rolling || !armed || jumped {
                self.flush(offline);
                self.push(Chunk::end(), offline);
                self.capture_next = None;
                self.shared.capturing.store(false, SeqCst);
            }
            // One pass is one recording. Playing again shouldn't record over your edits.
            if !rolling || looped {
                self.shared.armed.store(false, SeqCst);
                return;
            }
        }
        if !(armed && rolling) {
            return;
        }
        if self.capture_next.is_none() {
            self.chunk.start = position;
            self.chunk.len = 0;
            self.shared.capturing.store(true, SeqCst);
        }
        let Some(left) = channels.first() else { return };
        let right = channels.get(1).unwrap_or(left);
        for i in at.clone() {
            if self.chunk.len == CHUNK {
                let next = self.chunk.start + CHUNK as i64;
                self.flush(offline);
                self.chunk.start = next;
            }
            self.chunk.audio[0][self.chunk.len] = left[i];
            self.chunk.audio[1][self.chunk.len] = right[i];
            self.chunk.len += 1;
        }
        self.capture_next = Some(position + at.len() as i64);
    }

    /// Send off the current chunk.
    fn flush(&mut self, offline: bool) {
        if self.chunk.len > 0 {
            let full = std::mem::replace(&mut self.chunk, Chunk::end());
            self.push(full, offline);
        }
    }

    fn push(&mut self, mut chunk: Chunk, offline: bool) {
        let started = Instant::now();
        while let Err(rtrb::PushError::Full(back)) = self.queues.captured.push(chunk) {
            // In real time, rather lose a little audio than hold up the host. The worker fills in
            // silence, as every chunk says where it belongs.
            if !offline || started.elapsed() > MAX_WAIT {
                return;
            }
            chunk = back;
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_position_errors_are_ignored() {
        let mut t = Timeline::default();
        assert_eq!(t.follow(1000, 512), (1000, true));
        assert_eq!(t.follow(1511, 512), (1512, false));
        assert_eq!(t.follow(2026, 512), (2024, false));
        assert_eq!(t.follow(0, 512), (0, true));
    }

    #[test]
    fn reads_across_segments() {
        let s = |start: i64, v: f32, len: usize| Segment { start, audio: Arc::new(vec![vec![v; len]]) };
        let segments = [s(10, 1.0, 5), s(15, 2.0, 5), s(30, 3.0, 5)];
        let mut out = [[9.0; BLOCK]; 2];
        read(&segments, 8, 24, &mut out);
        let want: Vec<f32> = (8..32).map(|p| match p {
            10..15 => 1.0,
            15..20 => 2.0,
            30..35 => 3.0,
            _ => 0.0,
        }).collect();
        assert_eq!(out[0][..24], want);
        assert_eq!(out[1][..24], want, "mono recordings play on both sides");
    }
}

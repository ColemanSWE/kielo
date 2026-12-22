//! Plays the part of a host: capture a vocal, edit it, play it back, loop, bypass, bounce.

use pitch_correct::engine::{Engine, Host};
use pitch_correct::model::SavedProject;
use pitch_correct::render::render_clip;
use pitch_correct::shared::Shared;
use pitch_correct::worker::Worker;
use std::f32::consts::TAU;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SR: f32 = 48_000.0;
/// The "vocal" starts here in the song.
const ENTRY: i64 = 30_000;

/// The track's audio at a song position: two notes with harmonics, then silence.
fn vocal(pos: i64) -> f32 {
    let t = (pos - ENTRY) as f32 / SR;
    let hz = match t {
        0.0..0.5 => 220.0,
        0.7..1.2 => 277.18,
        _ => return 0.0,
    };
    let edge = (t % 0.7).min(0.5 - t % 0.7);
    (1..8).map(|k| (TAU * hz * k as f32 * t).sin() / k as f32).sum::<f32>() * 0.15 * (edge / 0.02).min(1.0)
}

struct Daw {
    shared: Arc<Shared>,
    engine: Engine,
    _worker: Worker,
}

impl Daw {
    fn new() -> Self {
        Self::with(Arc::default())
    }

    fn with(shared: Arc<Shared>) -> Self {
        let (worker, mut engine) = Worker::start(shared.clone());
        engine.set_sample_rate(SR);
        Self { shared, engine, _worker: worker }
    }

    /// Play a range of the song with odd block sizes and return the left output.
    fn play(&mut self, range: std::ops::Range<i64>, host: Host) -> Vec<f32> {
        let mut out = Vec::new();
        let mut pos = range.start;
        for size in [512, 333, 1024, 64].into_iter().cycle() {
            let n = size.min((range.end - pos) as usize);
            if n == 0 {
                break;
            }
            let mut l: Vec<f32> = (0..n as i64).map(|i| vocal(pos + i)).collect();
            let mut r = l.clone();
            // Hosts round positions now and then.
            let wobble = if pos != range.start && pos % 5 == 0 { 1 } else { 0 };
            self.engine.process(&mut [&mut l, &mut r], Host { playing: true, position: Some(pos + wobble), ..host });
            out.extend(l);
            pos += n as i64;
        }
        out
    }

    fn stop(&mut self) -> Vec<f32> {
        let (mut l, mut r) = (vec![0.0; 512], vec![0.0; 512]);
        self.engine.process(&mut [&mut l, &mut r], Host::default());
        l
    }

    fn wait(&mut self, what: &str, done: impl Fn(&Shared) -> bool) {
        let started = Instant::now();
        while !done(&self.shared) {
            assert!(started.elapsed() < Duration::from_secs(20), "waited too long for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn capture(&mut self) {
        self.shared.armed.store(true, SeqCst);
        // In pieces, so the queue isn't overrun by a host faster than real time.
        for i in 0..10 {
            self.play(i * 10_000..(i + 1) * 10_000, Host::default());
            std::thread::sleep(Duration::from_millis(30));
        }
        self.stop();
        self.wait("the capture", |s| s.session().doc.clips.len() == 1);
        self.settle();
    }

    /// Let edits arrive and the fade to them finish.
    fn settle(&mut self) {
        self.wait("the render", |s| !s.is_pending());
        self.play(200_000..204_000, Host::default());
        self.stop();
    }
}

fn difference(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
}

#[test]
fn capture_edit_and_play() {
    let mut daw = Daw::new();
    let input: Vec<f32> = (0..100_000).map(vocal).collect();
    daw.capture();
    assert!(!daw.shared.armed.load(SeqCst), "one pass is one capture");
    {
        let session = daw.shared.session();
        let clip = &session.doc.clips[0];
        assert!((ENTRY - clip.start - 4_800).abs() <= 2, "starts at {}", clip.start);
        assert_eq!(clip.notes.len(), 2, "{:?}", clip.notes);
        assert!((clip.notes[0].center - 57.0).abs() < 0.05);
    }
    // Nothing edited yet: what comes out is what went in.
    let out = daw.play(0..100_000, Host::default());
    assert!(difference(&out, &input) < 1e-5);

    // Edit a note. Playback has the edit, in the right place, and only there.
    let expected = {
        let mut session = daw.shared.session();
        session.change(|doc| doc.clips[0].notes[1].shift = 2.0);
        let clip = &session.doc.clips[0];
        let mut all = input.clone();
        let start = clip.start as usize;
        all[start..start + clip.source.len()].copy_from_slice(&render_clip(clip)[0]);
        all
    };
    daw.settle();
    let out = daw.play(0..100_000, Host::default());
    assert!(difference(&out, &expected) < 1e-5);
    assert!(difference(&out, &input) > 0.05);
    // From the middle, as when looping.
    let out = daw.play(70_000..80_000, Host::default());
    assert!(difference(&out, &expected[70_000..80_000]) < 1e-5);

    // Bypass fades to the input.
    let out = daw.play(70_000..80_000, Host { bypass: true, ..Host::default() });
    assert!(difference(&out[500..], &input[70_500..80_000]) < 1e-6);
    daw.play(0..1_000, Host::default());

    // Undo.
    daw.shared.session().undo();
    daw.settle();
    assert!(difference(&daw.play(0..100_000, Host::default()), &input) < 1e-5);
}

#[test]
fn looping_ends_the_capture() {
    let mut daw = Daw::new();
    daw.shared.armed.store(true, SeqCst);
    daw.play(20_000..60_000, Host::default());
    assert!(daw.shared.capturing.load(SeqCst));
    daw.play(20_000..30_000, Host::default());
    assert!(!daw.shared.capturing.load(SeqCst) && !daw.shared.armed.load(SeqCst));
    daw.wait("the capture", |s| s.session().doc.clips.len() == 1);
}

#[test]
fn silence_is_not_a_recording() {
    let mut daw = Daw::new();
    daw.shared.armed.store(true, SeqCst);
    daw.play(0..20_000, Host::default());
    daw.stop();
    daw.wait("a message", |s| s.message().is_some());
    assert!(daw.shared.session().doc.clips.is_empty());
}

#[test]
fn a_bounce_waits_for_the_edits_of_a_reopened_project() {
    let mut daw = Daw::new();
    daw.capture();
    daw.shared.session().change(|doc| doc.clips[0].notes[0].shift = -1.5);
    daw.settle();
    let expected = daw.play(0..100_000, Host::default());

    use nih_plug::params::persist::PersistentField;
    let text = PersistentField::<SavedProject>::map(&daw.shared, |p| serde_json::to_string(p).unwrap());
    let reopened: Arc<Shared> = Arc::default();
    PersistentField::set(&reopened, serde_json::from_str::<SavedProject>(&text).unwrap());
    let mut daw = Daw::with(reopened);
    let out = daw.play(0..100_000, Host { offline: true, ..Host::default() });
    assert!(difference(&out, &expected) < 1e-4);
}

#[test]
fn plays_by_itself_when_the_host_is_stopped() {
    let mut daw = Daw::new();
    daw.capture();
    daw.shared.play(ENTRY as f64 / SR as f64, Some((ENTRY + 4_000) as f64 / SR as f64));
    let heard: Vec<f32> = (0..20).flat_map(|_| daw.stop()).collect();
    let loud = |r: std::ops::Range<usize>| heard[r].iter().any(|x| x.abs() > 0.05);
    assert!(loud(2_000..4_000));
    assert!(!loud(5_000..10_000), "should have stopped at the end of the range");
    assert!(!daw.shared.audition.load(SeqCst));
}

#[test]
fn other_sample_rates() {
    let mut daw = Daw::new();
    daw.capture();
    daw.engine.set_sample_rate(44_100.0);
    std::thread::sleep(Duration::from_millis(400));
    daw.play(400_000..402_000, Host::default());
    let entry = (ENTRY as f64 * 44_100.0 / 48_000.0) as i64;
    // The host's own input is silent out here, so this is all ours.
    let mut out = vec![0.0f32; 8_000];
    let mut r = out.clone();
    daw.engine.process(&mut [&mut out, &mut r], Host { playing: true, position: Some(entry), ..Host::default() });
    for i in 1_000..8_000 {
        let want = vocal(ENTRY + (i as f64 * 48_000.0 / 44_100.0).round() as i64);
        assert!((out[i] - want).abs() < 0.06, "sample {i}: {} vs {want}", out[i]);
    }
}

//! End-to-end checks on a synthetic singer: a glottal pulse train through vowel formants, with
//! vibrato, a slide between notes, a consonant and silences.

use pitch_correct::analysis::pitch;
use pitch_correct::model::{Clip, Source};
use pitch_correct::render::render_clip;
use pitch_correct::theory::midi_to_hz;
use std::collections::HashSet;
use std::f32::consts::{PI, TAU};
use std::sync::{Arc, OnceLock};

const SR: f32 = 48_000.0;
/// (start s, end s, pitch). The first two touch; an "s" leads into the third.
const PHRASE: [(f32, f32, f32); 3] = [(0.3, 1.0, 57.3), (1.0, 1.7, 59.8), (2.2, 3.0, 55.0)];

struct Formant {
    a1: f32,
    a2: f32,
    gain: f32,
    y: [f32; 2],
}

impl Formant {
    fn new(freq: f32, bandwidth: f32, gain: f32) -> Self {
        let r = (-PI * bandwidth / SR).exp();
        Self { a1: 2.0 * r * (TAU * freq / SR).cos(), a2: -r * r, gain, y: [0.0; 2] }
    }
    fn process(&mut self, x: f32) -> f32 {
        let y = x * (1.0 - self.a1 - self.a2) + self.a1 * self.y[0] + self.a2 * self.y[1];
        self.y = [y, self.y[0]];
        y * self.gain
    }
}

fn sing() -> Vec<f32> {
    let mut formants = [Formant::new(700.0, 110.0, 1.0), Formant::new(1220.0, 120.0, 0.5), Formant::new(2600.0, 160.0, 0.25)];
    let (mut phase, mut midi, mut noise) = (0.0f32, PHRASE[0].2, 0x9e37_79b9u32);
    (0..(3.4 * SR) as usize)
        .map(|i| {
            let t = i as f32 / SR;
            let mut x = 0.0;
            if let Some(&(start, end, target)) = PHRASE.iter().find(|n| t >= n.0 && t < n.1) {
                midi = if t == start && start != 1.0 { target } else { midi + (target - midi) * (1.0 - (-1.0 / (0.02 * SR)).exp()) };
                let vibrato = 0.35 * (TAU * 5.5 * t).sin();
                phase += midi_to_hz(midi + vibrato) / SR;
                let fade = |edge: f32, joined: bool| if joined { 1.0 } else { (edge / 0.03).clamp(0.0, 1.0) };
                if phase >= 1.0 {
                    phase -= 1.0;
                    x = fade(t - start, start == 1.0) * fade(end - t, end == 1.0);
                }
            } else if (2.1..2.2).contains(&t) {
                noise ^= noise << 13;
                noise ^= noise >> 17;
                noise ^= noise << 5;
                return (noise as f32 / u32::MAX as f32 - 0.5) * 0.1;
            }
            formants.iter_mut().fold(0.0, |y, f| y + f.process(x * 8.0))
        })
        .collect()
}

/// Analysing once is enough for all the tests.
fn clip() -> Clip {
    static CLIP: OnceLock<Clip> = OnceLock::new();
    CLIP.get_or_init(|| Clip::new(Arc::new(Source::new(vec![sing()], SR)), 0)).clone()
}

/// Average pitch between two times.
fn pitch_of(audio: &[f32], from: f32, to: f32) -> f32 {
    let t = pitch::track(audio, SR);
    let frame = |s: f32| (s * SR) as usize / t.hop;
    let voiced: Vec<f32> = (frame(from)..frame(to)).filter(|&i| t.voiced[i]).map(|i| t.midi[i]).collect();
    assert!(voiced.len() * 10 > (frame(to) - frame(from)) * 9, "mostly unvoiced between {from} and {to}");
    voiced.iter().sum::<f32>() / voiced.len() as f32
}

fn spread(audio: &[f32], from: f32, to: f32) -> f32 {
    let t = pitch::track(audio, SR);
    let part = &t.midi[(from * SR) as usize / t.hop..(to * SR) as usize / t.hop];
    part.iter().copied().fold(f32::MIN, f32::max) - part.iter().copied().fold(f32::MAX, f32::min)
}

fn rms(audio: &[f32], from: f32, to: f32) -> f32 {
    let a = &audio[(from * SR) as usize..(to * SR) as usize];
    (a.iter().map(|x| x * x).sum::<f32>() / a.len() as f32).sqrt()
}

/// Level at a frequency, dB.
fn level_at(audio: &[f32], from: f32, to: f32, hz: f32) -> f32 {
    let a = &audio[(from * SR) as usize..(to * SR) as usize];
    let (mut re, mut im) = (0.0f32, 0.0f32);
    for (i, x) in a.iter().enumerate() {
        let w = 0.5 - 0.5 * (TAU * i as f32 / a.len() as f32).cos();
        let (s, c) = (TAU * hz * i as f32 / SR).sin_cos();
        re += x * w * c;
        im += x * w * s;
    }
    20.0 * ((re * re + im * im).sqrt() / a.len() as f32).max(1e-9).log10()
}

#[test]
fn finds_the_notes() {
    let c = clip();
    assert_eq!(c.notes.len(), 3, "{:?}", c.notes);
    for (n, want) in c.notes.iter().zip(PHRASE) {
        assert!((n.center - want.2).abs() < 0.15, "{} vs {}", n.center, want.2);
    }
    assert!(c.touches_next(0));
    // The "s" at 2.1 s came along with the third note.
    assert!((c.notes[2].start as f32 / SR - 2.1).abs() < 0.03, "{}", c.notes[2].start as f32 / SR);
}

#[test]
fn no_edits_means_no_change() {
    let c = clip();
    let out = render_clip(&c);
    let src = &c.source.channels[0];
    assert_eq!(out[0].len(), src.len());
    let worst = out[0].iter().zip(src).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(worst < 1e-5, "differs by {worst}");
}

#[test]
fn shifts_a_note_and_leaves_the_others_alone() {
    for shift in [-5.0f32, -1.0, 0.7, 4.0] {
        let mut c = clip();
        c.notes[2].shift = shift;
        let out = &render_clip(&c)[0];
        let src = &c.source.channels[0];
        let got = pitch_of(out, 2.4, 2.8) - pitch_of(src, 2.4, 2.8);
        assert!((got - shift).abs() < 0.1, "asked for {shift}, got {got}");
        let change = 20.0 * (rms(out, 2.4, 2.8) / rms(src, 2.4, 2.8)).log10();
        assert!(change.abs() < 1.5, "{shift} semitones changed the level by {change} dB");
        assert!(out[..(1.8 * SR) as usize].iter().zip(src).all(|(a, b)| (a - b).abs() < 1e-5));
    }
}

#[test]
fn slides_between_notes_without_clicks() {
    let mut c = clip();
    c.notes[1].shift = -3.0;
    let out = &render_clip(&c)[0];
    let src = &c.source.channels[0];
    let steepest = |a: &[f32]| a.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
    let part = (0.7 * SR) as usize..(1.3 * SR) as usize;
    assert!(steepest(&out[part.clone()]) < 1.6 * steepest(&src[part]));
    assert!((pitch_of(out, 1.2, 1.56) - 56.8).abs() < 0.12);
}

#[test]
fn flattens_vibrato() {
    let mut c = clip();
    assert!(spread(&c.source.channels[0], 2.4, 2.8) > 0.55);
    (c.notes[2].vibrato, c.notes[2].drift) = (0.0, 0.0);
    let left = spread(&render_clip(&c)[0], 2.4, 2.8);
    assert!(left < 0.12, "{left} semitones of wobble left");
}

#[test]
fn steadying_a_note_keeps_it_on_pitch_and_keeps_the_vibrato() {
    // The second note slides up from the first. Taking out its drift must not let that slide push
    // the rest of the note off pitch.
    let mut c = clip();
    c.notes[1].drift = 0.0;
    let out = &render_clip(&c)[0];
    let off = pitch_of(out, 1.09, 1.27) - c.notes[1].center;
    assert!(off.abs() < 0.08, "early part is off by {off}");
    let off = pitch_of(out, 1.1, 1.64) - c.notes[1].center;
    assert!(off.abs() < 0.04, "off by {off}");
    assert!(spread(out, 1.25, 1.5) > 0.45, "vibrato should still be there");
}

#[test]
fn follows_a_drawn_pitch() {
    let mut c = clip();
    let n = &mut c.notes[2];
    n.pen = vec![Some(2.0); (n.end - n.start) / 240 + 1];
    let want = n.center + 2.0;
    let out = &render_clip(&c)[0];
    assert!((pitch_of(out, 2.4, 2.8) - want).abs() < 0.05);
    let left = spread(out, 2.4, 2.8);
    assert!(left < 0.12, "{left} semitones of wobble left");
}

#[test]
fn stretching_keeps_the_pitch() {
    let mut c = clip();
    let from = c.notes.clone();
    c.move_edge(&from, from[2].id, true, (3.3 * SR) as i64);
    let out = &render_clip(&c)[0];
    assert_eq!(out.len(), c.source.len());
    assert!((pitch_of(out, 2.5, 3.1) - 55.0).abs() < 0.1);
    assert!(rms(out, 3.05, 3.15) > 0.5 * rms(out, 2.5, 2.7), "should still be singing here");
}

#[test]
fn formants_stay_put_unless_moved() {
    // The first formant is at 700 Hz. Compare energy around it and well above it.
    let tilt = |a: &[f32]| {
        let band = |lo: usize, hi: usize| {
            (lo..hi).step_by(10).map(|hz| 10f32.powf(level_at(a, 2.4, 2.8, hz as f32) / 10.0)).sum::<f32>()
        };
        10.0 * (band(600, 800) / band(850, 1100)).log10()
    };
    let mut c = clip();
    let original = tilt(&c.source.channels[0]);
    c.notes[2].shift = 4.0;
    let shifted = tilt(&render_clip(&c)[0]);
    (c.notes[2].shift, c.notes[2].formant) = (0.0, 5.0);
    let moved = tilt(&render_clip(&c)[0]);
    assert!((shifted - original).abs() < 6.0, "pitch moved the formant: {original} -> {shifted} dB");
    assert!(moved < original - 5.0, "formant didn't move: {original} -> {moved} dB");
}

#[test]
fn gain_and_mute() {
    let mut c = clip();
    c.notes[0].gain_db = -6.0;
    c.notes[2].muted = true;
    let out = &render_clip(&c)[0];
    let src = &c.source.channels[0];
    let change = 20.0 * (rms(out, 0.5, 0.8) / rms(src, 0.5, 0.8)).log10();
    assert!((change + 6.0).abs() < 0.1, "{change} dB");
    assert!(rms(out, 2.3, 2.9) < 1e-5);
}

#[test]
fn merging_everything_still_renders() {
    let mut c = clip();
    let all: HashSet<_> = c.notes.iter().map(|n| n.id).collect();
    c.merge(&all);
    assert_eq!(c.notes.len(), 2);
    assert!(render_clip(&c)[0].iter().all(|x| x.is_finite()));
}

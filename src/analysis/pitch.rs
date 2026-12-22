//! Offline pitch tracking.
//!
//! Every frame gets several pitch candidates: the peaks of the McLeod normalized square
//! difference function (the same measure Rainchoir uses live). A Viterbi search then picks the
//! path through all frames that scores best overall, paying for octave jumps and for switching
//! between voiced and unvoiced, as in Boersma (1993). Looking at the whole recording at once is
//! what keeps octave errors out.

use crate::theory::hz_to_midi;
use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::ops::Range;
use std::sync::Arc;

pub const MIN_HZ: f32 = 60.0;
pub const MAX_HZ: f32 = 1300.0;
/// Time between frames.
const HOP_S: f32 = 0.005;
const WINDOW_S: f32 = 0.040;

const MAX_CANDIDATES: usize = 10;
/// How periodic a frame has to be to count as voiced.
const VOICING_THRESHOLD: f32 = 0.55;
/// Frames quieter than this, relative to the loudest one, lean towards unvoiced.
const SILENCE_THRESHOLD: f32 = 0.012;
/// Preference for higher pitches per octave. All multiples of the period match equally well.
const OCTAVE_COST: f32 = 0.02;
// Path costs, per 10 ms.
const OCTAVE_JUMP_COST: f32 = 0.45;
const VOICING_CHANGE_COST: f32 = 0.14;
/// Shorter voiced stretches are clicks and noise.
const MIN_VOICED_FRAMES: usize = 6;
/// Vowels have most of their energy below this, sibilants above.
const SIBILANT_HZ: f32 = 3_000.0;
/// Hiss quieter than this, relative to the loudest frame, is just breath or noise.
const SIBILANT_LEVEL: f32 = 0.02;
const MIN_SIBILANT_FRAMES: usize = 4;

/// Pitch and loudness over time. Frame `i` describes the audio around sample `i * hop`.
#[derive(Debug, Clone, Default)]
pub struct PitchTrack {
    pub hop: usize,
    /// Pitch (MIDI). Interpolated where unvoiced, so it's always usable as a curve.
    pub midi: Vec<f32>,
    pub voiced: Vec<bool>,
    pub rms: Vec<f32>,
    /// Hissing consonants: "s", "sh", "ch" and the like.
    pub sibilant: Vec<bool>,
}

impl PitchTrack {
    pub fn frames(&self) -> usize {
        self.midi.len()
    }

    /// Loudest frame.
    pub fn peak_rms(&self) -> f32 {
        self.rms.iter().copied().fold(0.0, f32::max)
    }

    /// Pitch at a sample position.
    pub fn midi_at(&self, sample: f64) -> f32 {
        lerp_at(&self.midi, sample / self.hop as f64)
    }

    pub fn is_sibilant(&self, frame: usize) -> bool {
        self.sibilant.get(frame).copied().unwrap_or(false)
    }

    /// The track of a part of the audio (in samples) with silence around it.
    pub fn cut(&self, part: Range<usize>, before: usize, after: usize) -> Self {
        let hop = self.hop;
        debug_assert_eq!((part.start + hop - before % hop) % hop, 0);
        let mut out = Self { hop, ..Default::default() };
        for f in 0..(before + part.len() + after) / hop + 1 {
            let at = (f * hop + part.start).saturating_sub(before);
            let inside = f * hop >= before && at < part.end;
            let from = (at.clamp(part.start, part.end) / hop).min(self.frames() - 1);
            out.midi.push(self.midi[from]);
            out.voiced.push(inside && self.voiced[from]);
            out.rms.push(if inside { self.rms[from] } else { 0.0 });
            out.sibilant.push(inside && self.is_sibilant(from));
        }
        out
    }

    /// Voiced stretches as frame ranges.
    pub fn voiced_runs(&self) -> Vec<(usize, usize)> {
        runs(&self.voiced)
    }
}

/// Read a per-frame curve between frames, holding the ends.
pub fn lerp_at(curve: &[f32], x: f64) -> f32 {
    if curve.is_empty() {
        return 0.0;
    }
    let x = x.clamp(0.0, (curve.len() - 1) as f64);
    let i = x as usize;
    let a = curve[i];
    let b = curve[(i + 1).min(curve.len() - 1)];
    a + (b - a) * (x - i as f64) as f32
}

/// Ranges where `flags` is true.
pub fn runs(flags: &[bool]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, &v) in flags.iter().chain(std::iter::once(&false)).enumerate() {
        match (v, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    out
}

#[derive(Clone, Copy, Default)]
struct Candidate {
    /// 0 for the unvoiced candidate.
    hz: f32,
    strength: f32,
}

#[derive(Clone, Copy)]
struct Frame {
    rms: f32,
    candidates: [Candidate; MAX_CANDIDATES],
    count: usize,
}

struct FrameAnalyzer {
    sample_rate: f32,
    window: usize,
    min_lag: usize,
    max_lag: usize,
    r2c: Arc<dyn RealToComplex<f32>>,
    c2r: Arc<dyn ComplexToReal<f32>>,
    frame: Vec<f32>,
    time: Vec<f32>,
    spectrum: Vec<Complex<f32>>,
    nsdf: Vec<f32>,
}

impl FrameAnalyzer {
    fn new(sample_rate: f32) -> Self {
        let window = (WINDOW_S * sample_rate) as usize;
        let max_lag = (sample_rate / MIN_HZ).ceil() as usize;
        let len = (window + max_lag + 2).next_power_of_two();
        let mut planner = RealFftPlanner::<f32>::new();
        let r2c = planner.plan_fft_forward(len);
        let c2r = planner.plan_fft_inverse(len);
        Self {
            sample_rate,
            window,
            min_lag: ((sample_rate / MAX_HZ) as usize).max(2),
            max_lag,
            frame: vec![0.0; window],
            time: vec![0.0; len],
            spectrum: r2c.make_output_vec(),
            nsdf: vec![0.0; max_lag + 2],
            r2c,
            c2r,
        }
    }

    fn analyze(&mut self, audio: &[f32], center: usize) -> Frame {
        let w = self.window;
        let start = center as isize - (w / 2) as isize;
        for (i, x) in self.frame.iter_mut().enumerate() {
            *x = usize::try_from(start + i as isize).ok().and_then(|j| audio.get(j)).copied().unwrap_or(0.0);
        }
        // Loudness over the middle half, so it follows consonants better than the whole window.
        let mid = &self.frame[w / 4..w - w / 4];
        let rms = (mid.iter().map(|x| x * x).sum::<f32>() / mid.len() as f32).sqrt();
        let mut out = Frame { rms, candidates: Default::default(), count: 0 };

        let energy: f32 = self.frame.iter().map(|x| x * x).sum();
        if energy < 1e-9 {
            return out;
        }
        self.time[..w].copy_from_slice(&self.frame);
        self.time[w..].fill(0.0);
        // The buffers come from the plans themselves, so these can't fail.
        self.r2c.process(&mut self.time, &mut self.spectrum).expect("FFT buffer sizes");
        for c in &mut self.spectrum {
            *c = Complex::new(c.norm_sqr(), 0.0);
        }
        self.c2r.process(&mut self.spectrum, &mut self.time).expect("FFT buffer sizes");

        let norm = 1.0 / self.time.len() as f64;
        let mut m = 2.0 * energy as f64;
        for lag in 0..self.nsdf.len() {
            if lag > 0 {
                m -= (self.frame[lag - 1] as f64).powi(2) + (self.frame[w - lag] as f64).powi(2);
            }
            self.nsdf[lag] = if m > 1e-9 { (2.0 * self.time[lag] as f64 * norm / m) as f32 } else { 0.0 };
        }

        // Skip the peak at lag zero.
        let n = &self.nsdf;
        let mut lag = 1;
        while lag < self.max_lag && n[lag] > 0.0 {
            lag += 1;
        }
        for lag in lag.max(self.min_lag)..=self.max_lag {
            if n[lag] < 0.3 || n[lag] < n[lag - 1] || n[lag] <= n[lag + 1] {
                continue;
            }
            let (y0, y1, y2) = (n[lag - 1], n[lag], n[lag + 1]);
            let d = (0.5 * (y0 - y2) / (y0 - 2.0 * y1 + y2)).clamp(-0.5, 0.5);
            let peak = (y1 - 0.25 * (y0 - y2) * d).min(1.0);
            let period = lag as f32 + d;
            let strength = peak - OCTAVE_COST * (period / self.min_lag as f32).log2();
            out.push(Candidate { hz: self.sample_rate / period, strength });
        }
        out
    }
}

impl Frame {
    /// Keep the strongest candidates. One place is left for "unvoiced".
    fn push(&mut self, c: Candidate) {
        if self.count < MAX_CANDIDATES - 1 {
            self.candidates[self.count] = c;
            self.count += 1;
        } else if let Some(weakest) =
            self.candidates[..self.count].iter_mut().min_by(|a, b| a.strength.total_cmp(&b.strength))
        {
            if weakest.strength < c.strength {
                *weakest = c;
            }
        }
    }
}

/// Second-order high-pass.
fn high_pass(audio: &[f32], sample_rate: f32, hz: f32) -> Vec<f32> {
    let w = std::f32::consts::TAU * hz / sample_rate;
    let (sin, cos) = w.sin_cos();
    let alpha = sin / std::f32::consts::SQRT_2;
    let a0 = 1.0 + alpha;
    let (b0, b1) = ((1.0 + cos) / 2.0 / a0, -(1.0 + cos) / a0);
    let (a1, a2) = (-2.0 * cos / a0, (1.0 - alpha) / a0);
    let (mut s1, mut s2) = (0.0, 0.0);
    audio
        .iter()
        .map(|&x| {
            let y = b0 * x + s1;
            s1 = b1 * x - a1 * y + s2;
            s2 = b0 * x - a2 * y;
            y
        })
        .collect()
}

pub fn track(audio: &[f32], sample_rate: f32) -> PitchTrack {
    let hop = (HOP_S * sample_rate).round() as usize;
    let count = audio.len() / hop + 1;
    // Rumble and DC would look like low pitches.
    let audio = high_pass(audio, sample_rate, 50.0);

    // Frames are independent, so spread them over the cores.
    let mut frames = vec![Frame { rms: 0.0, candidates: Default::default(), count: 0 }; count];
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let chunk = count.div_ceil(threads).max(64);
    std::thread::scope(|s| {
        for (c, out) in frames.chunks_mut(chunk).enumerate() {
            let audio = &audio;
            s.spawn(move || {
                let mut analyzer = FrameAnalyzer::new(sample_rate);
                for (i, f) in out.iter_mut().enumerate() {
                    *f = analyzer.analyze(audio, (c * chunk + i) * hop);
                }
            });
        }
    });

    let peak = frames.iter().map(|f| f.rms).fold(0.0, f32::max).max(1e-4);
    for f in &mut frames {
        let quiet = 2.0 - (f.rms / peak) / (SILENCE_THRESHOLD / (1.0 + VOICING_THRESHOLD));
        f.candidates[f.count] = Candidate { hz: 0.0, strength: VOICING_THRESHOLD + quiet.max(0.0) };
        f.count += 1;
    }

    let hz = best_path(&frames);
    let mut voiced: Vec<bool> = hz.iter().map(|&h| h > 0.0).collect();
    for (a, b) in runs(&voiced) {
        if b - a < MIN_VOICED_FRAMES {
            voiced[a..b].fill(false);
        }
    }
    let mut midi: Vec<f32> = hz.iter().map(|&h| if h > 0.0 { hz_to_midi(h) } else { 0.0 }).collect();
    fill_unvoiced(&mut midi, &voiced);
    let sibilant = find_sibilants(&audio, &voiced, hop, sample_rate);
    PitchTrack { hop, midi, voiced, rms: frames.iter().map(|f| f.rms).collect(), sibilant }
}

/// Frames that are mostly hiss: what they have above [`SIBILANT_HZ`] outweighs everything below.
fn find_sibilants(audio: &[f32], voiced: &[bool], hop: usize, sample_rate: f32) -> Vec<bool> {
    let bright = high_pass(audio, sample_rate, SIBILANT_HZ);
    // Shorter windows than the pitch needs, to find the edges.
    let energy = |x: &[f32], f: usize| {
        let window = &x[(f * hop).saturating_sub(hop).min(x.len())..(f * hop + hop).min(x.len())];
        window.iter().map(|s| s * s).sum::<f32>() / window.len().max(1) as f32
    };
    let total: Vec<f32> = (0..voiced.len()).map(|f| energy(audio, f)).collect();
    let floor = total.iter().copied().fold(1e-8, f32::max) * SIBILANT_LEVEL * SIBILANT_LEVEL;
    let mut out: Vec<bool> = (0..voiced.len())
        .map(|f| {
            // The pitch window reaches past the vowel's end, so "voiced" is a little too generous.
            let share = if voiced[f] { 0.8 } else { 0.5 };
            total[f] > floor && energy(&bright, f) > share * total[f]
        })
        .collect();
    let gaps: Vec<bool> = out.iter().map(|s| !s).collect();
    for (a, b) in runs(&gaps) {
        if a > 0 && b < out.len() && b - a <= 2 {
            out[a..b].fill(true);
        }
    }
    for (a, b) in runs(&out) {
        if b - a < MIN_SIBILANT_FRAMES {
            out[a..b].fill(false);
        }
    }
    out
}

/// Viterbi search over the candidates of all frames.
fn best_path(frames: &[Frame]) -> Vec<f32> {
    let per_frame = 0.01 / HOP_S;
    let cost = |a: f32, b: f32| match (a > 0.0, b > 0.0) {
        (true, true) => per_frame * OCTAVE_JUMP_COST * (a / b).log2().abs(),
        (false, false) => 0.0,
        _ => per_frame * VOICING_CHANGE_COST,
    };
    let mut back = vec![[0u8; MAX_CANDIDATES]; frames.len()];
    let mut score = [0.0f32; MAX_CANDIDATES];
    for (i, f) in frames.iter().enumerate() {
        let mut next = [f32::MIN; MAX_CANDIDATES];
        for (c, cand) in f.candidates[..f.count].iter().enumerate() {
            let (from, best) = match i.checked_sub(1).map(|p| &frames[p]) {
                None => (0, 0.0),
                Some(prev) => prev.candidates[..prev.count]
                    .iter()
                    .enumerate()
                    .map(|(p, pc)| (p, score[p] - cost(pc.hz, cand.hz)))
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .unwrap_or((0, 0.0)),
            };
            back[i][c] = from as u8;
            next[c] = best + cand.strength;
        }
        // Keep the numbers small over long recordings; only differences matter.
        let top = next.iter().copied().fold(f32::MIN, f32::max);
        score = next.map(|s| s - top);
    }
    let mut out = vec![0.0; frames.len()];
    let Some(last) = frames.last() else { return out };
    let mut c = (0..last.count).max_by(|&a, &b| score[a].total_cmp(&score[b])).unwrap_or(0);
    for i in (0..frames.len()).rev() {
        out[i] = frames[i].candidates[c].hz;
        c = back[i][c] as usize;
    }
    out
}

fn fill_unvoiced(midi: &mut [f32], voiced: &[bool]) {
    let mut last: Option<usize> = None;
    for i in 0..midi.len() {
        if !voiced[i] {
            continue;
        }
        match last {
            None => {
                let v = midi[i];
                midi[..i].fill(v);
            }
            Some(p) => {
                let (a, b) = (midi[p], midi[i]);
                for j in p + 1..i {
                    midi[j] = a + (b - a) * (j - p) as f32 / (i - p) as f32;
                }
            }
        }
        last = Some(i);
    }
    match last {
        Some(p) => {
            let v = midi[p];
            midi[p..].fill(v);
        }
        None => midi.fill(60.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theory::midi_to_hz;

    fn saw(midi: impl Fn(f32) -> f32, sr: f32, seconds: f32) -> Vec<f32> {
        let mut phase = 0.0f32;
        (0..(seconds * sr) as usize)
            .map(|i| {
                let hz = midi_to_hz(midi(i as f32 / sr));
                phase = (phase + hz / sr).fract();
                let n = (6000.0 / hz) as usize;
                (1..=n).map(|k| (std::f32::consts::TAU * phase * k as f32).sin() / k as f32).sum::<f32>() * 0.3
            })
            .collect()
    }

    #[test]
    fn steady_notes_across_the_range() {
        for sr in [44_100.0, 48_000.0, 96_000.0] {
            for midi in [38.0f32, 45.3, 57.0, 64.2, 72.0, 84.0] {
                let t = track(&saw(|_| midi, sr, 0.4), sr);
                let n = t.frames();
                for i in n / 4..n * 3 / 4 {
                    assert!(t.voiced[i], "{midi} @ {sr}: unvoiced");
                    assert!((t.midi[i] - midi).abs() < 0.05, "{midi} @ {sr}: got {}", t.midi[i]);
                }
            }
        }
    }

    #[test]
    fn follows_vibrato() {
        let sr = 48_000.0;
        let pitch = |t: f32| 62.0 + 0.5 * (std::f32::consts::TAU * 5.5 * t).sin();
        let t = track(&saw(pitch, sr, 1.0), sr);
        for i in 20..t.frames() - 20 {
            let want = pitch(i as f32 * t.hop as f32 / sr);
            assert!((t.midi[i] - want).abs() < 0.12, "frame {i}: {} vs {want}", t.midi[i]);
        }
    }

    #[test]
    fn silence_and_noise_are_unvoiced() {
        let mut x = 1u32;
        let noise: Vec<f32> = (0..48_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32 - 0.5) * 0.5
            })
            .collect();
        for audio in [vec![0.0; 48_000], noise] {
            assert!(track(&audio, 48_000.0).voiced.iter().all(|v| !v));
        }
        assert_eq!(track(&[], 48_000.0).frames(), 1);
    }
}

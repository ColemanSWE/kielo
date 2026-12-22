//! Pitch marks: one per vocal fold pulse in voiced sound, evenly spaced in between. They're where
//! the renderer cuts the recording into grains.

use super::pitch::PitchTrack;
use crate::theory::{hz_to_midi, midi_to_hz};
use std::ops::Range;

/// Grain spacing in unvoiced sound.
const UNVOICED_S: f32 = 0.005;

/// Sample positions, ascending. Always starts at 0 and ends at the length of the audio. Unvoiced
/// marks are whole samples.
#[derive(Debug, Clone, Default)]
pub struct Marks {
    pub pos: Vec<f64>,
    pub voiced: Vec<bool>,
}

impl Marks {
    pub fn len(&self) -> usize {
        self.pos.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pos.is_empty()
    }

    /// Distance to the previous mark.
    pub fn before(&self, i: usize) -> f64 {
        if i == 0 {
            self.after(0)
        } else {
            self.pos[i] - self.pos[i - 1]
        }
    }

    /// Distance to the next mark.
    pub fn after(&self, i: usize) -> f64 {
        match self.pos.get(i + 1) {
            Some(next) => next - self.pos[i],
            None if i > 0 => self.before(i),
            None => 1.0,
        }
    }

    /// Index of the mark closest to a position.
    pub fn nearest(&self, x: f64) -> usize {
        let i = self.pos.partition_point(|&p| p < x);
        if i == 0 {
            0
        } else if i == self.pos.len() || x - self.pos[i - 1] <= self.pos[i] - x {
            i - 1
        } else {
            i
        }
    }

    /// Evenly spaced unvoiced marks from the last one up to `end`, which is left out.
    fn fill_to(&mut self, end: f64, spacing: f64) {
        let start = *self.pos.last().unwrap_or(&0.0);
        let steps = ((end - start) / spacing).round().max(1.0) as usize;
        for k in 1..steps {
            self.pos.push((start + (end - start) * k as f64 / steps as f64).round());
            self.voiced.push(false);
        }
    }

    /// Fill up to the end of the audio and put the last mark there.
    fn finish(&mut self, end: f64, spacing: f64) {
        while self.len() > 1 && self.pos[self.len() - 1] > end - 8.0 {
            self.pos.pop();
            self.voiced.pop();
        }
        self.fill_to(end, spacing);
        self.pos.push(end);
        self.voiced.push(false);
    }

    /// The marks for a part of the audio with silence around it.
    pub fn cut(&self, part: Range<usize>, before: usize, after: usize, sample_rate: f32) -> Self {
        let spacing = (UNVOICED_S * sample_rate) as f64;
        let mut out = Self { pos: vec![0.0], voiced: vec![false] };
        for (&pos, &voiced) in self.pos.iter().zip(&self.voiced) {
            let at = pos - part.start as f64 + before as f64;
            if pos <= part.start as f64 || pos >= part.end as f64 || at <= out.pos[out.len() - 1] + 8.0 {
                continue;
            }
            if out.len() == 1 {
                out.fill_to(at, spacing);
            }
            out.pos.push(at);
            out.voiced.push(voiced);
        }
        out.finish((before + part.len() + after) as f64, spacing);
        out
    }

    /// Sharpen a pitch track with the distances between pulses. The tracker averages over a 40 ms
    /// window, which rounds off vibrato; a few pulses are a much shorter window.
    pub fn refine(&self, track: &mut PitchTrack, sample_rate: f32) {
        const REACH_S: f32 = 0.009;
        for f in 0..track.frames() {
            if !track.voiced[f] {
                continue;
            }
            let at = (f * track.hop) as f64;
            let k = self.nearest(at);
            let reach = (REACH_S * midi_to_hz(track.midi[f])).round().max(1.0) as usize;
            if k < reach || k + reach >= self.len() || !self.voiced[k - reach..=k + reach].iter().all(|&v| v) {
                continue;
            }
            // Measured around the nearest pulse, so move it over to the frame along the slope.
            let period = |k: usize| (self.pos[k + reach] - self.pos[k - reach]) / (2 * reach) as f64;
            let mut t = period(k);
            let other = if self.pos[k] < at { k + 1 } else { k - 1 };
            if other >= reach && other + reach < self.len() && self.voiced[other - reach] && self.voiced[other + reach] {
                t += (period(other) - t) * (at - self.pos[k]) / (self.pos[other] - self.pos[k]);
            }
            let midi = hz_to_midi((sample_rate as f64 / t) as f32);
            // If they disagree by much, the pulses were misjudged: creaky or breathy voice.
            if (midi - track.midi[f]).abs() < 0.5 {
                track.midi[f] = midi;
            }
        }
    }
}

pub fn find(audio: &[f32], track: &PitchTrack, sample_rate: f32) -> Marks {
    let runs = track.voiced_runs();
    // Each voiced stretch is independent; share them out between threads.
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut found: Vec<(usize, Vec<f64>)> = std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(&(a, b)) = runs.get(i) else { break mine };
                        let end = (b * track.hop).min(audio.len());
                        mine.push((i, pulses(audio, track, sample_rate, a * track.hop, end)));
                    }
                })
            })
            .collect();
        workers.into_iter().flat_map(|w| w.join().expect("pitch mark thread")).collect()
    });
    found.sort_by_key(|f| f.0);

    let spacing = (UNVOICED_S * sample_rate) as f64;
    let mut marks = Marks { pos: vec![0.0], voiced: vec![false] };
    for (_, pulses) in found {
        // Two pulses closer than this to what came before would give a uselessly thin grain.
        let Some(first) = pulses.iter().position(|&p| p > marks.pos[marks.len() - 1] + 8.0) else { continue };
        marks.fill_to(pulses[first], spacing);
        for &p in &pulses[first..] {
            marks.pos.push(p);
            marks.voiced.push(true);
        }
    }
    marks.finish(audio.len() as f64, spacing);
    marks
}

/// Pulses in one voiced stretch: start at the loudest spot and walk outwards a period at a time,
/// each time to where the waveform matches the previous period best.
fn pulses(audio: &[f32], track: &PitchTrack, sample_rate: f32, start: usize, end: usize) -> Vec<f64> {
    let period = |x: f64| (sample_rate / midi_to_hz(track.midi_at(x))) as f64;
    let frames = start / track.hop..(end / track.hop).min(track.frames());
    let Some(loudest) = frames.max_by(|&a, &b| track.rms[a].total_cmp(&track.rms[b])) else { return Vec::new() };
    let middle = (loudest * track.hop).clamp(start, end.saturating_sub(1));
    let half = (period(middle as f64) / 2.0) as usize;
    let range = middle.saturating_sub(half).max(start)..(middle + half + 1).min(end);
    let Some(anchor) = range.max_by(|&a, &b| audio[a].abs().total_cmp(&audio[b].abs())) else { return Vec::new() };
    let sign = audio[anchor].signum();

    let walk = |dir: f64| {
        let mut out = Vec::new();
        let mut at = anchor as f64;
        loop {
            let t = period(at);
            let Some(step) = best_step(audio, at, t, dir) else { break };
            let mut next = at + dir * step;
            // Small steps back to the waveform's peak, so the marks don't wander off the pulses.
            let peak = peak_near(audio, next, t / 5.0, sign);
            next += (peak - next).clamp(-0.01 * t, 0.01 * t);
            if next < start as f64 || next >= end as f64 {
                break;
            }
            out.push(next);
            at = next;
        }
        out
    };
    let mut marks = walk(-1.0);
    marks.reverse();
    marks.push(anchor as f64);
    marks.extend(walk(1.0));
    marks
}

/// Distance from `at` to the next pulse in direction `dir`, near `period`, by cross-correlation.
fn best_step(audio: &[f32], at: f64, period: f64, dir: f64) -> Option<f64> {
    let half = (period / 2.0) as isize;
    let center = at.round() as isize;
    let (lo, hi) = ((period * 0.88).floor() as isize, (period * 1.12).ceil() as isize);
    let dir = dir as isize;
    let far = center + dir * (hi + 1);
    if center.min(far) - half < 0 || center.max(far) + half >= audio.len() as isize {
        return None;
    }
    let window = |c: isize| &audio[(c - half) as usize..=(c + half) as usize];
    let here = window(center);
    let score = |lag: isize| {
        let there = window(center + dir * lag);
        let (mut xy, mut yy) = (0.0f32, 1e-9f32);
        for (x, y) in here.iter().zip(there) {
            xy += x * y;
            yy += y * y;
        }
        xy / yy.sqrt()
    };
    let scores: Vec<f32> = (lo - 1..=hi + 1).map(score).collect();
    let i = (1..scores.len() - 1).max_by(|&a, &b| scores[a].total_cmp(&scores[b]))?;
    let (y0, y1, y2) = (scores[i - 1], scores[i], scores[i + 1]);
    let curve = y0 - 2.0 * y1 + y2;
    let d = if curve < 0.0 { (0.5 * (y0 - y2) / curve).clamp(-0.5, 0.5) } else { 0.0 };
    Some((lo - 1 + i as isize) as f64 + d as f64)
}

fn peak_near(audio: &[f32], x: f64, reach: f64, sign: f32) -> f64 {
    let a = (x - reach).max(0.0) as usize;
    let b = ((x + reach) as usize + 1).min(audio.len());
    (a..b).max_by(|&i, &j| (audio[i] * sign).total_cmp(&(audio[j] * sign))).map_or(x, |i| i as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::pitch;

    #[test]
    fn one_mark_per_pulse() {
        let sr = 48_000.0f32;
        let audio: Vec<f32> = (0..48_000)
            .map(|i| {
                let t = i as f32 / sr;
                if !(0.2..0.8).contains(&t) {
                    return 0.0;
                }
                (1..12).map(|k| (std::f32::consts::TAU * 200.0 * k as f32 * t).cos() / k as f32).sum::<f32>() * 0.2
            })
            .collect();
        let m = find(&audio, &pitch::track(&audio, sr), sr);
        assert_eq!((m.pos[0], *m.pos.last().unwrap()), (0.0, 48_000.0));
        assert!(m.pos.windows(2).all(|w| w[1] > w[0]));
        let steady: Vec<f64> =
            (0..m.len()).filter(|&i| m.voiced[i] && (12_000.0..36_000.0).contains(&m.pos[i])).map(|i| m.pos[i]).collect();
        assert!(steady.len() >= 99, "{}", steady.len());
        for p in steady {
            let off = p - (p / 240.0).round() * 240.0;
            assert!(off.abs() < 1.5, "mark {p} is {off} samples off its pulse");
        }
    }
}

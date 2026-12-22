//! Reading audio between samples, with a windowed sinc.

use std::sync::OnceLock;

const TAPS: usize = 16;
const PHASES: usize = 512;

/// `TAPS` coefficients for each of `PHASES + 1` fractional positions.
fn table() -> &'static [[f32; TAPS]] {
    static TABLE: OnceLock<Vec<[f32; TAPS]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        (0..=PHASES)
            .map(|p| {
                let frac = p as f64 / PHASES as f64;
                let mut c = [0.0f64; TAPS];
                for (k, c) in c.iter_mut().enumerate() {
                    let x = k as f64 - (TAPS / 2 - 1) as f64 - frac;
                    *c = sinc(x) * window(x / (TAPS / 2) as f64);
                }
                let sum: f64 = c.iter().sum();
                c.map(|c| (c / sum) as f32)
            })
            .collect()
    })
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-9 {
        1.0
    } else {
        (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x)
    }
}

/// Blackman window over -1..1.
fn window(x: f64) -> f64 {
    if x.abs() >= 1.0 {
        return 0.0;
    }
    let p = std::f64::consts::PI * x;
    0.42 + 0.5 * p.cos() + 0.08 * (2.0 * p).cos()
}

/// The audio at a fractional position; silence outside. Exact at whole positions.
pub fn read(audio: &[f32], pos: f64) -> f32 {
    let base = pos.floor();
    let x = (pos - base) as f32 * PHASES as f32;
    let i = x as usize;
    let t = x - i as f32;
    let table = table();
    let (a, b) = (&table[i.min(PHASES)], &table[(i + 1).min(PHASES)]);
    let first = base as isize - (TAPS / 2 - 1) as isize;
    let mut sum = 0.0;
    if first >= 0 && first as usize + TAPS <= audio.len() {
        let audio = &audio[first as usize..first as usize + TAPS];
        for k in 0..TAPS {
            sum += audio[k] * (a[k] + (b[k] - a[k]) * t);
        }
    } else {
        for k in 0..TAPS {
            let x = usize::try_from(first + k as isize).ok().and_then(|j| audio.get(j)).copied().unwrap_or(0.0);
            sum += x * (a[k] + (b[k] - a[k]) * t);
        }
    }
    sum
}

/// Convert a whole recording to another sample rate.
pub fn convert(audio: &[f32], from: f32, to: f32) -> Vec<f32> {
    if from == to {
        return audio.to_vec();
    }
    let step = from as f64 / to as f64;
    // Going down, the filter also has to remove what doesn't fit below the new Nyquist.
    let cutoff = (1.0 / step).min(1.0) * 0.97;
    let half = (24.0 / cutoff).ceil() as usize;
    let taps = 2 * half;
    let table: Vec<Vec<f32>> = (0..=PHASES)
        .map(|p| {
            let frac = p as f64 / PHASES as f64;
            let x = |k: usize| k as f64 - (half - 1) as f64 - frac;
            (0..taps).map(|k| (cutoff * sinc(x(k) * cutoff) * window(x(k) / half as f64)) as f32).collect()
        })
        .collect();
    (0..(audio.len() as f64 / step).round() as usize)
        .map(|i| {
            let pos = i as f64 * step;
            let phase = pos.fract() * PHASES as f64;
            let (a, b, t) = (&table[phase as usize], &table[phase as usize + 1], phase.fract() as f32);
            let first = pos as isize - (half - 1) as isize;
            let skip = (-first).max(0) as usize;
            let start = first.max(0) as usize;
            let samples = audio.get(start..).unwrap_or_default();
            let coefficients = a.iter().zip(b).skip(skip).map(|(a, b)| a + (b - a) * t);
            samples.iter().zip(coefficients).map(|(x, c)| x * c).sum()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f64, sr: f64, x: f64) -> f32 {
        (std::f64::consts::TAU * hz * x / sr).sin() as f32
    }

    #[test]
    fn reads_between_samples() {
        let audio: Vec<f32> = (0..200).map(|i| sine(5000.0, 48_000.0, i as f64)).collect();
        for x in [50.0, 60.25, 77.7] {
            assert!((read(&audio, x) - sine(5000.0, 48_000.0, x)).abs() < 2e-3);
        }
        assert_eq!(read(&audio, 50.0), audio[50]);
        assert_eq!(read(&audio, -100.0), 0.0);
    }

    #[test]
    fn converts_sample_rates() {
        let audio: Vec<f32> = (0..4410).map(|i| sine(1000.0, 44_100.0, i as f64)).collect();
        let up = convert(&audio, 44_100.0, 48_000.0);
        assert_eq!(up.len(), 4800);
        for i in 200..4600 {
            assert!((up[i] - sine(1000.0, 48_000.0, i as f64)).abs() < 2e-3);
        }
    }
}

//! Cutting the pitch curve into notes.
//!
//! A Viterbi search fits a staircase to each voiced stretch. Every step costs
//! something, so vibrato and scoops stay inside one note while a real change of note, which would
//! be off for many frames, gets its own step.

use super::pitch::PitchTrack;
use std::ops::Range;

/// Cost of changing note, in squared semitones × frames.
const STEP_COST: f32 = 8.0;
/// Steps can land on this many heights per semitone, as singers aren't tuned to A440.
const GRID: usize = 4;
/// Errors beyond this many semitones all cost the same.
const MAX_ERROR: f32 = 1.5;
/// Unvoiced gaps up to this many frames (a flap or a creak) don't end a note.
const BRIDGE: usize = 5;
const MIN_NOTE: usize = 12;
/// A voiced stretch on its own can be shorter than that.
const MIN_LONE_NOTE: usize = 8;
/// How many frames of consonant a note takes along before and after its voiced part.
const MAX_ATTACK: usize = 30;
const MAX_RELEASE: usize = 20;
/// Louder than this, relative to the loudest frame, counts as a consonant and not silence.
const CONSONANT_LEVEL: f32 = 0.02;

/// A note in the recording, in frames.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub start: usize,
    pub end: usize,
    pub center: f32,
}

pub fn segment(track: &PitchTrack) -> Vec<Segment> {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (a, b) in track.voiced_runs() {
        match runs.last_mut() {
            Some(last) if a - last.1 <= BRIDGE => last.1 = b,
            _ => runs.push((a, b)),
        }
    }
    let smooth = smooth(&track.midi, 3.0);
    let mut out = Vec::new();
    for (a, b) in runs {
        if b - a < MIN_LONE_NOTE {
            continue;
        }
        let mut cuts = staircase(&smooth[a..b]);
        cuts.iter_mut().for_each(|c| *c += a);
        merge_short(&mut cuts, track);
        let cuts = split_repeats(&cuts, track);
        out.extend(cuts.windows(2).map(|w| Segment { start: w[0], end: w[1], center: center(track, w[0]..w[1]) }));
    }
    take_consonants(&mut out, track);
    out
}

/// The pitch a stretch of audio is heard at: a loudness-weighted average that leaves out the
/// edges (slides into and out of the note) and outliers.
pub fn center(track: &PitchTrack, frames: Range<usize>) -> f32 {
    center_of(track, frames, |f| track.midi[f])
}

/// The same for a changed pitch curve: `midi` gives the pitch at a frame.
pub fn center_of(track: &PitchTrack, frames: Range<usize>, midi: impl Fn(usize) -> f32) -> f32 {
    let frames = frames.start.min(track.frames())..frames.end.min(track.frames());
    let voiced: Vec<usize> = frames.clone().filter(|&i| track.voiced[i]).collect();
    if voiced.is_empty() {
        return if frames.is_empty() { 60.0 } else { midi(frames.start) };
    }
    let trim = voiced.len() * 3 / 20;
    let core = &voiced[trim..voiced.len() - trim];
    let mut sorted: Vec<f32> = core.iter().map(|&i| midi(i)).collect();
    sorted.sort_by(f32::total_cmp);
    let median = sorted[sorted.len() / 2];
    let (mut sum, mut weight) = (0.0, 0.0);
    for &i in core {
        if (midi(i) - median).abs() < 0.8 {
            let w = track.rms[i] + 1e-6;
            sum += midi(i) * w;
            weight += w;
        }
    }
    sum / weight
}

/// Gaussian smoothing, `sigma` in frames. The ends use what's there.
fn smooth(x: &[f32], sigma: f32) -> Vec<f32> {
    let radius = (sigma * 3.0).ceil() as usize;
    let kernel: Vec<f32> = (0..=radius).map(|i| (-0.5 * (i as f32 / sigma).powi(2)).exp()).collect();
    (0..x.len())
        .map(|i| {
            let (mut sum, mut weight) = (0.0, 0.0);
            for j in i.saturating_sub(radius)..(i + radius + 1).min(x.len()) {
                let k = kernel[i.abs_diff(j)];
                sum += x[j] * k;
                weight += k;
            }
            sum / weight
        })
        .collect()
}

/// Where the best-fitting staircase steps, including both ends.
fn staircase(pitch: &[f32]) -> Vec<usize> {
    let lo = pitch.iter().copied().fold(f32::MAX, f32::min).floor() as i32 - 1;
    let hi = pitch.iter().copied().fold(f32::MIN, f32::max).ceil() as i32 + 1;
    let states = (hi - lo) as usize * GRID + 1;
    let mut score = vec![0.0f32; states];
    // `changed[i][s]`: the state to come from if frame i starts a new step, or s itself.
    let mut from = vec![vec![0u16; states]; pitch.len()];
    for (i, &p) in pitch.iter().enumerate() {
        let best = (0..states).min_by(|&a, &b| score[a].total_cmp(&score[b])).unwrap_or(0);
        let jump = score[best] + STEP_COST;
        for s in 0..states {
            let (prev, base) = if i > 0 && jump < score[s] { (best, jump) } else { (s, score[s]) };
            from[i][s] = prev as u16;
            let err = (p - lo as f32 - s as f32 / GRID as f32).abs().min(MAX_ERROR);
            score[s] = base + err * err;
        }
    }
    let mut cuts = vec![pitch.len()];
    let mut s = (0..states).min_by(|&a, &b| score[a].total_cmp(&score[b])).unwrap_or(0);
    for i in (1..pitch.len()).rev() {
        let prev = from[i][s] as usize;
        if prev != s {
            cuts.push(i);
        }
        s = prev;
    }
    cuts.push(0);
    cuts.reverse();
    cuts
}

/// Join notes that are too short, or too close in pitch to their neighbour to be a new note.
fn merge_short(cuts: &mut Vec<usize>, track: &PitchTrack) {
    while cuts.len() > 2 {
        let centers: Vec<f32> = cuts.windows(2).map(|w| center(track, w[0]..w[1])).collect();
        let shortest = (0..centers.len()).min_by_key(|&i| cuts[i + 1] - cuts[i]).unwrap_or(0);
        let step = |i: usize| (centers[i] - centers[i + 1]).abs();
        // Joining notes i and i+1 removes the cut between them, cuts[i + 1].
        if cuts[shortest + 1] - cuts[shortest] < MIN_NOTE {
            let left = shortest > 0 && (shortest + 1 == centers.len() || step(shortest - 1) < step(shortest));
            cuts.remove(if left { shortest } else { shortest + 1 });
        } else if let Some(i) = (0..centers.len() - 1).find(|&i| step(i) < 0.5) {
            cuts.remove(i + 1);
        } else {
            break;
        }
    }
}

/// The same pitch sung twice ("la la") is two notes: cut where the loudness dips.
fn split_repeats(cuts: &[usize], track: &PitchTrack) -> Vec<usize> {
    const REACH: usize = 30;
    let mut out = vec![cuts[0]];
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let mut i = a + 20;
        while i + 20 < b {
            let level = track.rms[i];
            let peak = |r: Range<usize>| track.rms[r].iter().copied().fold(0.0, f32::max);
            let lowest = track.rms[i - 10..=i + 10].iter().all(|&x| x >= level);
            let around = peak(i.saturating_sub(REACH).max(a)..i).min(peak(i..(i + REACH).min(b)));
            if lowest && level < 0.35 * around {
                out.push(i);
                i += 20;
            } else {
                i += 1;
            }
        }
        out.push(b);
    }
    out
}

/// Let notes own the unvoiced consonants around them, so "s" in "sing" moves with its vowel.
fn take_consonants(notes: &mut [Segment], track: &PitchTrack) {
    let threshold = track.peak_rms() * CONSONANT_LEVEL;
    for i in 0..notes.len() {
        let floor = if i > 0 { notes[i - 1].end } else { 0 };
        let n = &mut notes[i];
        let limit = floor.max(n.start.saturating_sub(MAX_ATTACK));
        // A long "s" comes along whole, so it can be turned down whole.
        while n.start > floor
            && (n.start > limit || track.is_sibilant(n.start - 1))
            && track.rms[n.start - 1] > threshold
        {
            n.start -= 1;
        }
    }
    for i in 0..notes.len() {
        let ceiling = notes.get(i + 1).map_or(track.frames() - 1, |n| n.start);
        let n = &mut notes[i];
        let limit = ceiling.min(n.end + MAX_RELEASE);
        while n.end < ceiling && (n.end < limit || track.is_sibilant(n.end)) && track.rms[n.end] > threshold {
            n.end += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A track from (frames, pitch) pieces; pitch 0 is silence.
    fn track(pieces: &[(usize, f32)], wobble: f32) -> PitchTrack {
        let mut t = PitchTrack { hop: 240, ..Default::default() };
        for &(len, midi) in pieces {
            for i in 0..len {
                let voiced = midi > 0.0;
                let vibrato = wobble * (std::f32::consts::TAU * 5.5 * i as f32 * 0.005).sin();
                t.midi.push(if voiced { midi + vibrato } else { 60.0 });
                t.voiced.push(voiced);
                t.rms.push(if voiced { 0.2 } else { 0.0 });
            }
        }
        t
    }

    #[test]
    fn steps_become_notes_and_vibrato_does_not() {
        let notes = segment(&track(&[(60, 60.2), (50, 62.1), (30, 0.0), (80, 57.0)], 0.6));
        let centers: Vec<f32> = notes.iter().map(|n| n.center).collect();
        assert_eq!(notes.len(), 3, "{notes:?}");
        for (got, want) in centers.iter().zip([60.2, 62.1, 57.0]) {
            assert!((got - want).abs() < 0.2, "{centers:?}");
        }
        assert!(notes[0].end.abs_diff(60) <= 4 && notes[0].end == notes[1].start);
        assert_eq!((notes[2].start, notes[2].end), (140, 220));
    }

    #[test]
    fn a_dip_in_loudness_repeats_the_note() {
        let mut t = track(&[(120, 60.0)], 0.1);
        for (i, g) in [(58, 0.5), (59, 0.2), (60, 0.1), (61, 0.2), (62, 0.5)] {
            t.rms[i] *= g;
        }
        let notes = segment(&t);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert_eq!(notes[0].end, 60);
    }

    #[test]
    fn consonants_belong_to_the_next_note() {
        let mut t = track(&[(40, 0.0), (60, 60.0), (40, 0.0)], 0.0);
        t.rms[25..40].fill(0.05);
        let notes = segment(&t);
        assert_eq!((notes[0].start, notes[0].end), (25, 100));
    }

    #[test]
    fn a_long_s_comes_along_whole() {
        let mut t = track(&[(60, 0.0), (60, 60.0), (40, 0.0)], 0.0);
        t.rms[10..60].fill(0.05);
        assert_eq!(segment(&t)[0].start, 60 - MAX_ATTACK, "other noise is only taken so far");
        t.sibilant = (0..160).map(|f| (10..60).contains(&f)).collect();
        assert_eq!(segment(&t)[0].start, 10);
    }
}

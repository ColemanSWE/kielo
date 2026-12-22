//! Turning edits into sound: offline, pitch-synchronous overlap-add (TD-PSOLA).
//!
//! The recording is cut into grains, each two vocal fold periods long and centred on a pitch mark.
//! Laying the grains closer together raises the pitch, repeating or dropping some changes the
//! timing, and reading them faster or slower moves the formants. The vowel's own resonances are
//! inside each grain, so they stay put when the pitch changes.
//!
//! Where nothing was edited the grains land exactly where they came from and add up to the
//! original recording.
//!
//! A clip is rendered in phrases, cut in the gaps between notes, so an edit only has to redo the
//! phrase it's in.

use crate::analysis::marks::Marks;
use crate::analysis::notes::center_of;
use crate::analysis::pitch::{lerp_at, PitchTrack};
use crate::model::{Clip, Note, Source};
use crate::resample;
use std::hash::{DefaultHasher, Hash, Hasher};

/// Slower pitch movement than this (Gaussian sigma) is drift, faster is vibrato.
const DRIFT_SIGMA_S: f32 = 0.09;
/// The same right at the ends of a note.
const DRIFT_EDGE_SIGMA_S: f32 = 0.01;
/// Notes with at least this much between them can be in different phrases.
const PHRASE_GAP_S: f32 = 0.08;
/// Frames over which gain and formant changes are smoothed.
const RAMP: usize = 5;
/// When the pitch goes down the grains move apart. They're widened by up to this much to fill the
/// gaps; any more and the neighbouring pulses become audible.
const MAX_WIDEN: f64 = 1.2;

/// Maps positions in the recording to positions in the edited version and back.
pub struct Warp {
    /// (recording, edited) pairs, both strictly ascending. Straight lines in between.
    anchors: Vec<(f64, f64)>,
}

impl Warp {
    pub fn new(clip: &Clip) -> Self {
        let mut anchors = vec![(0.0, 0.0)];
        let mut push = |src: f64, out: f64| {
            if anchors.last().is_some_and(|l| src > l.0 && out > l.1) {
                anchors.push((src, out));
            }
        };
        for n in &clip.notes {
            push(n.start as f64, n.out_start as f64);
            around_sibilants(clip, n, &mut push);
            push(n.end as f64, n.out_end as f64);
        }
        let end = clip.source.len() as f64;
        push(end, end);
        Self { anchors }
    }

    pub fn to_out(&self, src: f64) -> f64 {
        self.map(src, |a| a)
    }

    pub fn to_src(&self, out: f64) -> f64 {
        self.map(out, |(src, out)| (out, src))
    }

    fn map(&self, x: f64, order: impl Fn((f64, f64)) -> (f64, f64)) -> f64 {
        if self.anchors.len() < 2 {
            return x;
        }
        let i = self.anchors.partition_point(|&a| order(a).0 <= x).clamp(1, self.anchors.len() - 1);
        let ((x0, y0), (x1, y1)) = (order(self.anchors[i - 1]), order(self.anchors[i]));
        y0 + (x - x0) * ((y1 - y0) / (x1 - x0))
    }
}

/// Singers hold vowels, not consonants: when a note is stretched, its sibilants keep their length
/// and the rest makes up for it. Adds the anchors inside the note.
fn around_sibilants(clip: &Clip, n: &Note, push: &mut impl FnMut(f64, f64)) {
    let (len, out_len) = ((n.end - n.start) as f64, n.out_len() as f64);
    if len == out_len {
        return;
    }
    let hop = clip.source.analysis.track.hop;
    let sibilants: Vec<(f64, f64)> = clip
        .sibilants_of(n)
        .into_iter()
        .map(|(a, b)| ((a * hop).max(n.start) as f64, (b * hop).min(n.end) as f64))
        .collect();
    let fixed: f64 = sibilants.iter().map(|s| s.1 - s.0).sum();
    let rest = len - fixed;
    if fixed <= 0.0 || rest <= 0.0 {
        return;
    }
    // In a note that's squeezed a lot, the vowel would vanish. Then the sibilants give in too.
    let rest_speed = ((out_len - fixed) / rest).max(0.5 * out_len / len);
    let speed = (out_len - rest_speed * rest) / fixed;
    let (mut src, mut out) = (n.start as f64, n.out_start as f64);
    for (a, b) in sibilants {
        for (to, speed) in [(a, rest_speed), (b, speed)] {
            out += (to - src) * speed;
            src = to;
            if src < n.end as f64 {
                push(src, out);
            }
        }
    }
}

/// What to do to the sound, per pitch frame of the recording.
pub struct Curves {
    /// Pitch change in semitones.
    pub shift: Vec<f32>,
    /// Formant change in semitones.
    pub formant: Vec<f32>,
    /// Linear.
    pub gain: Vec<f32>,
}

impl Curves {
    pub fn new(clip: &Clip) -> Self {
        let track = &clip.source.analysis.track;
        let frames = track.frames();
        let rate = clip.sample_rate();
        let mut out = Self { shift: vec![0.0; frames], formant: vec![0.0; frames], gain: vec![1.0; frames] };
        let shapes: Vec<NoteShape> = clip.notes.iter().map(|n| NoteShape::new(n, track, rate)).collect();
        for (i, shape) in shapes.iter().enumerate() {
            let (a, b) = (shape.start, shape.end);
            for f in a..b {
                out.shift[f] = shape.shift(track, f);
            }
            // Carry on a little past the edges, where the last pulses may be.
            let before = if i > 0 { shapes[i - 1].end } else { 0 };
            let after = shapes.get(i + 1).map_or(frames, |s| s.start);
            out.shift[before.max(a.saturating_sub(4)).min(a)..a].fill(shape.shift(track, a));
            out.shift[b.min(after)..after.min(b + 4)].fill(shape.shift(track, b - 1));
            let n = shape.note;
            out.gain[a..b].fill(if n.muted { 0.0 } else { 10f32.powf(n.gain_db / 20.0) });
            out.formant[a..b].fill(n.formant);
            // Hiss comes from the teeth: the size of the voice doesn't change it.
            for (a, b) in clip.sibilants_of(n) {
                out.formant[a..b].fill(0.0);
                out.gain[a..b].iter_mut().for_each(|g| *g *= 10f32.powf(n.sibilants_db / 20.0));
            }
        }
        // Slide from note to note.
        for i in 1..shapes.len() {
            if !clip.touches_next(i - 1) {
                continue;
            }
            let (from, to) = (&shapes[i - 1], &shapes[i]);
            let half = (to.note.glide_ms / 1000.0 * rate / track.hop as f32 / 2.0)
                .min((from.end - from.start) as f32 / 2.0)
                .min((to.end - to.start) as f32 / 2.0);
            let reach = half.floor() as usize;
            for f in to.start.saturating_sub(reach)..(to.start + reach + 1).min(frames) {
                let x = ((f as f32 - to.start as f32) / (2.0 * half.max(0.5)) + 0.5).clamp(0.0, 1.0);
                let x = x * x * (3.0 - 2.0 * x);
                let (p, q) = (from.shift(track, f), to.shift(track, f));
                out.shift[f] = p + (q - p) * x;
            }
        }
        out.gain = ramp(&out.gain);
        out.formant = ramp(&out.formant);
        out
    }
}

/// Moving average that leaves constant stretches exactly as they are.
fn ramp(x: &[f32]) -> Vec<f32> {
    (0..x.len())
        .map(|i| {
            let w = &x[i.saturating_sub(RAMP / 2)..(i + RAMP / 2 + 1).min(x.len())];
            if w.iter().all(|&v| v == w[0]) {
                w[0]
            } else {
                w.iter().sum::<f32>() / w.len() as f32
            }
        })
        .collect()
}

/// A note's pitch edits, worked out per frame.
struct NoteShape<'a> {
    note: &'a Note,
    start: usize,
    end: usize,
    /// The slow part of the pitch movement around the note's centre. Empty if it isn't needed.
    drift: Vec<f32>,
}

impl<'a> NoteShape<'a> {
    fn new(note: &'a Note, track: &PitchTrack, sample_rate: f32) -> Self {
        let start = (note.start / track.hop).min(track.frames() - 1);
        let end = note.end.div_ceil(track.hop).clamp(start + 1, track.frames());
        let drift = if note.drift == 1.0 && note.vibrato == 1.0 {
            Vec::new()
        } else {
            let around: Vec<f32> = track.midi[start..end].iter().map(|m| m - note.center).collect();
            let mut drift = drift_of(&around, sample_rate / track.hop as f32);
            // What's left without the drift has to sit exactly on the note.
            let off = center_of(track, start..end, |f| around[f - start] - drift[f - start]);
            drift.iter_mut().for_each(|d| *d += off);
            drift
        };
        Self { note, start, end, drift }
    }

    /// Semitones to add at frame `f`, which can be a little outside the note.
    fn shift(&self, track: &PitchTrack, f: usize) -> f32 {
        let n = self.note;
        if let Some(Some(drawn)) = f.checked_sub(self.start).and_then(|i| n.pen.get(i)) {
            return n.pitch() + drawn - track.midi[f];
        }
        if self.drift.is_empty() {
            return n.shift;
        }
        let drift = self.drift[f.clamp(self.start, self.end - 1) - self.start];
        let vibrato = track.midi[f] - n.center - drift;
        n.shift + (n.drift - 1.0) * drift + (n.vibrato - 1.0) * vibrato
    }
}

/// The slow part of a note's pitch movement: a moving average that gets narrower towards the ends.
/// Notes often start and end with a slide, and a wide average would smear those over the middle,
/// which then ends up off pitch when the drift is taken out.
fn drift_of(pitch: &[f32], frames_per_s: f32) -> Vec<f32> {
    let n = pitch.len();
    (0..n)
        .map(|i| {
            let to_edge = i.min(n - 1 - i) as f32;
            let sigma = (DRIFT_EDGE_SIGMA_S * frames_per_s + to_edge / 2.5).min(DRIFT_SIGMA_S * frames_per_s);
            let reach = (sigma * 3.0).ceil() as usize;
            let (mut sum, mut weight) = (0.0, 0.0);
            for (j, p) in pitch.iter().enumerate().take(i + reach + 1).skip(i.saturating_sub(reach)) {
                let k = (-0.5 * (i.abs_diff(j) as f32 / sigma).powi(2)).exp();
                sum += p * k;
                weight += k;
            }
            sum / weight
        })
        .collect()
}

/// A stretch of a clip that can be rendered on its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Phrase {
    /// In the recording.
    pub start: usize,
    pub end: usize,
    /// In the edited version.
    pub out_start: i64,
    pub out_end: i64,
    /// Changes whenever the rendered sound would. Moving the whole phrase doesn't count.
    pub key: u64,
}

pub fn phrases(clip: &Clip, warp: &Warp) -> Vec<Phrase> {
    let marks = &clip.source.analysis.marks;
    let gap = (PHRASE_GAP_S * clip.sample_rate()) as usize;
    let mut cuts = vec![0];
    for w in clip.notes.windows(2) {
        if w[1].start >= w[0].end + gap {
            // A cut has to be on an unvoiced mark: those are whole samples, so nothing shifts.
            let i = marks.nearest((w[0].end + w[1].start) as f64 / 2.0);
            let at = marks.pos[i] as usize;
            if !marks.voiced[i] && at > w[0].end && at < w[1].start {
                cuts.push(at);
            }
        }
    }
    cuts.push(clip.source.len());
    cuts.windows(2)
        .map(|w| {
            let (start, end) = (w[0], w[1]);
            let out_start = warp.to_out(start as f64).round() as i64;
            let out_end = warp.to_out(end as f64).round() as i64;
            let mut h = DefaultHasher::new();
            (start, end, out_end - out_start).hash(&mut h);
            for n in clip.notes.iter().filter(|n| n.start >= start && n.end <= end) {
                (n.start, n.end, n.out_start - out_start, n.out_end - out_start, n.muted).hash(&mut h);
                for x in [n.center, n.shift, n.vibrato, n.drift, n.glide_ms, n.formant, n.gain_db, n.sibilants_db] {
                    x.to_bits().hash(&mut h);
                }
                for p in &n.pen {
                    p.map(f32::to_bits).hash(&mut h);
                }
            }
            Phrase { start, end, out_start, out_end, key: h.finish() }
        })
        .collect()
}

/// One grain: where it's read from and where it goes.
#[derive(Debug, Clone, Copy)]
struct Grain {
    /// Centre in the edited version.
    out: f64,
    /// Centre in the recording.
    src: f64,
    voiced: bool,
    /// Widths before and after the centre, in output samples.
    left: f64,
    right: f64,
    /// How fast to read it: above 1 raises the formants.
    speed: f64,
    gain: f32,
}

/// Render a phrase. Returns one buffer per channel, `out_end - out_start` long.
pub fn render(source: &Source, curves: &Curves, warp: &Warp, phrase: &Phrase) -> Vec<Vec<f32>> {
    let grains = lay_grains(&source.analysis.marks, source.analysis.track.hop, curves, warp, phrase);
    let len = (phrase.out_end - phrase.out_start).max(0) as usize;
    source
        .channels
        .iter()
        .map(|audio| {
            let mut out = vec![0.0f32; len];
            for g in &grains {
                add_grain(&mut out, phrase.out_start, audio, g);
            }
            out
        })
        .collect()
}

fn lay_grains(marks: &Marks, hop: usize, curves: &Curves, warp: &Warp, phrase: &Phrase) -> Vec<Grain> {
    let end = phrase.out_end as f64;
    let mut grains = Vec::new();
    let mut out = phrase.out_start as f64;
    let mut last: Option<usize> = None;
    loop {
        let at = if grains.is_empty() { phrase.start as f64 } else { warp.to_src(out) };
        let mut k = marks.nearest(at);
        // Halfway between two pulses, rather carry on to the next one than jump back and forth.
        if let Some(next) = last.map(|l| l + 1).filter(|&n| n < marks.len() && marks.voiced[n]) {
            if (marks.pos[next] - at).abs() < 0.7 * marks.before(next) {
                k = next;
            }
        }
        last = Some(k);

        let frame = at / hop as f64;
        let speed = 2f64.powf(lerp_at(&curves.formant, frame) as f64 / 12.0);
        let gain = lerp_at(&curves.gain, frame);
        let mut next;
        if marks.voiced[k] {
            let ratio = 2f64.powf(lerp_at(&curves.shift, frame) as f64 / 12.0);
            let widen = (1.0 / ratio).clamp(1.0, MAX_WIDEN);
            grains.push(Grain {
                out,
                src: marks.pos[k],
                voiced: true,
                left: marks.before(k) * widen / speed,
                right: marks.after(k) * widen / speed,
                speed,
                // Keep the loudness: grains closer together add up to more, wider ones too.
                gain: gain * (speed / (ratio * widen)).sqrt() as f32,
            });
            next = out + marks.after(k) / ratio;
        } else {
            // Noise has no pulses to line up, so read it from exactly the right spot. Whole-sample
            // steps mean no interpolation.
            let src = out + (at - out).round();
            grains.push(Grain { out, src, voiced: false, left: 0.0, right: 0.0, speed, gain });
            next = out + marks.after(k);
            // Start the next voiced stretch right on its first pulse.
            if let Some(v) = (k + 1..marks.len().min(k + 64)).find(|&i| marks.voiced[i]) {
                let onset = warp.to_out(marks.pos[v]);
                if onset > out + 1.0 && next >= onset - 1e-6 {
                    next = onset;
                }
            }
        }
        if next >= end - 0.25 * (next - out) {
            break;
        }
        out = next;
    }
    let src = phrase.end as f64;
    let gain = lerp_at(&curves.gain, src / hop as f64);
    grains.push(Grain { out: end, src, voiced: false, left: 0.0, right: 0.0, speed: 1.0, gain });

    // Next to unvoiced sound, neighbours cross-fade exactly into each other.
    for i in 1..grains.len() {
        if !(grains[i - 1].voiced && grains[i].voiced) {
            let gap = grains[i].out - grains[i - 1].out;
            grains[i - 1].right = gap;
            grains[i].left = gap;
        }
    }
    grains
}

fn add_grain(out: &mut [f32], out_start: i64, audio: &[f32], g: &Grain) {
    if g.gain == 0.0 {
        return;
    }
    let center = g.out - out_start as f64;
    let first = (center - g.left).ceil().max(0.0) as usize;
    let last = ((center + g.right).floor() + 1.0).clamp(0.0, out.len() as f64) as usize;
    let offset = g.src - g.out;
    let whole = g.speed == 1.0 && (offset - offset.round()).abs() < 1e-4;
    let shift = offset.round() as i64 + out_start;
    for (n, y) in out.iter_mut().enumerate().take(last).skip(first) {
        let d = n as f64 - center;
        let width = if d < 0.0 { g.left } else { g.right };
        let w = if d == 0.0 { 1.0 } else { 0.5 + 0.5 * (std::f32::consts::PI * (d / width) as f32).cos() };
        let x = if whole {
            usize::try_from(n as i64 + shift).ok().and_then(|i| audio.get(i)).copied().unwrap_or(0.0)
        } else {
            resample::read(audio, g.src + d * g.speed)
        };
        *y += x * w * g.gain;
    }
}

/// Render a whole clip in one go. Same length as the recording.
pub fn render_clip(clip: &Clip) -> Vec<Vec<f32>> {
    let (warp, curves) = (Warp::new(clip), Curves::new(clip));
    let mut out = vec![Vec::with_capacity(clip.source.len()); clip.source.channels.len()];
    for p in phrases(clip, &warp) {
        for (out, part) in out.iter_mut().zip(render(&clip.source, &curves, &warp, &p)) {
            out.extend(part);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taking_out_the_drift_leaves_the_note_on_pitch() {
        // Slides up into the note, wobbles, gets louder and falls off at the end.
        let n = 60;
        let midi: Vec<f32> = (0..n)
            .map(|i| {
                let slide = -3.0 * (1.0 - i as f32 / 12.0).max(0.0) - 2.0 * (1.0 - (n - 1 - i) as f32 / 8.0).max(0.0);
                60.0 + slide + 0.3 * (i as f32 * 0.17).sin()
            })
            .collect();
        let rms = (0..n).map(|i| 0.1 + i as f32 / n as f32).collect();
        let track = PitchTrack { hop: 240, midi, voiced: vec![true; n], rms, ..Default::default() };
        let center = center_of(&track, 0..n, |f| track.midi[f]);
        let note = Note { start: 0, end: n * 240, center, shift: 1.0, drift: 0.0, ..Default::default() };
        let shape = NoteShape::new(&note, &track, 48_000.0);
        let edited = center_of(&track, 0..n, |f| track.midi[f] + shape.shift(&track, f));
        assert!((edited - note.pitch()).abs() < 0.001, "off by {}", edited - note.pitch());
        // The slide doesn't drag down what comes right after it either.
        let after = (12..30).map(|f| track.midi[f] + shape.shift(&track, f) - note.pitch()).sum::<f32>() / 18.0;
        println!("after the slide: {after}");
        assert!(after.abs() < 0.1, "off by {after} after the slide");
    }
}

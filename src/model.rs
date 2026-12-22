//! The document: recordings on the song's timeline, the notes found in them, and what you've done
//! to those notes. Recordings never change; every edit is a number on a [`Note`].

use crate::analysis::{notes, Analysis};
use crate::codec;
use crate::theory::Tonality;
use base64::prelude::{Engine, BASE64_STANDARD};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

/// Notes can be stretched and squeezed up to this much.
const MAX_STRETCH: i64 = 4;
/// The silence between notes can be squeezed up to this much.
const MAX_GAP_SQUEEZE: i64 = 8;
pub const MIN_NOTE_S: f32 = 0.04;

pub type NoteId = u64;

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A recording and everything worked out from it.
#[derive(Debug)]
pub struct Source {
    pub sample_rate: f32,
    /// One channel, or two of the same length.
    pub channels: Vec<Vec<f32>>,
    pub analysis: Analysis,
    encoded: OnceLock<Arc<str>>,
}

impl Source {
    pub fn new(mut channels: Vec<Vec<f32>>, sample_rate: f32) -> Self {
        if channels.len() == 2 && channels[0] == channels[1] {
            channels.pop();
        }
        let len = channels.first().map_or(0, |c| c.len());
        let gain = 1.0 / channels.len().max(1) as f32;
        let mono: Vec<f32> = (0..len).map(|i| channels.iter().map(|c| c[i]).sum::<f32>() * gain).collect();
        Self { sample_rate, analysis: Analysis::new(&mono, sample_rate), channels, encoded: OnceLock::new() }
    }

    pub fn len(&self) -> usize {
        self.channels.first().map_or(0, |c| c.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The audio as text for the project file. Worked out once and kept.
    pub fn encoded(&self) -> Arc<str> {
        self.encoded.get_or_init(|| BASE64_STANDARD.encode(codec::encode(&self.channels)).into()).clone()
    }

    fn from_encoded(encoded: Arc<str>, sample_rate: f32) -> Option<Self> {
        let channels = codec::decode(&BASE64_STANDARD.decode(encoded.as_bytes()).ok()?)?;
        let valid = matches!(channels.len(), 1 | 2) && (8_000.0..=768_000.0).contains(&sample_rate);
        if !valid || channels[0].is_empty() {
            return None;
        }
        let source = Self::new(channels, sample_rate);
        let _ = source.encoded.set(encoded);
        Some(source)
    }
}

/// One sung note. Positions are in samples from the start of its recording. `start..end` is where
/// it was sung, `out_start..out_end` is where you've put it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Note {
    #[serde(skip)]
    pub id: NoteId,
    pub start: usize,
    pub end: usize,
    pub out_start: i64,
    pub out_end: i64,
    /// The pitch it was sung at (MIDI).
    pub center: f32,
    /// Semitones.
    pub shift: f32,
    /// How much of the vibrato to keep. 1 is as sung.
    pub vibrato: f32,
    /// How much of the slow wander in pitch to keep. 1 is as sung.
    pub drift: f32,
    /// Length of the slide from the note before into this one, when they touch.
    pub glide_ms: f32,
    /// Semitones.
    pub formant: f32,
    pub gain_db: f32,
    pub muted: bool,
    /// Hand-drawn pitch, in semitones from the note's own pitch. One value per pitch frame from the
    /// start of the note, or empty if nothing was drawn.
    pub pen: Vec<Option<f32>>,
}

impl Default for Note {
    fn default() -> Self {
        Self {
            id: next_id(),
            start: 0,
            end: 0,
            out_start: 0,
            out_end: 0,
            center: 60.0,
            shift: 0.0,
            vibrato: 1.0,
            drift: 1.0,
            glide_ms: 60.0,
            formant: 0.0,
            gain_db: 0.0,
            muted: false,
            pen: Vec::new(),
        }
    }
}

impl Note {
    fn new(start: usize, end: usize, center: f32) -> Self {
        Self { start, end, out_start: start as i64, out_end: end as i64, center, ..Default::default() }
    }

    /// The pitch it plays at.
    pub fn pitch(&self) -> f32 {
        self.center + self.shift
    }

    pub fn out_len(&self) -> i64 {
        self.out_end - self.out_start
    }

    /// Undo everything except the timing, which depends on the neighbours (see
    /// [`Clip::reset_timing`]).
    pub fn reset_sound(&mut self) {
        let (out_start, out_end) = (self.out_start, self.out_end);
        *self = Self { id: self.id, out_start, out_end, ..Self::new(self.start, self.end, self.center) };
    }

    pub fn is_edited(&self) -> bool {
        *self != Self { id: self.id, ..Self::new(self.start, self.end, self.center) }
    }

    fn min_len(&self, sample_rate: f32) -> i64 {
        let len = (self.end - self.start) as i64;
        (len / MAX_STRETCH).max((MIN_NOTE_S / 2.0 * sample_rate) as i64).min(len)
    }

    fn max_len(&self) -> i64 {
        (self.end - self.start) as i64 * MAX_STRETCH
    }
}

/// A recording placed in the song.
#[derive(Debug, Clone)]
pub struct Clip {
    pub id: u64,
    /// Position in the song, in samples at the recording's sample rate.
    pub start: i64,
    pub source: Arc<Source>,
    /// In order, never overlapping.
    pub notes: Vec<Note>,
}

impl Clip {
    pub fn new(source: Arc<Source>, start: i64) -> Self {
        let hop = source.analysis.track.hop;
        let end = source.len().saturating_sub(1);
        let notes = notes::segment(&source.analysis.track)
            .into_iter()
            // The very ends of the recording stay put, so notes can't start or end there.
            .map(|s| Note::new((s.start * hop).max(1), (s.end * hop).min(end), s.center))
            .filter(|n| n.end > n.start)
            .collect();
        Self { id: next_id(), start, source, notes }
    }

    pub fn sample_rate(&self) -> f32 {
        self.source.sample_rate
    }

    pub fn start_s(&self) -> f64 {
        self.start as f64 / self.sample_rate() as f64
    }

    pub fn end_s(&self) -> f64 {
        (self.start + self.source.len() as i64) as f64 / self.sample_rate() as f64
    }

    pub fn index_of(&self, id: NoteId) -> Option<usize> {
        self.notes.iter().position(|n| n.id == id)
    }

    /// Whether note `i` and the next were sung without a gap. They then share an edge, also after
    /// moving one of them.
    pub fn touches_next(&self, i: usize) -> bool {
        touches(&self.notes, i)
    }

    /// The least room there has to be between notes `i - 1` and `i`.
    fn min_gap(&self, i: usize) -> i64 {
        let from = if i > 0 { self.notes[i - 1].end } else { 0 };
        let to = self.notes.get(i).map_or(self.source.len(), |n| n.start);
        ((to - from) as i64 / MAX_GAP_SQUEEZE).max(i64::from(to > from))
    }

    /// Move notes in time by `dx` samples, or as far as their neighbours let them. A neighbour that
    /// touches a moved note is stretched to keep touching. `from` holds the notes before the drag,
    /// so a drag can go back and forth without losing anything.
    pub fn move_notes(&mut self, from: &[Note], ids: &HashSet<NoteId>, dx: i64) {
        let rate = self.sample_rate();
        self.notes = from.to_vec();
        let moving = |i: usize| ids.contains(&from[i].id);
        let (mut lo, mut hi) = (i64::MIN, i64::MAX);
        for i in (0..from.len()).filter(|&i| moving(i)) {
            let n = &from[i];
            if i == 0 {
                lo = lo.max(self.min_gap(0) - n.out_start);
            } else if !moving(i - 1) {
                let p = &from[i - 1];
                if touches(from, i - 1) {
                    lo = lo.max(p.out_start + p.min_len(rate) - n.out_start);
                    hi = hi.min(p.out_start + p.max_len() - n.out_start);
                } else {
                    lo = lo.max(p.out_end + self.min_gap(i) - n.out_start);
                }
            }
            if i + 1 == from.len() {
                hi = hi.min(self.source.len() as i64 - self.min_gap(i + 1) - n.out_end);
            } else if !moving(i + 1) {
                let next = &from[i + 1];
                if touches(from, i) {
                    hi = hi.min(next.out_end - next.min_len(rate) - n.out_end);
                    lo = lo.max(next.out_end - next.max_len() - n.out_end);
                } else {
                    hi = hi.min(next.out_start - self.min_gap(i + 1) - n.out_end);
                }
            }
        }
        // Staying put is always allowed.
        let dx = dx.clamp(lo.min(0), hi.max(0));
        for i in (0..from.len()).filter(|&i| moving(i)) {
            self.notes[i].out_start += dx;
            self.notes[i].out_end += dx;
            if i > 0 && !moving(i - 1) && touches(from, i - 1) {
                self.notes[i - 1].out_end += dx;
            }
            if i + 1 < from.len() && !moving(i + 1) && touches(from, i) {
                self.notes[i + 1].out_start += dx;
            }
        }
    }

    /// Stretch a note by moving its start or end to `to`, or as near as it can go.
    pub fn move_edge(&mut self, from: &[Note], id: NoteId, end: bool, to: i64) {
        let rate = self.sample_rate();
        self.notes = from.to_vec();
        let Some(i) = self.index_of(id) else { return };
        let n = &from[i];
        let (mut lo, mut hi);
        if end {
            (lo, hi) = (n.out_start + n.min_len(rate), n.out_start + n.max_len());
            match from.get(i + 1) {
                Some(next) if touches(from, i) => {
                    lo = lo.max(next.out_end - next.max_len());
                    hi = hi.min(next.out_end - next.min_len(rate));
                }
                Some(next) => hi = hi.min(next.out_start - self.min_gap(i + 1)),
                None => hi = hi.min(self.source.len() as i64 - self.min_gap(i + 1)),
            }
        } else {
            (lo, hi) = (n.out_end - n.max_len(), n.out_end - n.min_len(rate));
            match i.checked_sub(1).map(|p| &from[p]) {
                Some(prev) if touches(from, i - 1) => {
                    lo = lo.max(prev.out_start + prev.min_len(rate));
                    hi = hi.min(prev.out_start + prev.max_len());
                }
                Some(prev) => lo = lo.max(prev.out_end + self.min_gap(i)),
                None => lo = lo.max(self.min_gap(0)),
            }
        }
        if lo > hi {
            return;
        }
        let to = to.clamp(lo, hi);
        if end {
            self.notes[i].out_end = to;
            if touches(from, i) {
                self.notes[i + 1].out_start = to;
            }
        } else {
            self.notes[i].out_start = to;
            if i > 0 && touches(from, i - 1) {
                self.notes[i - 1].out_end = to;
            }
        }
    }

    /// Put notes back where they were sung, as far as the others leave room.
    pub fn reset_timing(&mut self, ids: &HashSet<NoteId>) {
        // One edge can be in the way of another, so go over them again until nothing moves.
        for _ in 0..8 {
            let before = self.notes.clone();
            for n in before.iter().filter(|n| ids.contains(&n.id)) {
                for (end, to) in [(false, n.start as i64), (true, n.end as i64)] {
                    let from = self.notes.clone();
                    self.move_edge(&from, n.id, end, to);
                }
            }
            if self.notes == before {
                break;
            }
        }
    }

    /// Cut a note in two at a sample of the recording. The first half keeps its id. Returns the
    /// second half's.
    pub fn split(&mut self, id: NoteId, at: usize) -> Option<NoteId> {
        let i = self.index_of(id)?;
        let track = &self.source.analysis.track;
        let hop = track.hop;
        // Whole frames keep hand-drawn pitch lined up.
        let at = (at + hop / 2) / hop * hop;
        let n = self.notes[i].clone();
        let shortest = (MIN_NOTE_S * self.sample_rate()) as usize;
        if at < n.start + shortest || at + shortest > n.end {
            return None;
        }
        let stretch = n.out_len() as f64 / (n.end - n.start) as f64;
        let out_at = n.out_start + ((at - n.start) as f64 * stretch).round() as i64;
        let part = |start: usize, end: usize, pen: &[Option<f32>]| {
            let center = notes::center(track, start / hop..end.div_ceil(hop));
            // Drawn pitches stay where they are even though the centre moved.
            let pen = if pen.iter().any(|p| p.is_some()) {
                pen.iter().map(|p| p.map(|p| p + n.center - center)).collect()
            } else {
                Vec::new()
            };
            Note { id: next_id(), start, end, center, pen, ..n.clone() }
        };
        let (pen_a, pen_b) = n.pen.split_at((at / hop - n.start / hop).min(n.pen.len()));
        let a = Note { id: n.id, out_end: out_at, ..part(n.start, at, pen_a) };
        let b = Note { out_start: out_at, glide_ms: Note::default().glide_ms, ..part(at, n.end, pen_b) };
        let new = b.id;
        self.notes.splice(i..=i, [a, b]);
        Some(new)
    }

    /// Join notes in `ids` that touch. Each joined note keeps the id of its first part.
    pub fn merge(&mut self, ids: &HashSet<NoteId>) {
        let hop = self.source.analysis.track.hop;
        let mut i = 0;
        while i + 1 < self.notes.len() {
            let (a, b) = (&self.notes[i], &self.notes[i + 1]);
            if !(self.touches_next(i) && ids.contains(&a.id) && ids.contains(&b.id)) {
                i += 1;
                continue;
            }
            let center = notes::center(&self.source.analysis.track, a.start / hop..b.end.div_ceil(hop));
            let (la, lb) = ((a.end - a.start) as f32, (b.end - b.start) as f32);
            let longest = if la >= lb { a } else { b };
            let merged = Note {
                id: a.id,
                start: a.start,
                end: b.end,
                out_start: a.out_start,
                out_end: b.out_end,
                center,
                shift: (a.shift * la + b.shift * lb) / (la + lb),
                glide_ms: a.glide_ms,
                pen: Vec::new(),
                ..longest.clone()
            };
            self.notes.splice(i..=i + 1, [merged]);
        }
    }

    /// The part of the recording in `a..b` as a clip of its own, with the edits that fit in it.
    fn slice(&self, a: usize, b: usize) -> Option<Self> {
        // Whole pitch frames, so hand-drawn pitch stays lined up.
        let hop = self.source.analysis.track.hop;
        let a = a.div_ceil(hop) * hop;
        let b = b.min(self.source.len());
        if b < a + (0.05 * self.sample_rate()) as usize {
            return None;
        }
        let channels = self.source.channels.iter().map(|c| c[a..b].to_vec()).collect();
        let source = Arc::new(Source::new(channels, self.sample_rate()));
        let inside = |n: &&Note| {
            n.start > a && n.end < b - 1 && n.out_start > a as i64 && n.out_end < b as i64 - 1
        };
        let notes = self.notes.iter().filter(inside).map(|n| Note {
            start: n.start - a,
            end: n.end - a,
            out_start: n.out_start - a as i64,
            out_end: n.out_end - a as i64,
            ..n.clone()
        });
        Some(Self { id: next_id(), start: self.start + a as i64, notes: notes.collect(), source })
    }

    /// Whether the notes make sense: for data from a project file.
    fn is_valid(&self) -> bool {
        let finite = |n: &Note| {
            [n.center, n.shift, n.vibrato, n.drift, n.glide_ms, n.formant, n.gain_db].iter().all(|x| x.is_finite())
                && n.pen.iter().flatten().all(|x| x.is_finite())
        };
        let (mut end, mut out_end) = (0, 0);
        for n in &self.notes {
            let touching = n.start == end;
            let ordered = n.start > 0 && n.start >= end && n.end > n.start && n.out_end > n.out_start;
            let placed = if touching { n.out_start == out_end } else { n.out_start > out_end };
            if !(finite(n) && ordered && placed) {
                return false;
            }
            (end, out_end) = (n.end, n.out_end);
        }
        end < self.source.len() && out_end < self.source.len() as i64
    }
}

fn touches(notes: &[Note], i: usize) -> bool {
    notes.get(i + 1).is_some_and(|n| n.start == notes[i].end)
}

#[derive(Debug, Clone, Default)]
pub struct Document {
    /// In song order, never overlapping.
    pub clips: Vec<Clip>,
    pub tonality: Tonality,
}

impl Document {
    /// Add a recording. It replaces whatever was there before.
    pub fn insert(&mut self, clip: Clip) {
        let (start, end) = (clip.start_s(), clip.end_s());
        let mut kept = Vec::new();
        for old in self.clips.drain(..) {
            if old.end_s() <= start || old.start_s() >= end {
                kept.push(old);
                continue;
            }
            let sample = |s: f64| ((s - old.start_s()) * old.sample_rate() as f64).max(0.0);
            kept.extend(old.slice(0, sample(start).floor() as usize));
            kept.extend(old.slice(sample(end).ceil() as usize, old.source.len()));
        }
        kept.push(clip);
        kept.sort_by(|a, b| a.start_s().total_cmp(&b.start_s()));
        self.clips = kept;
    }

    pub fn notes(&self) -> impl Iterator<Item = &Note> {
        self.clips.iter().flat_map(|c| &c.notes)
    }

    pub fn note(&self, id: NoteId) -> Option<&Note> {
        self.notes().find(|n| n.id == id)
    }

    /// Change every note in `ids`.
    pub fn edit(&mut self, ids: &HashSet<NoteId>, f: impl FnMut(&mut Note)) {
        self.clips.iter_mut().flat_map(|c| &mut c.notes).filter(|n| ids.contains(&n.id)).for_each(f);
    }

    /// Pull notes towards the nearest scale note by `strength`, and flatten `steady` of their drift.
    pub fn correct(&mut self, ids: &HashSet<NoteId>, strength: f32, steady: f32) {
        let tonality = self.tonality;
        self.edit(ids, |n| {
            n.shift += (tonality.nearest(n.pitch()) - n.pitch()) * strength;
            n.drift = n.drift.min(1.0 - steady);
        });
    }

    /// Where the recordings start and end, in seconds.
    pub fn span(&self) -> Option<(f64, f64)> {
        Some((self.clips.first()?.start_s(), self.clips.last()?.end_s()))
    }
}

/// The document as written to the host's project file.
#[derive(Debug, Serialize, Deserialize)]
pub struct SavedProject {
    version: u32,
    tonality: Tonality,
    clips: Vec<SavedClip>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SavedClip {
    start: i64,
    sample_rate: f32,
    audio: Arc<str>,
    notes: Vec<Note>,
}

impl SavedProject {
    const VERSION: u32 = 1;

    pub fn new(doc: &Document) -> Self {
        let clips = doc.clips.iter().map(|c| SavedClip {
            start: c.start,
            sample_rate: c.sample_rate(),
            audio: c.source.encoded(),
            notes: c.notes.clone(),
        });
        Self { version: Self::VERSION, tonality: doc.tonality, clips: clips.collect() }
    }

    /// Rebuild the document. Recordings that can't be read are left out, and edits that don't make
    /// sense are dropped.
    pub fn open(self) -> Document {
        let mut clips = Vec::new();
        for saved in self.clips {
            let Some(source) = Source::from_encoded(saved.audio, saved.sample_rate) else { continue };
            let mut clip = Clip { id: next_id(), start: saved.start, source: Arc::new(source), notes: saved.notes };
            clip.notes.iter_mut().for_each(|n| n.id = next_id());
            if !clip.is_valid() {
                clip = Clip::new(clip.source, clip.start);
            }
            clips.push(clip);
        }
        clips.sort_by(|a, b| a.start_s().total_cmp(&b.start_s()));
        Document { clips, tonality: self.tonality }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theory::Scale;

    const RATE: f32 = 48_000.0;

    /// Three notes: the first two touch, then a gap.
    fn clip() -> Clip {
        let source = Arc::new(Source::new(vec![vec![0.0; 96_000]], RATE));
        let notes = vec![Note::new(9_600, 24_000, 60.0), Note::new(24_000, 48_000, 62.0), Note::new(57_600, 72_000, 64.0)];
        Clip { id: 1, start: 0, source, notes }
    }

    fn ids(c: &Clip, which: &[usize]) -> HashSet<NoteId> {
        which.iter().map(|&i| c.notes[i].id).collect()
    }

    fn out(c: &Clip) -> Vec<(i64, i64)> {
        c.notes.iter().map(|n| (n.out_start, n.out_end)).collect()
    }

    #[test]
    fn moving_a_note_stretches_the_one_it_touches() {
        let mut c = clip();
        let from = c.notes.clone();
        let sel = ids(&c, &[1]);
        c.move_notes(&from, &sel, 2_400);
        assert_eq!(out(&c), [(9_600, 26_400), (26_400, 50_400), (57_600, 72_000)]);
        // Never into the next note, however far you drag; and always valid.
        c.move_notes(&from, &sel, 1_000_000);
        assert!(c.notes[1].out_end < c.notes[2].out_start && c.is_valid());
        c.move_notes(&from, &sel, -1_000_000);
        assert!(c.notes[0].out_len() >= 14_400 / 4 && c.is_valid());
        c.reset_timing(&sel);
        assert_eq!(out(&c), out(&clip()));
    }

    #[test]
    fn edges_stay_in_order() {
        let from = clip().notes;
        for to in [-1_000_000, 0, 30_000, 1_000_000] {
            for i in 0..3 {
                for end in [false, true] {
                    let mut c = clip();
                    c.move_edge(&from, from[i].id, end, to);
                    assert!(c.is_valid(), "note {i} end {end} to {to}: {:?}", out(&c));
                }
            }
        }
    }

    #[test]
    fn split_then_merge() {
        let mut c = clip();
        c.notes[2].pen = vec![Some(0.5); 60];
        let id = c.notes[2].id;
        let second = c.split(id, 64_800).unwrap();
        assert_eq!(c.notes.len(), 4);
        assert!(c.touches_next(2) && c.is_valid());
        assert_eq!(c.notes[2].pen.len() + c.notes[3].pen.len(), 60);
        assert!(c.split(second, 64_900).is_none(), "too short to split there");
        c.merge(&HashSet::from([id, second]));
        assert_eq!((c.notes.len(), c.notes[2].start, c.notes[2].end), (3, 57_600, 72_000));
    }

    #[test]
    fn a_new_recording_replaces_what_it_covers() {
        let mut doc = Document::default();
        doc.insert(clip());
        let source = Arc::new(Source::new(vec![vec![0.0; 14_400]], RATE));
        doc.insert(Clip { id: 2, start: 43_200, source, notes: vec![] });
        let spans: Vec<(i64, i64)> = doc.clips.iter().map(|c| (c.start, c.start + c.source.len() as i64)).collect();
        assert_eq!(spans, [(0, 43_200), (43_200, 57_600), (57_600, 96_000)]);
        assert_eq!(doc.clips[0].notes.len(), 1, "the second note was cut through");
        assert!(doc.clips.iter().all(|c| c.is_valid()));
    }

    #[test]
    fn correcting_to_the_scale() {
        let mut c = clip();
        c.notes[0].center = 61.3;
        let mut doc = Document { clips: vec![c], tonality: Tonality { key: 0, scale: Scale::Major } };
        let all: HashSet<_> = doc.notes().map(|n| n.id).collect();
        doc.correct(&all, 1.0, 0.5);
        let n = doc.notes().next().unwrap();
        assert!((n.pitch() - 62.0).abs() < 1e-4);
        assert_eq!(n.drift, 0.5);
    }

    #[test]
    fn saving_and_loading() {
        let mut doc = Document { clips: vec![clip()], tonality: Tonality { key: 9, scale: Scale::Dorian } };
        let all: HashSet<_> = doc.notes().map(|n| n.id).collect();
        doc.edit(&all, |n| {
            n.shift = 1.5;
            n.pen = vec![None, Some(0.25)];
        });
        let text = serde_json::to_string(&SavedProject::new(&doc)).unwrap();
        let back = serde_json::from_str::<SavedProject>(&text).unwrap().open();
        assert_eq!(back.tonality, doc.tonality);
        let plain = |d: &Document| d.notes().map(|n| Note { id: 0, ..n.clone() }).collect::<Vec<_>>();
        assert_eq!(plain(&back), plain(&doc));
        assert_eq!(back.clips[0].source.channels, doc.clips[0].source.channels);

        // Nonsense notes are replaced by fresh ones instead of reaching the renderer.
        let broken = text.replace("\"out_start\":57600", "\"out_start\":1");
        assert_ne!(broken, text);
        let back = serde_json::from_str::<SavedProject>(&broken).unwrap().open();
        assert!(back.clips[0].notes.is_empty());
    }
}

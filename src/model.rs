//! The document: recordings on the song's timeline, the notes found in them, and what you've done
//! to those notes. Recordings never change; every edit is a number on a [`Note`].

use crate::analysis::{notes, pitch::runs, Analysis};
use crate::codec;
use crate::render::Warp;
use crate::theory::Tonality;
use base64::prelude::{Engine, BASE64_STANDARD};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

/// Notes can be stretched and squeezed up to this much.
const MAX_STRETCH: i64 = 4;
/// The silence between notes can be squeezed up to this much.
const MAX_GAP_SQUEEZE: i64 = 8;
pub const MIN_NOTE_S: f32 = 0.04;
/// Silence around copied notes, in pitch frames.
const COPY_MARGIN: usize = 2;
/// Fade at the ends of copied audio.
const COPY_FADE_S: f32 = 0.003;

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

    /// A part of the recording with silence around it. `part.start - before` has to be a whole
    /// number of pitch frames.
    fn cut(&self, part: Range<usize>, before: usize, after: usize) -> Self {
        let fade = (COPY_FADE_S * self.sample_rate) as usize;
        let cut = |c: &Vec<f32>| {
            let mut out = vec![0.0; before];
            out.extend_from_slice(&c[part.clone()]);
            for i in 0..fade.min(part.len() / 2) {
                let g = (i as f32 + 0.5) / fade as f32;
                if before > 0 {
                    out[before + i] *= g;
                }
                if after > 0 {
                    out[before + part.len() - 1 - i] *= g;
                }
            }
            out.resize(before + part.len() + after, 0.0);
            out
        };
        Self {
            sample_rate: self.sample_rate,
            channels: self.channels.iter().map(cut).collect(),
            analysis: self.analysis.cut(part.clone(), before, after, self.sample_rate),
            encoded: OnceLock::new(),
        }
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
    /// Extra gain for the hissing consonants.
    pub sibilants_db: f32,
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
            sibilants_db: 0.0,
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

    /// The pitch frames a note covers.
    pub fn frames_of(&self, n: &Note) -> Range<usize> {
        let track = &self.source.analysis.track;
        let end = n.end.div_ceil(track.hop).min(track.frames());
        (n.start / track.hop).min(end)..end
    }

    /// Ranges of frames where a note hisses.
    pub fn sibilants_of(&self, n: &Note) -> Vec<(usize, usize)> {
        let track = &self.source.analysis.track;
        let frames = self.frames_of(n);
        let from = frames.start;
        let flags: Vec<bool> = frames.map(|f| track.is_sibilant(f)).collect();
        runs(&flags).into_iter().map(|(a, b)| (a + from, b + from)).collect()
    }

    /// When a note is heard to start, in song time. That's where its vowel starts: singers put
    /// the consonant before the beat.
    pub fn onset_s(&self, n: &Note, warp: &Warp) -> f64 {
        let track = &self.source.analysis.track;
        let voiced = self.frames_of(n).find(|&f| track.voiced[f]).map_or(n.start, |f| f * track.hop);
        self.start_s() + warp.to_out(voiced.clamp(n.start, n.end) as f64) / self.sample_rate() as f64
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
        self.notes = from.to_vec();
        if let Some(i) = self.index_of(id) {
            self.put_edge(i, end, to);
        }
    }

    fn put_edge(&mut self, i: usize, end: bool, to: i64) {
        let rate = self.sample_rate();
        let from = &self.notes;
        let touches_before = i > 0 && touches(from, i - 1);
        let touches_after = touches(from, i);
        let n = &from[i];
        let (mut lo, mut hi);
        if end {
            (lo, hi) = (n.out_start + n.min_len(rate), n.out_start + n.max_len());
            match from.get(i + 1) {
                Some(next) if touches_after => {
                    lo = lo.max(next.out_end - next.max_len());
                    hi = hi.min(next.out_end - next.min_len(rate));
                }
                Some(next) => hi = hi.min(next.out_start - self.min_gap(i + 1)),
                None => hi = hi.min(self.source.len() as i64 - self.min_gap(i + 1)),
            }
        } else {
            (lo, hi) = (n.out_end - n.max_len(), n.out_end - n.min_len(rate));
            match i.checked_sub(1).map(|p| &from[p]) {
                Some(prev) if touches_before => {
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
            if touches_after {
                self.notes[i + 1].out_start = to;
            }
        } else {
            self.notes[i].out_start = to;
            if touches_before {
                self.notes[i - 1].out_end = to;
            }
        }
    }

    /// Put notes back where they were sung, as far as the others leave room.
    pub fn reset_timing(&mut self, ids: &HashSet<NoteId>) {
        let selected = self.notes.iter().enumerate().filter(|(_, n)| ids.contains(&n.id));
        let targets = selected.map(|(i, n)| (i, n.start as i64, n.end as i64)).collect();
        self.settle(targets);
    }

    /// Move notes to where they should start and end (index, start, end), or as near as they can go.
    fn settle(&mut self, targets: Vec<(usize, i64, i64)>) {
        // Notes can be in each other's way. Those going left have to go first to last, those going
        // right last to first, so go back and forth until nothing moves.
        let mut still = 0;
        for pass in 0..16 {
            let mut moved = false;
            for k in 0..targets.len() {
                let backwards = pass % 2 == 1;
                let (i, start, end) = targets[if backwards { targets.len() - 1 - k } else { k }];
                for is_end in [backwards, !backwards] {
                    let before = (self.notes[i].out_start, self.notes[i].out_end);
                    self.put_edge(i, is_end, if is_end { end } else { start });
                    moved |= before != (self.notes[i].out_start, self.notes[i].out_end);
                }
            }
            still = if moved { 0 } else { still + 1 };
            if still == 2 {
                break;
            }
        }
    }

    /// Move notes towards the grid by `strength`, as far as their neighbours let them.
    fn quantize(&mut self, ids: &HashSet<NoteId>, grid: Grid, strength: f32) {
        struct Move {
            note: usize,
            line: i64,
            /// Seconds to the line.
            by: f64,
        }
        let warp = Warp::new(self);
        let mut moves: Vec<Move> = Vec::new();
        for (note, n) in self.notes.iter().enumerate().filter(|(_, n)| ids.contains(&n.id)) {
            let onset = self.onset_s(n, &warp);
            let line = ((onset - grid.origin) / grid.step).round();
            moves.push(Move { note, line: line as i64, by: grid.origin + line * grid.step - onset });
        }
        // Quick notes can have the same nearest line. The closest one gets it, and the others keep
        // their distance to it instead of piling up there.
        for group in moves.chunk_by_mut(|a, b| a.line == b.line) {
            let by = group.iter().map(|m| m.by).min_by(|a, b| a.abs().total_cmp(&b.abs())).unwrap_or(0.0);
            group.iter_mut().for_each(|m| m.by = by);
        }
        let start_of = |m: &Move| {
            self.notes[m.note].out_start + (m.by * strength as f64 * self.sample_rate() as f64).round() as i64
        };
        let targets = moves.iter().enumerate().map(|(k, m)| {
            let (n, start) = (&self.notes[m.note], start_of(m));
            let end = match moves.get(k + 1).filter(|next| next.note == m.note + 1) {
                _ if !self.touches_next(m.note) => n.out_end + start - n.out_start,
                Some(next) => start_of(next),
                None => n.out_end,
            };
            (m.note, start, end)
        });
        let targets = targets.collect();
        self.settle(targets);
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
        let out_at = (Warp::new(self).to_out(at as f64).round() as i64).clamp(n.out_start + 1, n.out_end - 1);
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
        let source = Arc::new(self.source.cut(a..b, 0, 0));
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

    /// Neighbouring notes as a clip of their own, at the same place in the song.
    fn excerpt(&self, notes: Range<usize>) -> Option<Self> {
        let hop = self.source.analysis.track.hop;
        let notes = self.notes.get(notes)?;
        let (first, last) = (notes.first()?, notes.last()?);
        let margin = COPY_MARGIN * hop;
        // Whole pitch frames, so hand-drawn pitch stays lined up.
        let before = margin + first.start % hop;
        // Stretched notes need room.
        let grown = (last.out_end - first.out_start) - (last.end - first.start) as i64;
        let source = self.source.cut(first.start..last.end, before, margin + grown.max(0) as usize);
        let out_from = first.out_start - before as i64;
        let moved = notes.iter().map(|n| Note {
            id: next_id(),
            start: n.start - first.start + before,
            end: n.end - first.start + before,
            out_start: n.out_start - out_from,
            out_end: n.out_end - out_from,
            ..n.clone()
        });
        Some(Self { id: next_id(), start: self.start + out_from, notes: moved.collect(), source: Arc::new(source) })
    }

    /// Whether the notes make sense: for data from a project file.
    fn is_valid(&self) -> bool {
        let finite = |n: &Note| {
            [n.center, n.shift, n.vibrato, n.drift, n.glide_ms, n.formant, n.gain_db, n.sibilants_db].iter().all(|x| x.is_finite())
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

/// Evenly spaced lines in the song, in seconds.
#[derive(Debug, Clone, Copy)]
pub struct Grid {
    pub origin: f64,
    pub step: f64,
}

/// Notes on the clipboard, with their sound and edits.
#[derive(Debug, Clone)]
pub struct Copied {
    /// When the first note was heard to start.
    onset_s: f64,
    /// One for each run of neighbouring notes.
    clips: Vec<Clip>,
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

    pub fn notes_with_clips(&self) -> impl Iterator<Item = (&Clip, &Note)> {
        self.clips.iter().flat_map(|c| c.notes.iter().map(move |n| (c, n)))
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

    /// Move notes towards the nearest line of the grid by `strength`.
    pub fn quantize(&mut self, ids: &HashSet<NoteId>, grid: Grid, strength: f32) {
        self.clips.iter_mut().for_each(|c| c.quantize(ids, grid, strength));
    }

    /// Copy the notes in `ids`. Nothing if there are none.
    pub fn copy(&self, ids: &HashSet<NoteId>) -> Option<Copied> {
        let mut clips = Vec::new();
        for clip in &self.clips {
            let chosen: Vec<bool> = clip.notes.iter().map(|n| ids.contains(&n.id)).collect();
            clips.extend(runs(&chosen).into_iter().filter_map(|(a, b)| clip.excerpt(a..b)));
        }
        let first = clips.first()?;
        Some(Copied { onset_s: first.onset_s(first.notes.first()?, &Warp::new(first)), clips })
    }

    /// Put copied notes into the song so that the first one is heard to start at `at_s`. They
    /// replace what was there. Returns the new notes.
    pub fn paste(&mut self, copied: &Copied, at_s: f64) -> HashSet<NoteId> {
        // Nothing can start before the song does.
        let earliest = copied.clips.first().map_or(0.0, |c| -c.start_s());
        let by = (at_s - copied.onset_s).max(earliest);
        let mut ids = HashSet::new();
        for clip in &copied.clips {
            let mut clip = Clip { id: next_id(), ..clip.clone() };
            clip.start += (by * clip.sample_rate() as f64).round() as i64;
            for n in &mut clip.notes {
                n.id = next_id();
                ids.insert(n.id);
            }
            self.insert(clip);
        }
        ids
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

    fn quantized(c: &Clip, which: &[usize], step: f64, strength: f32) -> Vec<(i64, i64)> {
        let mut c = c.clone();
        c.quantize(&ids(&c, which), Grid { origin: 0.0, step }, strength);
        assert!(c.is_valid(), "{:?}", out(&c));
        out(&c)
    }

    #[test]
    fn quantizing_keeps_notes_joined_and_lengths_free() {
        // Notes start at 0.2, 0.5 and 1.2 s. Quarter-second lines.
        let c = clip();
        assert_eq!(quantized(&c, &[0, 1, 2], 0.25, 1.0), [(12_000, 24_000), (24_000, 48_000), (60_000, 74_400)]);
        assert_eq!(quantized(&c, &[2], 0.25, 0.5), [(9_600, 24_000), (24_000, 48_000), (58_800, 73_200)]);
        // On the grid already.
        assert_eq!(quantized(&c, &[1], 0.25, 1.0), out(&c));
        // Only the second note was selected; the first one gets shorter to stay joined.
        assert_eq!(quantized(&c, &[1], 0.4, 1.0), [(9_600, 19_200), (19_200, 43_200), (57_600, 72_000)]);
    }

    #[test]
    fn quick_notes_keep_their_spacing() {
        // Notes at 0.2 and 0.5 s are both closest to the line at 0.36 s, the second one more so.
        let got = quantized(&clip(), &[0, 1], 0.36, 1.0);
        assert_eq!(got[1].0 - got[0].0, 14_400, "{got:?}");
        assert!((got[1].0 - 17_280).abs() <= 1, "{got:?}");
    }

    #[test]
    fn a_whole_run_of_notes_can_move_past_where_the_others_were() {
        let source = Arc::new(Source::new(vec![vec![0.0; 192_000]], RATE));
        let notes = (0..12).map(|i| Note::new(24_000 + i * 6_000, 24_000 + i * 6_000 + 5_000, 60.0)).collect();
        let c = Clip { id: 1, start: 0, source, notes };
        for by in [-9_000, 9_000] {
            let mut moved = c.clone();
            let targets = c.notes.iter().enumerate().map(|(i, n)| (i, n.out_start + by, n.out_end + by)).collect();
            moved.settle(targets);
            assert!(moved.is_valid());
            for (a, b) in moved.notes.iter().zip(&c.notes) {
                assert_eq!((a.out_start, a.out_end), (b.out_start + by, b.out_end + by));
            }
        }
    }

    #[test]
    fn copies_leave_out_the_notes_in_between() {
        let mut doc = Document { clips: vec![clip()], ..Default::default() };
        doc.clips[0].notes[2].shift = 2.0;
        let copied = doc.copy(&ids(&doc.clips[0], &[0, 2])).unwrap();
        let new = doc.paste(&copied, 5.0);
        assert_eq!((doc.clips.len(), new.len()), (3, 2));
        assert!(doc.clips.iter().all(|c| c.is_valid()));
        let start = |c: &Clip| c.start + c.notes[0].out_start;
        assert_eq!(start(&doc.clips[1]), 240_000);
        assert_eq!(start(&doc.clips[2]) - start(&doc.clips[1]), 48_000, "as far apart as before");
        assert_eq!(doc.clips[2].notes[0].shift, 2.0);
        // Pasted before the start of the song, it goes to the start.
        doc.paste(&copied, -3.0);
        assert_eq!(doc.clips[0].start, 0);
        assert!(doc.copy(&HashSet::new()).is_none());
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

        // Projects from before a setting existed get its default.
        let old = text.replace(",\"sibilants_db\":0.0", "");
        assert_ne!(old, text);
        let back = serde_json::from_str::<SavedProject>(&old).unwrap().open();
        assert_eq!(plain(&back), plain(&doc));

        // Nonsense notes are replaced by fresh ones instead of reaching the renderer.
        let broken = text.replace("\"out_start\":57600", "\"out_start\":1");
        assert_ne!(broken, text);
        let back = serde_json::from_str::<SavedProject>(&broken).unwrap().open();
        assert!(back.clips[0].notes.is_empty());
    }
}

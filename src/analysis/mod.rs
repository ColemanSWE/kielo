//! What we work out about a recording before it can be edited: its pitch over time
//! ([`pitch`]), the notes in it ([`notes`]) and where each vocal fold pulse is ([`marks`]).

pub mod marks;
pub mod notes;
pub mod pitch;

use marks::Marks;
use pitch::PitchTrack;
use std::ops::Range;

#[derive(Debug, Clone)]
pub struct Analysis {
    pub track: PitchTrack,
    pub marks: Marks,
}

impl Analysis {
    pub fn new(mono: &[f32], sample_rate: f32) -> Self {
        let mut track = pitch::track(mono, sample_rate);
        let marks = marks::find(mono, &track, sample_rate);
        marks.refine(&mut track, sample_rate);
        Self { track, marks }
    }

    /// The analysis of a part of the recording with silence around it, without listening again.
    /// `part.start - before` has to be a whole number of frames.
    pub fn cut(&self, part: Range<usize>, before: usize, after: usize, sample_rate: f32) -> Self {
        let marks = self.marks.cut(part.clone(), before, after, sample_rate);
        Self { track: self.track.cut(part, before, after), marks }
    }
}

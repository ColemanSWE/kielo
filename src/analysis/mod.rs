//! What we work out about a recording before it can be edited: its pitch over time
//! ([`pitch`]), the notes in it ([`notes`]) and where each vocal fold pulse is ([`marks`]).

pub mod marks;
pub mod notes;
pub mod pitch;

use marks::Marks;
use pitch::PitchTrack;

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
}

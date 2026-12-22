//! Notes, keys and scales. Pitches are MIDI note numbers, fractional where it matters.

use serde::{Deserialize, Serialize};

pub const KEY_NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

pub fn hz_to_midi(hz: f32) -> f32 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

pub fn midi_to_hz(midi: f32) -> f32 {
    440.0 * 2f32.powf((midi - 69.0) / 12.0)
}

/// "C4" for 60.
pub fn note_name(midi: i32) -> String {
    format!("{}{}", KEY_NAMES[midi.rem_euclid(12) as usize], midi.div_euclid(12) - 1)
}

pub fn is_black_key(midi: i32) -> bool {
    matches!(midi.rem_euclid(12), 1 | 3 | 6 | 8 | 10)
}

/// Saved by name in projects, so variants can be reordered but not renamed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Scale {
    Major,
    NaturalMinor,
    HarmonicMinor,
    MelodicMinor,
    Dorian,
    Phrygian,
    Lydian,
    Mixolydian,
    Locrian,
    MajorPentatonic,
    MinorPentatonic,
    Blues,
    #[default]
    Chromatic,
}

impl Scale {
    pub const ALL: [Scale; 13] = [
        Scale::Chromatic,
        Scale::Major,
        Scale::NaturalMinor,
        Scale::HarmonicMinor,
        Scale::MelodicMinor,
        Scale::Dorian,
        Scale::Phrygian,
        Scale::Lydian,
        Scale::Mixolydian,
        Scale::Locrian,
        Scale::MajorPentatonic,
        Scale::MinorPentatonic,
        Scale::Blues,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Scale::Major => "Major",
            Scale::NaturalMinor => "Minor",
            Scale::HarmonicMinor => "Harmonic minor",
            Scale::MelodicMinor => "Melodic minor",
            Scale::Dorian => "Dorian",
            Scale::Phrygian => "Phrygian",
            Scale::Lydian => "Lydian",
            Scale::Mixolydian => "Mixolydian",
            Scale::Locrian => "Locrian",
            Scale::MajorPentatonic => "Major pentatonic",
            Scale::MinorPentatonic => "Minor pentatonic",
            Scale::Blues => "Blues",
            Scale::Chromatic => "Chromatic",
        }
    }

    pub fn degrees(self) -> &'static [i32] {
        match self {
            Scale::Major => &[0, 2, 4, 5, 7, 9, 11],
            Scale::NaturalMinor => &[0, 2, 3, 5, 7, 8, 10],
            Scale::HarmonicMinor => &[0, 2, 3, 5, 7, 8, 11],
            Scale::MelodicMinor => &[0, 2, 3, 5, 7, 9, 11],
            Scale::Dorian => &[0, 2, 3, 5, 7, 9, 10],
            Scale::Phrygian => &[0, 1, 3, 5, 7, 8, 10],
            Scale::Lydian => &[0, 2, 4, 6, 7, 9, 11],
            Scale::Mixolydian => &[0, 2, 4, 5, 7, 9, 10],
            Scale::Locrian => &[0, 1, 3, 5, 6, 8, 10],
            Scale::MajorPentatonic => &[0, 2, 4, 7, 9],
            Scale::MinorPentatonic => &[0, 3, 5, 7, 10],
            Scale::Blues => &[0, 3, 5, 6, 7, 10],
            Scale::Chromatic => &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
        }
    }
}

/// A scale in a key: `key` is the root's pitch class, 0 = C.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Tonality {
    pub key: i32,
    pub scale: Scale,
}

impl Tonality {
    pub fn contains(&self, midi: i32) -> bool {
        self.scale.degrees().contains(&(midi - self.key).rem_euclid(12))
    }

    /// The scale note closest to a pitch.
    pub fn nearest(&self, midi: f32) -> f32 {
        let base = midi.round() as i32;
        (base - 6..=base + 6)
            .filter(|&n| self.contains(n))
            .map(|n| n as f32)
            .min_by(|a, b| (a - midi).abs().total_cmp(&(b - midi).abs()))
            .unwrap_or(midi.round())
    }

    /// Guess major or natural minor from (pitch, weight) pairs, by correlating how long each pitch
    /// class is sung with the Krumhansl-Kessler key profiles.
    pub fn detect(notes: impl Iterator<Item = (f32, f32)>) -> Option<Self> {
        const MAJOR: [f32; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
        const MINOR: [f32; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
        let mut hist = [0.0f32; 12];
        for (midi, weight) in notes {
            hist[(midi.round() as i32).rem_euclid(12) as usize] += weight;
        }
        if hist.iter().sum::<f32>() <= 0.0 {
            return None;
        }
        let correlate = |profile: &[f32; 12], key: usize| {
            let (mp, mh) = (profile.iter().sum::<f32>() / 12.0, hist.iter().sum::<f32>() / 12.0);
            // The histogram's own norm is the same for every key, so it can be left out.
            let norm = profile.iter().map(|p| (p - mp).powi(2)).sum::<f32>().sqrt();
            (0..12).map(|i| (profile[i] - mp) * (hist[(i + key) % 12] - mh)).sum::<f32>() / norm
        };
        (0..12)
            .flat_map(|k| [(correlate(&MAJOR, k), k, Scale::Major), (correlate(&MINOR, k), k, Scale::NaturalMinor)])
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, k, scale)| Self { key: k as i32, scale })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_scale_note() {
        let c = Tonality { key: 0, scale: Scale::Major };
        assert_eq!(c.nearest(61.2), 62.0);
        assert_eq!(c.nearest(60.8), 60.0);
        assert_eq!(c.nearest(64.4), 64.0);
        let chromatic = Tonality::default();
        assert_eq!(chromatic.nearest(61.2), 61.0);
    }

    #[test]
    fn finds_the_key() {
        // A minor tune centred on A.
        let notes = [(69.0, 4.0), (71.0, 1.0), (72.0, 2.0), (74.0, 1.0), (76.0, 3.0), (67.0, 0.5), (65.0, 0.5)];
        let t = Tonality::detect(notes.into_iter()).unwrap();
        assert_eq!((t.key, t.scale), (9, Scale::NaturalMinor));
        assert!(Tonality::detect(std::iter::empty()).is_none());
    }
}

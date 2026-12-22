//! The notes as a standard MIDI file, to double the vocal with an instrument.

use crate::analysis::notes::center_of;
use crate::model::{Clip, Document, Note};
use crate::render::{Curves, Warp};

const TICKS_PER_BEAT: f64 = 480.0;

/// A MIDI file with the notes at their place in the song, as edited. Muted notes are left out.
/// `first_beat` is when the song's beat 0 is, in seconds.
pub fn file(doc: &Document, tempo: f64, first_beat: f64) -> Vec<u8> {
    let tick = |s: f64| ((s - first_beat) * tempo / 60.0 * TICKS_PER_BEAT).round().max(0.0) as u32;
    let loudest = doc.notes_with_clips().map(|(c, n)| level(c, n)).fold(1e-6, f32::max);
    // (tick, note on, message). Offs sort before ons, so repeated notes don't cut each other off.
    let mut events: Vec<(u32, bool, [u8; 3])> = Vec::new();
    for clip in &doc.clips {
        let (warp, curves) = (Warp::new(clip), Curves::new(clip));
        for n in clip.notes.iter().filter(|n| !n.muted) {
            let end = tick(clip.start_s() + n.out_end as f64 / clip.sample_rate() as f64);
            // From the vowel: an instrument has no consonant to sing first.
            let start = tick(clip.onset_s(n, &warp));
            if end <= start {
                continue;
            }
            let key = heard_pitch(clip, n, &curves).round().clamp(0.0, 127.0) as u8;
            let velocity = (30.0 + 90.0 * (level(clip, n) / loudest).sqrt()).round().clamp(1.0, 127.0) as u8;
            events.push((start, true, [0x90, key, velocity]));
            events.push((end, false, [0x80, key, 0]));
        }
    }
    events.sort_by_key(|e| (e.0, e.1));

    let mut track = Vec::new();
    let per_beat = (60_000_000.0 / tempo).round().clamp(1.0, 0xff_ffff as f64) as u32;
    track.extend([0, 0xff, 0x51, 3]);
    track.extend(&per_beat.to_be_bytes()[1..]);
    let mut now = 0;
    for (at, _, message) in events {
        push_length(&mut track, at - now);
        track.extend(message);
        now = at;
    }
    track.extend([0, 0xff, 0x2f, 0]);

    let mut out = b"MThd\0\0\0\x06\0\0\0\x01".to_vec();
    out.extend((TICKS_PER_BEAT as u16).to_be_bytes());
    out.extend(b"MTrk");
    out.extend((track.len() as u32).to_be_bytes());
    out.extend(track);
    out
}

/// How loud a note is, with its gain.
fn level(clip: &Clip, n: &Note) -> f32 {
    let track = &clip.source.analysis.track;
    let peak = clip.frames_of(n).map(|f| track.rms[f]).fold(0.0, f32::max);
    peak * 10f32.powf(n.gain_db / 20.0)
}

/// The pitch a note is heard at, which drawing over it changes.
fn heard_pitch(clip: &Clip, n: &Note, curves: &Curves) -> f32 {
    if n.pen.is_empty() {
        return n.pitch();
    }
    let track = &clip.source.analysis.track;
    center_of(track, clip.frames_of(n), |f| track.midi[f] + curves.shift[f])
}

/// MIDI's variable-length numbers: seven bits a byte, the high bit says there's more.
fn push_length(out: &mut Vec<u8>, n: u32) {
    for shift in [21, 14, 7] {
        if n >> shift > 0 {
            out.push((n >> shift) as u8 & 0x7f | 0x80);
        }
    }
    out.push(n as u8 & 0x7f);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variable_lengths() {
        let bytes = |n| {
            let mut out = Vec::new();
            push_length(&mut out, n);
            out
        };
        // From the MIDI file specification.
        assert_eq!(bytes(0), [0]);
        assert_eq!(bytes(0x7f), [0x7f]);
        assert_eq!(bytes(0x80), [0x81, 0]);
        assert_eq!(bytes(0x4000), [0x81, 0x80, 0]);
        assert_eq!(bytes(0x0fff_ffff), [0xff, 0xff, 0xff, 0x7f]);
    }
}

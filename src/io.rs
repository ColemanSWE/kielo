//! WAV files in and out.

use crate::midi;
use crate::model::{Clip, Document, Source};
use crate::render::render_clip;
use crate::shared::Shared;
use std::path::Path;
use std::sync::Arc;

pub fn read_wav(path: &Path) -> Result<(Vec<Vec<f32>>, f32), hound::Error> {
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let full = 2f32.powi(spec.bits_per_sample as i32 - 1);
            reader.samples::<i32>().map(|s| s.map(|s| s as f32 / full)).collect::<Result<_, _>>()?
        }
    };
    let n = spec.channels as usize;
    // Anything beyond stereo is left out.
    let channels = (0..n.min(2)).map(|c| samples.iter().skip(c).step_by(n).copied().collect()).collect();
    Ok((channels, spec.sample_rate as f32))
}

pub fn write_wav(path: &Path, channels: &[Vec<f32>], sample_rate: f32) -> Result<(), hound::Error> {
    let spec = hound::WavSpec {
        channels: channels.len() as u16,
        sample_rate: sample_rate as u32,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec)?;
    for i in 0..channels.first().map_or(0, |c| c.len()) {
        for c in channels {
            writer.write_sample(c[i])?;
        }
    }
    writer.finalize()
}

/// Put a file into the song at `start_s`, and tell the user how it went.
pub fn import(shared: &Shared, path: &Path, start_s: f64) {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    match read_wav(path) {
        Ok((channels, rate)) if channels.first().is_some_and(|c| !c.is_empty()) => {
            let source = Arc::new(Source::new(channels, rate));
            source.encoded();
            let clip = Clip::new(source, (start_s * rate as f64).round() as i64);
            shared.notify(format!("Opened {name}: {} notes", clip.notes.len()));
            shared.add_clip(clip);
        }
        Ok(_) => shared.notify(format!("{name} is empty")),
        Err(e) => shared.notify(format!("Couldn't open {name}: {e}")),
    }
}

/// Write all recordings with their edits as one file, starting where the first one starts.
pub fn export(shared: &Shared, doc: &Document, path: &Path) {
    let Some((channels, rate)) = mix_down(doc) else { return };
    match write_wav(path, &channels, rate) {
        Ok(()) => shared.notify(format!("Saved {}", path.file_name().unwrap_or_default().to_string_lossy())),
        Err(e) => shared.notify(format!("Couldn't save: {e}")),
    }
}

/// Write the edited notes as a MIDI file that lines up with the start of the song.
pub fn export_midi(shared: &Shared, doc: &Document, path: &Path) {
    let file = midi::file(doc, shared.tempo.load(), shared.first_beat.load());
    match std::fs::write(path, file) {
        Ok(()) => shared.notify(format!("Saved {}", path.file_name().unwrap_or_default().to_string_lossy())),
        Err(e) => shared.notify(format!("Couldn't save: {e}")),
    }
}

fn mix_down(doc: &Document) -> Option<(Vec<Vec<f32>>, f32)> {
    let first = doc.clips.first()?;
    let rate = first.sample_rate();
    let channels = doc.clips.iter().map(|c| c.source.channels.len()).max()?;
    let mut out = vec![Vec::new(); channels];
    for clip in &doc.clips {
        let audio = render_clip(clip);
        let at = ((clip.start_s() - first.start_s()) * rate as f64).round() as usize;
        for (c, out) in out.iter_mut().enumerate() {
            let audio = crate::resample::convert(audio.get(c).unwrap_or(&audio[0]), clip.sample_rate(), rate);
            out.resize(at.max(out.len()), 0.0);
            out.truncate(at);
            out.extend(audio);
        }
    }
    Some((out, rate))
}

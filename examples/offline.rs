//! Correct a WAV file without the editor, to hear what the renderer does:
//!
//! cargo run --release --example offline -- in.wav out.wav [key 0-11] [scale 0-12] [strength] [steady]

use pitch_correct::analysis::notes::center;
use pitch_correct::io::{read_wav, write_wav};
use pitch_correct::model::{Clip, Document, Source};
use pitch_correct::render::render_clip;
use pitch_correct::theory::{note_name, Scale, Tonality};
use std::sync::Arc;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, output, rest @ ..] = &args[..] else { panic!("usage: offline in.wav out.wav [key] [scale] [strength] [steady]") };
    let number = |i: usize, default: f32| rest.get(i).map_or(default, |s| s.parse().expect("a number"));

    let (channels, sample_rate) = read_wav(input.as_ref()).expect("can't read the input");

    let started = Instant::now();
    let clip = Clip::new(Arc::new(Source::new(channels, sample_rate)), 0);
    let analysed = started.elapsed();
    let rate = clip.sample_rate();
    for n in &clip.notes {
        println!("{:7.2}-{:6.2} s  {:<4} {:+.0} cents", n.start as f32 / rate, n.end as f32 / rate, note_name(n.center.round() as i32), (n.center - n.center.round()) * 100.0);
    }

    let untouched = render_clip(&clip);
    let worst = untouched.iter().flatten().zip(clip.source.channels.iter().flatten()).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);

    let tonality = Tonality { key: number(0, 0.0) as i32, scale: Scale::ALL[number(1, 0.0) as usize] };
    let mut doc = Document { clips: vec![clip], tonality };
    println!("sounds like: {:?}", Tonality::detect(doc.notes().map(|n| (n.center, n.out_len() as f32))));
    let all = doc.notes().map(|n| n.id).collect();
    doc.correct(&all, number(2, 1.0), number(3, 0.5));
    let started = Instant::now();
    let out = render_clip(&doc.clips[0]);
    println!(
        "{} notes in {:.1} s of audio; analysed in {analysed:.2?}, rendered in {:.2?}; unedited render is off by {worst:e}; saves as {:.1} MB",
        doc.notes().count(),
        doc.clips[0].source.len() as f32 / rate,
        started.elapsed(),
        doc.clips[0].source.encoded().len() as f32 / 1e6,
    );

    // Listen back: does every note land where it was put?
    let heard = Source::new(out.clone(), rate).analysis.track;
    let (mut total, mut good) = (0, 0);
    for n in doc.notes() {
        let frames = n.start / heard.hop..n.end / heard.hop;
        let off = (center(&heard, frames.clone()) - n.pitch()) * 100.0;
        total += frames.len();
        if off.abs() <= 10.0 {
            good += frames.len();
        } else {
            let voiced = frames.clone().filter(|&f| heard.voiced[f]).count();
            println!("off by {off:+.0} cents: {:.2} s, {} ms, moved {:+.2}, {voiced}/{} frames voiced", n.start as f32 / rate, frames.len() * 5, n.shift, frames.len());
        }
    }
    println!("{:.0}% of the singing is within 10 cents of its target", 100.0 * good as f32 / total.max(1) as f32);
    write_wav(output.as_ref(), &out, rate).expect("can't write the output");
}

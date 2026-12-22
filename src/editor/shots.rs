//! Pictures of the editor, drawn without a window or a graphics card:
//! `cargo test --lib shots -- --ignored` writes them to `target/shots`.

use super::tests::Bench;
use super::*;
use crate::model::{Clip, Source};
use crate::theory::midi_to_hz;
use egui::epaint::{ImageData, Primitive, Vertex};
use egui::{Color32, Event, TextureId};
use std::collections::HashMap;

const SR: f32 = 48_000.0;
/// Pixels per point.
const SCALE: f32 = 2.0;

/// The textures egui has asked for so far.
#[derive(Clone, Default)]
pub struct Textures(HashMap<TextureId, ([usize; 2], Vec<Color32>)>);

impl Textures {
    pub fn update(&mut self, delta: &egui::TexturesDelta) {
        for (id, change) in &delta.set {
            let (size, pixels): (_, Vec<Color32>) = match &change.image {
                ImageData::Color(i) => (i.size, i.pixels.clone()),
                ImageData::Font(i) => (i.size, i.srgba_pixels(None).collect()),
            };
            let Some([left, top]) = change.pos else {
                self.0.insert(*id, (size, pixels));
                continue;
            };
            let (whole, old) = self.0.get_mut(id).expect("a texture to change");
            for (y, row) in pixels.chunks(size[0]).enumerate() {
                let at = (top + y) * whole[0] + left;
                old[at..at + size[0]].copy_from_slice(row);
            }
        }
    }

    fn sample(&self, id: TextureId, u: f32, v: f32) -> [f32; 4] {
        let ([w, h], pixels) = &self.0[&id];
        let (x, y) = (u * *w as f32 - 0.5, v * *h as f32 - 0.5);
        let at = |x: f32, y: f32| {
            let (x, y) = ((x.max(0.0) as usize).min(w - 1), (y.max(0.0) as usize).min(h - 1));
            pixels[y * w + x].to_array().map(|c| c as f32 / 255.0)
        };
        let (fx, fy) = (x - x.floor(), y - y.floor());
        let (a, b, c, d) = (at(x, y), at(x + 1.0, y), at(x, y + 1.0), at(x + 1.0, y + 1.0));
        std::array::from_fn(|i| (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy) + (c[i] * (1.0 - fx) + d[i] * fx) * fy)
    }
}

struct Picture {
    width: usize,
    height: usize,
    pixels: Vec<[f32; 3]>,
}

impl Picture {
    fn triangle(&mut self, textures: &Textures, id: TextureId, clip: Rect, t: [&Vertex; 3]) {
        let p = t.map(|v| v.pos * SCALE);
        let area = (p[1] - p[0]).x * (p[2] - p[0]).y - (p[1] - p[0]).y * (p[2] - p[0]).x;
        if area == 0.0 {
            return;
        }
        let range = |lo: f32, hi: f32, from: f32, to: f32, size: usize| {
            let first = (lo.max(from * SCALE) - 0.5).ceil().max(0.0) as usize;
            first..((hi.min(to * SCALE) - 0.5).ceil().max(0.0) as usize).min(size)
        };
        let (xs, ys) = (p.map(|p| p.x), p.map(|p| p.y));
        let min = |v: [f32; 3]| v.into_iter().fold(f32::MAX, f32::min);
        let max = |v: [f32; 3]| v.into_iter().fold(f32::MIN, f32::max);
        for y in range(min(ys), max(ys), clip.top(), clip.bottom(), self.height) {
            for x in range(min(xs), max(xs), clip.left(), clip.right(), self.width) {
                let q = pos2(x as f32 + 0.5, y as f32 + 0.5);
                // Pixels right on an edge belong to one of the two triangles that share it.
                let mut inside = true;
                let w: [f32; 3] = std::array::from_fn(|i| {
                    let (a, b) = (p[(i + 1) % 3], p[(i + 2) % 3]);
                    let e = ((b - a).x * (q - a).y - (b - a).y * (q - a).x) * area.signum();
                    let d = (b - a) * area.signum();
                    inside &= e > 0.0 || (e == 0.0 && (d.y < 0.0 || (d.y == 0.0 && d.x > 0.0)));
                    e / area.abs()
                });
                if !inside {
                    continue;
                }
                let of = |f: &dyn Fn(&Vertex) -> f32| (0..3).map(|i| w[i] * f(t[i])).sum::<f32>();
                let texel = textures.sample(id, of(&|v| v.uv.x), of(&|v| v.uv.y));
                let color: [f32; 4] = std::array::from_fn(|c| of(&|v| v.color[c] as f32 / 255.0) * texel[c]);
                let under = &mut self.pixels[y * self.width + x];
                *under = std::array::from_fn(|c| color[c] + under[c] * (1.0 - color[3]));
            }
        }
    }
}

/// Draws the picture on a thread of its own, as it takes a few seconds.
#[must_use]
fn save(b: &Bench, name: &'static str) -> std::thread::JoinHandle<()> {
    let (parts, textures) = (b.ctx.tessellate(b.shapes.clone(), SCALE), b.textures.clone());
    std::thread::spawn(move || paint(parts, &textures, name))
}

fn paint(parts: Vec<egui::ClippedPrimitive>, textures: &Textures, name: &str) {
    let size = Bench::screen().size() * SCALE;
    let (width, height) = (size.x as usize, size.y as usize);
    let mut picture = Picture { width, height, pixels: vec![[0.0; 3]; width * height] };
    for part in parts {
        let Primitive::Mesh(mesh) = part.primitive else { continue };
        for t in mesh.indices.chunks(3) {
            let corners = [0, 1, 2].map(|i| &mesh.vertices[t[i] as usize]);
            picture.triangle(textures, mesh.texture_id, part.clip_rect, corners);
        }
    }
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/shots");
    std::fs::create_dir_all(&folder).unwrap();
    let mut ppm = format!("P6 {width} {height} 255\n").into_bytes();
    ppm.extend(picture.pixels.iter().flatten().map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8));
    std::fs::write(folder.join(format!("{name}.ppm")), ppm).unwrap();
}

/// A sung line: some notes right, some off, with vibrato, breath and an "s" here and there.
fn melody() -> Clip {
    const LINE: [(f32, f32, f32); 13] = [
        (0.3, 0.45, 60.05), (0.8, 0.4, 62.4), (1.25, 0.9, 64.0), (2.3, 0.35, 67.1), (2.7, 0.4, 65.3),
        (3.15, 1.1, 64.05), (4.6, 0.4, 62.0), (5.05, 0.4, 63.7), (5.5, 0.5, 65.0), (6.05, 1.3, 67.45),
        (7.7, 0.4, 69.0), (8.15, 0.5, 66.75), (8.7, 1.5, 64.0),
    ];
    let (mut phase, mut noise) = (0.0f32, 1u32);
    let audio = (0..(10.6 * SR) as usize).map(|i| {
        let t = i as f32 / SR;
        noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let hiss = (noise >> 16) as f32 / 32_768.0 - 1.0;
        let Some(&(start, len, midi)) = LINE.iter().find(|n| t >= n.0 && t < n.0 + n.1) else { return hiss * 0.0005 };
        let u = t - start;
        let swell = (u / 0.05).min(1.0) * ((len - u) / 0.12).clamp(0.0, 1.0) * (0.55 + 0.45 * (u / len * 3.1).sin());
        let wobble = (0.32 * ((u - 0.35) / 0.3).clamp(0.0, 1.0)) * (std::f32::consts::TAU * 5.4 * u).sin();
        let scoop = -0.7 * (-u / 0.035).exp();
        phase = (phase + midi_to_hz(midi + wobble + scoop) / SR).fract();
        (1..12).map(|k| (std::f32::consts::TAU * phase * k as f32).sin() / k as f32).sum::<f32>() * 0.25 * swell
    });
    Clip::new(Arc::new(Source::new(vec![audio.collect()], SR)), 0)
}

#[test]
#[ignore = "writes pictures, checks nothing"]
fn shots() {
    let mut b = Bench::empty();
    b.ctx.set_pixels_per_point(SCALE);
    b.step(vec![]);
    b.step(vec![]);
    let mut pictures = vec![];
    pictures.push(save(&b, "welcome"));
    b.params.shared.add_clip(melody());
    b.params.shared.session().doc.tonality.scale = Scale::Major;
    b.params.shared.position.store((3.7 * SR) as i64, SeqCst);
    b.step(vec![]);
    b.params.shared.session().change(|doc| {
        let clip = &mut doc.clips[0];
        for (i, n) in clip.notes.iter_mut().enumerate() {
            match i {
                3 => n.shift = 1.9,
                6 => n.muted = true,
                9 => (n.shift, n.vibrato) = (-0.45, 0.4),
                _ => {}
            }
        }
    });
    b.step(vec![]);
    pictures.push(save(&b, "notes"));
    let at = b.on_note(5, 0.5);
    b.click(at);
    b.params.shared.position.store((3.7 * SR) as i64, SeqCst);
    b.step(vec![Event::PointerMoved(at)]);
    pictures.push(save(&b, "selected"));
    b.gui.view.zoom *= 2.4;
    b.gui.view.left = 0.7;
    b.gui.view.row = 26.0;
    b.gui.view.top = 72.0;
    b.key(Key::Num3);
    pictures.push(save(&b, "close"));
    pictures.into_iter().for_each(|p| p.join().unwrap());
}

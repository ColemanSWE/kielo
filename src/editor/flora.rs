//! Lilies of the valley, and the glossy shading that everything else shares with them.

use super::style::*;
use nih_plug_egui::egui::{
    epaint::{Mesh, Vertex, WHITE_UV},
    pos2, vec2, Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2,
};
use std::f32::consts::{FRAC_PI_2, PI};

fn vertex(pos: Pos2, color: Color32) -> Vertex {
    Vertex { pos, uv: WHITE_UV, color }
}

/// Add a grid of points to a mesh, given row by row, `columns` to a row.
pub fn add_grid(mesh: &mut Mesh, columns: usize, points: impl Iterator<Item = (Pos2, Color32)>) {
    let first = mesh.vertices.len();
    mesh.vertices.extend(points.map(|(p, c)| vertex(p, c)));
    let rows = (mesh.vertices.len() - first) / columns;
    for y in 1..rows {
        for x in 1..columns {
            let d = (first + y * columns + x) as u32;
            let (c, b) = (d - 1, d - columns as u32);
            mesh.add_triangle(b - 1, b, c);
            mesh.add_triangle(b, d, c);
        }
    }
}

/// Fill a rectangle with colours from top to bottom, evenly spaced.
pub fn gradient(p: &Painter, r: Rect, colors: &[Color32]) {
    let mut mesh = Mesh::default();
    let last = (colors.len() - 1).max(1) as f32;
    let points = colors.iter().enumerate().flat_map(|(i, &c)| {
        let y = r.top() + r.height() * i as f32 / last;
        [(pos2(r.left(), y), c), (pos2(r.right(), y), c)]
    });
    add_grid(&mut mesh, 2, points);
    p.add(Shape::mesh(mesh));
}

/// A pill, shaded from top to bottom. The edge also smooths the mesh's hard outline.
pub fn pill(p: &Painter, r: Rect, top: Color32, bottom: Color32, edge: Color32) {
    let radius = r.height().min(r.width()) / 2.0;
    let mut mesh = Mesh::default();
    let color = |y: f32| mix(top, bottom, (y - r.top()) / r.height());
    mesh.vertices.push(vertex(r.center(), color(r.center().y)));
    const ARC: usize = 10;
    let mut outline = Vec::with_capacity(4 * (ARC + 1));
    for (corner, center) in [
        (0.0, r.right_bottom() - vec2(radius, radius)),
        (1.0, r.left_bottom() + vec2(radius, -radius)),
        (2.0, r.left_top() + vec2(radius, radius)),
        (3.0, r.right_top() + vec2(-radius, radius)),
    ] {
        outline.extend((0..=ARC).map(|i| center + radius * Vec2::angled((corner + i as f32 / ARC as f32) * FRAC_PI_2)));
    }
    // Where the straight sides have no length, the arcs share their ends. Doubled points would
    // leave the outline without a direction there.
    outline.dedup_by(|a, b| a.distance(*b) < 0.01);
    if outline[0].distance(outline[outline.len() - 1]) < 0.01 {
        outline.pop();
    }
    mesh.vertices.extend(outline.iter().map(|&q| vertex(q, color(q.y))));
    let n = outline.len() as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    p.add(Shape::mesh(mesh));
    p.add(Shape::closed_line(outline, Stroke::new(1.0, edge)));
}

/// Half the width of a bell from its stalk to its rim, for a bell of length 1.
const PROFILE: [f32; 11] = [0.05, 0.27, 0.40, 0.48, 0.53, 0.545, 0.53, 0.49, 0.45, 0.47, 0.60];

/// A flower hanging from `top`. `angle` is how far it swings to the right, in radians.
pub fn bell(p: &Painter, top: Pos2, size: f32, angle: f32, color: Color32) {
    const COLUMNS: usize = 19;
    let down = Vec2::angled(FRAC_PI_2 - angle);
    let right = vec2(down.y, -down.x);
    // `u` goes across from -1 to 1, `v` down from 0 to 1.
    let at = |u: f32, v: f32| {
        let i = (v * (PROFILE.len() - 1) as f32).min(PROFILE.len() as f32 - 1.001);
        let half = PROFILE[i as usize] + (PROFILE[i as usize + 1] - PROFILE[i as usize]) * i.fract();
        // The rim is cut into petals that curl up at their tips.
        let petals = 0.10 * (u * 1.5 * PI).cos().abs() * ((v - 0.8) * 5.0).max(0.0);
        top + size * (right * half * u + down * (v + petals - 0.05 * u * u * v))
    };
    let shadow = mix(color, LEAF_TOP, 0.55);
    let shade = |u: f32, v: f32| {
        let lit = 0.92 - 0.42 * (u + 0.25).max(0.0).powi(2) - 0.35 * (v - 0.3).max(0.0).powi(2) - 0.12 * (u.abs()).powi(6);
        let gloss = (-((u + 0.38) / 0.2).powi(2) - ((v - 0.34) / 0.17).powi(2)).exp();
        let petal = 0.16 * (1.0 - (u * 1.5 * PI).cos().abs()) * ((v - 0.72) * 4.0).clamp(0.0, 1.0);
        mix(mix(shadow, color, lit - petal), Color32::WHITE, gloss)
    };
    let rows = 16;
    let u = |i: usize| (i as f32 / (COLUMNS - 1) as f32 * PI - FRAC_PI_2).sin();
    let mut mesh = Mesh::default();
    let grid = (0..=rows).flat_map(|y| (0..COLUMNS).map(move |x| (x, y as f32 / rows as f32)));
    add_grid(&mut mesh, COLUMNS, grid.map(|(x, v)| (at(u(x), v), shade(u(x), v))));
    p.add(Shape::mesh(mesh));
    let left = (0..=rows).map(|i| at(-1.0, i as f32 / rows as f32));
    let rim = (0..COLUMNS).map(|i| at(u(i), 1.0));
    let back = (0..=rows).rev().map(|i| at(1.0, i as f32 / rows as f32));
    let width = (size / 40.0).clamp(0.7, 1.4);
    p.add(Shape::closed_line(left.chain(rim).chain(back).collect(), Stroke::new(width, mix(color, shadow, 0.6))));
}

fn bezier(c: [Pos2; 4], t: f32) -> Pos2 {
    let s = 1.0 - t;
    let v = c[0].to_vec2() * s * s * s + c[1].to_vec2() * 3.0 * s * s * t + c[2].to_vec2() * 3.0 * s * t * t + c[3].to_vec2() * t * t * t;
    v.to_pos2()
}

/// A stem along a curve, with `bells` flowers of up to `size` on it, the first one `from` of the way
/// along. `time` makes them sway.
#[allow(clippy::too_many_arguments)]
pub fn sprig(p: &Painter, curve: [Pos2; 4], from: f32, bells: usize, size: f32, stem: Color32, time: f32) {
    let line = |from: f32, to: f32| (0..=24).map(|i| bezier(curve, from + (to - from) * i as f32 / 24.0)).collect();
    let thick = (size * 0.085).max(1.4);
    p.add(Shape::line(line(0.0, 0.55), Stroke::new(thick, stem)));
    p.add(Shape::line(line(0.55, 1.0), Stroke::new(thick * 0.75, stem)));
    for i in 0..bells {
        let along = i as f32 / (bells.max(2) - 1) as f32;
        let from = bezier(curve, from + (1.0 - from) * along);
        // The youngest flowers, at the tip, are the smallest.
        let size = size * (1.0 - 0.5 * along);
        let sway = 0.07 * (time * 1.3 - along * 2.6).sin();
        let side = if i % 2 == 0 { 1.0 } else { -0.35 };
        let to = from + size * vec2(0.26 * side + sway, 0.34);
        let stalk = [from, from + size * vec2(0.16 * side, 0.02), to - vec2(0.0, size * 0.14), to];
        p.add(Shape::line((0..=8).map(|i| bezier(stalk, i as f32 / 8.0)).collect(), Stroke::new(thick * 0.6, stem)));
        bell(p, to, size, 0.12 * side + sway * 1.6, BELL);
    }
}

/// A broad leaf along a curve, with the parallel veins that lilies of the valley have.
pub fn leaf(p: &Painter, curve: [Pos2; 4], width: f32, light: Color32, dark: Color32) {
    const COLUMNS: usize = 9;
    const ROWS: usize = 40;
    let at = |u: f32, v: f32| {
        let along = (bezier(curve, (v + 0.01).min(1.0)) - bezier(curve, (v - 0.01).max(0.0))).normalized();
        let half = width / 2.0 * (PI * v.powf(0.8)).sin().max(0.0).powf(0.75);
        bezier(curve, v) + vec2(-along.y, along.x) * u * half
    };
    let u = |x: usize| x as f32 / (COLUMNS - 1) as f32 * 2.0 - 1.0;
    let mut mesh = Mesh::default();
    let grid = (0..=ROWS).flat_map(|y| (0..COLUMNS).map(move |x| (x, y as f32 / ROWS as f32)));
    // Folded along the middle, so one half is in the light.
    let shade = |u: f32, v: f32| mix(dark, light, (0.5 - 0.5 * u - 0.25 * (u * 5.0).tanh()) * (0.35 + 0.65 * v));
    add_grid(&mut mesh, COLUMNS, grid.map(|(x, v)| (at(u(x), v), shade(u(x), v))));
    p.add(Shape::mesh(mesh));
    let along = |u: f32| (0..=ROWS).map(|i| at(u, i as f32 / ROWS as f32)).collect::<Vec<_>>();
    for x in 1..COLUMNS - 1 {
        p.add(Shape::line(along(u(x)), Stroke::new(1.0, light.gamma_multiply(0.28))));
    }
    for side in [-1.0, 1.0] {
        p.add(Shape::line(along(side), Stroke::new(1.2, mix(dark, light, 0.5 - 0.4 * side))));
    }
}

/// A small pointed leaf growing right from `at`: the mark of an edited note.
pub fn bud(p: &Painter, at: Pos2, length: f32, color: Color32) {
    let side = |s: f32| (0..=8).map(move |i| i as f32 / 8.0).map(move |t| at + length * vec2(t, -0.35 * t + s * 0.24 * (PI * t).sin()));
    let points = side(-1.0).chain(side(1.0).rev()).collect();
    p.add(Shape::convex_polygon(points, color, Stroke::NONE));
}

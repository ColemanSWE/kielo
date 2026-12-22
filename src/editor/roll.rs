//! The piano roll: drawing the notes, and changing them with the mouse.

use super::flora::{add_grid, bud, gradient, pill};
use super::style::*;
use super::{Gui, Snap, Tool};
use crate::analysis::pitch::lerp_at;
use crate::model::{Clip, Document, Note, NoteId};
use crate::render::{Curves, Warp};
use crate::shared::{lock, Live, Session, Shared};
use crate::theory::{is_black_key, note_name, Scale};
use nih_plug_egui::egui::{
    epaint::Mesh,
    pos2, vec2, Align2, Color32, CursorIcon, Event, Painter, PointerButton, Pos2, Rect, Sense, Shape, Stroke, Ui,
};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering::Relaxed;

const KEYS_W: f32 = 54.0;
const RULER_H: f32 = 22.0;
/// How close to the end of a note the pointer stretches it instead of moving it.
const EDGE: f32 = 6.0;
/// Pointer movement before a press turns into a drag.
const SLOP: f32 = 4.0;
const LOWEST: f32 = 24.0;
const HIGHEST: f32 = 96.0;
pub const MAX_SHIFT: f32 = 24.0;

/// Which part of the song is on screen.
pub struct View {
    /// Song time at the left edge.
    pub left: f64,
    /// Pixels per second.
    pub zoom: f64,
    /// Pitch at the top edge.
    pub top: f32,
    /// Height of a semitone.
    pub row: f32,
}

impl Default for View {
    fn default() -> Self {
        Self { left: 0.0, zoom: 90.0, top: 76.0, row: 17.0 }
    }
}

impl View {
    fn x(&self, r: Rect, t: f64) -> f32 {
        r.left() + ((t - self.left) * self.zoom) as f32
    }

    fn time(&self, r: Rect, x: f32) -> f64 {
        self.left + (x - r.left()) as f64 / self.zoom
    }

    fn y(&self, r: Rect, midi: f32) -> f32 {
        r.top() + (self.top - midi) * self.row
    }

    fn midi(&self, r: Rect, y: f32) -> f32 {
        self.top - (y - r.top()) / self.row
    }

    /// Show a stretch of the song and the notes in it.
    pub fn fit(&mut self, size: (f32, f32), span: (f64, f64), doc: &Document) {
        let length = (span.1 - span.0).max(1.0);
        self.zoom = (size.0 as f64 / (length * 1.04)).clamp(4.0, 400.0);
        self.left = span.0 - length * 0.02;
        // Leave out the odd stray note far from the rest: go by how long each pitch is sung.
        let mut pitches: Vec<(f32, usize)> = doc.notes().map(|n| (n.pitch(), n.end - n.start)).collect();
        pitches.sort_by(|a, b| a.0.total_cmp(&b.0));
        let total: usize = pitches.iter().map(|p| p.1).sum();
        let at = |part: f32| {
            let mut left = (total as f32 * part) as usize;
            pitches.iter().find(|p| {
                let found = left < p.1;
                left = left.saturating_sub(p.1);
                found
            })
        };
        if let Some((&(lo, _), &(hi, _))) = at(0.015).zip(at(0.985)) {
            self.row = (size.1 / (hi - lo + 5.0)).clamp(11.0, 26.0);
            self.top = (lo + hi) / 2.0 + size.1 / self.row / 2.0;
        }
    }

    fn zoom_time(&mut self, r: Rect, x: f32, factor: f64) {
        let t = self.time(r, x);
        self.zoom = (self.zoom * factor).clamp(2.0, 2000.0);
        self.left = t - (x - r.left()) as f64 / self.zoom;
    }

    fn zoom_pitch(&mut self, r: Rect, y: f32, factor: f32) {
        let m = self.midi(r, y);
        self.row = (self.row * factor).clamp(7.0, 60.0);
        self.top = m + (y - r.top()) / self.row;
    }

    fn keep_in_bounds(&mut self, r: Rect) {
        let rows = r.height() / self.row;
        self.top = self.top.clamp((LOWEST + rows).min(HIGHEST), HIGHEST.max(LOWEST + rows));
        self.left = self.left.max(-0.5 * r.width() as f64 / self.zoom);
    }
}

/// A clip's edits in the form they're drawn in.
pub struct Drawn {
    warp: Warp,
    curves: Curves,
}

/// Clips as drawn, until the document changes.
#[derive(Default)]
pub struct DrawnClips {
    revision: Option<u64>,
    clips: HashMap<u64, Drawn>,
}

impl DrawnClips {
    pub fn update(&mut self, doc: &Document, revision: u64) {
        if self.revision != Some(revision) {
            let draw = |c: &Clip| (c.id, Drawn { warp: Warp::new(c), curves: Curves::new(c) });
            self.clips = doc.clips.iter().map(draw).collect();
            self.revision = Some(revision);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Start,
    Body,
    End,
}

#[derive(Clone)]
enum Action {
    /// Pressed on a note, not moved yet.
    Press(Part),
    Pitch,
    Time,
    Stretch { end: bool },
    /// One of the tools that change an amount by dragging up and down.
    Amount,
    Select { keep: HashSet<NoteId> },
    Draw { last: (f64, f32), erase: bool },
    Pan,
    /// A click that's been dealt with.
    Done,
}

/// What the mouse is doing while a button is down.
pub struct Gesture {
    action: Action,
    start: Pos2,
    last: Pos2,
    note: Option<NoteId>,
    /// The document when the button went down. Drags always start over from here.
    from: Document,
    changed: bool,
}

impl Gesture {
    /// Redo the drag's change from the start.
    fn apply(&mut self, session: &mut Session, f: impl FnOnce(&mut Document, &Document)) {
        self.prepare(session);
        session.doc = self.from.clone();
        f(&mut session.doc, &self.from);
        session.touch();
    }

    /// The whole drag is one undo step.
    fn prepare(&mut self, session: &mut Session) {
        if !self.changed {
            session.checkpoint();
            self.changed = true;
        }
    }
}

pub struct Areas {
    keys: Rect,
    ruler: Rect,
    pub canvas: Rect,
}

impl Areas {
    pub fn new(r: Rect) -> Self {
        let corner = r.min + vec2(KEYS_W, RULER_H);
        Self {
            keys: Rect::from_min_max(pos2(r.left(), corner.y), pos2(corner.x, r.bottom())),
            ruler: Rect::from_min_max(pos2(corner.x, r.top()), pos2(r.right(), corner.y)),
            canvas: Rect::from_min_max(corner, r.max),
        }
    }
}

pub fn show(ui: &mut Ui, areas: &Areas, gui: &mut Gui, shared: &Shared, session: &mut Session) {
    let r = areas.canvas;
    navigate(ui, r, gui);
    ruler_input(ui, areas, gui, shared);
    edit(ui, r, gui, shared, session);
    gui.view.keep_in_bounds(r);
    gui.drawn.update(&session.doc, shared.revision());

    let painter = ui.painter().with_clip_rect(r);
    let times = grid_times(&gui.view, r, shared);
    draw_rows(&painter, r, &gui.view, &session.doc);
    for t in &times {
        let x = gui.view.x(r, t.at);
        painter.vline(x, r.y_range(), Stroke::new(1.0, if t.label.is_some() { BAR_LINE } else { BEAT_LINE }));
    }
    draw_clips(&painter, r, gui, &session.doc);
    draw_capture(&painter, r, gui, shared);
    draw_overlays(ui, &painter, r, gui);
    draw_playhead(&painter, r, &gui.view, shared);
    draw_ruler(ui, areas, gui, shared, &times);
    draw_keys(ui, areas, gui, &session.doc);
}

// -- Input --

fn navigate(ui: &mut Ui, r: Rect, gui: &mut Gui) {
    let Some(pointer) = ui.input(|i| i.pointer.hover_pos()).filter(|p| r.contains(*p)) else { return };
    let wheel: Vec<_> = ui.input(|i| {
        i.events
            .iter()
            .filter_map(|e| match e {
                Event::MouseWheel { delta, modifiers, .. } => Some((*delta, *modifiers)),
                _ => None,
            })
            .collect()
    });
    for (delta, m) in wheel {
        let notch = delta.y.clamp(-4.0, 4.0);
        // The same as in FL Studio's piano roll.
        if m.command || m.ctrl {
            gui.view.zoom_time(r, pointer.x, 1.2f64.powf(notch as f64));
        } else if m.alt {
            gui.view.zoom_pitch(r, pointer.y, 1.12f32.powf(notch));
        } else if m.shift {
            gui.view.left -= (notch * 70.0) as f64 / gui.view.zoom;
        } else {
            gui.view.top += notch * 2.0;
            gui.view.left -= (delta.x * 70.0) as f64 / gui.view.zoom;
        }
    }
}

fn ruler_input(ui: &mut Ui, areas: &Areas, gui: &mut Gui, shared: &Shared) {
    let resp = ui.interact(areas.ruler, ui.id().with("ruler"), Sense::click_and_drag());
    if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.is_pointer_button_down_on() || resp.clicked()) {
        shared.seek_to(gui.view.time(areas.canvas, p.x).max(0.0));
    }
    resp.on_hover_text("Click to set where Play starts");
}

/// The note under a point, topmost last.
fn note_at(doc: &Document, view: &View, r: Rect, p: Pos2) -> Option<(NoteId, Part)> {
    for clip in &doc.clips {
        let rate = clip.sample_rate() as f64;
        for n in &clip.notes {
            let x = |out: i64| view.x(r, clip.start_s() + out as f64 / rate);
            let (a, b) = (x(n.out_start), x(n.out_end));
            if p.x < a || p.x > b || (p.y - view.y(r, n.pitch())).abs() > (view.row * 0.65).max(8.0) {
                continue;
            }
            let edge = EDGE.min((b - a) / 4.0);
            let part = if p.x < a + edge {
                Part::Start
            } else if p.x > b - edge {
                Part::End
            } else {
                Part::Body
            };
            return Some((n.id, part));
        }
    }
    None
}

fn edit(ui: &mut Ui, r: Rect, gui: &mut Gui, shared: &Shared, session: &mut Session) {
    let resp = ui.interact(r, ui.id().with("roll"), Sense::click_and_drag());
    let (pointer, pressed, middle, down, modifiers) = ui.input(|i| {
        let buttons = i.pointer.primary_down() || i.pointer.middle_down();
        (i.pointer.interact_pos(), i.pointer.primary_pressed(), i.pointer.button_pressed(PointerButton::Middle), buttons, i.modifiers)
    });
    let Some(p) = pointer else { return };
    let hit = if resp.hovered() { note_at(&session.doc, &gui.view, r, p) } else { None };
    gui.hovered = hit.map(|h| h.0);

    if gui.gesture.is_none() && resp.hovered() && (pressed || middle) {
        let action = if middle { Action::Pan } else { press(gui, session, shared, r, p, hit, modifiers.shift || modifiers.command, modifiers.alt) };
        gui.gesture = Some(Gesture { action, start: p, last: p, note: hit.map(|h| h.0), from: session.doc.clone(), changed: false });
    }
    if let Some(mut g) = gui.gesture.take() {
        // A recording came in halfway: the drag's starting point no longer exists.
        let same = |a: &Document, b: &Document| a.clips.iter().map(|c| c.id).eq(b.clips.iter().map(|c| c.id));
        let valid = same(&g.from, &session.doc);
        if down && valid {
            if p != g.last {
                drag(gui, session, &mut g, r, p, modifiers.alt);
                g.last = p;
            }
            gui.gesture = Some(g);
        } else if valid {
            release(gui, shared, session, &g);
        }
    }
    if resp.double_clicked() && gui.tool == Tool::Select {
        if let Some((id, _)) = hit {
            let target = gui.selection.clone();
            let target = if target.contains(&id) { target } else { HashSet::from([id]) };
            session.change(|doc| doc.correct(&target, 1.0, 0.0));
        }
    }

    if resp.hovered() || gui.gesture.is_some() {
        ui.ctx().set_cursor_icon(cursor(gui, hit));
    }
}

/// Decide what a press starts.
#[allow(clippy::too_many_arguments)]
fn press(gui: &mut Gui, session: &mut Session, shared: &Shared, r: Rect, p: Pos2, hit: Option<(NoteId, Part)>, add: bool, alt: bool) -> Action {
    match gui.tool {
        Tool::Draw => {
            let at = (gui.view.time(r, p.x), gui.view.midi(r, p.y));
            return Action::Draw { last: at, erase: alt };
        }
        Tool::Split => {
            if let Some((id, _)) = hit {
                split(session, id, gui.view.time(r, p.x));
            }
            return Action::Done;
        }
        _ => {}
    }
    let Some((id, part)) = hit else {
        if !add {
            gui.selection.clear();
            shared.seek_to(gui.view.time(r, p.x).max(0.0));
        }
        return Action::Select { keep: gui.selection.clone() };
    };
    if add {
        if !gui.selection.remove(&id) {
            gui.selection.insert(id);
        }
    } else if !gui.selection.contains(&id) {
        gui.selection = HashSet::from([id]);
    }
    match gui.tool {
        Tool::Select => Action::Press(part),
        _ => Action::Amount,
    }
}

fn split(session: &mut Session, id: NoteId, t: f64) {
    let Some(clip) = session.doc.clips.iter().find(|c| c.index_of(id).is_some()) else { return };
    let out = (t - clip.start_s()) * clip.sample_rate() as f64;
    let (at, clip_id) = (Warp::new(clip).to_src(out) as usize, clip.id);
    // Only an undo step if it worked: the cut may be too close to an end.
    if clip.clone().split(id, at).is_some() {
        session.change(|doc| {
            if let Some(clip) = doc.clips.iter_mut().find(|c| c.id == clip_id) {
                clip.split(id, at);
            }
        });
    }
}

fn drag(gui: &mut Gui, session: &mut Session, g: &mut Gesture, r: Rect, p: Pos2, alt: bool) {
    let moved = p - g.start;
    if let Action::Press(part) = g.action {
        if moved.length() < SLOP {
            return;
        }
        // The first direction decides, so a pitch change never nudges the timing.
        g.action = match part {
            Part::Start if moved.x.abs() >= moved.y.abs() => Action::Stretch { end: false },
            Part::End if moved.x.abs() >= moved.y.abs() => Action::Stretch { end: true },
            _ if moved.x.abs() > moved.y.abs() => Action::Time,
            _ => Action::Pitch,
        };
    }
    let selection = gui.selection.clone();
    match g.action.clone() {
        Action::Press(_) | Action::Done => {}
        Action::Pan => {
            let d = p - g.last;
            gui.view.left -= d.x as f64 / gui.view.zoom;
            gui.view.top += d.y / gui.view.row;
        }
        Action::Pitch => {
            let Some(grabbed) = g.note.and_then(|id| g.from.note(id)).map(|n| n.pitch()) else { return };
            let to = grabbed - moved.y / gui.view.row;
            let snap = if alt { Snap::Free } else { gui.snap };
            let delta = snap.apply(to, &g.from.tonality) - grabbed;
            g.apply(session, |doc, _| doc.edit(&selection, |n| n.shift = (n.shift + delta).clamp(-MAX_SHIFT, MAX_SHIFT)));
        }
        Action::Time => {
            let seconds = moved.x as f64 / gui.view.zoom;
            g.apply(session, |doc, from| {
                for (clip, from) in doc.clips.iter_mut().zip(&from.clips) {
                    let dx = (seconds * clip.sample_rate() as f64).round() as i64;
                    clip.move_notes(&from.notes, &selection, dx);
                }
            });
        }
        Action::Stretch { end } => {
            let Some(id) = g.note else { return };
            let seconds = moved.x as f64 / gui.view.zoom;
            g.apply(session, |doc, from| {
                for (clip, from) in doc.clips.iter_mut().zip(&from.clips) {
                    if let Some(n) = from.notes.iter().find(|n| n.id == id) {
                        let edge = if end { n.out_end } else { n.out_start };
                        let to = edge + (seconds * clip.sample_rate() as f64).round() as i64;
                        clip.move_edge(&from.notes, id, end, to);
                    }
                }
            });
        }
        Action::Amount => {
            let up = -moved.y;
            let tool = gui.tool;
            g.apply(session, |doc, _| doc.edit(&selection, |n| tool.adjust(n, up)));
        }
        Action::Select { keep } => {
            let area = Rect::from_two_pos(g.start, p);
            gui.selection = keep;
            for clip in &session.doc.clips {
                let x = |out: i64| gui.view.x(r, clip.start_s() + out as f64 / clip.sample_rate() as f64);
                let half = gui.view.row / 2.0;
                let inside = |n: &&Note| {
                    let y = gui.view.y(r, n.pitch());
                    area.intersects(Rect::from_x_y_ranges(x(n.out_start)..=x(n.out_end), y - half..=y + half))
                };
                gui.selection.extend(clip.notes.iter().filter(inside).map(|n| n.id));
            }
        }
        Action::Draw { last, erase } => {
            let at = (gui.view.time(r, p.x), gui.view.midi(r, p.y));
            g.prepare(session);
            for clip in &mut session.doc.clips {
                draw_pitch(clip, last, at, erase);
            }
            session.touch();
            g.action = Action::Draw { last: at, erase };
        }
    }
}

/// Draw a straight piece of pitch from `a` to `b` (song time, pitch), or rub it out.
fn draw_pitch(clip: &mut Clip, a: (f64, f32), b: (f64, f32), erase: bool) {
    let (a, b) = if a.0 <= b.0 { (a, b) } else { (b, a) };
    let warp = Warp::new(clip);
    let (rate, start) = (clip.sample_rate() as f64, clip.start_s());
    let hop = clip.source.analysis.track.hop;
    let frames = clip.source.analysis.track.frames();
    let frame = |t: f64| (warp.to_src((t - start) * rate) / hop as f64).round().max(0.0) as usize;
    let (fa, fb) = (frame(a.0), frame(b.0));
    for n in &mut clip.notes {
        let first = n.start / hop;
        let last = n.end.div_ceil(hop).min(frames);
        for f in fa.max(first)..(fb + 1).min(last) {
            if n.pen.is_empty() {
                if erase {
                    break;
                }
                n.pen = vec![None; last - first];
            }
            let x = if fb > fa { (f - fa) as f32 / (fb - fa) as f32 } else { 1.0 };
            let drawn = a.1 + (b.1 - a.1) * x - n.pitch();
            if let Some(p) = n.pen.get_mut(f - first) {
                *p = (!erase).then_some(drawn);
            }
        }
        if n.pen.iter().all(|p| p.is_none()) {
            n.pen.clear();
        }
    }
}

/// Play the note you just changed or clicked, if you want that.
fn release(gui: &Gui, shared: &Shared, session: &Session, g: &Gesture) {
    let heard = matches!(g.action, Action::Press(_) | Action::Pitch | Action::Time | Action::Stretch { .. } | Action::Amount);
    if !(gui.listen && heard) || shared.host_playing.load(Relaxed) {
        return;
    }
    for clip in &session.doc.clips {
        if let Some(n) = clip.notes.iter().find(|n| Some(n.id) == g.note) {
            let t = |out: i64| clip.start_s() + out as f64 / clip.sample_rate() as f64;
            shared.preview_when_ready(t(n.out_start), t(n.out_end));
        }
    }
}

fn cursor(gui: &Gui, hit: Option<(NoteId, Part)>) -> CursorIcon {
    if let Some(g) = &gui.gesture {
        match g.action {
            Action::Pan => return CursorIcon::Grabbing,
            Action::Time | Action::Stretch { .. } => return CursorIcon::ResizeHorizontal,
            Action::Pitch | Action::Amount => return CursorIcon::ResizeVertical,
            _ => {}
        }
    }
    match (gui.tool, hit) {
        (Tool::Draw | Tool::Split, _) => CursorIcon::Crosshair,
        (Tool::Select, Some((_, Part::Body))) => CursorIcon::Grab,
        (Tool::Select, Some(_)) => CursorIcon::ResizeHorizontal,
        (_, Some(_)) => CursorIcon::ResizeVertical,
        _ => CursorIcon::Default,
    }
}

// -- Drawing --

struct GridTime {
    at: f64,
    label: Option<String>,
}

/// Bar and beat lines that fit the zoom, or seconds when there's no song.
fn grid_times(view: &View, r: Rect, shared: &Shared) -> Vec<GridTime> {
    let (beat, origin, per_bar) = if super::STANDALONE {
        (1.0, 0.0, 5.0)
    } else {
        (60.0 / shared.tempo.load().max(1.0), shared.first_beat.load(), shared.beats_per_bar.load(Relaxed).max(1.0) as f64)
    };
    let bar_px = beat * per_bar * view.zoom;
    // Label every so many bars, so the numbers don't run together.
    let every = [1i64, 2, 4, 8, 16, 32, 64, 128].into_iter().find(|&n| bar_px * n as f64 >= 46.0).unwrap_or(256);
    let mut out = Vec::new();
    let first = ((view.left.max(0.0) - origin) / (beat * per_bar)).floor().max(0.0) as i64;
    for bar in (first - first % every).. {
        let at = origin + bar as f64 * beat * per_bar;
        if view.x(r, at) > r.right() || out.len() > 2000 {
            break;
        }
        if bar % every == 0 {
            let label = if super::STANDALONE {
                format!("{}:{:02}", at as i64 / 60, at as i64 % 60)
            } else {
                format!("{}", bar + 1)
            };
            out.push(GridTime { at, label: Some(label) });
        } else if bar_px >= 9.0 {
            out.push(GridTime { at, label: None });
        }
        if beat * view.zoom >= 13.0 {
            let beats = (1..per_bar.ceil() as i64).map(|b| GridTime { at: at + b as f64 * beat, label: None });
            out.extend(beats);
        }
    }
    out
}

fn visible_rows(view: &View, r: Rect) -> std::ops::RangeInclusive<i32> {
    view.midi(r, r.bottom()).floor() as i32..=view.top.ceil() as i32
}

fn draw_rows(p: &Painter, r: Rect, view: &View, doc: &Document) {
    gradient(p, r, &[LEAF_TOP, LEAF_BOTTOM]);
    let chromatic = doc.tonality.scale == Scale::Chromatic;
    for m in visible_rows(view, r) {
        let (top, bottom) = (view.y(r, m as f32 + 0.5), view.y(r, m as f32 - 0.5));
        let row = Rect::from_x_y_ranges(r.x_range(), top..=bottom);
        // Without a scale, show the black keys instead.
        let outside = if chromatic { is_black_key(m) } else { !doc.tonality.contains(m) };
        if outside {
            p.rect_filled(row, 0.0, ROW_OUT);
        } else if (m - doc.tonality.key).rem_euclid(12) == 0 {
            p.rect_filled(row, 0.0, ROW_ROOT);
        }
        p.hline(r.x_range(), bottom, Stroke::new(1.0, ROW_LINE));
    }
}

fn draw_clips(p: &Painter, r: Rect, gui: &Gui, doc: &Document) {
    for clip in &doc.clips {
        let (a, b) = (gui.view.x(r, clip.start_s()), gui.view.x(r, clip.end_s()));
        if b < r.left() || a > r.right() {
            continue;
        }
        let Some(drawn) = gui.drawn.clips.get(&clip.id) else { continue };
        for x in [a, b] {
            p.vline(x, r.y_range(), Stroke::new(1.0, ON_LEAF_DIM.gamma_multiply(0.5)));
        }
        let peak = clip.source.analysis.track.peak_rms().max(1e-6);
        for n in &clip.notes {
            draw_note(p, r, gui, doc, clip, drawn, n, peak);
        }
        draw_pitch_curves(p, r, gui, clip, drawn);
    }
}

/// How light falls on a note, from its top (-1) to its bottom (1): what to mix in, and how much.
const GLAZE: [(f32, Color32, f32); 5] = [
    (-1.0, Color32::WHITE, 0.15),
    (-0.5, Color32::WHITE, 0.7),
    (-0.1, Color32::WHITE, 0.0),
    (0.5, LEAF_TOP, 0.1),
    (1.0, LEAF_TOP, 0.42),
];

/// A note as a blob: as long as the note, as thick as it is loud.
#[allow(clippy::too_many_arguments)]
fn draw_note(p: &Painter, r: Rect, gui: &Gui, doc: &Document, clip: &Clip, drawn: &Drawn, n: &Note, peak: f32) {
    let view = &gui.view;
    let rate = clip.sample_rate() as f64;
    let x_of = |out: i64| view.x(r, clip.start_s() + out as f64 / rate);
    let (a, b) = (x_of(n.out_start), x_of(n.out_end));
    let y = view.y(r, n.pitch());
    if b < r.left() || a > r.right() || y < r.top() - view.row * 2.0 || y > r.bottom() + view.row * 2.0 {
        return;
    }
    let off = (n.pitch() - doc.tonality.nearest(n.pitch())).abs() * 2.0;
    let mut color = tuning_color(off);
    if n.muted {
        color = HISS;
    }
    let selected = gui.selection.contains(&n.id);
    let hovered = gui.hovered == Some(n.id);
    let track = &clip.source.analysis.track;
    let opacity = match (n.muted, selected || hovered) {
        (true, _) => 0.3,
        (_, true) => 1.0,
        _ => 0.93,
    };
    let (from, to) = (a.max(r.left() - 4.0), b.min(r.right() + 4.0));
    let steps = (((to - from) / 2.0).ceil() as usize).max(2);
    let mut points = Vec::with_capacity((steps + 1) * GLAZE.len());
    let (mut upper, mut lower) = (Vec::with_capacity(steps + 1), Vec::with_capacity(steps + 1));
    for i in 0..=steps {
        let x = from + (to - from) * i as f32 / steps as f32;
        let out = (view.time(r, x) - clip.start_s()) * rate;
        let frame = drawn.warp.to_src(out) / track.hop as f64;
        let nearest = frame.round() as usize;
        let sibilant = track.is_sibilant(nearest);
        let gain_db = n.gain_db + if sibilant { n.sibilants_db } else { 0.0 };
        let level = lerp_at(&track.rms, frame) / peak * 10f32.powf(gain_db / 20.0);
        // Round off the ends.
        let end = ((x - a).min(b - x) / 5.0).clamp(0.0, 1.0);
        let round = (1.0 - (1.0 - end) * (1.0 - end)).sqrt();
        let half = view.row * (0.10 + 0.52 * level.clamp(0.0, 1.5).sqrt()) * round;
        let (color, opacity) = match (sibilant, track.voiced.get(nearest)) {
            (true, _) => (HISS, opacity * 0.85),
            (_, Some(true)) => (color, opacity),
            // Unvoiced sound can't be tuned, so it's paler.
            _ => (color, opacity * 0.5),
        };
        points.extend(GLAZE.map(|(across, other, much)| (pos2(x, y + half * across), mix(color, other, much).gamma_multiply(opacity))));
        upper.push(pos2(x, y - half));
        lower.push(pos2(x, y + half));
    }
    if !n.muted {
        let mut shadow = Mesh::default();
        let below = upper.iter().zip(&lower).flat_map(|(a, b)| [*a, *b]).map(|q| (q + vec2(1.0, 3.0), Color32::from_black_alpha(60)));
        add_grid(&mut shadow, 2, below);
        p.add(Shape::mesh(shadow));
    }
    let mut mesh = Mesh::default();
    add_grid(&mut mesh, GLAZE.len(), points.into_iter());
    p.add(Shape::mesh(mesh));
    // The outline also smooths the mesh's hard edges.
    let outline = if selected { Stroke::new(2.4, SPROUT) } else { Stroke::new(1.0, mix(color, LEAF_TOP, 0.35)) };
    p.add(Shape::line(upper, outline));
    p.add(Shape::line(lower, outline));
    if n.is_edited() && b - a > 12.0 {
        bud(p, pos2(a + 3.0, y - view.row * 0.74), 10.0, SPROUT);
    }
}

/// The pitch you hear, over the pitch that was sung where they differ.
fn draw_pitch_curves(p: &Painter, r: Rect, gui: &Gui, clip: &Clip, drawn: &Drawn) {
    let view = &gui.view;
    let track = &clip.source.analysis.track;
    let rate = clip.sample_rate() as f64;
    let seconds = |f: usize, edited: bool| {
        let src = (f * track.hop) as f64;
        clip.start_s() + if edited { drawn.warp.to_out(src) } else { src } / rate
    };
    // No more than about a point per pixel.
    let step = ((rate / track.hop as f64 / view.zoom) as usize).max(1);
    let notes: Vec<(usize, usize, bool)> =
        clip.notes.iter().map(|n| (n.start / track.hop, n.end.div_ceil(track.hop), n.is_edited())).collect();
    for (start, end) in track.voiced_runs() {
        if seconds(end, true).max(seconds(end, false)) < view.left || seconds(start, true).min(seconds(start, false)) > view.time(r, r.right()) {
            continue;
        }
        let points = |from: usize, to: usize, edited: bool| -> Vec<Pos2> {
            (from..to)
                .step_by(step)
                .map(|f| {
                    let shift = if edited { drawn.curves.shift[f] } else { 0.0 };
                    pos2(view.x(r, seconds(f, edited)), view.y(r, track.midi[f] + shift))
                })
                .collect()
        };
        if gui.show_original {
            for &(a, b, edited) in notes.iter().filter(|n| n.0 < end && n.1 > start) {
                if edited {
                    p.add(Shape::line(points(a.max(start), b.min(end), false), Stroke::new(1.4, SUNG.gamma_multiply(0.9))));
                }
            }
        }
        let line = points(start, end, true);
        // A light halo keeps it readable on top of the notes.
        p.add(Shape::line(line.clone(), Stroke::new(3.8, BELL.gamma_multiply(0.85))));
        p.add(Shape::line(line, Stroke::new(1.6, LEAF_DEEP)));
    }
}

fn draw_capture(p: &Painter, r: Rect, gui: &Gui, shared: &Shared) {
    let live = lock(&shared.live);
    if live.peaks.is_empty() {
        return;
    }
    let y = r.center().y;
    let width = ((Live::STEP_S * gui.view.zoom) as f32).max(1.0);
    for (i, peak) in live.peaks.iter().enumerate() {
        let x = gui.view.x(r, live.start_s + i as f64 * Live::STEP_S);
        if (r.left() - width..r.right()).contains(&x) {
            let half = 1.0 + peak.min(1.0).sqrt() * r.height() * 0.22;
            p.rect_filled(Rect::from_x_y_ranges(x..=x + width, y - half..=y + half), 0.0, mix(BERRY, SUN, 0.25));
        }
    }
}

fn draw_overlays(ui: &Ui, p: &Painter, r: Rect, gui: &Gui) {
    if let Some(Gesture { action: Action::Select { .. }, start, last, .. }) = &gui.gesture {
        let area = Rect::from_two_pos(*start, *last);
        p.rect_filled(area, 0.0, SPROUT.gamma_multiply(0.12));
        p.rect_stroke(area, 0.0, Stroke::new(1.0, SPROUT), nih_plug_egui::egui::StrokeKind::Inside);
    }
    let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|q| r.contains(*q));
    if let (Tool::Split, Some(q), Some(_)) = (gui.tool, pointer, gui.hovered) {
        let reach = gui.view.row * 1.2;
        p.vline(q.x, q.y - reach..=q.y + reach, Stroke::new(2.0, BERRY));
    }
}

fn draw_playhead(p: &Painter, r: Rect, view: &View, shared: &Shared) {
    let x = view.x(r, shared.position_s());
    p.vline(x, r.y_range(), Stroke::new(5.0, SUN.gamma_multiply(0.18)));
    p.vline(x, r.y_range(), Stroke::new(1.4, SUN));
}

fn draw_ruler(ui: &Ui, areas: &Areas, gui: &Gui, shared: &Shared, times: &[GridTime]) {
    let r = areas.ruler;
    let p = ui.painter().with_clip_rect(r);
    p.rect_filled(r, 0.0, LEAF_DEEP);
    for t in times {
        let x = gui.view.x(areas.canvas, t.at);
        if let Some(label) = &t.label {
            p.vline(x, r.y_range(), Stroke::new(1.0, BAR_LINE));
            p.text(pos2(x + 5.0, r.center().y), Align2::LEFT_CENTER, label, medium(10.5), ON_LEAF_DIM);
        }
    }
    let x = gui.view.x(areas.canvas, shared.position_s());
    let points = vec![pos2(x - 5.5, r.bottom() - 9.0), pos2(x + 5.5, r.bottom() - 9.0), pos2(x, r.bottom())];
    p.add(Shape::convex_polygon(points, SUN, Stroke::NONE));
}

fn draw_keys(ui: &Ui, areas: &Areas, gui: &Gui, doc: &Document) {
    let r = areas.keys;
    ui.painter().rect_filled(Rect::from_min_max(pos2(r.left(), areas.ruler.top()), r.right_top()), 0.0, LEAF_DEEP);
    let p = ui.painter().with_clip_rect(r);
    let view = &gui.view;
    p.rect_filled(r, 0.0, FRAME_LIGHT);
    let hovered = gui.hovered.and_then(|id| doc.note(id)).map(|n| n.pitch().round() as i32);
    for m in visible_rows(view, r) {
        let key = Rect::from_x_y_ranges(r.x_range(), view.y(r, m as f32 + 0.5)..=view.y(r, m as f32 - 0.5));
        let black = is_black_key(m);
        if black {
            p.rect_filled(key.with_max_x(r.left() + KEYS_W * 0.6), 0.0, LEAF_DEEP);
        } else if matches!(m.rem_euclid(12), 0 | 5) {
            p.hline(r.x_range(), key.bottom(), Stroke::new(1.0, FRAME_LINE));
        }
        if hovered == Some(m) {
            p.rect_filled(key, 0.0, SPROUT);
        }
        // Every C, and more when there's room.
        let is_c = m.rem_euclid(12) == 0;
        if is_c || hovered == Some(m) || (view.row >= 14.0 && !black) {
            let color = if is_c || hovered == Some(m) { TEXT } else { TEXT_DIM };
            let font = if is_c { bold(10.5) } else { medium(10.0) };
            p.text(pos2(r.right() - 6.0, key.center().y), Align2::RIGHT_CENTER, note_name(m), font, color);
        }
    }
    p.vline(r.right(), r.y_range(), Stroke::new(1.0, LEAF_DEEP));
}

/// The whole song at a glance. Click or drag to go somewhere.
pub fn overview(ui: &mut Ui, r: Rect, canvas: Rect, gui: &mut Gui, shared: &Shared, doc: &Document) {
    let resp = ui.interact(r, ui.id().with("overview"), Sense::click_and_drag());
    let p = ui.painter().with_clip_rect(r);
    pill(&p, r.shrink(0.5), LEAF_DEEP, LEAF_BOTTOM, LEAF_DEEP);
    let r = r.shrink2(vec2(r.height() / 2.0, 0.0));
    let Some((start, end)) = doc.span() else { return };
    let (start, length) = (start.min(gui.view.left.max(0.0)), (end - start.min(gui.view.left.max(0.0))).max(1.0));
    let x = |t: f64| r.left() + ((t - start) / length) as f32 * r.width();
    for clip in &doc.clips {
        let track = &clip.source.analysis.track;
        let peak = track.peak_rms().max(1e-6);
        let (a, b) = (x(clip.start_s()), x(clip.end_s()));
        let per_px = track.frames() as f32 / (b - a).max(1.0);
        for i in 0..((b - a) as usize).max(1) {
            let from = (i as f32 * per_px) as usize;
            let to = (((i + 1) as f32 * per_px) as usize).clamp(from + 1, track.frames().max(from + 1));
            let level = track.rms.get(from..to).unwrap_or_default().iter().copied().fold(0.0, f32::max) / peak;
            let half = 0.5 + level.sqrt() * (r.height() / 2.0 - 4.0);
            p.vline(a + i as f32 + 0.5, r.center().y - half..=r.center().y + half, Stroke::new(1.0, mix(BELL, ACCENT, 0.35)));
        }
    }
    let width = canvas.width() as f64 / gui.view.zoom;
    let window = Rect::from_x_y_ranges(x(gui.view.left)..=x(gui.view.left + width), r.y_range()).intersect(r);
    p.rect_filled(window, 6.0, Color32::from_white_alpha(22));
    p.rect_stroke(window, 6.0, Stroke::new(1.0, ON_LEAF_DIM), nih_plug_egui::egui::StrokeKind::Inside);
    p.vline(x(shared.position_s()), r.y_range(), Stroke::new(1.4, SUN));
    if let Some(q) = resp.interact_pointer_pos() {
        gui.view.left = start + ((q.x - r.left()) / r.width()) as f64 * length - width / 2.0;
    }
}

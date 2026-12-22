//! The few controls the editor needs, drawn straight onto given rectangles.

use super::flora::pill;
use super::style::*;
use nih_plug_egui::egui::{
    pos2, vec2, Align2, Color32, CursorIcon, FontId, Painter, Pos2, Rect, Response, Sense, Stroke, Ui,
};

pub const HEIGHT: f32 = 28.0;
const PAD: f32 = 11.0;

/// Lays controls out from left to right.
pub struct Row<'a> {
    pub ui: &'a mut Ui,
    pub x: f32,
    /// Top of the controls.
    pub y: f32,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Look {
    Plain,
    /// Switched on.
    On(Color32),
    /// Just the text, as part of something else.
    Bare,
    /// Can't be used now.
    Off,
}

impl Row<'_> {
    pub fn gap(&mut self, width: f32) {
        self.x += width;
    }

    fn take(&mut self, width: f32) -> Rect {
        let r = Rect::from_min_size(pos2(self.x, self.y), vec2(width, HEIGHT));
        self.x += width + 5.0;
        r
    }

    pub fn label(&mut self, text: &str) {
        let width = text_width(self.ui, text, medium(12.0));
        let r = Rect::from_min_size(pos2(self.x, self.y), vec2(width, HEIGHT));
        self.ui.painter().text(r.left_center(), Align2::LEFT_CENTER, text, medium(12.0), TEXT_DIM);
        self.x += width + 8.0;
    }

    pub fn button(&mut self, text: &str, look: Look) -> Response {
        let width = text_width(self.ui, text, bold(12.0)) + 2.0 * PAD;
        let r = self.take(width);
        button(self.ui, r, text, look)
    }

    /// A button with a shape in front of the text, or just the shape.
    pub fn icon_button(&mut self, icon: Icon, text: &str, look: Look) -> Response {
        let text_w = if text.is_empty() { 0.0 } else { text_width(self.ui, text, bold(12.0)) + 7.0 };
        let r = self.take(text_w + 12.0 + 2.0 * PAD);
        let resp = button(self.ui, r, "", look);
        let color = foreground(look, resp.hovered());
        let icon_color = if icon == Icon::Dot && look == Look::Plain { BERRY } else { color };
        icon.draw(self.ui, pos2(r.left() + PAD + 6.0, r.center().y), icon_color);
        self.ui.painter().text(pos2(r.right() - PAD, r.center().y), Align2::RIGHT_CENTER, text, bold(12.0), color);
        resp
    }

    /// A switch with a lamp that's lit when it's on.
    pub fn toggle(&mut self, text: &str, on: bool) -> Response {
        self.icon_button(Icon::Lamp(on), text, Look::Plain)
    }

    /// Choices side by side, of which one is on. Each comes with a tooltip. Returns the one that
    /// was clicked.
    pub fn choice(&mut self, items: &[(&str, String)], on: usize) -> Option<usize> {
        let widths: Vec<f32> = items.iter().map(|i| text_width(self.ui, i.0, bold(12.0)) + 2.0 * PAD).collect();
        let r = self.take(widths.iter().sum());
        well(self.ui.painter(), r);
        let (mut x, mut clicked) = (r.left(), None);
        for (i, ((text, tip), width)) in items.iter().zip(widths).enumerate() {
            let part = Rect::from_min_size(pos2(x, r.top()), vec2(width, HEIGHT));
            let look = if i == on { Look::On(ACCENT) } else { Look::Bare };
            if button(self.ui, part, text, look).on_hover_text(tip).clicked() {
                clicked = Some(i);
            }
            x += width;
        }
        clicked
    }

    /// `‹ value ›`. Returns which way it was stepped, by clicking a side or scrolling over it.
    pub fn stepper(&mut self, id: &str, text: &str, width: f32) -> (i32, Response) {
        let r = self.take(width);
        let resp = self.ui.interact(r, self.ui.id().with(id), Sense::click());
        let painter = self.ui.painter();
        well(painter, r);
        painter.text(r.center(), Align2::CENTER_CENTER, text, bold(12.0), TEXT);
        let right = resp.hover_pos().is_some_and(|p| p.x > r.center().x);
        for (dir, x) in [(-1.0, r.left() + 11.0), (1.0, r.right() - 11.0)] {
            let hot = resp.hovered() && right == (dir > 0.0);
            let c = pos2(x, r.center().y);
            let points = vec![c + vec2(-dir * 2.0, -4.0), c + vec2(dir * 2.0, 0.0), c + vec2(-dir * 2.0, 4.0)];
            let line = Stroke::new(1.5, if hot { TEXT } else { TEXT_DIM });
            painter.add(nih_plug_egui::egui::Shape::line(points, line));
        }
        let mut step = 0;
        if resp.clicked() {
            step = if right { 1 } else { -1 };
        }
        if resp.hovered() {
            self.ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            step += wheel_steps(self.ui);
        }
        (step, resp)
    }
}

/// Notches the mouse wheel turned this frame: up is positive.
pub fn wheel_steps(ui: &Ui) -> i32 {
    ui.input(|i| {
        i.events
            .iter()
            .filter_map(|e| match e {
                nih_plug_egui::egui::Event::MouseWheel { delta, .. } if delta.y != 0.0 => Some(delta.y.signum() as i32),
                _ => None,
            })
            .sum()
    })
}

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Dot,
    Lamp(bool),
    Play,
    Stop,
    Undo,
    Redo,
}

impl Icon {
    fn draw(self, ui: &Ui, c: Pos2, color: Color32) {
        use nih_plug_egui::egui::Shape;
        let p = ui.painter();
        match self {
            Icon::Dot => {
                p.circle_filled(c, 5.0, color);
            }
            Icon::Lamp(false) => {
                p.circle(c, 4.0, GROOVE, Stroke::new(1.0, FRAME_LINE));
            }
            Icon::Lamp(true) => {
                p.circle_filled(c, 6.5, SPROUT.gamma_multiply(0.45));
                p.circle(c, 4.0, mix(SPROUT, ACCENT, 0.35), Stroke::new(1.0, ACCENT));
                p.circle_filled(c - vec2(1.0, 1.3), 1.4, Color32::from_white_alpha(210));
            }
            Icon::Play => {
                let points = vec![c + vec2(-4.0, -5.5), c + vec2(6.0, 0.0), c + vec2(-4.0, 5.5)];
                p.add(Shape::convex_polygon(points, color, Stroke::NONE));
            }
            Icon::Stop => {
                p.rect_filled(Rect::from_center_size(c, vec2(10.0, 10.0)), 1.5, color);
            }
            Icon::Undo | Icon::Redo => {
                let s = if self == Icon::Undo { 1.0 } else { -1.0 };
                let at = |x: f32, y: f32| c + vec2(x * s, y);
                // An arrow that turns back on itself.
                let mut curve = vec![at(-5.0, -2.0), at(1.5, -2.0)];
                curve.extend((0..=8).map(|i| {
                    let a = (i as f32 / 8.0 - 0.5) * std::f32::consts::PI;
                    at(1.5 + 3.5 * a.cos(), 1.5 + 3.5 * a.sin())
                }));
                curve.push(at(-2.0, 5.0));
                p.add(Shape::line(curve, Stroke::new(1.6, color)));
                p.add(Shape::line(vec![at(-2.0, -5.0), at(-5.0, -2.0), at(-2.0, 1.0)], Stroke::new(1.6, color)));
            }
        }
    }
}

pub fn text_width(ui: &Ui, text: &str, font: FontId) -> f32 {
    ui.painter().layout_no_wrap(text.to_owned(), font, TEXT).size().x
}

fn foreground(look: Look, hovered: bool) -> Color32 {
    match look {
        Look::Off => TEXT_OFF,
        Look::On(_) => Color32::WHITE,
        Look::Plain | Look::Bare if hovered => ACCENT,
        Look::Plain => TEXT,
        Look::Bare => TEXT_DIM,
    }
}

/// Something to put things in: a pill pressed into the frame.
fn well(p: &Painter, r: Rect) {
    pill(p, r.translate(vec2(0.0, 1.0)), Color32::WHITE, Color32::WHITE, Color32::WHITE);
    pill(p, r, GROOVE, mix(GROOVE, FRAME, 0.75), FRAME_LINE);
}

pub fn button(ui: &mut Ui, r: Rect, text: &str, look: Look) -> Response {
    // Positions are stable, so they can tell buttons apart.
    let id = ui.id().with(("button", r.left() as i32, r.top() as i32));
    let sense = if look == Look::Off { Sense::hover() } else { Sense::click() };
    let resp = ui.interact(r, id, sense);
    let hovered = resp.hovered() && look != Look::Off;
    let pressed = resp.is_pointer_button_down_on();
    let p = ui.painter();
    match look {
        Look::On(c) => {
            let c = if pressed { mix(c, LEAF_DEEP, 0.2) } else { mix(c, Color32::WHITE, if hovered { 0.08 } else { 0.0 }) };
            pill(p, r, mix(c, Color32::WHITE, 0.12), c, mix(c, LEAF_DEEP, 0.4));
            // Light from above, as on glass.
            let gloss = Rect::from_min_max(r.min + vec2(5.0, 2.0), pos2(r.right() - 5.0, r.top() + r.height() * 0.42));
            pill(p, gloss, Color32::from_white_alpha(46), Color32::from_white_alpha(8), Color32::TRANSPARENT);
        }
        Look::Plain => {
            pill(p, r.translate(vec2(0.0, 1.5)), FRAME_LINE, FRAME_LINE, FRAME_LINE.gamma_multiply(0.6));
            let (top, bottom) = if pressed { (GROOVE, FRAME) } else { (Color32::WHITE, if hovered { FRAME_LIGHT } else { FRAME_SHADE }) };
            pill(p, r, top, bottom, if hovered { ACCENT } else { FRAME_LINE });
        }
        Look::Off => pill(p, r, FRAME, FRAME, FRAME_SHADE),
        Look::Bare => {}
    }
    p.text(r.center(), Align2::CENTER_CENTER, text, bold(12.0), foreground(look, hovered));
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp
}

/// What a slider shows and where it can go.
pub struct Slider<'a> {
    pub label: &'a str,
    /// `None` if there's nothing to adjust.
    pub value: Option<f32>,
    pub min: f32,
    pub max: f32,
    /// Where a double-click goes.
    pub home: f32,
    /// Where the bar starts.
    pub from: f32,
    pub text: String,
}

/// Drag anywhere on it (Shift: fine), scroll, or double-click to reset. Returns the new value when
/// it changes.
pub fn slider(ui: &mut Ui, r: Rect, s: Slider) -> (Option<f32>, Response) {
    let id = ui.id().with(("slider", s.label));
    let sense = if s.value.is_some() { Sense::click_and_drag() } else { Sense::hover() };
    let resp = ui.interact(r, id, sense);
    let (dim, strong) = if s.value.is_some() { (TEXT_DIM, TEXT) } else { (TEXT_OFF, TEXT_OFF) };
    let painter = ui.painter();
    painter.text(r.left_top() + vec2(0.0, 1.0), Align2::LEFT_TOP, s.label, medium(11.5), dim);
    painter.text(r.right_top() + vec2(0.0, 1.0), Align2::RIGHT_TOP, &s.text, bold(11.5), strong);

    let track = Rect::from_min_max(pos2(r.left(), r.bottom() - 11.0), pos2(r.right(), r.bottom() - 5.0));
    let x = |v: f32| track.left() + track.width() * ((v - s.min) / (s.max - s.min)).clamp(0.0, 1.0);
    let Some(value) = s.value else {
        pill(painter, track, FRAME_SHADE, FRAME_SHADE, FRAME_SHADE);
        return (None, resp);
    };
    pill(painter, track.translate(vec2(0.0, 1.0)), Color32::WHITE, Color32::WHITE, Color32::WHITE);
    pill(painter, track, mix(GROOVE, FRAME_LINE, 0.6), GROOVE, FRAME_LINE);
    let (a, b) = (x(s.from).min(x(value)), x(s.from).max(x(value)));
    if b - a > 1.0 {
        let fill = Rect::from_x_y_ranges(a..=b, track.y_range());
        pill(painter, fill, mix(ACCENT, SPROUT, 0.55), ACCENT, mix(ACCENT, LEAF_DEEP, 0.3));
    }
    let hot = resp.hovered() || resp.dragged();
    let (thumb, radius) = (pos2(x(value), track.center().y), if hot { 7.5 } else { 6.5 });
    painter.circle_filled(thumb + vec2(0.0, 1.5), radius + 0.5, Color32::from_black_alpha(35));
    let pearl = Rect::from_center_size(thumb, vec2(radius, radius) * 2.0);
    pill(painter, pearl, Color32::WHITE, GROOVE, if hot { ACCENT } else { mix(FRAME_LINE, TEXT_DIM, 0.45) });
    painter.circle_filled(thumb - vec2(1.6, 2.2), radius * 0.28, Color32::WHITE);

    let mut new = None;
    if resp.double_clicked() {
        new = Some(s.home);
    } else if resp.dragged() {
        // Keep the exact value while dragging, as the shown one may be rounded or clamped.
        let fine = if ui.input(|i| i.modifiers.shift) { 0.1 } else { 1.0 };
        let from = ui.data(|d| d.get_temp::<f32>(id)).filter(|_| !resp.drag_started()).unwrap_or(value);
        let v = (from + resp.drag_delta().x * fine * (s.max - s.min) / track.width()).clamp(s.min, s.max);
        ui.data_mut(|d| d.insert_temp(id, v));
        new = Some(v);
    } else if resp.hovered() {
        let steps = wheel_steps(ui);
        if steps != 0 {
            new = Some((value + steps as f32 * (s.max - s.min) / 50.0).clamp(s.min, s.max));
        }
    }
    if hot {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    (new.filter(|&v| v != value), resp)
}

//! The window: a toolbar, an overview of the song, the piano roll ([`roll`]) and an inspector for
//! the selected notes.

mod roll;
mod style;
mod widgets;

use crate::io;
use crate::model::{Note, NoteId};
use crate::params::PitchCorrectParams;
use crate::shared::{Session, Shared};
use crate::theory::{note_name, Scale, Tonality, KEY_NAMES};
use nih_plug::prelude::*;
use nih_plug_egui::egui::{self, pos2, vec2, Align2, Id, Key, LayerId, Order, Rect, Stroke, Ui};
use nih_plug_egui::resizable_window::ResizableWindow;
use nih_plug_egui::{create_egui_editor, EguiState};
use roll::{Areas, DrawnClips, Gesture, View, MAX_SHIFT};
use std::collections::HashSet;
use std::sync::atomic::Ordering::{Relaxed, SeqCst};
use std::sync::Arc;
use std::time::Duration;
use style::*;
use widgets::{button, slider, Icon, Look, Row, Slider};

const WIDTH: u32 = 1180;
const HEIGHT: u32 = 720;
const MIN_WIDTH: f32 = 1040.0;
const MIN_HEIGHT: f32 = 520.0;
const BAR_H: f32 = 42.0;
const OVERVIEW_H: f32 = 34.0;
const INSPECTOR_H: f32 = 104.0;
const STATUS_H: f32 = 22.0;
/// Redraw at least this often, for the playhead and messages.
const IDLE_FRAME: Duration = Duration::from_millis(50);

/// Built as a desktop app instead of a plugin.
const STANDALONE: bool = cfg!(feature = "standalone");

pub fn default_state() -> Arc<EguiState> {
    EguiState::from_size(WIDTH, HEIGHT)
}

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Select,
    Draw,
    Vibrato,
    Drift,
    Formant,
    Gain,
    Split,
}

impl Tool {
    const ALL: [(Tool, Key); 7] = [
        (Tool::Select, Key::Num1),
        (Tool::Draw, Key::Num2),
        (Tool::Vibrato, Key::Num3),
        (Tool::Drift, Key::Num4),
        (Tool::Formant, Key::Num5),
        (Tool::Gain, Key::Num6),
        (Tool::Split, Key::Num7),
    ];

    fn name(self) -> &'static str {
        match self {
            Tool::Select => "Move",
            Tool::Draw => "Draw",
            Tool::Vibrato => "Vibrato",
            Tool::Drift => "Drift",
            Tool::Formant => "Formant",
            Tool::Gain => "Gain",
            Tool::Split => "Split",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Tool::Select => "Drag a note up or down to change its pitch (Alt: no snapping), sideways to move it, by its ends to stretch it. Double-click: nearest scale note.",
            Tool::Draw => "Draw the pitch you want over the notes. Alt-drag rubs it out.",
            Tool::Vibrato => "Drag a note up for more vibrato, down for less.",
            Tool::Drift => "Drag a note down to steady its slow wander in pitch, up to exaggerate it.",
            Tool::Formant => "Drag a note up for a smaller, brighter voice, down for a bigger, darker one.",
            Tool::Gain => "Drag a note up or down to change its volume.",
            Tool::Split => "Click a note to cut it in two. To join notes, select them and press Join.",
        }
    }

    /// What dragging a note up by `up` pixels does, for the tools that change an amount.
    fn adjust(self, n: &mut Note, up: f32) {
        match self {
            Tool::Vibrato => n.vibrato = (n.vibrato + up * 0.01).clamp(0.0, 3.0),
            Tool::Drift => n.drift = (n.drift + up * 0.01).clamp(0.0, 2.0),
            Tool::Formant => n.formant = (n.formant + up * 0.05).clamp(-12.0, 12.0),
            Tool::Gain => n.gain_db = (n.gain_db + up * 0.1).clamp(-40.0, 12.0),
            Tool::Select | Tool::Draw | Tool::Split => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Snap {
    Scale,
    Semitone,
    Free,
}

impl Snap {
    const ALL: [(Snap, &'static str); 3] = [(Snap::Scale, "Scale"), (Snap::Semitone, "Semitone"), (Snap::Free, "Free")];

    fn apply(self, midi: f32, tonality: &Tonality) -> f32 {
        match self {
            Snap::Scale => tonality.nearest(midi),
            Snap::Semitone => midi.round(),
            Snap::Free => midi,
        }
    }
}

/// What the editor remembers while the plugin is loaded. None of it is part of the project.
struct Gui {
    view: View,
    tool: Tool,
    snap: Snap,
    selection: HashSet<NoteId>,
    hovered: Option<NoteId>,
    gesture: Option<Gesture>,
    /// The inspector control being dragged, so a drag is one undo step.
    adjusting: Option<Id>,
    /// Play notes when they're clicked or changed.
    listen: bool,
    show_original: bool,
    follow: bool,
    /// For "Correct": how far to pull notes, and how much of their drift to take out.
    strength: f32,
    steady: f32,
    drawn: DrawnClips,
    /// Clips seen so far, to notice new ones.
    known: HashSet<u64>,
}

impl Default for Gui {
    fn default() -> Self {
        Self {
            view: View::default(),
            tool: Tool::Select,
            snap: Snap::Scale,
            selection: HashSet::new(),
            hovered: None,
            gesture: None,
            adjusting: None,
            listen: true,
            show_original: true,
            follow: true,
            strength: 1.0,
            steady: 0.0,
            drawn: DrawnClips::default(),
            known: HashSet::new(),
        }
    }
}

pub fn create(params: Arc<PitchCorrectParams>) -> Option<Box<dyn Editor>> {
    let state = params.editor_state.clone();
    create_egui_editor(
        state.clone(),
        Gui::default(),
        {
            let params = params.clone();
            move |ctx, _| {
                install_fonts(ctx);
                ctx.set_visuals(egui::Visuals::dark());
                open_from_environment(&params.shared);
            }
        },
        move |ctx, setter, gui| {
            ResizableWindow::new("pitch-correct-resize").min_size(vec2(MIN_WIDTH, MIN_HEIGHT)).show(ctx, &state, |ui| {
                // Drawn on a layer of its own, above the resize corner's.
                let layer = LayerId::new(Order::Middle, Id::new("pitch-correct"));
                let rect = ctx.screen_rect();
                let mut ui = ui.new_child(egui::UiBuilder::new().layer_id(layer).max_rect(rect));
                ui.set_clip_rect(rect);
                if frame(&mut ui, gui, &params) {
                    setter.begin_set_parameter(&params.bypass);
                    setter.set_parameter(&params.bypass, !params.bypass.value());
                    setter.end_set_parameter(&params.bypass);
                }
            });
            let moving = params.shared.host_playing.load(Relaxed) || params.shared.audition.load(Relaxed);
            if moving || gui.gesture.is_some() {
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(IDLE_FRAME);
            }
        },
    )
}

/// `PITCH_CORRECT_OPEN=vocal.wav` opens a file along with the standalone app.
fn open_from_environment(shared: &Arc<Shared>) {
    let Some(path) = std::env::var_os("PITCH_CORRECT_OPEN").filter(|_| STANDALONE) else { return };
    let shared = shared.clone();
    std::thread::spawn(move || {
        io::import(&shared, path.as_ref(), 0.0);
        #[cfg(debug_assertions)]
        if std::env::var_os("PITCH_CORRECT_PREVIEW").is_some() {
            preview_edits(&shared);
        }
    });
}

/// `PITCH_CORRECT_PREVIEW=1` (debug builds) makes one of every kind of edit, for screenshots.
#[cfg(debug_assertions)]
fn preview_edits(shared: &Shared) {
    shared.session().change(|doc| {
        let Some(clip) = doc.clips.first_mut() else { return };
        let all: Vec<NoteId> = clip.notes.iter().map(|n| n.id).collect();
        for (i, n) in clip.notes.iter_mut().enumerate() {
            match i {
                1 => n.shift = 2.0,
                2 => n.muted = true,
                4 => (n.vibrato, n.drift) = (0.0, 0.0),
                5 => n.gain_db = 6.0,
                8 => n.pen = (0..(n.end - n.start) / 240).map(|f| (f > 40).then_some((f as f32 * 0.1).sin())).collect(),
                _ => {}
            }
        }
        if let Some(&id) = all.get(6) {
            let from = clip.notes.clone();
            clip.move_notes(&from, &HashSet::from([id]), 4_000);
        }
    });
}

/// Where everything goes.
struct Layout {
    file_bar: Rect,
    tool_bar: Rect,
    overview: Rect,
    roll: Areas,
    inspector: Rect,
    status: Rect,
}

impl Layout {
    fn new(r: Rect) -> Self {
        let strip = |top: f32, height: f32| Rect::from_min_size(pos2(r.left(), top), vec2(r.width(), height));
        let file_bar = strip(r.top(), BAR_H);
        let tool_bar = strip(file_bar.bottom(), BAR_H - 4.0);
        let overview = strip(tool_bar.bottom(), OVERVIEW_H);
        let status = strip(r.bottom() - STATUS_H, STATUS_H);
        let inspector = strip(status.top() - INSPECTOR_H, INSPECTOR_H);
        let roll = Areas::new(Rect::from_min_max(overview.left_bottom(), inspector.right_top()));
        Self { file_bar, tool_bar, overview, roll, inspector, status }
    }
}

/// Draw the whole window. Returns whether to switch between the original and the edited vocal: the
/// host may react to that by saving our state right away, which needs the session we're holding.
#[must_use]
fn frame(ui: &mut Ui, gui: &mut Gui, params: &PitchCorrectParams) -> bool {
    let r = ui.max_rect();
    let shared = &params.shared;
    let layout = Layout::new(r);
    let canvas = layout.roll.canvas;

    ui.painter().rect_filled(r, 0.0, FRAME);
    let session = &mut *shared.session();
    keep_up(gui, shared, session, canvas);
    keys(ui, gui, shared, session, canvas);
    roll::show(ui, &layout.roll, gui, shared, session);
    roll::overview(ui, layout.overview.shrink2(vec2(10.0, 3.0)), canvas, gui, shared, &session.doc);
    let switch_bypass = show_file_bar(ui, layout.file_bar, gui, params, session);
    show_tool_bar(ui, layout.tool_bar, gui, session, canvas);
    show_inspector(ui, layout.inspector, gui, session);
    show_status(ui, layout.status, gui, shared);
    if session.doc.clips.is_empty() {
        show_welcome(ui, canvas, shared);
    }
    if !ui.input(|i| i.pointer.any_down()) {
        gui.adjusting = None;
    }
    switch_bypass
}

/// React to what happened since the last frame: new recordings, undone notes, a moving playhead.
fn keep_up(gui: &mut Gui, shared: &Shared, session: &Session, canvas: Rect) {
    let doc = &session.doc;
    let size = (canvas.width(), canvas.height());
    let on_screen = |gui: &Gui, a: f64, b: f64| b > gui.view.left && a < gui.view.left + size.0 as f64 / gui.view.zoom;
    let new = doc.clips.iter().find(|c| !gui.known.contains(&c.id));
    if let Some(span) = new.map(|c| (c.start_s(), c.end_s())) {
        if gui.known.is_empty() || !on_screen(gui, span.0, span.1) {
            gui.view.fit(size, span, doc);
        }
    }
    gui.known = doc.clips.iter().map(|c| c.id).collect();
    gui.selection.retain(|&id| doc.note(id).is_some());

    let playing = shared.host_playing.load(Relaxed) || shared.audition.load(Relaxed);
    if gui.follow && playing && gui.gesture.is_none() {
        let width = size.0 as f64 / gui.view.zoom;
        let at = shared.position_s();
        if at < gui.view.left || at > gui.view.left + width * 0.92 {
            gui.view.left = at - width * 0.08;
        }
    }
}

fn keys(ui: &Ui, gui: &mut Gui, shared: &Shared, session: &mut Session, canvas: Rect) {
    if gui.gesture.is_some() {
        return;
    }
    let (pressed, m) = ui.input(|i| {
        let pressed: Vec<Key> = i
            .events
            .iter()
            .filter_map(|e| match e {
                egui::Event::Key { key, pressed: true, .. } => Some(*key),
                _ => None,
            })
            .collect();
        (pressed, i.modifiers)
    });
    for key in pressed {
        match key {
            Key::Z if m.command && m.shift => session.redo(),
            Key::Y if m.command => session.redo(),
            Key::Z if m.command => session.undo(),
            Key::A if m.command => gui.selection = session.doc.notes().map(|n| n.id).collect(),
            _ if m.command => {}
            Key::Escape => gui.selection.clear(),
            Key::Space => toggle_play(shared, session),
            Key::F => fit(gui, session, canvas),
            Key::M => mute(gui, session),
            Key::J => join(gui, session),
            Key::ArrowUp | Key::ArrowDown if !gui.selection.is_empty() => {
                let step = if m.shift { 12.0 } else if m.alt { 0.1 } else { 1.0 };
                let step = if key == Key::ArrowUp { step } else { -step };
                session.change(|doc| {
                    doc.edit(&gui.selection, |n| n.shift = (n.shift + step).clamp(-MAX_SHIFT, MAX_SHIFT));
                });
            }
            _ => {
                if let Some((tool, _)) = Tool::ALL.into_iter().find(|t| t.1 == key) {
                    gui.tool = tool;
                }
            }
        }
    }
}

fn toggle_play(shared: &Shared, session: &Session) {
    if shared.audition.load(SeqCst) {
        shared.stop();
        return;
    }
    let at = shared.position_s();
    let start = match session.doc.span() {
        // Nothing to hear from here on, so start over.
        Some((start, end)) if at >= end - 0.05 || at < start => start,
        _ => at,
    };
    shared.play(start, None);
}

fn fit(gui: &mut Gui, session: &Session, canvas: Rect) {
    if let Some(span) = session.doc.span() {
        gui.view.fit((canvas.width(), canvas.height()), span, &session.doc);
    }
}

fn mute(gui: &Gui, session: &mut Session) {
    if !gui.selection.is_empty() {
        let all_muted = session.doc.notes().filter(|n| gui.selection.contains(&n.id)).all(|n| n.muted);
        session.change(|doc| doc.edit(&gui.selection, |n| n.muted = !all_muted));
    }
}

fn join(gui: &Gui, session: &mut Session) {
    if gui.selection.len() > 1 {
        session.change(|doc| doc.clips.iter_mut().for_each(|c| c.merge(&gui.selection)));
    }
}

fn on(yes: bool, color: egui::Color32) -> Look {
    if yes {
        Look::On(color)
    } else {
        Look::Plain
    }
}

fn enabled(yes: bool) -> Look {
    if yes {
        Look::Plain
    } else {
        Look::Off
    }
}

/// Returns whether to switch between the original and the edited vocal.
fn show_file_bar(ui: &mut Ui, r: Rect, gui: &mut Gui, params: &PitchCorrectParams, session: &mut Session) -> bool {
    let shared = &params.shared;
    let mut row = Row { ui, x: r.left() + 10.0, y: r.top() + 7.0 };

    let armed = shared.armed.load(SeqCst);
    let text = match (armed, shared.capturing.load(SeqCst)) {
        (_, true) => "Capturing",
        (true, _) => "Waiting for play",
        _ if STANDALONE => "Record",
        _ => "Capture",
    };
    let tip = "Record the vocal into the editor: press this, then play the song. It ends when you stop or the song loops.";
    if row.icon_button(Icon::Dot, text, on(armed, RECORD)).on_hover_text(tip).clicked() {
        shared.armed.store(!armed, SeqCst);
    }
    if row.button("Open", Look::Plain).on_hover_text("Put a WAV file at the playhead").clicked() {
        let shared = shared.clone();
        // Dialogs wait for the user, which would freeze the window. They get a thread.
        std::thread::spawn(move || {
            if let Some(path) = rfd::FileDialog::new().add_filter("WAV audio", &["wav"]).pick_file() {
                io::import(&shared, &path, shared.position_s().max(0.0));
            }
        });
    }
    let has_audio = !session.doc.clips.is_empty();
    if row.button("Save WAV", enabled(has_audio)).on_hover_text("Save the edited vocal as a WAV file").clicked() {
        let (shared, doc) = (shared.clone(), session.doc.clone());
        std::thread::spawn(move || {
            let dialog = rfd::FileDialog::new().add_filter("WAV audio", &["wav"]).set_file_name("vocal edited.wav");
            if let Some(path) = dialog.save_file() {
                io::export(&shared, &doc, &path);
            }
        });
    }
    row.gap(14.0);

    let host_playing = shared.host_playing.load(Relaxed);
    let playing = shared.audition.load(Relaxed);
    let look = if host_playing { Look::Off } else { on(playing, ACCENT) };
    let tip = "Play the vocal on its own, while the song is stopped (Space)";
    if row.icon_button(if playing { Icon::Stop } else { Icon::Play }, "", look).on_hover_text(tip).clicked() {
        toggle_play(shared, session);
    }
    let mut switch_bypass = false;
    if row.button("Original", on(params.bypass.value(), OFF_TUNE)).on_hover_text("Hear the vocal without your edits").clicked() {
        switch_bypass = true;
    }
    if row.button("Listen", on(gui.listen, ACCENT)).on_hover_text("Play a note when you click or change it").clicked() {
        gui.listen = !gui.listen;
    }
    row.gap(14.0);

    if row.icon_button(Icon::Undo, "", enabled(session.can_undo())).on_hover_text("Undo (Ctrl+Z)").clicked() {
        session.undo();
    }
    if row.icon_button(Icon::Redo, "", enabled(session.can_redo())).on_hover_text("Redo (Ctrl+Y)").clicked() {
        session.redo();
    }
    row.gap(14.0);

    row.label("Key");
    let tonality = session.doc.tonality;
    let (step, resp) = row.stepper("key", KEY_NAMES[tonality.key as usize % 12], 70.0);
    resp.on_hover_text("The song's key. Click a side or scroll.");
    let mut new = tonality;
    new.key = (tonality.key + step).rem_euclid(12);
    let (step, resp) = row.stepper("scale", tonality.scale.name(), 158.0);
    resp.on_hover_text("The song's scale. Click a side or scroll. Notes off the scale turn orange.");
    let at = Scale::ALL.iter().position(|&s| s == tonality.scale).unwrap_or(0) as i32;
    new.scale = Scale::ALL[(at + step).rem_euclid(Scale::ALL.len() as i32) as usize];
    let tip = "Guess the key from the notes. It can confuse a key with its relative (C major and A minor).";
    if row.button("Find key", enabled(has_audio)).on_hover_text(tip).clicked() {
        let notes = session.doc.notes().map(|n| (n.center, (n.end - n.start) as f32));
        new = Tonality::detect(notes).unwrap_or(new);
    }
    if new != tonality {
        session.change(|doc| doc.tonality = new);
    }

    let t = shared.position_s().max(0.0);
    let clock = format!("{}:{:05.2}", (t / 60.0) as i64, t % 60.0);
    ui.painter().text(pos2(r.right() - 14.0, r.center().y), Align2::RIGHT_CENTER, clock, bold(14.0), TEXT);
    switch_bypass
}

fn show_tool_bar(ui: &mut Ui, r: Rect, gui: &mut Gui, session: &Session, canvas: Rect) {
    let mut row = Row { ui, x: r.left() + 10.0, y: r.top() + 2.0 };
    for (i, (tool, _)) in Tool::ALL.into_iter().enumerate() {
        let tip = format!("{} ({})", tool.hint(), i + 1);
        if row.button(tool.name(), on(gui.tool == tool, ACCENT)).on_hover_text(tip).clicked() {
            gui.tool = tool;
        }
    }
    row.gap(16.0);
    row.label("Snap to");
    for (snap, name) in Snap::ALL {
        let tip = "Where notes land when you drag them. Hold Alt to ignore it.";
        if row.button(name, on(gui.snap == snap, ACCENT)).on_hover_text(tip).clicked() {
            gui.snap = snap;
        }
    }
    row.gap(16.0);
    if row.button("Sung pitch", on(gui.show_original, ACCENT)).on_hover_text("Also draw the pitch as it was sung").clicked() {
        gui.show_original = !gui.show_original;
    }
    if row.button("Follow", on(gui.follow, ACCENT)).on_hover_text("Keep the playhead in view").clicked() {
        gui.follow = !gui.follow;
    }
    let tip = "Show everything (F). Wheel scrolls, Shift+wheel goes sideways, Ctrl+wheel and Alt+wheel zoom, middle-drag pans.";
    if row.button("Fit", enabled(!session.doc.clips.is_empty())).on_hover_text(tip).clicked() {
        fit(gui, session, canvas);
    }
}

fn show_inspector(ui: &mut Ui, r: Rect, gui: &mut Gui, session: &mut Session) {
    ui.painter().hline(r.x_range(), r.top(), Stroke::new(1.0, FRAME_LINE));
    // The controls show the first selected note and change them all.
    let first = session.doc.notes().find(|n| gui.selection.contains(&n.id)).cloned();
    let text = |x: f32, y: f32, text: &str, font, color| {
        ui.painter().text(r.min + vec2(x, y), Align2::LEFT_TOP, text, font, color);
    };
    match &first {
        Some(n) => {
            let nearest = n.pitch().round();
            let cents = ((n.pitch() - nearest) * 100.0).round() as i32;
            text(16.0, 14.0, &note_name(nearest as i32), bold(26.0), TEXT);
            text(16.0, 50.0, &format!("{cents:+} cents"), medium(12.0), TEXT_DIM);
            let count = gui.selection.len();
            let more = if count > 1 { format!("{count} notes selected") } else { format!("sung {}", note_name(n.center.round() as i32)) };
            text(16.0, 68.0, &more, medium(12.0), TEXT_DIM);
        }
        None => {
            text(16.0, 18.0, "No notes selected", bold(13.0), TEXT_DIM);
            text(16.0, 40.0, "Click one, or drag", medium(12.0), TEXT_OFF);
            text(16.0, 56.0, "a box around several", medium(12.0), TEXT_OFF);
        }
    }

    type Field = (&'static str, &'static str, f32, f32, f32, fn(&Note) -> f32, fn(&mut Note, f32), fn(f32) -> String);
    let percent = |v: f32| format!("{:.0}%", v * 100.0);
    let fields: [Field; 6] = [
        ("Pitch", "Semitones from where it was sung", -12.0, 12.0, 0.0, |n| n.shift, |_, _| {}, |v| format!("{v:+.2}")),
        ("Vibrato", "How much of the fast wobble to keep", 0.0, 2.0, 1.0, |n| n.vibrato, |n, v| n.vibrato = v, percent),
        ("Drift", "How much of the slow wander in pitch to keep", 0.0, 2.0, 1.0, |n| n.drift, |n, v| n.drift = v, percent),
        ("Glide in", "How long the slide from the note before takes", 0.0, 300.0, 60.0, |n| n.glide_ms, |n, v| n.glide_ms = v, |v| format!("{v:.0} ms")),
        ("Formant", "Size of the voice, in semitones. Up is smaller and brighter", -12.0, 12.0, 0.0, |n| n.formant, |n, v| n.formant = v, |v| format!("{v:+.1}")),
        ("Gain", "Volume of the note", -24.0, 12.0, 0.0, |n| n.gain_db, |n, v| n.gain_db = v, |v| format!("{v:+.1} dB")),
    ];
    let column = ((r.width() - 620.0) / 3.0).clamp(140.0, 210.0);
    for (i, (label, tip, min, max, home, get, set, show)) in fields.into_iter().enumerate() {
        let at = r.min + vec2(172.0 + (i % 3) as f32 * column, 12.0 + (i / 3) as f32 * 42.0);
        let value = first.as_ref().map(get);
        let text = value.map_or("–".to_owned(), show);
        let area = Rect::from_min_size(at, vec2(column - 22.0, 36.0));
        let (new, resp) = slider(ui, area, Slider { label, value, min, max, home, from: home, text });
        if let Some((new, old)) = new.zip(value) {
            if gui.adjusting != Some(resp.id) {
                session.checkpoint();
                gui.adjusting = Some(resp.id);
            }
            // Pitch moves everything by the same amount; the rest is set to the same value.
            session.doc.edit(&gui.selection, |n| {
                if i == 0 {
                    n.shift = (n.shift + new - old).clamp(-MAX_SHIFT, MAX_SHIFT);
                } else {
                    set(n, new);
                }
            });
            session.touch();
        }
        resp.on_hover_text(format!("{tip}. Shift-drag: fine. Double-click: reset."));
    }

    let x = r.left() + 172.0 + 3.0 * column + 4.0;
    let cell = |i: usize| Rect::from_min_size(pos2(x + (i % 2) as f32 * 66.0, r.top() + 16.0 + (i / 2) as f32 * 38.0), vec2(61.0, 30.0));
    let look = enabled(first.is_some());
    let muted = first.as_ref().is_some_and(|n| n.muted);
    if button(ui, cell(0), "Mute", if muted { Look::On(OFF_TUNE) } else { look }).on_hover_text("Silence the notes (M)").clicked() {
        mute(gui, session);
    }
    let several = enabled(gui.selection.len() > 1);
    if button(ui, cell(1), "Join", several).on_hover_text("Make one note of notes that touch (J)").clicked() {
        join(gui, session);
    }
    if button(ui, cell(2), "Reset", look).on_hover_text("Undo all edits to these notes").clicked() {
        session.change(|doc| {
            doc.edit(&gui.selection, Note::reset_sound);
            doc.clips.iter_mut().for_each(|c| c.reset_timing(&gui.selection));
        });
    }
    let drawn = session.doc.notes().any(|n| gui.selection.contains(&n.id) && !n.pen.is_empty());
    if button(ui, cell(3), "Undraw", enabled(drawn)).on_hover_text("Remove the pitch you drew").clicked() {
        session.change(|doc| doc.edit(&gui.selection, |n| n.pen.clear()));
    }

    // Correct many notes at once.
    let panel = Rect::from_min_max(pos2(x + 150.0, r.top() + 8.0), r.right_bottom() - vec2(10.0, 8.0));
    ui.painter().vline(panel.left() - 9.0, panel.y_range(), Stroke::new(1.0, FRAME_LINE));
    let half = panel.width() / 2.0;
    let knobs: [(&str, &str, &mut f32); 2] = [
        ("Strength", "How far to pull notes to the scale", &mut gui.strength),
        ("Steady", "How much of their slow wander to take out", &mut gui.steady),
    ];
    for (i, (label, tip, value)) in knobs.into_iter().enumerate() {
        let area = Rect::from_min_size(panel.min + vec2(i as f32 * half + 6.0, 4.0), vec2(half - 16.0, 36.0));
        let home = if i == 0 { 1.0 } else { 0.0 };
        let s = Slider { label, value: Some(*value), min: 0.0, max: 1.0, home, from: 0.0, text: percent(*value) };
        let (new, resp) = slider(ui, area, s);
        *value = new.unwrap_or(*value);
        resp.on_hover_text(tip);
    }
    let all = gui.selection.is_empty();
    let text = if all { "Correct all notes" } else { "Correct selected notes" };
    let area = Rect::from_min_max(pos2(panel.left() + 6.0, panel.bottom() - 34.0), pos2(panel.right() - 10.0, panel.bottom() - 4.0));
    let look = if session.doc.notes().next().is_some() { Look::On(ACCENT) } else { Look::Off };
    if button(ui, area, text, look).on_hover_text("Pull notes to the nearest notes of the scale").clicked() {
        let target = if all { session.doc.notes().map(|n| n.id).collect() } else { gui.selection.clone() };
        let (strength, steady) = (gui.strength, gui.steady);
        session.change(|doc| doc.correct(&target, strength, steady));
    }
}

fn show_status(ui: &Ui, r: Rect, gui: &Gui, shared: &Shared) {
    ui.painter().hline(r.x_range(), r.top(), Stroke::new(1.0, FRAME_LINE));
    let (text, color) = match shared.message() {
        Some(m) => (m, TEXT),
        None => (gui.tool.hint().to_owned(), TEXT_DIM),
    };
    ui.painter().text(r.left_center() + vec2(16.0, 0.0), Align2::LEFT_CENTER, text, medium(11.5), color);
}

fn show_welcome(ui: &Ui, r: Rect, shared: &Shared) {
    if shared.capturing.load(Relaxed) {
        return;
    }
    let lines: &[&str] = match (shared.armed.load(Relaxed), STANDALONE) {
        (true, false) => &["Ready to capture", "Now play the song from just before the vocal, and stop when it's over."],
        (true, true) => &["Ready to record", "Press play to start, and play again to stop."],
        (_, false) => &["Capture a vocal to start", "Press Capture, then play the song. Or press Open to load a WAV file."],
        (_, true) => &["Open a vocal to start", "Press Open to load a WAV file."],
    };
    let box_ = Rect::from_center_size(r.center(), vec2(520.0, 92.0));
    ui.painter().rect_filled(box_, 10.0, PAPER_ROOT);
    ui.painter().text(box_.center() - vec2(0.0, 14.0), Align2::CENTER_CENTER, lines[0], bold(20.0), INK);
    ui.painter().text(box_.center() + vec2(0.0, 16.0), Align2::CENTER_CENTER, lines[1], medium(13.0), INK_DIM);
}

#[cfg(test)]
mod tests;

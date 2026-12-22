//! Drives the editor with a pretend mouse and keyboard, without a window, and checks what happened
//! to the document.

use super::*;
use crate::model::{Clip, Source};
use crate::theory::midi_to_hz;
use egui::{Event, Modifiers, MouseWheelUnit, PointerButton, Pos2, RawInput};

const SR: f32 = 48_000.0;

pub struct Bench {
    pub ctx: egui::Context,
    pub gui: Gui,
    pub params: KieloParams,
    /// What was drawn last, for [`shots`].
    pub shapes: Vec<egui::epaint::ClippedShape>,
    pub textures: shots::Textures,
    time: f64,
    modifiers: Modifiers,
    bypass_switches: usize,
}

/// Two notes a little off pitch, with a gap between them.
fn recording() -> Clip {
    let mut phase = 0.0f32;
    let audio = (0..(2.5 * SR) as usize).map(|i| {
        let t = i as f32 / SR;
        let midi = match t {
            0.3..1.0 => 60.3,
            1.4..2.1 => 63.8,
            _ => return 0.0,
        };
        phase = (phase + midi_to_hz(midi) / SR).fract();
        (1..10).map(|k| (std::f32::consts::TAU * phase * k as f32).sin() / k as f32).sum::<f32>() * 0.2
    });
    Clip::new(Arc::new(Source::new(vec![audio.collect()], SR)), 0)
}

impl Bench {
    fn new() -> Self {
        let mut bench = Self::empty();
        bench.params.shared.add_clip(recording());
        bench.step(vec![]);
        bench.step(vec![]);
        assert_eq!(bench.pitches().len(), 2);
        bench
    }

    pub fn empty() -> Self {
        let ctx = egui::Context::default();
        install(&ctx);
        let mut bench = Self {
            ctx,
            gui: Gui::default(),
            params: KieloParams::default(),
            shapes: vec![],
            textures: Default::default(),
            time: 0.0,
            modifiers: Modifiers::NONE,
            bypass_switches: 0,
        };
        // egui goes by where things were in the frame before.
        bench.step(vec![]);
        bench.step(vec![]);
        bench
    }

    pub fn screen() -> Rect {
        Rect::from_min_size(Pos2::ZERO, vec2(WIDTH as f32, HEIGHT as f32))
    }

    pub fn step(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(Self::screen()),
            time: Some(self.time),
            modifiers: self.modifiers,
            events,
            ..Default::default()
        };
        let mut switched = false;
        let output = self.ctx.clone().run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(Self::screen()));
                ui.set_clip_rect(Self::screen());
                switched |= frame(&mut ui, &mut self.gui, &self.params);
            });
        });
        self.textures.update(&output.textures_delta);
        self.shapes = output.shapes;
        self.bypass_switches += switched as usize;
    }

    fn button(&self, pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: self.modifiers }
    }

    fn drag(&mut self, from: Pos2, to: Pos2) {
        self.step(vec![Event::PointerMoved(from)]);
        self.step(vec![self.button(from, true)]);
        for i in 1..=10 {
            self.step(vec![Event::PointerMoved(from + (to - from) * (i as f32 / 10.0))]);
        }
        self.step(vec![self.button(to, false)]);
        self.step(vec![]);
    }

    pub fn click(&mut self, at: Pos2) {
        self.step(vec![Event::PointerMoved(at)]);
        self.step(vec![self.button(at, true)]);
        self.step(vec![self.button(at, false)]);
        // Long enough that the next click isn't a double-click.
        self.time += 1.0;
        self.step(vec![]);
    }

    pub fn key(&mut self, key: Key) {
        let event = Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: self.modifiers };
        self.step(vec![event]);
    }

    fn notes(&self) -> Vec<Note> {
        self.params.shared.session().doc.notes().cloned().collect()
    }

    fn pitches(&self) -> Vec<f32> {
        self.notes().iter().map(Note::pitch).collect()
    }

    /// Screen position of a spot on a note: `along` from 0 (start) to 1 (end).
    pub fn on_note(&self, i: usize, along: f32) -> Pos2 {
        let n = &self.notes()[i];
        let canvas = Layout::new(Self::screen()).roll.canvas;
        let t = (n.out_start as f64 + n.out_len() as f64 * along as f64) / SR as f64;
        let v = &self.gui.view;
        pos2(canvas.left() + ((t - v.left) * v.zoom) as f32, canvas.top() + (v.top - n.pitch()) * v.row)
    }

    fn undo(&mut self) {
        self.params.shared.session().undo();
        self.step(vec![]);
    }
}

#[test]
fn dragging_up_changes_the_pitch_in_one_undo_step() {
    let mut b = Bench::new();
    let (before, at, row) = (b.notes(), b.on_note(0, 0.5), b.gui.view.row);
    b.drag(at, at - vec2(3.0, row * 2.6));
    let after = b.notes();
    assert_eq!(after[0].pitch(), 63.0, "snaps to a note");
    assert_eq!((after[0].out_start, after[0].out_end), (before[0].out_start, before[0].out_end));
    assert_eq!(after[1], before[1]);
    b.undo();
    assert_eq!(b.notes(), before);
}

#[test]
fn alt_ignores_snapping() {
    let mut b = Bench::new();
    let (at, row, before) = (b.on_note(0, 0.5), b.gui.view.row, b.pitches()[0]);
    b.modifiers = Modifiers::ALT;
    b.drag(at, at - vec2(0.0, row * 1.5));
    assert!((b.pitches()[0] - before - 1.5).abs() < 0.02, "{:?}", b.pitches());
}

#[test]
fn dragging_sideways_changes_the_timing() {
    let mut b = Bench::new();
    let (before, at) = (b.notes(), b.on_note(1, 0.5));
    let dx = (0.1 * b.gui.view.zoom) as f32;
    b.drag(at, at + vec2(dx, 5.0));
    let after = b.notes();
    assert!((after[1].out_start - before[1].out_start - 4_800).abs() < 60);
    assert_eq!(after[1].out_len(), before[1].out_len());
    assert_eq!(after[1].pitch(), before[1].pitch());
}

#[test]
fn dragging_an_end_stretches() {
    let mut b = Bench::new();
    let (before, at) = (b.notes(), b.on_note(0, 1.0) - vec2(2.0, 0.0));
    b.drag(at, at + vec2((0.1 * b.gui.view.zoom) as f32, 0.0));
    let after = b.notes();
    assert_eq!(after[0].out_start, before[0].out_start);
    assert!((after[0].out_end - before[0].out_end - 4_800).abs() < 60);
}

#[test]
fn boxes_select_and_arrows_move() {
    let mut b = Bench::new();
    let (a, z, row) = (b.on_note(0, 0.0), b.on_note(1, 1.0), b.gui.view.row);
    b.drag(a + vec2(-20.0, row * 2.0), z + vec2(10.0, -row * 2.0));
    assert_eq!(b.gui.selection.len(), 2);
    let before = b.pitches();
    b.key(Key::ArrowUp);
    for (now, before) in b.pitches().iter().zip(&before) {
        assert!((now - before - 1.0).abs() < 1e-4);
    }
    b.key(Key::Escape);
    assert!(b.gui.selection.is_empty());
}

#[test]
fn double_click_goes_to_the_nearest_note() {
    let mut b = Bench::new();
    let at = b.on_note(1, 0.5);
    b.step(vec![Event::PointerMoved(at)]);
    for _ in 0..2 {
        b.step(vec![b.button(at, true)]);
        b.step(vec![b.button(at, false)]);
    }
    assert_eq!(b.pitches()[1], 64.0);
}

#[test]
fn drawing_and_rubbing_out() {
    let mut b = Bench::new();
    b.key(Key::Num2);
    let (from, to, row) = (b.on_note(0, 0.2), b.on_note(0, 0.8), b.gui.view.row);
    b.drag(from - vec2(0.0, row), to - vec2(0.0, row));
    let pen = b.notes()[0].pen.clone();
    let drawn: Vec<f32> = pen.iter().flatten().copied().collect();
    assert!(drawn.len() > 70 && drawn.len() < 100, "{} of {}", drawn.len(), pen.len());
    assert!(drawn.iter().all(|d| (d - 1.0).abs() < 0.05), "a semitone above the note");
    b.modifiers = Modifiers::ALT;
    b.drag(b.on_note(0, 0.0), b.on_note(0, 1.0));
    assert!(b.notes()[0].pen.is_empty());
}

#[test]
fn splitting_and_joining() {
    let mut b = Bench::new();
    b.key(Key::Num7);
    b.click(b.on_note(0, 0.5));
    assert_eq!(b.notes().len(), 3);
    // Too close to an end: no cut, and nothing to undo.
    b.click(b.on_note(2, 0.005));
    assert_eq!(b.notes().len(), 3);
    b.gui.selection = b.notes()[..2].iter().map(|n| n.id).collect();
    b.key(Key::J);
    assert_eq!(b.notes().len(), 2);
    b.undo();
    b.undo();
    assert_eq!(b.notes().len(), 2);
    assert!(!b.notes()[0].is_edited());
}

#[test]
fn amount_tools_and_inspector() {
    let mut b = Bench::new();
    b.key(Key::Num3);
    let at = b.on_note(0, 0.5);
    b.drag(at, at + vec2(0.0, 40.0));
    assert!((b.notes()[0].vibrato - 0.6).abs() < 0.02);
    // The same note is still selected; now its gain, in the inspector's bottom right slider.
    let inspector = Layout::new(Bench::screen()).inspector;
    let column = ((inspector.width() - 620.0) / 3.0).clamp(140.0, 210.0);
    let at = inspector.min + vec2(172.0 + 2.5 * column - 11.0, 12.0 + 42.0 + 28.0);
    b.drag(at, at + vec2(30.0, 0.0));
    let gain = b.notes()[0].gain_db;
    assert!(gain > 3.0 && gain <= 12.0, "{gain}");
    assert_eq!(b.notes()[1].gain_db, 0.0);
    b.undo();
    assert_eq!(b.notes()[0].gain_db, 0.0, "a drag is one step");
    assert!((b.notes()[0].vibrato - 0.6).abs() < 0.02);
}

#[test]
fn correct_all_button() {
    let mut b = Bench::new();
    let inspector = Layout::new(Bench::screen()).inspector;
    b.click(pos2(inspector.right() - 100.0, inspector.top() + 69.0));
    assert_eq!(b.pitches(), [60.0, 64.0]);
}

/// When the notes are heard to start, in seconds.
fn onsets(b: &Bench) -> Vec<f64> {
    let session = b.params.shared.session();
    session.doc.notes_with_clips().map(|(c, n)| c.onset_s(n, &crate::render::Warp::new(c))).collect()
}

#[test]
fn quantizing() {
    let mut b = Bench::new();
    b.params.shared.tempo.store(100.0);
    b.params.shared.first_beat.store(0.02);
    let before = b.notes();
    // An eighth note is 0.3 s, so the notes (at 0.3 and 1.4) belong on 0.32 and 1.52.
    let inspector = Layout::new(Bench::screen()).inspector;
    if STANDALONE {
        return;
    }
    b.click(pos2(inspector.right() - 60.0, inspector.top() + 107.0));
    for (got, want) in onsets(&b).iter().zip([0.32, 1.52]) {
        assert!((got - want).abs() < 0.002, "{got} instead of {want}");
    }
    b.undo();
    assert_eq!(b.notes(), before);
    // The key does the same, and only to the selected note.
    b.gui.selection = HashSet::from([before[1].id]);
    b.gui.strength = 0.5;
    b.key(Key::Q);
    assert_eq!(b.notes()[0], before[0]);
    assert!((onsets(&b)[1] - (1.52 + 1.4) / 2.0).abs() < 0.02, "{:?}", onsets(&b));
}

#[test]
fn copying_and_pasting() {
    let mut b = Bench::new();
    let before = b.notes();
    b.modifiers = Modifiers::COMMAND;
    b.key(Key::V);
    assert_eq!(b.notes(), before, "nothing to paste yet");
    b.gui.selection = HashSet::from([before[1].id]);
    b.key(Key::C);
    b.params.shared.position.store((4.0 * SR) as i64, SeqCst);
    b.key(Key::V);
    let after = b.notes();
    assert_eq!(after.len(), 3);
    assert_eq!(b.gui.selection, HashSet::from([after[2].id]));
    assert!((onsets(&b)[2] - 4.0).abs() < 0.001);
    assert_eq!(after[2].center, before[1].center);
    b.undo();
    assert_eq!(b.notes(), before);
}

#[test]
fn playing_and_comparing() {
    let mut b = Bench::new();
    b.key(Key::Space);
    assert!(b.params.shared.audition.load(SeqCst));
    b.key(Key::Space);
    assert!(!b.params.shared.audition.load(SeqCst));
    // "Original" must not be switched while the session is locked: the host may save right then.
    b.click(pos2(504.0, 22.0));
    assert_eq!(b.bypass_switches, 1);
}

#[test]
fn zooming_keeps_the_pointer_in_place() {
    let mut b = Bench::new();
    let at = b.on_note(1, 0.5);
    b.step(vec![Event::PointerMoved(at)]);
    b.modifiers = Modifiers::COMMAND;
    let before = b.gui.view.zoom;
    let modifiers = b.modifiers;
    b.step(vec![Event::MouseWheel { unit: MouseWheelUnit::Line, delta: vec2(0.0, 2.0), modifiers }]);
    assert!(b.gui.view.zoom > before * 1.3);
    assert!((b.on_note(1, 0.5).x - at.x).abs() < 0.5);
}

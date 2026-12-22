//! Colours and fonts. *Kielo* is Finnish for lily of the valley, and the editor is coloured like
//! one: a porcelain frame around a leaf-green piano roll. Notes are white bells when they're on a
//! note of the scale, and ripen into the plant's red berries the further off they are. They get
//! darker as well as redder, so it also reads well with colour blindness.

use nih_plug_egui::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke};
use std::sync::Arc;

/// The frame around the piano roll, which is lit from above.
pub const FRAME_LIGHT: Color32 = Color32::from_rgb(0xfb, 0xfc, 0xf7);
pub const FRAME: Color32 = Color32::from_rgb(0xee, 0xf3, 0xe9);
pub const FRAME_SHADE: Color32 = Color32::from_rgb(0xdb, 0xe6, 0xd6);
pub const FRAME_LINE: Color32 = Color32::from_rgb(0xb7, 0xc8, 0xb4);
/// Grooves in the frame, which sliders run in.
pub const GROOVE: Color32 = Color32::from_rgb(0xc9, 0xd7, 0xc5);
/// Text on the frame.
pub const TEXT: Color32 = Color32::from_rgb(0x12, 0x33, 0x29);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x4d, 0x68, 0x5b);
pub const TEXT_OFF: Color32 = Color32::from_rgb(0x9a, 0xad, 0x9e);

/// The piano roll, from top to bottom, and its rulers.
pub const LEAF_TOP: Color32 = Color32::from_rgb(0x1d, 0x59, 0x47);
pub const LEAF_BOTTOM: Color32 = Color32::from_rgb(0x10, 0x40, 0x37);
pub const LEAF_DEEP: Color32 = Color32::from_rgb(0x0b, 0x2b, 0x25);
/// Rows that are the root of the scale, and those outside it.
pub const ROW_ROOT: Color32 = Color32::from_rgba_premultiplied(24, 30, 22, 0);
pub const ROW_OUT: Color32 = Color32::from_rgba_premultiplied(2, 10, 9, 92);
pub const ROW_LINE: Color32 = Color32::from_rgba_premultiplied(2, 10, 9, 70);
pub const BEAT_LINE: Color32 = Color32::from_rgba_premultiplied(18, 24, 20, 14);
pub const BAR_LINE: Color32 = Color32::from_rgba_premultiplied(62, 78, 66, 60);
/// Text on the piano roll.
pub const ON_LEAF: Color32 = Color32::from_rgb(0xee, 0xf5, 0xe6);
pub const ON_LEAF_DIM: Color32 = Color32::from_rgb(0xa3, 0xc2, 0xaf);

/// The colour of notes.
pub const BELL: Color32 = Color32::from_rgb(0xf4, 0xf6, 0xea);
const RIPENING: Color32 = Color32::from_rgb(0xf7, 0xb9, 0x4e);
const RIPE: Color32 = Color32::from_rgb(0xe4, 0x40, 0x25);
/// Breath and hissing consonants.
pub const HISS: Color32 = Color32::from_rgb(0x86, 0xa3, 0x98);
/// The pitch as it was sung, before editing.
pub const SUNG: Color32 = Color32::from_rgb(0xbb, 0xa4, 0xf4);

/// Things that are switched on, and those that need more attention. White text reads on both.
pub const ACCENT: Color32 = Color32::from_rgb(0x1f, 0x7d, 0x4e);
pub const BERRY: Color32 = Color32::from_rgb(0xc8, 0x38, 0x1f);
/// New growth: what's selected or under the pointer.
pub const SPROUT: Color32 = Color32::from_rgb(0xa9, 0xe8, 0x57);
/// The playhead.
pub const SUN: Color32 = Color32::from_rgb(0xff, 0xdc, 0x6b);

// Both are under the SIL Open Font License 1.1 (see assets/fonts).
const MEDIUM: &[u8] = include_bytes!("../../assets/fonts/PlusJakartaSans-Medium.ttf");
const BOLD: &[u8] = include_bytes!("../../assets/fonts/PlusJakartaSans-Bold.ttf");
const SERIF: &[u8] = include_bytes!("../../assets/fonts/InstrumentSerif-Italic.ttf");

/// Set the typefaces, and the look of what egui draws itself: tooltips.
pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    // egui's own fonts stay behind ours for symbols they don't have.
    let fallbacks = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    for (name, bytes) in [("medium", MEDIUM), ("bold", BOLD), ("serif", SERIF)] {
        fonts.font_data.insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
        let mut family = vec![name.to_owned()];
        family.extend(fallbacks.iter().cloned());
        fonts.families.insert(FontFamily::Name(name.into()), family.clone());
        if name == "medium" {
            fonts.families.insert(FontFamily::Proportional, family);
        }
    }
    ctx.set_fonts(fonts);
    let mut visuals = egui::Visuals::light();
    visuals.override_text_color = Some(TEXT);
    visuals.window_fill = FRAME_LIGHT;
    visuals.window_stroke = Stroke::new(1.0, FRAME_LINE);
    ctx.set_visuals(visuals);
}

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

/// For the name, titles and the selected note.
pub fn serif(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("serif".into()))
}

/// Note colour for how far off it is: 0 is on a scale note, 1 is a quarter tone or more away.
pub fn tuning_color(off: f32) -> Color32 {
    if off < 0.5 {
        // A few cents are hard to hear, so they hardly show.
        mix(BELL, RIPENING, (off * 2.0).powf(1.5))
    } else {
        mix(RIPENING, RIPE, off * 2.0 - 1.0)
    }
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_premultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

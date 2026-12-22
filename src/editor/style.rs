//! Colours and fonts. Pale sage paper under a dark green-black frame. Notes are deep teal when
//! they're on a note of the scale and turn orange the further off they are: a pair that also
//! reads well with colour blindness.

use nih_plug_egui::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId};
use std::sync::Arc;

/// Frame around the piano roll.
pub const FRAME: Color32 = Color32::from_rgb(0x1b, 0x27, 0x26);
pub const FRAME_LIFT: Color32 = Color32::from_rgb(0x2a, 0x39, 0x37);
pub const FRAME_HOVER: Color32 = Color32::from_rgb(0x38, 0x4a, 0x47);
pub const FRAME_LINE: Color32 = Color32::from_rgb(0x33, 0x44, 0x41);
/// Text on the frame.
pub const TEXT: Color32 = Color32::from_rgb(0xe9, 0xf0, 0xec);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x9d, 0xb0, 0xaa);
pub const TEXT_OFF: Color32 = Color32::from_rgb(0x5e, 0x70, 0x6b);

/// Rows of the piano roll: in the scale, its root, and outside it.
pub const PAPER: Color32 = Color32::from_rgb(0xe4, 0xeb, 0xe6);
pub const PAPER_ROOT: Color32 = Color32::from_rgb(0xf2, 0xf6, 0xf2);
pub const PAPER_OUT: Color32 = Color32::from_rgb(0xd0, 0xda, 0xd4);
pub const ROW_LINE: Color32 = Color32::from_rgb(0xc3, 0xcf, 0xc8);
pub const BEAT_LINE: Color32 = Color32::from_rgb(0xbf, 0xcc, 0xc5);
pub const BAR_LINE: Color32 = Color32::from_rgb(0x98, 0xaa, 0xa1);
pub const INK: Color32 = Color32::from_rgb(0x16, 0x24, 0x23);
pub const INK_DIM: Color32 = Color32::from_rgb(0x5a, 0x6d, 0x66);

pub const IN_TUNE: Color32 = Color32::from_rgb(0x1d, 0x7a, 0x8c);
const SLIGHTLY_OFF: Color32 = Color32::from_rgb(0xb9, 0xa8, 0x3c);
pub const OFF_TUNE: Color32 = Color32::from_rgb(0xe8, 0x6a, 0x2c);
pub const ACCENT: Color32 = Color32::from_rgb(0x5f, 0xc9, 0xc3);
pub const RECORD: Color32 = Color32::from_rgb(0xe9, 0x4f, 0x37);

// Plus Jakarta Sans, SIL Open Font License 1.1 (see assets/fonts/OFL.txt).
const MEDIUM: &[u8] = include_bytes!("../../assets/fonts/PlusJakartaSans-Medium.ttf");
const BOLD: &[u8] = include_bytes!("../../assets/fonts/PlusJakartaSans-Bold.ttf");

/// Register the typefaces. egui's defaults stay behind them for symbols they don't have.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let fallbacks = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    for (name, bytes) in [("medium", MEDIUM), ("bold", BOLD)] {
        fonts.font_data.insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
        let mut family = vec![name.to_owned()];
        family.extend(fallbacks.iter().cloned());
        fonts.families.insert(FontFamily::Name(name.into()), family.clone());
        if name == "medium" {
            fonts.families.insert(FontFamily::Proportional, family);
        }
    }
    ctx.set_fonts(fonts);
}

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

/// Note colour for how far off it is: 0 is on a scale note, 1 is a quarter tone or more away.
pub fn tuning_color(off: f32) -> Color32 {
    // Straight from teal to orange would pass through mud, so go round by amber.
    if off < 0.5 {
        mix(IN_TUNE, SLIGHTLY_OFF, off * 2.0)
    } else {
        mix(SLIGHTLY_OFF, OFF_TUNE, off * 2.0 - 1.0)
    }
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_premultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

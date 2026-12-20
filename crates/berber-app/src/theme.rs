use std::sync::Arc;

use gpui::{FontFeatures, Hsla, Rgba, rgb, rgba};

pub const UI_FONT: &str = "Inter";
pub const HEADING_FONT: &str = "Bricolage Grotesque";

pub const FONTS: [&[u8]; 3] = [
    include_bytes!("../../berber-core/assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../../berber-core/assets/fonts/Inter-ExtraBold.ttf"),
    include_bytes!("../../berber-core/assets/fonts/BricolageGrotesque-ExtraBold.ttf"),
];

pub const LOGO_SVG: &[u8] = include_bytes!("../../../assets/berber-pole-dark.svg");

pub fn tabular() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

pub fn c(hex: u32) -> Rgba {
    rgb(hex)
}

pub fn ca(hex: u32) -> Hsla {
    rgba(hex).into()
}

pub const BG: u32 = 0x0E0E10;
pub const SIDEBAR: u32 = 0x0B0B0D;
pub const SURFACE: u32 = 0x121215;
pub const FIELD: u32 = 0x16161A;
pub const TRACK: u32 = 0x18181C;
pub const NAV_ACTIVE: u32 = 0x1C1C22;
pub const SEGMENT_ACTIVE: u32 = 0x2A2A33;

pub const LINE: u32 = 0x222228;
pub const LINE_TABLE: u32 = 0x26262C;
pub const LINE_INPUT: u32 = 0x2A2A30;
pub const LINE_DASHED: u32 = 0x3A3A44;

pub const TEXT: u32 = 0xEDEDF0;
pub const TEXT_DIM: u32 = 0xB8B8C0;
pub const BODY: u32 = 0xD4D4DA;
pub const MUTED: u32 = 0x9A9AA3;
pub const FAINT: u32 = 0x6E6E78;

pub const PURPLE: u32 = 0x9146FF;
pub const PURPLE_SOFT: u32 = 0xB794FF;
pub const PURPLE_LIGHT: u32 = 0xD2BCFF;
pub const SELECT_BG: u32 = 0x1F1A2E;
pub const SELECT_LINE: u32 = 0x3B2A66;
pub const GREEN: u32 = 0x53FC18;
pub const NOTE_BG: u32 = 0x132A0B;
pub const NOTE_LINE: u32 = 0x2F6B17;
pub const RED: u32 = 0xFF5A5A;
pub const RED_SOFT: u32 = 0xFF8A8A;
pub const RED_LINE: u32 = 0x5A2A2A;
pub const AMBER: u32 = 0xFFB020;
pub const AMBER_BG: u32 = 0x2A1F08;
pub const AMBER_LINE: u32 = 0x6B4A10;
pub const GREEN_BG: u32 = 0x10240A;
pub const RED_BG: u32 = 0x2A1212;
/// The "experimental" tag.
pub const TAG: u32 = 0xE0AF68;
pub const TAG_LINE: u32 = 0x5A4520;
pub const DISABLED: u32 = 0x55555E;

pub const THUMB_TOP: u32 = 0x1D1E2A;
pub const THUMB_BOTTOM: u32 = 0x2B2533;
pub const PLAYER_BG: u32 = 0x111114;

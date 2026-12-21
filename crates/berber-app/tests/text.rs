//! GPUI falls back to a text system that draws nothing when it is built without the right
//! features for an OS, and everything still compiles. This checks that text is really there.

use std::borrow::Cow;

use gpui::{Font, FontWeight, font};

const FONTS: [&[u8]; 3] = [
    include_bytes!("../../berber-core/assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../../berber-core/assets/fonts/Inter-ExtraBold.ttf"),
    include_bytes!("../../berber-core/assets/fonts/BricolageGrotesque-ExtraBold.ttf"),
];

fn main() {
    // On Windows a headless platform never draws text, whatever the features; elsewhere it has
    // the text system the app gets, and needs no display.
    let headless = !cfg!(windows);
    let text = gpui_platform::current_platform(headless).text_system();
    text.add_fonts(FONTS.map(Cow::Borrowed).to_vec())
        .expect("the bundled fonts load");

    let bold = |family: &'static str| Font {
        weight: FontWeight::EXTRA_BOLD,
        ..font(family)
    };
    let ids = [font("Inter"), bold("Inter"), bold("Bricolage Grotesque")]
        .map(|font| text.font_id(&font).expect("the font is found"));
    assert!(
        ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2],
        "each font is its own: {ids:?}"
    );
    for id in ids {
        let glyphs = ['a', 'b', 'ğ', 'İ'].map(|c| text.glyph_for_char(id, c).expect("a glyph"));
        for (i, glyph) in glyphs.iter().enumerate() {
            assert!(
                !glyphs[..i].contains(glyph),
                "each letter has its own glyph: {glyphs:?}"
            );
        }
    }
    println!("text system draws the bundled fonts");
}

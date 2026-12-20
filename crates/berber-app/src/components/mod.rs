pub mod button;
pub mod chip;
pub mod frame;
pub mod list_row;
pub mod sidebar;
pub mod text_field;
pub mod title_bar;

use std::sync::{Arc, LazyLock};

use gpui::{FontWeight, Image, ImageFormat, IntoElement, ParentElement, Styled, div, img, px};

use crate::theme::{self, c};

static LOGO: LazyLock<Arc<Image>> = LazyLock::new(|| {
    // The pole's stripes are animated with CSS, which the SVG renderer does not support.
    let svg = String::from_utf8_lossy(theme::LOGO_SVG);
    let svg = match (svg.find("<style>"), svg.find("</style>")) {
        (Some(start), Some(end)) => format!("{}{}", &svg[..start], &svg[end + "</style>".len()..]),
        _ => svg.into_owned(),
    };
    Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))
});

/// The barber pole and the name.
pub fn logo() -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .child(img(LOGO.clone()).w(px(30.)).h(px(44.)))
        .child(
            div()
                .font_family(theme::HEADING_FONT)
                .font_weight(FontWeight::EXTRA_BOLD)
                .text_size(px(30.))
                .text_color(c(theme::TEXT))
                .child("berber"),
        )
}

/// A small label above a field or a card.
pub fn label(text: &'static str) -> impl IntoElement {
    div()
        .text_size(px(12.))
        .font_weight(FontWeight::EXTRA_BOLD)
        .text_color(c(theme::MUTED))
        .child(text)
}

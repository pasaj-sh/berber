pub mod button;
pub mod chip;
pub mod dialog;
pub mod frame;
pub mod list_row;
pub mod sidebar;
pub mod text_field;
pub mod title_bar;

use std::sync::{Arc, LazyLock};

use gpui::{
    AnyView, App, FontWeight, Image, ImageFormat, IntoElement, ParentElement, SharedString, Styled,
    Window, div, img, prelude::*, px, relative,
};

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
    logo_sized(44., 30.)
}

pub fn big_logo() -> impl IntoElement {
    logo_sized(90., 44.)
}

fn logo_sized(height: f32, text: f32) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(height * 0.18 + 4.))
        .child(img(LOGO.clone()).w(px(height * 30. / 44.)).h(px(height)))
        .child(
            div()
                .font_family(theme::HEADING_FONT)
                .font_weight(FontWeight::EXTRA_BOLD)
                .text_size(px(text))
                .text_color(c(theme::TEXT))
                .child("berber"),
        )
}

pub fn progress_bar(fraction: f64, color: u32, height: f32) -> impl IntoElement {
    div()
        .w_full()
        .h(px(height))
        .rounded(px(height / 2.))
        .bg(c(theme::LINE_TABLE))
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(relative(fraction.clamp(0.0, 1.0) as f32))
                .bg(c(color)),
        )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Waiting,
    Current,
    Done,
    Failed,
    Stopped,
}

pub fn step_dot(step: Step, number: usize, size: f32) -> impl IntoElement {
    let (bg, fg, line, mark) = match step {
        Step::Waiting => (
            None,
            theme::MUTED,
            Some(theme::LINE_DASHED),
            number.to_string(),
        ),
        Step::Current => (Some(theme::PURPLE), 0xFFFFFF, None, number.to_string()),
        Step::Done => (Some(theme::GREEN), theme::BG, None, "✓".into()),
        Step::Failed => (Some(theme::RED), 0xFFFFFF, None, "!".into()),
        Step::Stopped => (None, theme::AMBER, Some(theme::AMBER_LINE), "‖".into()),
    };
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(if size > 27. { 13. } else { 12. }))
        .font_weight(FontWeight::EXTRA_BOLD)
        .text_color(c(fg))
        .when_some(bg, |d, bg| d.bg(c(bg)))
        .when_some(line, |d, line| d.border_1().border_color(c(line)))
        .child(mark)
}

/// A small label above a field or a card.
pub fn label(text: &'static str) -> impl IntoElement {
    div()
        .text_size(px(12.))
        .font_weight(FontWeight::EXTRA_BOLD)
        .text_color(c(theme::MUTED))
        .child(text)
}

struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(5.))
            .rounded(px(6.))
            .border_1()
            .border_color(c(theme::LINE_DASHED))
            .bg(c(theme::NAV_ACTIVE))
            .text_size(px(12.))
            .text_color(c(theme::TEXT))
            .font_family(theme::UI_FONT)
            .child(self.0.clone())
    }
}

pub fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text = text.into();
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}

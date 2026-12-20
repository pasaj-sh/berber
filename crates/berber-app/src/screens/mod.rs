pub mod review;
pub mod streams;

use gpui::{FontWeight, IntoElement, ParentElement, Styled, div, px};

use crate::i18n::{self, K};
use crate::theme::{self, c};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Streams,
    Review,
    Approved,
    Brand,
    Settings,
}

impl Screen {
    pub fn label(self) -> &'static str {
        i18n::t(match self {
            Self::Streams => K::NavStreams,
            Self::Review => K::NavReview,
            Self::Approved => K::NavApproved,
            Self::Brand => K::NavBrand,
            Self::Settings => K::NavSettings,
        })
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Streams => "nav-streams",
            Self::Review => "nav-review",
            Self::Approved => "nav-approved",
            Self::Brand => "nav-brand",
            Self::Settings => "nav-settings",
        }
    }
}

/// A screen that is not built yet.
pub fn coming_soon(screen: Screen) -> impl IntoElement {
    div()
        .flex_1()
        .h_full()
        .px(px(40.))
        .py(px(32.))
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(heading(screen.label()))
        .child(
            div()
                .mt(px(12.))
                .p(px(18.))
                .rounded(px(14.))
                .border_1()
                .border_color(c(theme::LINE_TABLE))
                .bg(c(theme::SURFACE))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .text_color(c(theme::PURPLE_SOFT))
                        .font_weight(FontWeight::EXTRA_BOLD)
                        .child(i18n::t(K::ComingSoon)),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(c(theme::MUTED))
                        .child(i18n::t(K::ComingSoonBody)),
                ),
        )
}

/// A screen's big title.
pub fn heading(text: &'static str) -> impl IntoElement {
    div()
        .font_family(theme::HEADING_FONT)
        .font_weight(FontWeight::EXTRA_BOLD)
        .text_size(px(34.))
        .line_height(px(40.))
        .text_color(c(theme::TEXT))
        .child(text)
}

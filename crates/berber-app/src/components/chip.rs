use gpui::{App, ClickEvent, ElementId, SharedString, Window, div, prelude::*, px};

use crate::theme::{self, c};

type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// A round filter pill.
    Filter,
    /// A square choice, red once picked: a reason to reject.
    Reason,
}

#[derive(IntoElement)]
pub struct Chip {
    id: ElementId,
    label: SharedString,
    key: Option<SharedString>,
    tone: Tone,
    selected: bool,
    on_click: Option<Handler>,
}

impl Chip {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, tone: Tone) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            key: None,
            tone,
            selected: false,
            on_click: None,
        }
    }

    /// The key that picks it, shown before the label.
    pub fn key(mut self, key: impl Into<SharedString>) -> Self {
        self.key = Some(key.into());
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Chip {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let (bg, line, text) = match (self.tone, self.selected) {
            (Tone::Filter, true) => (theme::SELECT_BG, theme::SELECT_LINE, theme::TEXT),
            (Tone::Filter, false) => (theme::BG, theme::LINE_INPUT, theme::TEXT_DIM),
            (Tone::Reason, true) => (0x2A1414, theme::RED, theme::TEXT),
            (Tone::Reason, false) => (theme::BG, theme::LINE_INPUT, theme::TEXT),
        };
        let chip = div()
            .id(self.id)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .border_1()
            .border_color(c(line))
            .bg(c(bg))
            .text_color(c(text))
            .text_size(px(12.))
            .cursor_pointer()
            .hover(|s| s.border_color(c(theme::SELECT_LINE)))
            .children(
                self.key
                    .map(|key| div().text_color(c(theme::FAINT)).child(key)),
            )
            .child(self.label);
        let chip = match self.tone {
            Tone::Filter => chip.rounded_full().px(px(12.)).py(px(5.)),
            Tone::Reason => chip.rounded(px(8.)).h(px(32.)).px(px(10.)),
        };
        match self.on_click {
            Some(handler) => chip.on_click(handler),
            None => chip,
        }
    }
}

use gpui::{
    App, ClickEvent, ElementId, FontWeight, Pixels, SharedString, Window, div, prelude::*, px,
};

use crate::theme::{self, c};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Purple, filled.
    Primary,
    /// Green, filled.
    Approve,
    /// Red outline.
    Danger,
    /// Grey outline.
    Outline,
    /// Underlined text.
    Link,
}

type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    kind: Kind,
    height: Pixels,
    text_size: Pixels,
    pad: Pixels,
    grow: bool,
    square: bool,
    disabled: bool,
    on_click: Option<Handler>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, kind: Kind) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            kind,
            height: px(44.),
            text_size: px(14.),
            pad: px(22.),
            grow: false,
            square: false,
            disabled: false,
            on_click: None,
        }
    }

    /// 32 px tall, 12 px text.
    pub fn small(mut self) -> Self {
        self.height = px(32.);
        self.text_size = px(12.);
        self.pad = px(10.);
        self
    }

    pub fn height(mut self, height: Pixels) -> Self {
        self.height = height;
        self
    }

    pub fn square(mut self) -> Self {
        self.square = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn grow(mut self) -> Self {
        self.grow = true;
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

impl RenderOnce for Button {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let base = div()
            .id(self.id)
            .h(self.height)
            .px(if self.kind == Kind::Link {
                px(4.)
            } else {
                self.pad
            })
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(if self.height > px(40.) { 10. } else { 8. }))
            .text_size(self.text_size)
            .whitespace_nowrap()
            .child(self.label);
        let base = if self.grow { base.flex_1() } else { base };
        let base = if self.square {
            base.w(self.height).px_0()
        } else {
            base
        };
        if self.disabled {
            let base = base.text_color(c(theme::DISABLED));
            return match self.kind {
                Kind::Link => base,
                Kind::Primary | Kind::Approve => base.bg(c(theme::NAV_ACTIVE)),
                _ => base.border_1().border_color(c(theme::LINE)),
            };
        }
        let base = base.cursor_pointer();
        let styled = match self.kind {
            Kind::Primary => base
                .bg(c(theme::PURPLE))
                .text_color(c(0xFFFFFF))
                .font_weight(FontWeight::EXTRA_BOLD)
                .hover(|s| s.bg(c(0xA066FF))),
            Kind::Approve => base
                .bg(c(theme::GREEN))
                .text_color(c(theme::BG))
                .font_weight(FontWeight::EXTRA_BOLD)
                .hover(|s| s.bg(c(0x7BFF4A))),
            Kind::Danger => base
                .border_1()
                .border_color(c(theme::RED))
                .text_color(c(theme::RED))
                .font_weight(FontWeight::EXTRA_BOLD)
                .hover(|s| s.bg(c(0x2A1414))),
            Kind::Outline => base
                .border_1()
                .border_color(c(theme::LINE_INPUT))
                .text_color(c(theme::TEXT_DIM))
                .hover(|s| s.bg(c(theme::NAV_ACTIVE)).text_color(c(theme::TEXT))),
            Kind::Link => base
                .text_color(c(theme::TEXT_DIM))
                .underline()
                .hover(|s| s.text_color(c(theme::TEXT))),
        };
        match self.on_click {
            Some(handler) => styled.on_click(handler),
            None => styled,
        }
    }
}

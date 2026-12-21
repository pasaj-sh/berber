//! A question asked over the whole window, answered with its buttons.

use gpui::{
    AnyElement, App, ClickEvent, ElementId, FontWeight, ParentElement, SharedString, Window,
    anchored, deferred, div, point, prelude::*, px,
};

use crate::components::button::Button;
use crate::theme::{self, c, ca};

type Dismiss = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

#[derive(IntoElement)]
pub struct Dialog {
    id: ElementId,
    title: SharedString,
    children: Vec<AnyElement>,
    buttons: Vec<Button>,
    on_dismiss: Option<Dismiss>,
}

impl Dialog {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            children: Vec::new(),
            buttons: Vec::new(),
            on_dismiss: None,
        }
    }

    pub fn button(mut self, button: Button) -> Self {
        self.buttons.push(button);
        self
    }

    pub fn on_dismiss(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_dismiss = Some(Box::new(handler));
        self
    }
}

impl ParentElement for Dialog {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

pub fn line(text: impl Into<SharedString>, color: u32) -> impl IntoElement {
    div()
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(c(color))
        .child(text.into())
}

impl RenderOnce for Dialog {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let size = window.viewport_size();
        let dismiss = self.on_dismiss;
        let card = div()
            .id("dialog-card")
            .occlude()
            .w(px(480.))
            .max_w(size.width - px(48.))
            .p(px(22.))
            .rounded(px(14.))
            .border_1()
            .border_color(c(theme::LINE_DASHED))
            .bg(c(theme::SURFACE))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .font_family(theme::HEADING_FONT)
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .text_size(px(18.))
                    .text_color(c(theme::TEXT))
                    .child(self.title),
            )
            .children(self.children)
            .child(
                div()
                    .mt(px(6.))
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(8.))
                    .children(self.buttons),
            );
        deferred(
            anchored().position(point(px(0.), px(0.))).child(
                div()
                    .id(self.id)
                    .occlude()
                    .w(size.width)
                    .h(size.height)
                    .bg(ca(0x000000B0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when_some(dismiss, |backdrop, dismiss| backdrop.on_click(dismiss))
                    .child(card),
            ),
        )
        .with_priority(1)
    }
}

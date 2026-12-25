use std::sync::Arc;

use gpui::{
    App, ClickEvent, ElementId, Image, ObjectFit, SharedString, Window, div, img, prelude::*, px,
};

use crate::theme::{self, c};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Current,
    Pending,
    Approved,
    Rejected,
}

type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// A short in a list: its state, a vertical thumbnail, the title and a line under it.
#[derive(IntoElement)]
pub struct ListRow {
    id: ElementId,
    mark: Mark,
    title: SharedString,
    meta: SharedString,
    meta_color: u32,
    selected: bool,
    thumbnail: Option<Arc<Image>>,
    on_click: Option<Handler>,
}

impl ListRow {
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        meta: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            mark: Mark::Pending,
            title: title.into(),
            meta: meta.into(),
            meta_color: theme::MUTED,
            selected: false,
            thumbnail: None,
            on_click: None,
        }
    }

    pub fn mark(mut self, mark: Mark) -> Self {
        self.mark = mark;
        self
    }

    pub fn meta_color(mut self, color: u32) -> Self {
        self.meta_color = color;
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// The short's picture; without one the row shows an empty frame.
    pub fn thumbnail(mut self, thumbnail: Option<Arc<Image>>) -> Self {
        self.thumbnail = thumbnail;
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

fn mark(mark: Mark) -> impl IntoElement {
    let dot = div().flex_none();
    match mark {
        Mark::Current => dot.size(px(9.)).rounded_full().bg(c(theme::PURPLE_SOFT)),
        Mark::Pending => dot
            .size(px(9.))
            .rounded_full()
            .border(px(1.5))
            .border_color(c(theme::FAINT)),
        Mark::Approved => dot.size(px(9.)).rounded_full().bg(c(theme::GREEN)),
        Mark::Rejected => dot
            .text_size(px(13.))
            .line_height(px(13.))
            .text_color(c(theme::RED))
            .child("×"),
    }
}

impl RenderOnce for ListRow {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let (bg, line) = if self.selected {
            (theme::SELECT_BG, theme::SELECT_LINE)
        } else {
            (theme::BG, theme::BG)
        };
        let row = div()
            .id(self.id)
            .flex()
            .items_center()
            .gap(px(10.))
            .w_full()
            .p(px(8.))
            .rounded(px(10.))
            .border_1()
            .border_color(c(line))
            .bg(c(bg))
            .cursor_pointer()
            .when(!self.selected, |row| {
                row.hover(|s| s.bg(c(theme::NAV_ACTIVE)))
            })
            .child(
                div()
                    .w(px(14.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(mark(self.mark)),
            )
            .child(
                div()
                    .w(px(30.))
                    .h(px(52.))
                    .flex_none()
                    .relative()
                    .rounded(px(5.))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .bg(c(theme::THUMB_BOTTOM))
                    .child(div().h(px(26.)).bg(c(theme::THUMB_TOP)))
                    .children(self.thumbnail.map(|image| {
                        img(image)
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .rounded(px(5.))
                            .object_fit(ObjectFit::Cover)
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(17.))
                            .text_color(c(theme::TEXT))
                            .child(self.title),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(c(self.meta_color))
                            .truncate()
                            .child(self.meta),
                    ),
            );
        match self.on_click {
            Some(handler) => row.on_click(handler),
            None => row,
        }
    }
}

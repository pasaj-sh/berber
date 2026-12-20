use std::rc::Rc;

use gpui::{
    App, FontWeight, MouseButton, Pixels, SharedString, Window, WindowControlArea, div, prelude::*,
    px,
};

use crate::screens::Screen;
use crate::theme::{self, c};

pub const WIDTH: Pixels = px(216.);

type Navigate = Rc<dyn Fn(Screen, &mut Window, &mut App) + 'static>;

/// The app's left column: the logo, the screens and what berber is set up with.
#[derive(IntoElement)]
pub struct Sidebar {
    active: Screen,
    pending: usize,
    footer: [SharedString; 2],
    corner: Pixels,
    top_corner: Option<Pixels>,
    on_navigate: Navigate,
}

impl Sidebar {
    pub fn new(
        active: Screen,
        pending: usize,
        footer: [SharedString; 2],
        on_navigate: impl Fn(Screen, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            active,
            pending,
            footer,
            corner: px(0.),
            top_corner: None,
            on_navigate: Rc::new(on_navigate),
        }
    }

    /// Rounds the bottom-left corner to match the window's.
    pub fn corner(mut self, radius: Pixels) -> Self {
        self.corner = radius;
        self
    }

    /// Runs the column up to the window's top edge, with the logo in the title bar's row
    /// doubling as a handle to move the window.
    pub fn in_title_row(mut self, radius: Pixels) -> Self {
        self.top_corner = Some(radius);
        self
    }

    fn item(&self, screen: Screen) -> impl IntoElement {
        let active = screen == self.active;
        let navigate = self.on_navigate.clone();
        let badge = (screen == Screen::Review && self.pending > 0).then(|| {
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::EXTRA_BOLD)
                .text_color(c(theme::BG))
                .bg(c(theme::PURPLE_SOFT))
                .rounded(px(10.))
                .px(px(8.))
                .py(px(1.))
                .child(self.pending.to_string())
        });
        div()
            .id(screen.id())
            .flex()
            .items_center()
            .justify_between()
            .min_h(px(44.))
            .px(px(12.))
            .rounded(px(8.))
            .cursor_pointer()
            .text_color(c(if active { theme::TEXT } else { theme::TEXT_DIM }))
            .when(active, |item| {
                item.bg(c(theme::NAV_ACTIVE))
                    .font_weight(FontWeight::EXTRA_BOLD)
            })
            .when(!active, |item| {
                item.hover(|s| s.bg(c(0x141418)).text_color(c(theme::TEXT)))
            })
            .on_click(move |_, window, cx| navigate(screen, window, cx))
            .child(screen.label())
            .children(badge)
    }
}

impl RenderOnce for Sidebar {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let [profile, llm] = self.footer.clone();
        div()
            .w(WIDTH)
            .flex_none()
            .h_full()
            .px(px(12.))
            .pt(px(if self.top_corner.is_some() { 14. } else { 8. }))
            .pb(px(20.))
            .border_r_1()
            .border_color(c(theme::LINE))
            .bg(c(theme::SIDEBAR))
            .rounded_bl(self.corner)
            .rounded_tl(self.top_corner.unwrap_or_default())
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .id("sidebar-logo")
                    .px(px(10.))
                    .pb(px(22.))
                    .when(self.top_corner.is_some(), |logo| {
                        if cfg!(target_os = "windows") {
                            logo.window_control_area(WindowControlArea::Drag)
                        } else {
                            logo.on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.start_window_move()
                            })
                        }
                    })
                    .child(super::logo()),
            )
            .child(self.item(Screen::Streams))
            .child(self.item(Screen::Review))
            .child(self.item(Screen::Approved))
            .child(self.item(Screen::Brand))
            .child(div().flex_1())
            .child(self.item(Screen::Settings))
            .child(
                div()
                    .mt(px(8.))
                    .p(px(12.))
                    .border_t_1()
                    .border_color(c(theme::LINE))
                    .text_size(px(12.))
                    .line_height(px(19.))
                    .text_color(c(theme::MUTED))
                    .child(profile)
                    .child(llm),
            )
    }
}

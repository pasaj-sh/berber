use gpui::{
    App, ClickEvent, Context, FocusHandle, KeyBinding, MouseButton, Pixels, Point, Role,
    SharedString, Window, WindowControlArea, actions, div, point, prelude::*, px, svg,
};

use crate::components::{frame, sidebar};
use crate::i18n::{self, K};
use crate::screens::Screen;
use crate::theme::{self, c, ca};

actions!(berber, [FocusNext, FocusPrevious]);

pub const HEIGHT: Pixels = px(38.);

/// Where macOS puts the traffic lights, centred in the bar.
pub const TRAFFIC_LIGHTS: Point<Pixels> = point(px(14.), px(13.));

const MAC: bool = cfg!(target_os = "macos");
const WINDOWS: bool = cfg!(target_os = "windows");

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrevious, None),
    ]);
}

/// The strip across the top of the window: it moves the window, names the screen and, outside
/// macOS, holds the minimize, maximize and close buttons.
pub struct TitleBar {
    screen: Screen,
    should_move: bool,
    controls: [FocusHandle; 3],
}

impl TitleBar {
    pub fn new(screen: Screen, cx: &mut Context<Self>) -> Self {
        let control = |index| cx.focus_handle().tab_index(index).tab_stop(true);
        Self {
            screen,
            should_move: false,
            controls: [control(1), control(2), control(3)],
        }
    }

    pub fn set_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        self.screen = screen;
        cx.notify();
    }

    fn control(&self, control: Control, window: &Window) -> impl IntoElement {
        let focus = &self.controls[control as usize];
        let lit = focus.is_focused(window);
        let maximized = window.is_maximized();
        let (fill, ink) = control.colors();
        div()
            .id(control.id())
            .group(control.id())
            .track_focus(focus)
            .role(Role::Button)
            .aria_label(control.label(maximized))
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .when(WINDOWS, |d| d.window_control_area(control.area()))
            .on_mouse_move(|_, _, cx| cx.stop_propagation())
            .on_click(move |event, window, cx| {
                cx.stop_propagation();
                // On Windows the system handles mouse clicks on the control areas.
                if !WINDOWS || matches!(event, ClickEvent::Keyboard(_)) {
                    control.run(window);
                }
            })
            .child(
                div()
                    .size(px(14.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(c(if lit { fill } else { theme::LINE_DASHED }))
                    .group_hover(control.id(), |s| s.bg(c(fill)))
                    .when(lit, |d| d.border_1().border_color(c(theme::TEXT)))
                    .child(
                        svg()
                            .data(control.glyph(maximized))
                            .size(px(8.))
                            .text_color(if lit { c(ink).into() } else { ca(0x00000000) })
                            .group_hover(control.id(), |s| s.text_color(c(ink))),
                    ),
            )
    }
}

impl Render for TitleBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let radii = frame::radii(window);
        let place: SharedString =
            format!("{} · {}", i18n::t(K::AppTitle), self.screen.label()).into();
        let controls = (!MAC).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .pr(px(8.))
                .child(self.control(Control::Minimize, window))
                .child(self.control(Control::Maximize, window))
                .child(self.control(Control::Close, window))
        });
        div()
            .id("title-bar")
            .h(HEIGHT)
            .w_full()
            .flex_none()
            .flex()
            .when(WINDOWS, |bar| {
                bar.window_control_area(WindowControlArea::Drag)
            })
            .when(!WINDOWS, |bar| {
                bar.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.should_move = true),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.should_move = false),
                )
                .on_mouse_down_out(cx.listener(|this, _, _, _| this.should_move = false))
                // Moving starts on the first drag rather than on the press, so a double click
                // still reaches the bar.
                .on_mouse_move(cx.listener(|this, _, window, _| {
                    if this.should_move {
                        this.should_move = false;
                        window.start_window_move();
                    }
                }))
                .on_click(|event, window, _| {
                    if event.click_count() == 2 {
                        if MAC {
                            window.titlebar_double_click();
                        } else {
                            window.zoom_window();
                        }
                    }
                })
            })
            .when(!MAC && !WINDOWS, |bar| {
                bar.on_mouse_down(MouseButton::Right, |event, window, _| {
                    window.show_window_menu(event.position)
                })
            })
            .when(MAC, |bar| {
                bar.child(
                    div()
                        .w(sidebar::WIDTH)
                        .flex_none()
                        .h_full()
                        .bg(c(theme::SIDEBAR))
                        .border_r_1()
                        .border_color(c(theme::LINE))
                        .rounded_tl(radii.top_left),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pl(px(20.))
                    .border_b_1()
                    .border_color(c(theme::LINE))
                    .rounded_tr(radii.top_right)
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(c(theme::FAINT))
                            .whitespace_nowrap()
                            .child(place),
                    )
                    .children(controls),
            )
    }
}

#[derive(Clone, Copy)]
enum Control {
    Minimize,
    Maximize,
    Close,
}

impl Control {
    fn id(self) -> &'static str {
        match self {
            Self::Minimize => "window-minimize",
            Self::Maximize => "window-maximize",
            Self::Close => "window-close",
        }
    }

    fn label(self, maximized: bool) -> &'static str {
        i18n::t(match self {
            Self::Minimize => K::WindowMinimize,
            Self::Maximize if maximized => K::WindowRestore,
            Self::Maximize => K::WindowMaximize,
            Self::Close => K::WindowClose,
        })
    }

    /// The circle's colour on hover and the glyph's on top of it.
    fn colors(self) -> (u32, u32) {
        match self {
            Self::Minimize => (theme::PURPLE, 0xFFFFFF),
            Self::Maximize => (theme::GREEN, theme::BG),
            Self::Close => (0xFF0000, 0xFFFFFF),
        }
    }

    fn glyph(self, maximized: bool) -> &'static [u8] {
        match self {
            Self::Minimize => GLYPH_MINIMIZE,
            Self::Maximize if maximized => GLYPH_RESTORE,
            Self::Maximize => GLYPH_MAXIMIZE,
            Self::Close => GLYPH_CLOSE,
        }
    }

    fn area(self) -> WindowControlArea {
        match self {
            Self::Minimize => WindowControlArea::Min,
            Self::Maximize => WindowControlArea::Max,
            Self::Close => WindowControlArea::Close,
        }
    }

    fn run(self, window: &mut Window) {
        match self {
            Self::Minimize => window.minimize_window(),
            Self::Maximize => window.zoom_window(),
            Self::Close => window.remove_window(),
        }
    }
}

const GLYPH_MINIMIZE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><path d="M1.5 5h7" stroke="#000" stroke-width="1.6" stroke-linecap="round"/></svg>"##;
const GLYPH_MAXIMIZE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect x="1.8" y="1.8" width="6.4" height="6.4" rx="1" fill="none" stroke="#000" stroke-width="1.6"/></svg>"##;
const GLYPH_RESTORE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10" fill="none" stroke="#000" stroke-width="1.4"><rect x="1.2" y="3.6" width="5.2" height="5.2" rx="0.8"/><path d="M3.6 1.2h4.4a0.8 0.8 0 0 1 0.8 0.8v4.4"/></svg>"##;
const GLYPH_CLOSE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><path d="M2 2l6 6M8 2l-6 6" stroke="#000" stroke-width="1.6" stroke-linecap="round"/></svg>"##;

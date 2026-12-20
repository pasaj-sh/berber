use gpui::{
    Bounds, Corners, CursorStyle, Decorations, Div, HitboxBehavior, MouseButton, Pixels, Point,
    ResizeEdge, Size, Stateful, Tiling, Window, canvas, div, point, prelude::*, px,
    transparent_black,
};

use crate::theme::{self, c, ca};

/// The see-through margin around a client-decorated window that holds its shadow and resize
/// handles.
const INSET: Pixels = px(10.);
const RADIUS: Pixels = px(10.);
const BORDER: Pixels = px(1.);

/// Whether the window draws its own title bar: always on macOS and Windows, and on Linux
/// unless the compositor insists on drawing its own.
pub fn draws_title_bar(window: &Window) -> bool {
    !cfg!(target_os = "linux") || matches!(window.window_decorations(), Decorations::Client { .. })
}

fn tiling(window: &Window) -> Option<Tiling> {
    match window.window_decorations() {
        Decorations::Client { tiling } if cfg!(target_os = "linux") => Some(tiling),
        _ => None,
    }
}

/// The rounding of the window's corners, for the elements that paint into them.
pub fn radii(window: &Window) -> Corners<Pixels> {
    let Some(tiling) = tiling(window) else {
        return Corners::all(px(0.));
    };
    let radius = |tiled: bool| if tiled { px(0.) } else { RADIUS - BORDER };
    Corners {
        top_left: radius(tiling.top || tiling.left),
        top_right: radius(tiling.top || tiling.right),
        bottom_left: radius(tiling.bottom || tiling.left),
        bottom_right: radius(tiling.bottom || tiling.right),
    }
}

/// Wraps the window's content in the shadow, border and resize handles of a client-decorated
/// window. Elsewhere it is a plain container.
pub fn frame(content: impl IntoElement, window: &mut Window) -> Stateful<Div> {
    let Some(tiling) = tiling(window) else {
        if cfg!(target_os = "linux") {
            window.set_client_inset(px(0.));
        }
        return div().id("window").size_full().child(content);
    };
    window.set_client_inset(INSET);
    let inner = radii(window);
    window.set_client_corner_radii(Corners {
        top_left: outer(inner.top_left),
        top_right: outer(inner.top_right),
        bottom_left: outer(inner.bottom_left),
        bottom_right: outer(inner.bottom_right),
    });

    div()
        .id("window")
        .size_full()
        .bg(transparent_black())
        .when(!tiling.top, |d| d.pt(INSET))
        .when(!tiling.bottom, |d| d.pb(INSET))
        .when(!tiling.left, |d| d.pl(INSET))
        .when(!tiling.right, |d| d.pr(INSET))
        .on_mouse_move(|_, window, _| window.refresh())
        .on_mouse_down(MouseButton::Left, move |event, window, _| {
            let size = window.window_bounds().get_bounds().size;
            if let Some(edge) = resize_edge(event.position, size, tiling) {
                window.start_window_resize(edge);
            }
        })
        .child(
            div()
                .size_full()
                .cursor(CursorStyle::Arrow)
                .rounded_tl(outer(inner.top_left))
                .rounded_tr(outer(inner.top_right))
                .rounded_bl(outer(inner.bottom_left))
                .rounded_br(outer(inner.bottom_right))
                .border_color(c(theme::LINE_TABLE))
                .when(!tiling.top, |d| d.border_t(BORDER))
                .when(!tiling.bottom, |d| d.border_b(BORDER))
                .when(!tiling.left, |d| d.border_l(BORDER))
                .when(!tiling.right, |d| d.border_r(BORDER))
                .when(!tiling.is_tiled(), |d| {
                    d.shadow(vec![
                        gpui::BoxShadow::new(px(0.), px(2.), ca(0x00000088))
                            .blur_radius(INSET / 2.),
                    ])
                })
                .on_mouse_move(|_, _, cx| cx.stop_propagation())
                .child(content),
        )
        .child(
            canvas(
                |_, window, _| {
                    let size = window.window_bounds().get_bounds().size;
                    window.insert_hitbox(
                        Bounds::new(point(px(0.), px(0.)), size),
                        HitboxBehavior::Normal,
                    )
                },
                move |_, hitbox, window, _| {
                    let size = window.window_bounds().get_bounds().size;
                    let Some(edge) = resize_edge(window.mouse_position(), size, tiling) else {
                        return;
                    };
                    let cursor = match edge {
                        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
                        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
                        ResizeEdge::TopLeft | ResizeEdge::BottomRight => {
                            CursorStyle::ResizeUpLeftDownRight
                        }
                        ResizeEdge::TopRight | ResizeEdge::BottomLeft => {
                            CursorStyle::ResizeUpRightDownLeft
                        }
                    };
                    window.set_cursor_style(cursor, &hitbox);
                },
            )
            .size_full()
            .absolute()
            .top_0()
            .left_0(),
        )
}

fn outer(inner: Pixels) -> Pixels {
    if inner > px(0.) {
        inner + BORDER
    } else {
        inner
    }
}

fn resize_edge(pos: Point<Pixels>, size: Size<Pixels>, tiling: Tiling) -> Option<ResizeEdge> {
    // Corners are grabbable a little way along each side, so they are easier to hit.
    let corner = INSET * 2.;
    let top = !tiling.top && pos.y < INSET;
    let bottom = !tiling.bottom && pos.y > size.height - INSET;
    let left = !tiling.left && pos.x < INSET;
    let right = !tiling.right && pos.x > size.width - INSET;
    let near_top = !tiling.top && pos.y < corner;
    let near_bottom = !tiling.bottom && pos.y > size.height - corner;
    let near_left = !tiling.left && pos.x < corner;
    let near_right = !tiling.right && pos.x > size.width - corner;
    Some(match () {
        _ if (top && near_left) || (left && near_top) => ResizeEdge::TopLeft,
        _ if (top && near_right) || (right && near_top) => ResizeEdge::TopRight,
        _ if (bottom && near_left) || (left && near_bottom) => ResizeEdge::BottomLeft,
        _ if (bottom && near_right) || (right && near_bottom) => ResizeEdge::BottomRight,
        _ if top => ResizeEdge::Top,
        _ if bottom => ResizeEdge::Bottom,
        _ if left => ResizeEdge::Left,
        _ if right => ResizeEdge::Right,
        _ => return None,
    })
}

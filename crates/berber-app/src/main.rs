mod app;
mod components;
mod data;
mod format;
mod i18n;
mod player;
mod screens;
mod theme;

use std::borrow::Cow;

use anyhow::Result;
use gpui::{
    App, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowDecorations, WindowOptions,
    actions, prelude::*, px, size,
};
use gpui_platform::application;

actions!(berber, [Quit]);

/// Matches the .desktop file's name, which is how Linux desktops find the window's icon.
const APP_ID: &str = "sh.pasaj.berber";

/// X11 reads the window icon from the window itself; Wayland goes through the .desktop file.
#[cfg(target_os = "linux")]
fn window_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    let png = include_bytes!("../../../assets/icons/berber-128.png");
    image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .map(|icon| std::sync::Arc::new(icon.into_rgba8()))
        .ok()
}

#[cfg(not(target_os = "linux"))]
fn window_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    None
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let review = match std::env::args().nth(1) {
        Some(arg) => Some(
            arg.trim_start_matches('#')
                .parse::<i64>()
                .map_err(|_| anyhow::anyhow!("usage: berber-app [stream number]"))?,
        ),
        None => None,
    };
    let (data, events) = data::Data::open()?;
    i18n::set_language(data.settings.language);

    application().run(move |cx: &mut App| {
        let fonts = theme::FONTS.iter().map(|f| Cow::Borrowed(*f)).collect();
        if let Err(err) = cx.text_system().add_fonts(fonts) {
            eprintln!("could not load the fonts: {err:#}");
        }
        components::text_field::bind_keys(cx);
        screens::review::bind_keys(cx);
        components::title_bar::bind_keys(cx);
        cx.bind_keys([KeyBinding::new(
            components::text_field::secondary!("q"),
            Quit,
            None,
        )]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| cx.quit()).detach();

        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(1100.), px(680.))),
                titlebar: Some(TitlebarOptions {
                    title: Some(i18n::t(i18n::K::AppTitle).into()),
                    appears_transparent: true,
                    traffic_light_position: Some(components::title_bar::TRAFFIC_LIGHTS),
                }),
                app_owns_titlebar_drag: true,
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some(APP_ID.into()),
                icon: window_icon(),
                focus: true,
                ..Default::default()
            },
            move |window, cx| {
                let view = cx.new(|cx| {
                    let mut berber = app::Berber::new(data, events, window, cx);
                    if let Some(id) = review {
                        berber.review(id, window, cx);
                    }
                    berber
                });
                if review.is_none() {
                    let focus = view.read(cx).focus_handle();
                    window.focus(&focus, cx);
                }
                view
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    Ok(())
}

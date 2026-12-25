#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api_key;
mod app;
mod components;
mod data;
mod downloads;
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

#[derive(Clone, Copy)]
enum Start {
    Streams,
    Approved,
    Brand,
    Settings,
    Review(i64),
    /// The stream, the short, and whether to show its framing rather than its captions.
    Editor(i64, i64, bool),
    /// The stream, and whether to hand it to the worker straight away.
    Processing(i64, bool),
    /// The setup step, counted from 1 as the walkthrough shows it.
    Setup(usize),
}

impl Start {
    /// `streams`, `approved`, `brand`, `settings`, `review:3`, `editor:3:12`, `framing:3:12`, `processing:3`,
    /// `processing:3:start` or `setup:2`, as given in `BERBER_START_SCREEN`.
    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split(':');
        let screen = parts.next()?;
        let number = parts.next().map(|n| n.trim_start_matches('#'));
        let third = parts.next();
        if parts.next().is_some() {
            return None;
        }
        let id = || number?.parse::<i64>().ok();
        let start = match (screen, third) {
            (_, None) => false,
            ("processing", Some("start")) => true,
            ("editor" | "framing", Some(_)) => false,
            _ => return None,
        };
        Some(match screen {
            "streams" => Self::Streams,
            "approved" => Self::Approved,
            "brand" => Self::Brand,
            "settings" => Self::Settings,
            "review" => Self::Review(id()?),
            "editor" | "framing" => Self::Editor(
                id()?,
                third?.trim_start_matches('#').parse().ok()?,
                screen == "framing",
            ),
            "processing" => Self::Processing(id()?, start),
            "setup" | "wizard" => Self::Setup(number.map_or(Some(1), |n| n.parse().ok())?),
            _ => return None,
        })
    }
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
    i18n::set_language(data.settings().language);
    let start = match std::env::var("BERBER_START_SCREEN") {
        Ok(text) => Start::parse(&text).ok_or_else(|| {
            anyhow::anyhow!(
                "BERBER_START_SCREEN takes streams, approved, brand, settings, review:<stream>, editor:<stream>:<short>, \
                 processing:<stream>[:start] or setup:<step>, not {text:?}"
            )
        })?,
        Err(_) => match review {
            Some(id) => Start::Review(id),
            None if data.first_launch => Start::Setup(1),
            None => Start::Streams,
        },
    };

    application().run(move |cx: &mut App| {
        let fonts = theme::FONTS.iter().map(|f| Cow::Borrowed(*f)).collect();
        if let Err(err) = cx.text_system().add_fonts(fonts) {
            eprintln!("could not load the fonts: {err:#}");
        }
        components::text_field::bind_keys(cx);
        screens::review::bind_keys(cx);
        screens::editor::bind_keys(cx);
        screens::approved::bind_keys(cx);
        components::title_bar::bind_keys(cx);
        cx.bind_keys([KeyBinding::new(
            components::text_field::secondary!("q"),
            Quit,
            None,
        )]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| cx.quit()).detach();

        // Smaller when it would not fit. Wayland names no primary display, so there the window
        // has to fit on every one.
        let mut window = size(px(1440.), px(900.));
        let displays = match cx.primary_display() {
            Some(display) => vec![display],
            None => cx.displays(),
        };
        for display in displays {
            let room = display.visible_bounds().size;
            window.width = window.width.min(room.width);
            window.height = window.height.min(room.height);
        }
        let bounds = Bounds::centered(None, window, cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(1200.), px(680.))),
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
                    match start {
                        Start::Streams => {}
                        Start::Approved => berber.approved(window, cx),
                        Start::Brand => berber.brand(window, cx),
                        Start::Settings => berber.settings(window, cx),
                        Start::Review(id) => berber.review(id, window, cx),
                        Start::Editor(id, position, framing) => {
                            berber.edit(id, position, window, cx);
                            if framing {
                                berber.show_framing(cx);
                            }
                        }
                        Start::Processing(id, start) => {
                            berber.process(id, window, cx);
                            if start {
                                berber.start_processing(cx);
                            }
                        }
                        Start::Setup(step) => berber.setup(step.saturating_sub(1), window, cx),
                    }
                    berber
                });
                if !matches!(
                    start,
                    Start::Review(_) | Start::Editor(..) | Start::Approved
                ) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_screens_parse() {
        assert!(matches!(Start::parse("streams"), Some(Start::Streams)));
        assert!(matches!(Start::parse("approved"), Some(Start::Approved)));
        assert!(matches!(Start::parse("brand"), Some(Start::Brand)));
        assert!(matches!(Start::parse("settings"), Some(Start::Settings)));
        assert!(matches!(Start::parse("review:#3"), Some(Start::Review(3))));
        assert!(matches!(
            Start::parse("processing:5"),
            Some(Start::Processing(5, false))
        ));
        assert!(matches!(
            Start::parse("processing:5:start"),
            Some(Start::Processing(5, true))
        ));
        assert!(matches!(Start::parse("setup"), Some(Start::Setup(1))));
        assert!(matches!(Start::parse("wizard:4"), Some(Start::Setup(4))));
        assert!(matches!(
            Start::parse("editor:1:#12"),
            Some(Start::Editor(1, 12, false))
        ));
        assert!(matches!(
            Start::parse("framing:1:12"),
            Some(Start::Editor(1, 12, true))
        ));
        assert!(Start::parse("editor:1").is_none());
        assert!(Start::parse("review:1:2").is_none());
        assert!(Start::parse("processing").is_none());
        assert!(Start::parse("processing:5:go").is_none());
        assert!(Start::parse("elsewhere").is_none());
    }
}

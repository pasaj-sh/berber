mod player;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use anyhow::{Context as _, Result};
use gpui::{
    App, Context, FocusHandle, KeyDownEvent, ObjectFit, RenderImage, SharedString, Task, Window,
    WindowBounds, WindowOptions, div, img, prelude::*, px, rgb, size,
};
use gpui_platform::application;
use player::Player;

struct Args {
    path: PathBuf,
    scale: Option<(u32, u32)>,
    exit_at_end: bool,
}

fn parse_args() -> Result<Args> {
    let mut path = None;
    let mut scale = None;
    let mut exit_at_end = false;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--scale" => {
                let v = it.next().context("--scale needs WxH")?;
                let (w, h) = v.split_once('x').context("--scale needs WxH")?;
                scale = Some((w.parse()?, h.parse()?));
            }
            "--exit-at-end" => exit_at_end = true,
            _ => path = Some(PathBuf::from(a)),
        }
    }
    Ok(Args {
        path: path.context("usage: berber-app <video> [--scale WxH] [--exit-at-end]")?,
        scale,
        exit_at_end,
    })
}

#[derive(Default)]
struct Second {
    renders: u32,
    shown: u32,
    skipped: u32,
    drift_ms_sum: f64,
    drift_ms_max: f64,
}

#[derive(Default)]
struct Totals {
    renders: u64,
    shown: u64,
    skipped: u64,
    worst_drift_ms: f64,
}

struct PlayerView {
    args: Args,
    player: Player,
    current: Option<Arc<RenderImage>>,
    current_pts: f64,
    focus: FocusHandle,
    second: Second,
    second_started: Instant,
    totals: Totals,
    status: SharedString,
    ended: bool,
    // Replacing the task cancels the pending wake-up.
    redraw: Option<Task<()>>,
}

impl PlayerView {
    fn new(args: Args, cx: &mut Context<Self>) -> Result<Self> {
        let player = Player::open(&args.path, 0.0, args.scale)?;
        eprintln!(
            "playing {} ({}x{} @ {:.2} fps, {:.1} s, sound: {})",
            args.path.display(),
            player.info.width,
            player.info.height,
            player.info.fps,
            player.info.duration,
            if player.info.has_audio { "yes" } else { "no" },
        );
        Ok(Self {
            args,
            player,
            current: None,
            current_pts: 0.0,
            focus: cx.focus_handle(),
            second: Second::default(),
            second_started: Instant::now(),
            totals: Totals::default(),
            status: "".into(),
            ended: false,
            redraw: None,
        })
    }

    fn seek(&mut self, delta: f64) {
        let target = (self.player.clock.now() + delta)
            .clamp(0.0, (self.player.info.duration - 0.5).max(0.0));
        match Player::open(&self.args.path, target, self.args.scale) {
            Ok(p) => {
                self.player = p;
                self.ended = false;
            }
            Err(e) => eprintln!("seek failed: {e:#}"),
        }
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.second.renders += 1;
        let (frame, skipped) = self.player.take_due_frame();
        self.second.skipped += skipped;
        if let Some(frame) = frame {
            self.second.shown += 1;
            let drift_ms = (frame.pts - self.player.clock.now()) * 1000.0;
            self.second.drift_ms_sum += drift_ms;
            self.second.drift_ms_max = self.second.drift_ms_max.max(drift_ms.abs());
            self.current_pts = frame.pts;
            // Free the previous picture's texture; GPUI drops it once no frame uses it.
            if let Some(old) = self.current.replace(frame.image) {
                cx.drop_image(old, Some(window));
            }
        }

        if self.second_started.elapsed().as_secs_f64() >= 1.0 {
            let s = std::mem::take(&mut self.second);
            let avg_drift = if s.shown > 0 {
                s.drift_ms_sum / s.shown as f64
            } else {
                0.0
            };
            let underruns = self.player.counters.audio_underruns.load(Ordering::Relaxed);
            let line = format!(
                "t={:5.1}s  drawn {:3}/s  shown {:2}/s  skipped {}  drift avg {:+.0} ms max {:.0} ms  sound underruns {}",
                self.player.clock.now(),
                s.renders,
                s.shown,
                s.skipped,
                avg_drift,
                s.drift_ms_max,
                underruns,
            );
            if !self.player.is_paused() {
                eprintln!("{line}");
                self.totals.renders += s.renders as u64;
                self.totals.shown += s.shown as u64;
                self.totals.skipped += s.skipped as u64;
                self.totals.worst_drift_ms = self.totals.worst_drift_ms.max(s.drift_ms_max);
            }
            self.status = line.into();
            self.second_started = Instant::now();
        }

        if !self.ended && self.player.finished() {
            self.ended = true;
            let t = &self.totals;
            eprintln!(
                "done: shown {} pictures, skipped {}, worst drift {:.0} ms, sound underruns {}",
                t.shown,
                t.skipped,
                t.worst_drift_ms,
                self.player.counters.audio_underruns.load(Ordering::Relaxed),
            );
            if self.args.exit_at_end {
                cx.quit();
            }
        }
    }
}

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.player.is_paused() && !self.ended {
            self.tick(window, cx);
            // Redraw when the next frame is due instead of on every vsync.
            let wait = self.player.next_due_in();
            self.redraw = Some(cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            }));
        } else {
            self.redraw = None;
        }
        let hint = if self.player.is_paused() {
            "duraklatıldı · Space: oynat"
        } else {
            "Space: duraklat · ←/→: 5 sn · Q: çık"
        };
        div()
            .id("player")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "space" => this.player.toggle_pause(),
                    "left" => this.seek(-5.0),
                    "right" => this.seek(5.0),
                    "q" | "escape" => cx.quit(),
                    _ => return,
                }
                window.refresh();
                cx.notify();
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x000000))
            .text_color(rgb(0xE8E8E8))
            .text_size(px(12.0))
            .child(
                div().flex_1().min_h_0().children(
                    self.current
                        .clone()
                        .map(|image| img(image).size_full().object_fit(ObjectFit::Contain)),
                ),
            )
            .child(
                div()
                    .px_3()
                    .py_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .bg(rgb(0x111111))
                    .child(format!(
                        "{:.1} / {:.1} s · {hint}",
                        self.current_pts, self.player.info.duration
                    ))
                    .child(self.status.clone()),
            )
    }
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let args = parse_args()?;
    application().run(move |cx: &mut App| {
        let bounds = gpui::Bounds::centered(None, size(px(450.0), px(860.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                focus: true,
                ..Default::default()
            },
            move |window, cx| {
                let view =
                    cx.new(|cx| PlayerView::new(args, cx).expect("could not open the video"));
                window.focus(&view.read(cx).focus.clone(), cx);
                view
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    Ok(())
}

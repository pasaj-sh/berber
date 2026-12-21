//! The speech model and tool downloads, run in the background and shared by the screens that
//! start them, so one download shows the same progress wherever it is looked at.

use std::rc::Rc;
use std::time::{Duration, Instant};

use berber_core::settings::WhisperModel;
use berber_core::tools::Progress;
use berber_core::{ErrorKind, Models, Tools};
use gpui::{Context, IntoElement, ParentElement, Styled, div, px};

use crate::components::progress_bar;
use crate::data::Data;
use crate::i18n::{self, K};
use crate::theme::{self, c};

#[derive(Clone, Copy)]
pub enum Fetch {
    Idle,
    Running {
        done: u64,
        total: Option<u64>,
        since: Instant,
    },
    Done,
    Failed(ErrorKind),
}

impl Fetch {
    pub fn running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }

    pub fn fraction(&self) -> f64 {
        match *self {
            Self::Running {
                done,
                total: Some(total),
                ..
            } if total > 0 => done as f64 / total as f64,
            Self::Done => 1.0,
            _ => 0.0,
        }
    }

    /// Seconds left at the speed so far, once there is a speed to go by.
    fn left(&self) -> Option<f64> {
        let Self::Running {
            done,
            total: Some(total),
            since,
        } = *self
        else {
            return None;
        };
        let elapsed = since.elapsed().as_secs_f64();
        if elapsed < 2.0 || done == 0 {
            return None;
        }
        Some(total.saturating_sub(done) as f64 / (done as f64 / elapsed))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Model,
    Tools,
}

enum FetchMessage {
    Progress(u64, Option<u64>),
    Ended(Option<ErrorKind>),
}

pub struct Downloads {
    data: Rc<Data>,
    pub model: Fetch,
    pub tools: Fetch,
    pub fetching: Option<WhisperModel>,
    installed: Vec<WhisperModel>,
}

impl Downloads {
    pub fn new(data: Rc<Data>) -> Self {
        let mut downloads = Self {
            data,
            model: Fetch::Idle,
            tools: Fetch::Idle,
            fetching: None,
            installed: Vec::new(),
        };
        downloads.rescan();
        downloads
    }

    pub fn rescan(&mut self) {
        self.installed = Models::new(&self.data.paths)
            .map(|models| {
                models
                    .status()
                    .into_iter()
                    .filter(|status| status.installed)
                    .map(|status| status.model)
                    .collect()
            })
            .unwrap_or_default();
    }

    pub fn installed(&self, model: WhisperModel) -> bool {
        self.installed.contains(&model)
    }

    /// Downloads the chosen speech model unless it is there or a download is running; a
    /// different model picked meanwhile follows once that one ends.
    pub fn fetch_model(&mut self, cx: &mut Context<Self>) {
        let model = self.data.settings().whisper_model;
        if self.model.running() || self.installed(model) {
            return;
        }
        self.fetching = Some(model);
        let paths = self.data.paths.clone();
        self.fetch(Slot::Model, cx, move |progress| {
            Models::new(&paths)?.install(model, progress).map(|_| ())
        });
    }

    pub fn fetch_tools(&mut self, cx: &mut Context<Self>) {
        if self.tools.running() || matches!(self.tools, Fetch::Done) {
            return;
        }
        let paths = self.data.paths.clone();
        self.fetch(Slot::Tools, cx, move |progress| {
            Tools::new(&paths)?.install_missing(progress).map(|_| ())
        });
    }

    fn fetch(
        &mut self,
        slot: Slot,
        cx: &mut Context<Self>,
        work: impl FnOnce(&mut dyn Progress) -> berber_core::Result<()> + Send + 'static,
    ) {
        let (tx, rx) = async_channel::unbounded();
        let spawned = std::thread::Builder::new()
            .name("download".into())
            .spawn(move || {
                let mut sent: Option<Instant> = None;
                let mut progress = |_: &str, done: u64, total: Option<u64>| {
                    if sent.is_some_and(|at| at.elapsed() < Duration::from_millis(200)) {
                        return;
                    }
                    sent = Some(Instant::now());
                    let _ = tx.send_blocking(FetchMessage::Progress(done, total));
                };
                let ended = work(&mut progress).err().map(|err| err.kind());
                let _ = tx.send_blocking(FetchMessage::Ended(ended));
            });
        if spawned.is_err() {
            *self.slot(slot) = Fetch::Failed(ErrorKind::Io);
            cx.notify();
            return;
        }
        *self.slot(slot) = Fetch::Running {
            done: 0,
            total: None,
            since: Instant::now(),
        };
        cx.spawn(async move |this, cx| {
            while let Ok(message) = rx.recv().await {
                let gone = this
                    .update(cx, |this, cx| this.fetched(slot, message, cx))
                    .is_err();
                if gone {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn slot(&mut self, slot: Slot) -> &mut Fetch {
        match slot {
            Slot::Model => &mut self.model,
            Slot::Tools => &mut self.tools,
        }
    }

    fn fetched(&mut self, slot: Slot, message: FetchMessage, cx: &mut Context<Self>) {
        match message {
            FetchMessage::Progress(done, total) => {
                if let Fetch::Running {
                    done: d, total: t, ..
                } = self.slot(slot)
                {
                    *d = done;
                    *t = total;
                }
            }
            FetchMessage::Ended(failed) => {
                *self.slot(slot) = match failed {
                    Some(kind) => Fetch::Failed(kind),
                    None => Fetch::Done,
                };
                if slot == Slot::Model {
                    self.fetching = None;
                    self.rescan();
                    if failed.is_none() {
                        self.fetch_model(cx);
                    }
                }
            }
        }
        cx.notify();
    }
}

pub fn download_line(fetch: Fetch) -> impl IntoElement {
    let (text, color, right) = match fetch {
        Fetch::Running { done, total, .. } => (
            i18n::fetching(done, total),
            theme::MUTED,
            fetch.left().map(i18n::time_left),
        ),
        Fetch::Done => (i18n::t(K::FetchReady).into(), theme::GREEN, None),
        Fetch::Failed(kind) => (
            format!("{} · {}", i18n::t(K::FetchFailed), i18n::error(kind)),
            theme::RED_SOFT,
            None,
        ),
        Fetch::Idle => (String::new(), theme::MUTED, None),
    };
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(progress_bar(fetch.fraction(), theme::GREEN, 8.))
        .child(
            div()
                .flex()
                .justify_between()
                .gap(px(12.))
                .text_size(px(13.))
                .text_color(c(color))
                .font_features(theme::tabular())
                .child(text)
                .children(right),
        )
}

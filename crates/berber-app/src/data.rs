//! berber's files, database and settings, and the worker that processes streams in the
//! background, with its events brought onto the UI thread.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use anyhow::{Context as _, Result};
use berber_core::pipeline::Event;
use berber_core::{Failure, Message, Paths, Pipeline, Settings, Store, Worker};
use gpui::{Context, EventEmitter};

pub struct Data {
    pub paths: Paths,
    pub store: Store,
    pub settings: Settings,
    pub worker: Option<Worker>,
    pub worker_error: Option<Failure>,
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

impl Data {
    /// Opens everything and starts the worker; its events come out of the returned channel.
    pub fn open() -> Result<(Rc<Self>, Option<async_channel::Receiver<Event>>)> {
        let paths = Paths::from_env().context("finding berber's folders")?;
        let store = Store::open(&paths.db_path())
            .with_context(|| format!("opening {}", paths.db_path().display()))?;
        let settings = Settings::load(&paths.config_path())
            .with_context(|| format!("reading {}", paths.config_path().display()))?;
        let (ffmpeg, ffprobe) = crate::player::locate(&paths);
        let (worker, events, worker_error) =
            match Worker::spawn(paths.clone(), Pipeline::standard()) {
                Ok((worker, events)) => {
                    let (tx, rx) = async_channel::unbounded();
                    std::thread::Builder::new()
                        .name("worker-events".into())
                        .spawn(move || {
                            while let Ok(event) = events.recv() {
                                if tx.send_blocking(event).is_err() {
                                    break;
                                }
                            }
                        })?;
                    (Some(worker), Some(rx), None)
                }
                Err(err) => {
                    eprintln!("the worker did not start: {err}");
                    (None, None, Some(Failure::from(&err)))
                }
            };
        let data = Self {
            paths,
            store,
            settings,
            worker,
            worker_error,
            ffmpeg,
            ffprobe,
        };
        Ok((Rc::new(data), events))
    }

    pub fn enqueue(&self, stream_id: i64) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| worker.enqueue(stream_id))
    }
}

/// Where a stream the worker is on has got to.
#[derive(Debug, Clone, PartialEq)]
pub struct Live {
    pub stage: Option<&'static str>,
    pub fraction: f64,
    pub message: Option<Message>,
}

/// The worker's events as they arrive; screens subscribe to it.
#[derive(Default)]
pub struct Hub {
    live: HashMap<i64, Live>,
}

impl EventEmitter<Event> for Hub {}

impl Hub {
    pub fn listen(&mut self, events: async_channel::Receiver<Event>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this.update(cx, |hub, cx| hub.apply(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn live(&self, stream_id: i64) -> Option<&Live> {
        self.live.get(&stream_id)
    }

    fn apply(&mut self, event: Event, cx: &mut Context<Self>) {
        let id = event.stream_id();
        match &event {
            Event::StageStarted { stage, .. } => {
                self.live.insert(
                    id,
                    Live {
                        stage: Some(stage),
                        fraction: 0.0,
                        message: None,
                    },
                );
            }
            Event::Progress {
                stage,
                fraction,
                message,
                ..
            } => {
                let live = self.live.entry(id).or_insert(Live {
                    stage: Some(stage),
                    fraction: 0.0,
                    message: None,
                });
                live.stage = Some(stage);
                live.fraction = *fraction;
                if message.is_some() {
                    live.message = message.clone();
                }
            }
            Event::StageFinished { .. }
            | Event::ShortReady { .. }
            | Event::RenderProgress { .. } => {}
            Event::StreamFinished { .. }
            | Event::StreamFailed { .. }
            | Event::StreamCancelled { .. } => {
                self.live.remove(&id);
            }
        }
        cx.emit(event);
        cx.notify();
    }

    /// Marks a stream as handed to the worker, before its first event.
    pub fn queued(&mut self, stream_id: i64, cx: &mut Context<Self>) {
        self.live.entry(stream_id).or_insert(Live {
            stage: None,
            fraction: 0.0,
            message: None,
        });
        cx.notify();
    }
}

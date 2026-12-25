//! berber's files, database and settings, and the worker that processes streams in the
//! background, with its events brought onto the UI thread.

use std::cell::{Ref, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context as _, Result};
use berber_core::pipeline::{Cancel, Env, Event, Render};
use berber_core::settings::Key;
use berber_core::store::StreamStatus;
use berber_core::{Failure, Message, Paths, Pipeline, Settings, Source, Store, Tools, Worker};
use gpui::{Context, EventEmitter, Image, ImageFormat, Task};

/// A rendered short's picture, made first when it is missing or older than the video. Slow, so
/// not for the UI thread.
pub fn thumbnail(
    ffmpeg: &Path,
    paths: &Paths,
    stream_id: i64,
    position: i64,
) -> Option<Arc<Image>> {
    let jpeg = berber_core::render::thumbnail(ffmpeg, paths, stream_id, position)
        .map_err(|err| eprintln!("no thumbnail for {position}: {err}"))
        .ok()?;
    let bytes = std::fs::read(jpeg).ok()?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Jpeg, bytes)))
}

pub struct Data {
    pub paths: Paths,
    pub store: Store,
    settings: RefCell<Settings>,
    pub first_launch: bool,
    pub worker: Option<Worker>,
    pub worker_error: Option<Failure>,
}

impl Data {
    /// Opens everything and starts the worker; its events come out of the returned channel.
    pub fn open() -> Result<(Rc<Self>, Option<async_channel::Receiver<Event>>)> {
        let paths = Paths::from_env().context("finding berber's folders")?;
        let store = Store::open(&paths.db_path())
            .with_context(|| format!("opening {}", paths.db_path().display()))?;
        let first_launch = !paths.config_path().exists();
        let settings = Settings::load(&paths.config_path())
            .with_context(|| format!("reading {}", paths.config_path().display()))?;
        let (worker, events, worker_error) =
            match Worker::spawn_auto(paths.clone(), Pipeline::standard()) {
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
            settings: RefCell::new(settings),
            first_launch,
            worker,
            worker_error,
        };
        Ok((Rc::new(data), events))
    }

    /// Where ffmpeg is now: berber may have downloaded it since it was started.
    pub fn ffmpeg(&self) -> PathBuf {
        crate::player::locate(&self.paths).0
    }

    pub fn settings(&self) -> Ref<'_, Settings> {
        self.settings.borrow()
    }

    /// Changes one setting and saves the file; the worker picks it up from the next stream.
    pub fn set(&self, key: Key, value: &str) -> berber_core::Result<()> {
        let mut changed = self.settings().clone();
        changed.set_value(key, value)?;
        changed.save(&self.paths.config_path())?;
        *self.settings.borrow_mut() = changed;
        Ok(())
    }

    /// Writes the settings as they are, so a later launch knows setup has been through.
    pub fn save_settings(&self) -> berber_core::Result<()> {
        self.settings().save(&self.paths.config_path())
    }

    pub fn enqueue(&self, stream_id: i64) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| worker.enqueue(stream_id))
    }

    pub fn cancel(&self, stream_id: i64) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| worker.cancel(stream_id))
    }

    /// Downloads the video of a stream whose video was deleted to free up space, leaving the
    /// rest of its work as it is. Returns whether the worker took it.
    pub fn redownload(&self, stream_id: i64) -> berber_core::Result<bool> {
        Pipeline::standard().reset(&self.store, &self.paths, stream_id, "video", false)?;
        Ok(self.enqueue(stream_id))
    }

    pub fn add_stream(&self, input: &str) -> berber_core::Result<Added> {
        let added = self.store.add_stream(&Source::parse(input)?)?;
        let id = added.stream.id;
        let queued = added.stream.status != StreamStatus::Done && self.enqueue(id);
        Ok(Added {
            id,
            is_new: added.is_new,
            queued,
        })
    }
}

/// Renders one short off the UI thread's database connection, reporting through `send`.
pub fn render_short(
    paths: &Paths,
    stream_id: i64,
    position: i64,
    send: &mut dyn FnMut(Event),
) -> berber_core::Result<()> {
    let store = Store::open(&paths.db_path())?;
    let tools = Tools::new(paths)?;
    let settings = Settings::load(&paths.config_path())?;
    let env = Env {
        store: &store,
        paths,
        tools: &tools,
        settings: &settings,
    };
    let stage = Render {
        positions: vec![position],
        ..Render::default()
    };
    Pipeline::new(vec![Box::new(stage)]).run_stages(env, stream_id, &Cancel::default(), send)
}

pub struct Added {
    pub id: i64,
    pub is_new: bool,
    pub queued: bool,
}

/// Where a stream the worker is on has got to.
#[derive(Debug, Clone, PartialEq)]
pub struct Live {
    pub stage: Option<&'static str>,
    pub fraction: f64,
    pub message: Option<Message>,
    /// When this berber handed it to the worker or first heard of it running.
    pub since: Instant,
}

impl Live {
    fn new(stage: Option<&'static str>) -> Self {
        Self {
            stage,
            fraction: 0.0,
            message: None,
            since: Instant::now(),
        }
    }
}

/// The worker's events as they arrive; screens subscribe to it.
#[derive(Default)]
pub struct Hub {
    live: HashMap<i64, Live>,
    /// Keeps the computer from sleeping, and macOS from slowing berber down in the
    /// background, for as long as it is held.
    awake: Option<Task<()>>,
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
                let live = self.live.entry(id).or_insert_with(|| Live::new(None));
                live.stage = Some(stage);
                live.fraction = 0.0;
                live.message = None;
            }
            Event::Progress {
                stage,
                fraction,
                message,
                ..
            } => {
                let live = self
                    .live
                    .entry(id)
                    .or_insert_with(|| Live::new(Some(stage)));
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
        self.stay_awake(cx);
        cx.emit(event);
        cx.notify();
    }

    /// Hours of work should not stop because nobody touched the computer.
    fn stay_awake(&mut self, cx: &mut Context<Self>) {
        if self.live.is_empty() {
            self.awake = None;
        } else if self.awake.is_none() {
            let guard = cx.prevent_idle_sleep("Processing a stream");
            self.awake = Some(cx.spawn(async move |_, _| match guard.await {
                Ok(_guard) => std::future::pending().await,
                Err(err) => eprintln!("the computer may go to sleep while working: {err:#}"),
            }));
        }
    }

    pub fn forget(&mut self, stream_id: i64, cx: &mut Context<Self>) {
        if self.live.remove(&stream_id).is_some() {
            self.stay_awake(cx);
            cx.notify();
        }
    }

    /// Marks a stream as handed to the worker, before its first event.
    pub fn queued(&mut self, stream_id: i64, cx: &mut Context<Self>) {
        self.live
            .entry(stream_id)
            .or_insert_with(|| Live::new(None));
        self.stay_awake(cx);
        cx.notify();
    }
}

//! The approved shorts of every stream: copying their text, exporting them to a folder and
//! noting where they were posted.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use berber_core::censor;
use berber_core::pipeline::Event;
use berber_core::render::export::{self, Exported};
use berber_core::render::{self, RenderState};
use berber_core::settings::Key;
use berber_core::store::{SharePlatform, Short, Stream};
use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Image,
    ImageFormat, KeyBinding, ObjectFit, PathPromptOptions, Subscription, Task, Window, actions,
    div, img, prelude::*, px,
};

use crate::components::button::{Button, Kind};
use crate::components::chip::{Chip, Tone};
use crate::components::dialog::{self, Dialog};
use crate::components::text_field::{TextField, TextFieldEvent};
use crate::components::{label, progress_bar, tooltip};
use crate::data::{Data, Hub, render_short};
use crate::format::{seconds, short_path};
use crate::i18n::{self, K};
use crate::player::{Media, Player};
use crate::screens::heading;
use crate::theme::{self, c};

actions!(approved, [TogglePlay]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        "space",
        TogglePlay,
        Some("Approved && !TextField"),
    )]);
}

const PLATFORMS: [SharePlatform; 3] = [
    SharePlatform::YouTube,
    SharePlatform::TikTok,
    SharePlatform::Instagram,
];
const TOAST_FOR: Duration = Duration::from_secs(3);
const UNDO_FOR: Duration = Duration::from_secs(7);

pub enum ApprovedEvent {
    OpenReview,
    Changed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Posted {
    No,
    Yes,
    All,
}

impl Posted {
    fn admits(self, short: &Short) -> bool {
        match self {
            Self::No => !short.shared,
            Self::Yes => short.shared,
            Self::All => true,
        }
    }
}

/// What is on disk for a short, looked at off the UI thread.
#[derive(Clone)]
struct Files {
    state: RenderState,
    thumbnail: Option<Arc<Image>>,
    exported: bool,
}

#[derive(Clone, PartialEq)]
enum Job {
    Queued,
    Rendering(f64),
    Copying,
    Failed(String),
}

enum Run {
    Progress(f64),
    Copying,
    Done(Result<Exported, String>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Title,
    Description,
}

struct Toast {
    text: String,
    undo: Option<i64>,
}

pub struct ApprovedScreen {
    data: Rc<Data>,
    focus: FocusHandle,
    streams: Vec<Stream>,
    shorts: Vec<Short>,
    files: HashMap<i64, Files>,
    stream_filter: Option<i64>,
    posted: Posted,
    selected: Option<i64>,
    player: Entity<Player>,
    title: Entity<TextField>,
    description: Entity<TextField>,
    editing: Option<Field>,
    jobs: HashMap<i64, Job>,
    queue: VecDeque<i64>,
    running: Option<Task<()>>,
    exported_now: usize,
    toast: Option<Toast>,
    toast_task: Option<Task<()>>,
    error: Option<String>,
    scan: Option<Task<()>>,
    deleting: Option<i64>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ApprovedEvent> for ApprovedScreen {}

impl Focusable for ApprovedScreen {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ApprovedScreen {
    pub fn new(
        data: Rc<Data>,
        hub: Entity<Hub>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let player = cx.new(|_| {
            let mut player = Player::new(data.ffmpeg.clone(), data.ffprobe.clone());
            player.compact(px(500.), px(200.));
            player
        });
        let title = cx.new(|cx| TextField::new("", window, cx));
        let description = cx.new(|cx| TextField::new("", window, cx).multiline(5));
        let field_events = |field: Field| {
            move |this: &mut Self,
                  _: &Entity<TextField>,
                  event: &TextFieldEvent,
                  window: &mut Window,
                  cx: &mut Context<Self>| match event {
                TextFieldEvent::Blur => this.save_field(field, cx),
                TextFieldEvent::Submit if field == Field::Title => {
                    this.save_field(field, cx);
                    window.focus(&this.focus, cx);
                }
                TextFieldEvent::Cancel => {
                    this.editing = None;
                    window.focus(&this.focus, cx);
                    cx.notify();
                }
                _ => {}
            }
        };
        let subscriptions = vec![
            cx.subscribe_in(&title, window, field_events(Field::Title)),
            cx.subscribe_in(&description, window, field_events(Field::Description)),
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.pause(cx);
                }
            }),
            cx.subscribe(&hub, |this, _, event: &Event, cx| {
                if let Event::RenderProgress {
                    short_id, fraction, ..
                } = event
                    && this.shorts.iter().any(|s| s.id == *short_id)
                    && !matches!(this.jobs.get(short_id), Some(Job::Queued | Job::Copying))
                {
                    if *fraction >= 1.0 {
                        this.jobs.remove(short_id);
                        this.rescan(cx);
                    } else {
                        this.jobs.insert(*short_id, Job::Rendering(*fraction));
                    }
                    cx.notify();
                }
            }),
        ];
        Self {
            data,
            focus: cx.focus_handle(),
            streams: Vec::new(),
            shorts: Vec::new(),
            files: HashMap::new(),
            stream_filter: None,
            posted: Posted::All,
            selected: None,
            player,
            title,
            description,
            editing: None,
            jobs: HashMap::new(),
            queue: VecDeque::new(),
            running: None,
            exported_now: 0,
            toast: None,
            toast_task: None,
            error: None,
            scan: None,
            deleting: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let store = &self.data.store;
        match store.approved_shorts() {
            Ok(shorts) => self.shorts = shorts,
            Err(err) => self.error = Some(i18n::error(err.kind()).into()),
        }
        let streams = store.streams().unwrap_or_default();
        self.streams = streams
            .into_iter()
            .rev()
            .filter(|s| self.shorts.iter().any(|short| short.stream_id == s.id))
            .collect();
        if self
            .stream_filter
            .is_some_and(|id| !self.streams.iter().any(|s| s.id == id))
        {
            self.stream_filter = None;
        }
        let keep = self
            .selected
            .filter(|id| self.visible().any(|s| s.id == *id));
        match keep.or_else(|| self.visible().next().map(|s| s.id)) {
            Some(id) if Some(id) != self.selected => self.select(id, cx),
            Some(_) => {}
            None => {
                self.selected = None;
                self.player.update(cx, |player, cx| player.unload(cx));
            }
        }
        self.rescan(cx);
        cx.notify();
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        self.player.update(cx, |player, cx| player.pause(cx));
    }

    fn visible(&self) -> impl Iterator<Item = &Short> {
        self.shorts.iter().filter(|s| {
            self.posted.admits(s) && self.stream_filter.is_none_or(|id| s.stream_id == id)
        })
    }

    fn current(&self) -> Option<&Short> {
        let id = self.selected?;
        self.shorts.iter().find(|s| s.id == id)
    }

    fn stream(&self, id: i64) -> Option<&Stream> {
        self.streams.iter().find(|s| s.id == id)
    }

    fn shown(&self, text: &str) -> String {
        censor::shown(text, self.data.settings().censor)
    }

    fn stream_name(&self, id: i64) -> String {
        self.stream(id)
            .map(|s| self.shown(&export::stream_title(s)))
            .unwrap_or_default()
    }

    /// Looks at every short's video, edit and export off the UI thread, and makes missing
    /// thumbnails.
    fn rescan(&mut self, cx: &mut Context<Self>) {
        let wanted: Vec<(i64, i64, i64, Option<PathBuf>)> = self
            .shorts
            .iter()
            .map(|s| (s.id, s.stream_id, s.position, s.exported_to.clone()))
            .collect();
        let paths = self.data.paths.clone();
        let ffmpeg = self.data.ffmpeg.clone();
        let (tx, rx) = async_channel::unbounded::<(i64, Files)>();
        let spawned = std::thread::Builder::new()
            .name("approved-files".into())
            .spawn(move || {
                for (id, stream_id, position, exported_to) in wanted {
                    let state = render::state(&paths, stream_id, position);
                    let thumbnail = (state != RenderState::Missing)
                        .then(|| render::thumbnail(&ffmpeg, &paths, stream_id, position))
                        .and_then(|made| {
                            made.map_err(|err| eprintln!("no thumbnail for {position}: {err}"))
                                .ok()
                        })
                        .and_then(|jpeg| std::fs::read(jpeg).ok())
                        .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Jpeg, bytes)));
                    let files = Files {
                        state,
                        thumbnail,
                        exported: exported_to.is_some_and(|path| path.is_file()),
                    };
                    if tx.send_blocking((id, files)).is_err() {
                        break;
                    }
                }
            });
        if let Err(err) = spawned {
            eprintln!("could not look at the shorts' files: {err}");
            return;
        }
        self.scan = Some(cx.spawn(async move |this, cx| {
            while let Ok((id, files)) = rx.recv().await {
                if this
                    .update(cx, |this, cx| {
                        this.files.insert(id, files);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    /// Loads the short paused: playback only starts when asked for.
    fn select(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.selected == Some(id) {
            return;
        }
        self.selected = Some(id);
        self.editing = None;
        self.error = None;
        let Some(short) = self.current().cloned() else {
            return;
        };
        let paths = &self.data.paths;
        let rendered = paths.short_video_path(short.stream_id, short.position);
        let media = if rendered.is_file() {
            Media::Rendered(rendered)
        } else {
            match self.stream(short.stream_id) {
                Some(stream) => Media::Source(paths.video_path(stream)),
                None => return,
            }
        };
        self.player
            .update(cx, |player, cx| player.load(media, &short.ranges, cx));
        cx.notify();
    }

    fn replace(&mut self, short: Short) {
        if let Some(slot) = self.shorts.iter_mut().find(|s| s.id == short.id) {
            *slot = short;
        }
    }

    fn edit_field(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        let Some(short) = self.current() else { return };
        let (entity, text) = match field {
            Field::Title => (&self.title, short.title.clone()),
            Field::Description => (&self.description, short.description.clone()),
        };
        let entity = entity.clone();
        let text = text.unwrap_or_default();
        entity.update(cx, |f, cx| f.set_text(&text, cx));
        self.editing = Some(field);
        window.focus(&entity.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    fn save_field(&mut self, field: Field, cx: &mut Context<Self>) {
        if self.editing != Some(field) {
            return;
        }
        self.editing = None;
        let Some(short) = self.current().cloned() else {
            return;
        };
        let store = &self.data.store;
        let saved = match field {
            Field::Title => {
                let text = self.title.read(cx).text().trim().to_string();
                (text != short.title.as_deref().unwrap_or_default())
                    .then(|| store.set_title(short.id, Some(&text)))
            }
            Field::Description => {
                let text = self.description.read(cx).text().trim().to_string();
                (text != short.description.as_deref().unwrap_or_default())
                    .then(|| store.set_description(short.id, Some(&text)))
            }
        };
        match saved {
            Some(Ok(short)) => self.replace(short),
            Some(Err(err)) => self.error = Some(i18n::error(err.kind()).into()),
            None => {}
        }
        cx.notify();
    }

    /// Copies the field, or with `None` the title and the description as exported.
    fn copy(&mut self, field: Option<Field>, cx: &mut Context<Self>) {
        let Some(short) = self.current() else { return };
        let censored = self.data.settings().censor;
        let text = match field {
            Some(Field::Title) => {
                censor::shown(short.title.as_deref().unwrap_or_default(), censored)
            }
            Some(Field::Description) => {
                censor::shown(short.description.as_deref().unwrap_or_default(), censored)
            }
            None => export::caption(short, censored).trim().to_string(),
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.show_toast(i18n::t(K::Copied).into(), None, cx);
    }

    fn show_toast(&mut self, text: String, undo: Option<i64>, cx: &mut Context<Self>) {
        self.toast = Some(Toast { text, undo });
        let wait = if undo.is_some() { UNDO_FOR } else { TOAST_FOR };
        self.toast_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                this.toast = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn toggle_share(&mut self, id: i64, platform: SharePlatform, cx: &mut Context<Self>) {
        let Some(short) = self.shorts.iter().find(|s| s.id == id) else {
            return;
        };
        let store = &self.data.store;
        let changed = if short.is_shared_on(platform) {
            store.unmark_shared(id, Some(platform))
        } else {
            store.mark_shared(id, platform, None)
        };
        match changed {
            Ok(short) => self.replace(short),
            Err(err) => self.error = Some(i18n::error(err.kind()).into()),
        }
        cx.notify();
    }

    fn unapprove(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected else { return };
        if matches!(
            self.jobs.get(&id),
            Some(Job::Queued | Job::Rendering(_) | Job::Copying)
        ) {
            return;
        }
        match self.data.store.reset_decision(id) {
            Ok(_) => {
                self.jobs.remove(&id);
                self.reload(cx);
                self.show_toast(i18n::t(K::Unapproved).into(), Some(id), cx);
                cx.emit(ApprovedEvent::Changed);
            }
            Err(err) => self.error = Some(i18n::error(err.kind()).into()),
        }
        cx.notify();
    }

    fn busy(&self, id: i64) -> bool {
        matches!(
            self.jobs.get(&id),
            Some(Job::Queued | Job::Rendering(_) | Job::Copying)
        )
    }

    fn delete_short(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.deleting.take() else {
            return;
        };
        if self.busy(id) {
            cx.notify();
            return;
        }
        let number = self.shorts.iter().find(|s| s.id == id).map(|s| s.position);
        if self.selected == Some(id) {
            self.player.update(cx, |player, cx| player.unload(cx));
            self.selected = None;
        }
        match berber_core::remove::short(&self.data.store, &self.data.paths, id) {
            Ok(removed) => {
                self.jobs.remove(&id);
                self.files.remove(&id);
                self.reload(cx);
                let text = match removed.left {
                    Some(left) => i18n::left_behind(&left.display().to_string()),
                    None => number.map(i18n::short_deleted).unwrap_or_default(),
                };
                self.show_toast(text, None, cx);
                cx.emit(ApprovedEvent::Changed);
            }
            Err(err) => {
                self.error = Some(i18n::error(err.kind()).into());
                self.reload(cx);
            }
        }
        cx.notify();
    }

    fn delete_dialog(&self, cx: &mut Context<Self>) -> Option<Dialog> {
        let short = self.shorts.iter().find(|s| Some(s.id) == self.deleting)?;
        let busy = self.busy(short.id);
        let exported = short
            .exported_to
            .as_ref()
            .map(|path| i18n::exported_copy_stays(&short_path(path)));
        Some(
            Dialog::new("delete-approved", i18n::delete_short_title(short.position))
                .on_dismiss(cx.listener(|this, _, _, cx| {
                    this.deleting = None;
                    cx.notify();
                }))
                .child(dialog::line(
                    self.shown(short.title.as_deref().unwrap_or_default()),
                    theme::TEXT,
                ))
                .child(dialog::line(i18n::t(K::DeleteShortBody), theme::BODY))
                .children(exported.map(|text| dialog::line(text, theme::BODY)))
                .child(dialog::line(i18n::t(K::DeleteNoUndo), theme::RED_SOFT))
                .button(
                    Button::new("delete-approved-cancel", i18n::t(K::Cancel), Kind::Outline)
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.deleting = None;
                            cx.notify();
                        })),
                )
                .button(
                    Button::new("delete-approved-confirm", i18n::t(K::Delete), Kind::Danger)
                        .small()
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.delete_short(cx))),
                ),
        )
    }

    fn undo(&mut self, id: i64, cx: &mut Context<Self>) {
        self.toast = None;
        match self.data.store.approve(id) {
            Ok(_) => {
                self.reload(cx);
                self.select(id, cx);
                cx.emit(ApprovedEvent::Changed);
            }
            Err(err) => self.error = Some(i18n::error(err.kind()).into()),
        }
        cx.notify();
    }

    fn export_dir(&self) -> PathBuf {
        self.data.settings().resolved_output_dir()
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(i18n::t(K::ChooseFolderPrompt).into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let paths = match paths.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) => return,
                Ok(Err(err)) => {
                    let message = format!("{}: {err:#}", i18n::t(K::FolderPickerFailed));
                    eprintln!("{message}");
                    this.update(cx, |this, cx| {
                        this.error = Some(message);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                Err(_) => return,
            };
            this.update(cx, |this, cx| {
                if let Some(dir) = paths.first()
                    && let Err(err) = this.data.set(Key::OutputDir, &dir.to_string_lossy())
                {
                    this.error = Some(i18n::error(err.kind()).into());
                }
                this.rescan(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn open_folder(&mut self, cx: &mut Context<Self>) {
        let dir = self.export_dir();
        match std::fs::create_dir_all(&dir) {
            Ok(()) => cx.open_with_system(&dir),
            Err(err) => {
                self.error = Some(err.to_string());
                cx.notify();
            }
        }
    }

    /// Shorts "export all" would take: shown, with a video, and not exported yet.
    fn unexported(&self) -> Vec<i64> {
        self.visible()
            .filter(|s| {
                self.files
                    .get(&s.id)
                    .is_some_and(|f| f.state != RenderState::Missing && !f.exported)
                    && !self.jobs.contains_key(&s.id)
            })
            .map(|s| s.id)
            .collect()
    }

    fn enqueue(&mut self, ids: Vec<i64>, cx: &mut Context<Self>) {
        for id in ids {
            if matches!(
                self.jobs.get(&id),
                Some(Job::Queued | Job::Rendering(_) | Job::Copying)
            ) {
                continue;
            }
            self.jobs.insert(id, Job::Queued);
            self.queue.push_back(id);
        }
        self.pump(cx);
        cx.notify();
    }

    /// Starts the next export when none is running: a render first when the video is
    /// missing or older than the edit, then the copy.
    fn pump(&mut self, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        let Some(id) = self.queue.pop_front() else {
            if self.exported_now > 0 {
                let text = i18n::exported(self.exported_now);
                self.exported_now = 0;
                self.show_toast(text, None, cx);
            }
            return;
        };
        let (Some(short), Some(stream)) = (
            self.shorts.iter().find(|s| s.id == id).cloned(),
            self.shorts
                .iter()
                .find(|s| s.id == id)
                .and_then(|s| self.stream(s.stream_id))
                .cloned(),
        ) else {
            self.jobs.remove(&id);
            return self.pump(cx);
        };
        let paths = self.data.paths.clone();
        let dir = self.export_dir();
        let censored = self.data.settings().censor;
        let (tx, rx) = async_channel::unbounded::<Run>();
        let spawned = std::thread::Builder::new()
            .name("export-short".into())
            .spawn(move || {
                let result = export_one(&paths, &stream, &short, &dir, censored, &tx);
                tx.send_blocking(Run::Done(result)).ok();
            });
        if let Err(err) = spawned {
            self.jobs.insert(id, Job::Failed(err.to_string()));
            return;
        }
        self.jobs.insert(id, Job::Copying);
        self.running = Some(cx.spawn(async move |this, cx| {
            while let Ok(run) = rx.recv().await {
                let done = matches!(run, Run::Done(_));
                let alive = this
                    .update(cx, |this, cx| {
                        this.ran(id, run, cx);
                        cx.notify();
                    })
                    .is_ok();
                if done || !alive {
                    break;
                }
            }
            this.update(cx, |this, cx| {
                this.running = None;
                this.pump(cx);
            })
            .ok();
        }));
    }

    fn ran(&mut self, id: i64, run: Run, cx: &mut Context<Self>) {
        match run {
            Run::Progress(fraction) => {
                self.jobs.insert(id, Job::Rendering(fraction));
            }
            Run::Copying => {
                self.jobs.insert(id, Job::Copying);
            }
            Run::Done(Ok(exported)) => {
                self.jobs.remove(&id);
                self.exported_now += 1;
                match self.data.store.set_exported(id, &exported.video) {
                    Ok(short) => self.replace(short),
                    Err(err) => self.error = Some(i18n::error(err.kind()).into()),
                }
                if self.selected == Some(id) {
                    self.selected = None;
                    self.select(id, cx);
                }
                self.rescan(cx);
            }
            Run::Done(Err(error)) => {
                self.jobs.insert(id, Job::Failed(error));
            }
        }
    }
}

fn export_one(
    paths: &berber_core::Paths,
    stream: &Stream,
    short: &Short,
    dir: &Path,
    censored: bool,
    tx: &async_channel::Sender<Run>,
) -> Result<Exported, String> {
    let failed = |err: berber_core::Error| {
        eprintln!("could not export short {}: {err}", short.position);
        i18n::error(err.kind()).to_string()
    };
    if render::state(paths, stream.id, short.position) != RenderState::Fresh {
        tx.send_blocking(Run::Progress(0.0)).ok();
        render_short(paths, stream.id, short.position, &mut |event| {
            if let Event::RenderProgress {
                short_id, fraction, ..
            } = event
                && short_id == short.id
            {
                tx.send_blocking(Run::Progress(fraction)).ok();
            }
        })
        .map_err(failed)?;
    }
    tx.send_blocking(Run::Copying).ok();
    export::export(paths, stream, std::slice::from_ref(short), dir, censored)
        .map_err(failed)?
        .pop()
        .ok_or_else(|| i18n::t(K::ExportFailed).to_string())
}

/// At most `max` characters, cut in the middle so both ends of a path stay readable.
fn elided(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let tail = (max - 1) / 2;
    let head = max - 1 - tail;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(count - tail).collect();
    format!("{start}…{end}")
}

fn clipped(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut: String = text.chars().take(max - 1).collect();
    format!("{}…", cut.trim_end())
}

fn platform_code(platform: SharePlatform) -> &'static str {
    match platform {
        SharePlatform::YouTube => "YT",
        SharePlatform::TikTok => "TT",
        SharePlatform::Instagram => "IG",
        SharePlatform::Other => "…",
    }
}

fn platform_name(platform: SharePlatform) -> &'static str {
    match platform {
        SharePlatform::YouTube => "YouTube",
        SharePlatform::TikTok => "TikTok",
        SharePlatform::Instagram => "Instagram",
        SharePlatform::Other => i18n::t(K::OtherPlatform),
    }
}

impl ApprovedScreen {
    /// The short's render or export, as a line and its color, with how far a render is.
    fn status(&self, id: i64) -> Option<(String, u32, Option<f64>)> {
        match self.jobs.get(&id) {
            Some(Job::Queued) => {
                return Some((i18n::t(K::StatusQueued).into(), theme::MUTED, None));
            }
            Some(Job::Rendering(f)) => {
                return Some((i18n::rendering(*f), theme::PURPLE_SOFT, Some(*f)));
            }
            Some(Job::Copying) => {
                return Some((i18n::t(K::Copying).into(), theme::PURPLE_SOFT, None));
            }
            Some(Job::Failed(error)) => {
                return Some((
                    format!("{} {error}", i18n::t(K::ExportFailed)),
                    theme::RED_SOFT,
                    None,
                ));
            }
            None => {}
        }
        let files = self.files.get(&id)?;
        Some(match files.state {
            RenderState::Missing => (i18n::t(K::NotRenderedYet).into(), theme::AMBER, None),
            RenderState::Stale => (i18n::t(K::NeedsRender).into(), theme::AMBER, None),
            RenderState::Fresh => (i18n::t(K::RenderReady).into(), theme::GREEN, None),
        })
    }

    fn share_pill(
        &self,
        short: &Short,
        platform: SharePlatform,
        big: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let on = short.is_shared_on(platform);
        let id = short.id;
        let key = if big { "share-big" } else { "share" };
        div()
            .id((key, (id as u64) << 2 | platform_index(platform)))
            .flex_1()
            .h(px(if big { 34. } else { 26. }))
            .px(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(if big { 8. } else { 6. }))
            .border_1()
            .text_size(px(if big { 12. } else { 11. }))
            .whitespace_nowrap()
            .cursor_pointer()
            .when(on, |d| {
                d.bg(c(theme::NOTE_BG))
                    .border_color(c(theme::NOTE_LINE))
                    .text_color(c(theme::GREEN))
            })
            .when(!on, |d| {
                d.border_color(c(theme::LINE_INPUT))
                    .text_color(c(theme::TEXT_DIM))
                    .hover(|s| s.bg(c(theme::NAV_ACTIVE)))
            })
            .child(format!(
                "{}{}",
                if on { "✓ " } else { "" },
                if big {
                    platform_name(platform)
                } else {
                    platform_code(platform)
                }
            ))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_share(id, platform, cx)))
    }

    fn card(&self, short: &Short, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = short.id;
        let selected = self.selected == Some(id);
        let title = self.shown(short.title.as_deref().unwrap_or_default());
        let thumbnail = self.files.get(&id).and_then(|f| f.thumbnail.clone());
        let status = self.status(id);
        let exported = short
            .exported_to
            .as_ref()
            .filter(|_| self.files.get(&id).is_some_and(|f| f.exported))
            .and_then(|p| p.file_name())
            .map(|name| format!("↳ {}", name.to_string_lossy()));
        let picture = div()
            .relative()
            .w_full()
            .aspect_ratio(9. / 16.)
            .rounded(px(10.))
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(div().flex_1().bg(c(theme::THUMB_TOP)))
            .child(div().flex_1().bg(c(theme::THUMB_BOTTOM)))
            .children(thumbnail.map(|image| {
                img(image)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .object_fit(ObjectFit::Cover)
            }))
            .child(
                div()
                    .absolute()
                    .right(px(8.))
                    .bottom(px(8.))
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .bg(c(theme::BG))
                    .text_size(px(11.))
                    .font_features(theme::tabular())
                    .child(seconds(short.duration())),
            );
        div()
            .id(("approved", id as u64))
            .w(px(176.))
            .flex_none()
            .p(px(10.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(px(14.))
            .border_1()
            .border_color(c(if selected {
                theme::SELECT_LINE
            } else {
                theme::LINE_TABLE
            }))
            .bg(c(if selected {
                theme::SELECT_BG
            } else {
                theme::FIELD
            }))
            .cursor_pointer()
            .hover(|s| s.border_color(c(theme::SELECT_LINE)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select(id, cx);
                window.focus(&this.focus, cx);
            }))
            .child(picture)
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(17.))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .line_clamp(2)
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(c(theme::MUTED))
                    .truncate()
                    .child(format!(
                        "#{} · {}",
                        short.position,
                        self.stream_name(short.stream_id)
                    )),
            )
            .children(status.map(|(text, color, fraction)| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(c(color))
                            .line_clamp(2)
                            .child(text),
                    )
                    .children(fraction.map(|f| progress_bar(f, theme::PURPLE, 4.)))
            }))
            .children(exported.map(|name| {
                div()
                    .text_size(px(11.))
                    .text_color(c(theme::FAINT))
                    .truncate()
                    .child(name)
            }))
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .children(PLATFORMS.map(|p| self.share_pill(short, p, false, cx))),
            )
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shared = self.shorts.iter().filter(|s| s.shared).count();
        let all = self.unexported().len();
        let streams: Vec<(Option<i64>, String)> =
            std::iter::once((None, i18n::t(K::AllStreams).into()))
                .chain(self.streams.iter().map(|s| {
                    (
                        Some(s.id),
                        clipped(&self.shown(&export::stream_title(s)), 36),
                    )
                }))
                .collect();
        let dir = self.export_dir();
        let default_dir = self.data.settings().output_dir.is_none();
        let posted = [
            (Posted::No, K::NotPosted),
            (Posted::Yes, K::Posted),
            (Posted::All, K::PostedAll),
        ];
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_end()
                    .gap(px(16.))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(heading(i18n::t(K::NavApproved)))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(c(theme::MUTED))
                                    .child(i18n::posted_of(shared, self.shorts.len())),
                            ),
                    )
                    .child(
                        Button::new("export-all", i18n::export_all(all), Kind::Primary)
                            .small()
                            .disabled(all == 0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let ids = this.unexported();
                                this.enqueue(ids, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("export-folder")
                            .group("export-folder")
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .gap(px(6.))
                            .text_size(px(13.))
                            .cursor_pointer()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_folder(window, cx)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(c(theme::MUTED))
                                    .child(i18n::t(K::ExportFolder)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(c(theme::TEXT))
                                    .group_hover("export-folder", |s| {
                                        s.text_color(c(theme::PURPLE_LIGHT)).underline()
                                    })
                                    .child(elided(&short_path(&dir), 44)),
                            )
                            .when(default_dir, |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_color(c(theme::FAINT))
                                        .child(i18n::t(K::DefaultFolder)),
                                )
                            })
                            .tooltip(tooltip(dir.display().to_string())),
                    )
                    .child(
                        Button::new("change-folder", i18n::t(K::ChangeFolder), Kind::Outline)
                            .small()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_folder(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("open-folder", i18n::t(K::OpenFolder), Kind::Outline)
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.open_folder(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(10.))
                    .child(div().flex().flex_wrap().gap(px(6.)).children(
                        streams.into_iter().enumerate().map(|(i, (id, name))| {
                            Chip::new(("stream", i as u64), name, Tone::Filter)
                                .selected(self.stream_filter == id)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.stream_filter = id;
                                    cx.notify();
                                }))
                        }),
                    ))
                    .child(div().flex().gap(px(6.)).children(posted.into_iter().map(
                        |(filter, key)| {
                            Chip::new(i18n::t(key), i18n::t(key), Tone::Filter)
                                .selected(self.posted == filter)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.posted = filter;
                                    cx.notify();
                                }))
                        },
                    ))),
            )
    }

    fn grid(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut groups: Vec<(i64, Vec<&Short>)> = Vec::new();
        for short in self.visible() {
            match groups.last_mut() {
                Some((id, list)) if *id == short.stream_id => list.push(short),
                _ => groups.push((short.stream_id, vec![short])),
            }
        }
        let titled = self.stream_filter.is_none() && self.streams.len() > 1;
        let empty = groups.is_empty();
        let sections: Vec<_> = groups
            .into_iter()
            .map(|(stream_id, list)| {
                let date = self
                    .stream(stream_id)
                    .map(|s| i18n::day(&s.created_at))
                    .unwrap_or_default();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .when(titled, |d| {
                        d.child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .text_size(px(13.))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(FontWeight::EXTRA_BOLD)
                                        .child(self.stream_name(stream_id)),
                                )
                                .child(div().flex_none().text_color(c(theme::MUTED)).child(date)),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(14.))
                            .children(list.into_iter().map(|s| self.card(s, cx))),
                    )
            })
            .collect();
        div()
            .id("approved-grid")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb(px(24.))
            .flex()
            .flex_col()
            .gap(px(22.))
            .children(sections)
            .when(empty, |d| {
                d.child(
                    div()
                        .text_size(px(13.))
                        .text_color(c(theme::MUTED))
                        .child(i18n::t(K::NoShortsHere)),
                )
            })
    }

    fn text_block(&self, field: Field, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let short = self.current();
        let (key, text, entity) = match field {
            Field::Title => (
                K::Title,
                short.and_then(|s| s.title.clone()),
                self.title.clone(),
            ),
            Field::Description => (
                K::Description,
                short.and_then(|s| s.description.clone()),
                self.description.clone(),
            ),
        };
        let text = text.filter(|t| !t.trim().is_empty());
        let body = if self.editing == Some(field) {
            div().text_size(px(14.)).child(entity).into_any_element()
        } else {
            let empty = text.is_none();
            div()
                .id(("show", field as u64))
                .px(px(12.))
                .py(px(9.))
                .rounded(px(10.))
                .border_1()
                .border_color(c(theme::LINE_INPUT))
                .bg(c(theme::FIELD))
                .text_size(px(14.))
                .line_height(px(20.))
                .cursor_text()
                .hover(|s| s.border_color(c(theme::SELECT_LINE)))
                .text_color(c(if empty { theme::FAINT } else { theme::TEXT }))
                .when(field == Field::Description, |d| {
                    d.text_size(px(13.)).text_color(c(if empty {
                        theme::FAINT
                    } else {
                        theme::BODY
                    }))
                })
                .child(match text {
                    Some(text) => self.shown(&text),
                    None => i18n::t(K::NoDescription).into(),
                })
                .on_click(
                    cx.listener(move |this, _, window, cx| this.edit_field(field, window, cx)),
                )
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(label(i18n::t(key)))
            .child(body)
    }

    fn details(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let panel = div()
            .w(px(380.))
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(c(theme::LINE));
        let Some(short) = self.current() else {
            return panel;
        };
        let id = short.id;
        let destination = match self.stream(short.stream_id) {
            Some(stream) => self
                .export_dir()
                .join(export::stream_folder(stream, self.data.settings().censor)),
            None => self.export_dir(),
        };
        let busy = matches!(
            self.jobs.get(&id),
            Some(Job::Queued | Job::Rendering(_) | Job::Copying)
        );
        let status = self.status(id);
        let exported = short
            .exported_to
            .clone()
            .filter(|_| self.files.get(&id).is_some_and(|f| f.exported));
        let meta = format!(
            "{} · #{} · {}",
            self.stream_name(short.stream_id),
            short.position,
            seconds(short.duration())
        );
        panel.child(
            div()
                .id("approved-details")
                .size_full()
                .overflow_y_scroll()
                .p(px(20.))
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(div().flex().justify_center().child(self.player.clone()))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(c(theme::MUTED))
                        .truncate()
                        .child(meta),
                )
                .children(self.error.clone().map(|error| {
                    div()
                        .text_size(px(12.))
                        .text_color(c(theme::RED_SOFT))
                        .child(error)
                }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .p(px(12.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(c(theme::LINE_INPUT))
                        .bg(c(theme::FIELD))
                        .children(status.map(|(text, color, fraction)| {
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(div().text_size(px(12.)).text_color(c(color)).child(text))
                                .children(fraction.map(|f| progress_bar(f, theme::PURPLE, 4.)))
                        }))
                        .children(exported.map(|path| {
                            let shown = short_path(&path);
                            div()
                                .id("exported-path")
                                .text_size(px(12.))
                                .line_height(px(17.))
                                .text_color(c(theme::PURPLE_SOFT))
                                .cursor_pointer()
                                .hover(|s| s.text_color(c(theme::PURPLE_LIGHT)))
                                .child(shown)
                                .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&path)))
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(
                                    div()
                                        .id("export-one-tip")
                                        .flex()
                                        .tooltip(tooltip(destination.display().to_string()))
                                        .child(
                                            Button::new(
                                                "export-one",
                                                i18n::export_to(&elided(
                                                    &short_path(&self.export_dir()),
                                                    24,
                                                )),
                                                Kind::Primary,
                                            )
                                            .small()
                                            .disabled(busy)
                                            .on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    this.enqueue(vec![id], cx)
                                                }),
                                            ),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("change-folder-link")
                                        .text_size(px(12.))
                                        .text_color(c(theme::PURPLE_SOFT))
                                        .cursor_pointer()
                                        .hover(|s| s.text_color(c(theme::PURPLE_LIGHT)))
                                        .child(i18n::t(K::Change))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.choose_folder(window, cx)
                                        })),
                                ),
                        ),
                )
                .child(self.text_block(Field::Title, cx))
                .child(self.text_block(Field::Description, cx))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(
                            Button::new("copy-title", i18n::t(K::CopyTitle), Kind::Outline)
                                .small()
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.copy(Some(Field::Title), cx)),
                                ),
                        )
                        .child(
                            Button::new(
                                "copy-description",
                                i18n::t(K::CopyDescription),
                                Kind::Outline,
                            )
                            .small()
                            .on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.copy(Some(Field::Description), cx)
                                }),
                            ),
                        )
                        .child(
                            Button::new("copy-all", i18n::t(K::CopyAll), Kind::Outline)
                                .small()
                                .on_click(cx.listener(|this, _, _, cx| this.copy(None, cx))),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(label(i18n::t(K::PostedOn)))
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .children(PLATFORMS.map(|p| self.share_pill(short, p, true, cx))),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .justify_center()
                        .gap(px(12.))
                        .child(
                            Button::new("unapprove", i18n::t(K::Unapprove), Kind::Link)
                                .small()
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| this.unapprove(cx))),
                        )
                        .child(
                            Button::new("delete-approved", i18n::t(K::DeleteShort), Kind::Link)
                                .small()
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.deleting = Some(id);
                                    cx.notify();
                                })),
                        ),
                ),
        )
    }

    fn toast_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let toast = self.toast.as_ref()?;
        let undo = toast.undo;
        Some(
            div()
                .absolute()
                .bottom(px(24.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(14.))
                        .px(px(16.))
                        .py(px(10.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(c(theme::LINE_DASHED))
                        .bg(c(theme::NAV_ACTIVE))
                        .text_size(px(13.))
                        .shadow_lg()
                        .child(toast.text.clone())
                        .children(undo.map(|id| {
                            Button::new("toast-undo", i18n::t(K::UndoApply), Kind::Link)
                                .small()
                                .on_click(cx.listener(move |this, _, _, cx| this.undo(id, cx)))
                        })),
                ),
        )
    }

    fn empty(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .child(
                div()
                    .font_family(theme::HEADING_FONT)
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .text_size(px(22.))
                    .child(i18n::t(K::NothingApproved)),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(c(theme::MUTED))
                    .child(i18n::t(K::NothingApprovedBody)),
            )
            .child(
                div().mt(px(6.)).child(
                    Button::new("to-review", i18n::t(K::GoToReview), Kind::Primary)
                        .small()
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ApprovedEvent::OpenReview))),
                ),
            )
    }
}

fn platform_index(platform: SharePlatform) -> u64 {
    match platform {
        SharePlatform::YouTube => 0,
        SharePlatform::TikTok => 1,
        SharePlatform::Instagram => 2,
        SharePlatform::Other => 3,
    }
}

impl Render for ApprovedScreen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .id("approved")
            .key_context("Approved")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &TogglePlay, _, cx| {
                this.player.update(cx, |player, cx| player.toggle(cx))
            }))
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex();
        let toast = self.toast_view(cx);
        if self.shorts.is_empty() {
            return root.child(self.empty(cx)).children(toast);
        }
        let dialog = self.delete_dialog(cx);
        root.child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .px(px(32.))
                .pt(px(24.))
                .flex()
                .flex_col()
                .gap(px(18.))
                .child(self.header(cx))
                .child(self.grid(cx)),
        )
        .child(self.details(cx))
        .children(toast)
        .children(dialog)
    }
}

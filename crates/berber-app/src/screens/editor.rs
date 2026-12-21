use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use berber_core::Error;
use berber_core::censor;
use berber_core::framing::Framing;
use berber_core::pipeline::{Event, short_framing};
use berber_core::render::ass::LEAD_S;
use berber_core::render::captions::Stitch;
use berber_core::render::compose::{self, Composition};
use berber_core::render::edit::{Edit, Font, Place, Position, Size};
use berber_core::render::levels::{self, Levels};
use berber_core::render::session::{Edge, Kept, Session};
use berber_core::store::Short;
use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, DispatchPhase, Entity, EventEmitter,
    FocusHandle, Focusable, FontWeight, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, ScrollEvent, ScrollHandle, Subscription, Task, Window, actions, canvas,
    div, prelude::*, px, relative,
};

use crate::components::button::{Button, Kind};
use crate::components::progress_bar;
use crate::components::text_field::{TextField, TextFieldEvent, secondary};
use crate::data::{Data, render_short};
use crate::format::{seconds, tenths};
use crate::i18n::{self, K};
use crate::player::{Media, Player};
use crate::theme::{self, c};

mod framing;
mod guides;
mod stage;

use stage::Grab;
pub(crate) use stage::pieces;

actions!(
    short_editor,
    [TogglePlay, SplitCue, DeleteCue, UndoEdit, RedoEdit]
);

const CONTEXT: &str = "ShortEditor";
const SAVE_AFTER: Duration = Duration::from_millis(800);
const NUDGE_S: f64 = 0.1;
/// Seconds shown across the timeline at each zoom after the first, which fits the short.
const ZOOMS: [f64; 2] = [30.0, 10.0];
const HISTORY: usize = 200;
pub(crate) const ACCENTS: [&str; 4] = ["#FFE500", "#53FC18", "#B794FF", "#FF4D4D"];
const BARS: usize = 140;
/// The rest of the window around the preview: title bar, header, timeline and controls.
const PREVIEW_RESERVE: f32 = 450.;

pub fn bind_keys(cx: &mut App) {
    let keys = Some("ShortEditor && !TextField");
    cx.bind_keys([
        KeyBinding::new("space", TogglePlay, keys),
        KeyBinding::new("s", SplitCue, keys),
        KeyBinding::new("backspace", DeleteCue, keys),
        KeyBinding::new("delete", DeleteCue, keys),
        KeyBinding::new(secondary!("z"), UndoEdit, Some(CONTEXT)),
        KeyBinding::new(secondary!("shift-z"), RedoEdit, Some(CONTEXT)),
        KeyBinding::new(secondary!("y"), RedoEdit, Some(CONTEXT)),
    ]);
}

pub enum EditorEvent {
    Back,
    Changed,
    Redownload(i64),
}

/// Changes that undo together: typing in one caption is undone at once.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Text(usize),
    Move(usize),
    Look(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Captions,
    Framing,
}

struct Target {
    stream_id: i64,
    short: Short,
}

#[derive(Clone, PartialEq)]
enum Rendering {
    Idle,
    Running(f64),
    Done,
    Failed(String),
}

/// A cut edge being dragged: the edit as it was when the drag began, which every move starts
/// from, and the timeline's view, which stays put until the drag ends.
struct Drag {
    range: usize,
    edge: Edge,
    base: Edit,
    view: (f64, f64),
}

enum Message {
    Event(Event),
    Done(std::result::Result<(), String>),
}

pub struct EditorScreen {
    data: Rc<Data>,
    focus: FocusHandle,
    target: Option<Target>,
    session: Option<Session>,
    missing: Option<String>,
    /// The stream's video was deleted to free up space.
    source_gone: bool,
    looks: Vec<(f64, Composition)>,
    tab: Tab,
    /// What the short's own frames were seen to show.
    found: Option<Framing>,
    source_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The other shorts' edits as they were before this short's boxes were put in them.
    applied: Option<Vec<Kept>>,
    player: Entity<Player>,
    fields: Vec<Entity<TextField>>,
    field_subscriptions: Vec<Subscription>,
    list_scroll: ScrollHandle,
    selected: Option<usize>,
    history: Vec<Edit>,
    future: Vec<Edit>,
    last_group: Option<Group>,
    dirty: bool,
    save_task: Option<Task<()>>,
    save_error: Option<String>,
    rendering: Rendering,
    render_task: Option<Task<()>>,
    levels: Option<Levels>,
    levels_task: Option<Task<()>>,
    zoom: usize,
    view_start: f64,
    tracks: Rc<Cell<Option<Bounds<Pixels>>>>,
    drag: Option<Drag>,
    grab: Option<Grab>,
    shown: Option<stage::Shown>,
    /// The source's size, which the layout is worked out for.
    video: (u32, u32),
}

impl EventEmitter<EditorEvent> for EditorScreen {}

impl Focusable for EditorScreen {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

pub(crate) fn hex(color: &str) -> u32 {
    u32::from_str_radix(color.trim_start_matches('#'), 16).unwrap_or(0xFFE500)
}

fn cue_text(session: &Session, index: usize) -> String {
    session.cues()[index]
        .words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn tick_step(span: f64) -> f64 {
    [1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0]
        .into_iter()
        .find(|step| span / step <= 8.0)
        .unwrap_or(300.0)
}

impl EditorScreen {
    pub fn new(data: Rc<Data>, cx: &mut Context<Self>) -> Self {
        let player = cx.new(|_| {
            let mut player = Player::new(data.ffmpeg.clone(), data.ffprobe.clone());
            player.compact(px(PREVIEW_RESERVE), px(260.));
            player
        });
        let editor = cx.weak_entity();
        player.update(cx, |player, _| {
            player.set_overlay(Some(Rc::new(move |now, playing, width, _, cx| {
                editor
                    .upgrade()
                    .map(|editor| Self::stage(&editor, now, playing, width, cx))
                    .unwrap_or_else(|| div().into_any_element())
            })));
        });
        Self {
            data,
            focus: cx.focus_handle(),
            target: None,
            session: None,
            missing: None,
            looks: Vec::new(),
            tab: Tab::Captions,
            found: None,
            source_gone: false,
            source_bounds: Rc::default(),
            applied: None,
            player,
            fields: Vec::new(),
            field_subscriptions: Vec::new(),
            list_scroll: ScrollHandle::new(),
            selected: None,
            history: Vec::new(),
            future: Vec::new(),
            last_group: None,
            dirty: false,
            save_task: None,
            save_error: None,
            rendering: Rendering::Idle,
            render_task: None,
            levels: None,
            levels_task: None,
            zoom: 0,
            view_start: 0.0,
            tracks: Rc::default(),
            drag: None,
            grab: None,
            shown: None,
            video: (1920, 1080),
        }
    }

    /// Opens short `position` of stream `stream_id`, paused at its start.
    pub fn open(
        &mut self,
        stream_id: i64,
        position: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave(cx);
        self.player.update(cx, |player, cx| player.unload(cx));
        self.target = None;
        self.session = None;
        self.missing = None;
        self.source_gone = false;
        self.looks.clear();
        self.found = None;
        self.applied = None;
        self.selected = None;
        self.history.clear();
        self.future.clear();
        self.last_group = None;
        self.dirty = false;
        self.save_error = None;
        self.rendering = Rendering::Idle;
        self.render_task = None;
        self.levels = None;
        self.levels_task = None;
        self.zoom = 0;
        self.view_start = 0.0;
        self.drag = None;
        self.grab = None;
        self.shown = None;

        let store = &self.data.store;
        let short = match store.short_at(stream_id, position) {
            Ok(short) => short,
            Err(err) => {
                self.missing = Some(i18n::error(err.kind()).into());
                self.sync_fields(window, cx);
                cx.notify();
                return;
            }
        };
        let stream = store.stream(stream_id).ok().flatten();
        let paths = &self.data.paths;
        if stream
            .as_ref()
            .is_some_and(|s| berber_core::remove::video_removed(paths, s))
        {
            self.source_gone = true;
            self.target = Some(Target { stream_id, short });
            self.sync_fields(window, cx);
            cx.notify();
            return;
        }
        let source_duration = stream.and_then(|s| s.duration_s);
        match Session::load(paths, stream_id, position, source_duration) {
            Ok(session) => {
                let (width, height) = Framing::read(&paths.framing_path(stream_id))
                    .map(|f| (f.video.width, f.video.height))
                    .unwrap_or((1920, 1080));
                self.video = (width, height);
                let looks = compose::looks(session.edit(), width, height);
                let media = Media::Framed(
                    session.edit().source.clone(),
                    looks
                        .iter()
                        .map(|(at, c)| (*at, stage::pieces(c)))
                        .collect(),
                );
                let ranges = session.edit().ranges.clone();
                self.player
                    .update(cx, |player, cx| player.load(media, &ranges, cx));
                self.looks = looks;
                self.found = short_framing(paths, stream_id, &short.ranges);
                self.selected = (!session.cues().is_empty()).then_some(0);
                self.session = Some(session);
            }
            Err(Error::Io { .. }) => self.missing = Some(i18n::t(K::NoEditFile).into()),
            Err(err) => self.missing = Some(i18n::error(err.kind()).into()),
        }
        self.target = Some(Target { stream_id, short });
        self.sync_fields(window, cx);
        self.measure_levels(cx);
        cx.notify();
    }

    pub fn show_framing(&mut self, cx: &mut Context<Self>) {
        self.tab = Tab::Framing;
        cx.notify();
    }

    /// Stops playing and writes what is not written yet.
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        self.player.update(cx, |player, cx| player.pause(cx));
        self.save_now(cx);
    }

    fn paths(&self) -> Option<(i64, i64)> {
        self.target
            .as_ref()
            .map(|t| (t.stream_id, t.short.position))
    }

    fn sync_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let texts: Vec<String> = match &self.session {
            Some(session) => (0..session.cues().len())
                .map(|i| cue_text(session, i))
                .collect(),
            None => Vec::new(),
        };
        while self.fields.len() < texts.len() {
            let field = cx.new(|cx| TextField::new("", window, cx));
            let subscription = cx.subscribe_in(&field, window, Self::on_field);
            self.fields.push(field);
            self.field_subscriptions.push(subscription);
        }
        self.fields.truncate(texts.len());
        self.field_subscriptions.truncate(texts.len());
        for (field, text) in self.fields.iter().zip(&texts) {
            field.update(cx, |field, cx| field.set_text(text, cx));
        }
    }

    fn on_field(
        &mut self,
        field: &Entity<TextField>,
        event: &TextFieldEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.fields.iter().position(|f| f == field) else {
            return;
        };
        match event {
            TextFieldEvent::Focus => self.select(index, true, cx),
            TextFieldEvent::Changed => {
                let text = field.read(cx).text().to_string();
                self.change(Some(Group::Text(index)), cx, |s| s.set_text(index, &text));
            }
            TextFieldEvent::Submit => match self.fields.get(index + 1) {
                Some(next) => {
                    let focus = next.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
                }
                None => window.focus(&self.focus, cx),
            },
            TextFieldEvent::Cancel => window.focus(&self.focus, cx),
            TextFieldEvent::Blur => self.last_group = None,
        }
    }

    /// Applies a change through the session; a change that changes nothing is not undone.
    fn change(
        &mut self,
        group: Option<Group>,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Session) -> bool,
    ) -> bool {
        let Some(session) = &mut self.session else {
            return false;
        };
        let before = session.edit().clone();
        if !apply(session) {
            return false;
        }
        if group.is_none() || group != self.last_group {
            self.history.push(before);
            if self.history.len() > HISTORY {
                self.history.remove(0);
            }
        }
        self.future.clear();
        self.last_group = group;
        self.edited(cx);
        true
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        if !matches!(self.rendering, Rendering::Running(_)) {
            self.rendering = Rendering::Idle;
        }
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_AFTER).await;
            this.update(cx, |this, cx| {
                this.save_now(cx);
            })
            .ok();
        }));
        self.reframe(cx);
        self.reveal(cx);
        self.player.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// Writes the edit when it changed; `false` when it could not be written.
    fn save_now(&mut self, cx: &mut Context<Self>) -> bool {
        self.save_task = None;
        if !self.dirty {
            return true;
        }
        let (Some(session), Some((stream_id, position))) = (&self.session, self.paths()) else {
            return true;
        };
        let path = self.data.paths.edit_path(stream_id, position);
        match session.save(&path) {
            Ok(()) => {
                self.dirty = false;
                self.save_error = None;
                cx.emit(EditorEvent::Changed);
                cx.notify();
                true
            }
            Err(err) => {
                eprintln!("could not save {}: {err}", path.display());
                self.save_error = Some(format!(
                    "{} {}",
                    i18n::t(K::SaveFailed),
                    i18n::error(err.kind())
                ));
                cx.notify();
                false
            }
        }
    }

    fn save_and_render(&mut self, cx: &mut Context<Self>) {
        if matches!(self.rendering, Rendering::Running(_)) || self.session.is_none() {
            return;
        }
        if !self.save_now(cx) {
            return;
        }
        let Some((stream_id, position)) = self.paths() else {
            return;
        };
        let short_id = self.target.as_ref().map(|t| t.short.id);
        let paths = self.data.paths.clone();
        let (tx, rx) = async_channel::unbounded::<Message>();
        let spawned = std::thread::Builder::new()
            .name("render-short".into())
            .spawn(move || {
                let events = tx.clone();
                let result = render_short(&paths, stream_id, position, &mut |event| {
                    events.send_blocking(Message::Event(event)).ok();
                })
                .map_err(|err| {
                    eprintln!("could not render short {position} of #{stream_id}: {err}");
                    i18n::error(err.kind()).to_string()
                });
                tx.send_blocking(Message::Done(result)).ok();
            });
        if let Err(err) = spawned {
            self.rendering = Rendering::Failed(err.to_string());
            cx.notify();
            return;
        }
        self.rendering = Rendering::Running(0.0);
        self.render_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(message) = rx.recv().await {
                let done = matches!(message, Message::Done(_));
                let alive = this
                    .update(cx, |this, cx| {
                        match message {
                            Message::Event(Event::RenderProgress {
                                short_id: id,
                                fraction,
                                ..
                            }) if Some(id) == short_id => {
                                this.rendering = Rendering::Running(fraction);
                            }
                            Message::Event(_) => {}
                            Message::Done(Ok(())) => {
                                this.rendering = Rendering::Done;
                                cx.emit(EditorEvent::Changed);
                            }
                            Message::Done(Err(error)) => this.rendering = Rendering::Failed(error),
                        }
                        cx.notify();
                    })
                    .is_ok();
                if done || !alive {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// Measures how loud the source is around the parts, once, off the UI thread.
    fn measure_levels(&mut self, cx: &mut Context<Self>) {
        let (Some(session), Some((stream_id, position))) = (&self.session, self.paths()) else {
            return;
        };
        let ranges = session.edit().ranges.clone();
        if self.levels.as_ref().is_some_and(|l| l.covers(&ranges)) {
            return;
        }
        let paths = &self.data.paths;
        let audio = paths.audio_path(stream_id);
        let audio = if audio.is_file() {
            audio
        } else {
            session.edit().source.clone()
        };
        let ffmpeg: PathBuf = self.data.ffmpeg.clone();
        let cache = paths.levels_path(stream_id, position);
        let source_duration = session.source_duration();
        let job = cx.background_spawn(async move {
            levels::measure(&ffmpeg, &audio, &ranges, source_duration, &cache)
        });
        self.levels_task = Some(cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(levels) => this.levels = Some(levels),
                    Err(err) => eprintln!("could not measure the sound: {err}"),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn select(&mut self, index: usize, seek: bool, cx: &mut Context<Self>) {
        let Some(cue) = self.session.as_ref().and_then(|s| s.cues().get(index)) else {
            return;
        };
        let start = cue.start;
        self.selected = Some(index);
        self.list_scroll.scroll_to_item(index);
        if seek && !self.player.read(cx).is_playing() {
            self.player
                .update(cx, |player, cx| player.seek_to(start, cx));
        }
        let (view_start, span) = self.view();
        if start < view_start || start > view_start + span {
            self.view_start = start - span * 0.1;
        }
        cx.notify();
    }

    fn after_restore(&mut self, ranges_changed: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.session.as_ref().map_or(0, |s| s.cues().len());
        self.selected = match self.selected {
            _ if count == 0 => None,
            Some(i) => Some(i.min(count - 1)),
            None => Some(0),
        };
        self.sync_fields(window, cx);
        if ranges_changed {
            self.ranges_changed(None, cx);
        }
        self.edited(cx);
    }

    fn ranges_changed(&mut self, at: Option<f64>, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let ranges = session.edit().ranges.clone();
        let at = at.unwrap_or_else(|| self.player.read(cx).now());
        self.player
            .update(cx, |player, cx| player.set_ranges(&ranges, at, cx));
        self.measure_levels(cx);
    }

    fn undo(&mut self, _: &UndoEdit, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Some(previous)) = (&mut self.session, self.history.pop()) else {
            return;
        };
        let ranges_changed = previous.ranges != session.edit().ranges;
        self.future.push(session.edit().clone());
        session.restore(previous);
        self.last_group = None;
        self.after_restore(ranges_changed, window, cx);
    }

    fn redo(&mut self, _: &RedoEdit, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Some(next)) = (&mut self.session, self.future.pop()) else {
            return;
        };
        let ranges_changed = next.ranges != session.edit().ranges;
        self.history.push(session.edit().clone());
        session.restore(next);
        self.last_group = None;
        self.after_restore(ranges_changed, window, cx);
    }

    fn split(&mut self, _: &SplitCue, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == Tab::Framing {
            let now = self.player.read(cx).now();
            self.split_look(now, cx);
            return;
        }
        let Some(index) = self.selected else { return };
        let now = self.player.read(cx).now();
        let second = self
            .session
            .as_ref()
            .and_then(|s| s.cues().get(index))
            .is_some_and(|cue| now > cue.start && now < cue.end);
        let before = self.selected;
        self.selected = Some(index + usize::from(second));
        if self.change(None, cx, |s| s.split(index, Some(now))) {
            self.sync_fields(window, cx);
        } else {
            self.selected = before;
        }
    }

    fn delete(&mut self, _: &DeleteCue, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == Tab::Framing {
            self.remove_look(cx);
            return;
        }
        let Some(index) = self.selected else { return };
        let count = self.session.as_ref().map_or(0, |s| s.cues().len());
        self.selected = (count > 1).then(|| index.min(count - 2));
        if self.change(None, cx, |s| s.remove(index)) {
            self.sync_fields(window, cx);
        } else {
            self.selected = Some(index);
        }
    }

    fn toggle_play(&mut self, _: &TogglePlay, _: &mut Window, cx: &mut Context<Self>) {
        self.player.update(cx, |player, cx| player.toggle(cx));
    }

    /// The stretch of the short the timeline shows, `(start, length)`.
    fn view(&self) -> (f64, f64) {
        if let Some(drag) = &self.drag {
            return drag.view;
        }
        let total = self.session.as_ref().map_or(0.0, |s| s.duration()).max(0.1);
        let span = match self.zoom {
            0 => total,
            zoom => ZOOMS[zoom - 1].min(total),
        };
        (self.view_start.clamp(0.0, (total - span).max(0.0)), span)
    }

    fn time_at(&self, x: Pixels) -> Option<f64> {
        let bounds = self.tracks.get()?;
        let share = ((x - bounds.left()) / bounds.size.width).clamp(0., 1.);
        let (start, span) = self.view();
        Some(start + f64::from(share) * span)
    }

    fn on_tracks_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        if let Some(t) = self.time_at(event.position.x) {
            self.player.update(cx, |player, cx| player.seek_to(t, cx));
            if let Some(index) = self.session.as_ref().and_then(|s| {
                s.cues()
                    .iter()
                    .position(|c| c.start - LEAD_S <= t && t < c.end - LEAD_S)
            }) {
                self.selected = Some(index);
                self.list_scroll.scroll_to_item(index);
            }
            cx.notify();
        }
    }

    fn on_wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.zoom == 0 {
            return;
        }
        let delta = event.delta.pixel_delta(px(20.));
        let pixels = if delta.x.abs() > delta.y.abs() {
            delta.x
        } else {
            delta.y
        };
        let Some(bounds) = self.tracks.get() else {
            return;
        };
        let (start, span) = self.view();
        let moved = f64::from(pixels / bounds.size.width) * span;
        self.view_start = start - moved;
        cx.notify();
    }

    fn begin_drag(&mut self, range: usize, edge: Edge, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        self.player.update(cx, |player, cx| player.pause(cx));
        let view = self.view();
        self.drag = Some(Drag {
            range,
            edge,
            base: session.edit().clone(),
            view,
        });
        cx.notify();
    }

    fn drag_to(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(t) = self.time_at(x) else { return };
        let (Some(drag), Some(session)) = (&self.drag, &mut self.session) else {
            return;
        };
        let mut at = 0.0;
        for (i, &(start, end)) in drag.base.ranges.iter().enumerate() {
            if i == drag.range {
                let source = match drag.edge {
                    Edge::Start => start + (t - at),
                    Edge::End => end + (t - (at + end - start)),
                };
                session.restore(drag.base.clone());
                session.trim(drag.range, drag.edge, source);
                break;
            }
            at += end - start;
        }
        cx.notify();
    }

    fn end_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(drag), Some(session)) = (self.drag.take(), &self.session) else {
            return;
        };
        if session.edit() == &drag.base {
            cx.notify();
            return;
        }
        self.history.push(drag.base);
        self.future.clear();
        self.last_group = None;
        let at = {
            let ranges = &session.edit().ranges;
            let before: f64 = ranges[..drag.range].iter().map(|(a, b)| b - a).sum();
            let (start, end) = ranges[drag.range];
            match drag.edge {
                Edge::Start => before,
                Edge::End => (before + end - start - 2.0).max(before),
            }
        };
        let count = session.cues().len();
        self.selected = self.selected.map(|i| i.min(count.saturating_sub(1)));
        if count == 0 {
            self.selected = None;
        }
        self.sync_fields(window, cx);
        self.ranges_changed(Some(at), cx);
        self.edited(cx);
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let session = self.session.as_ref();
        let title = self
            .target
            .as_ref()
            .and_then(|t| t.short.title.clone())
            .map(|t| censor::shown(&t, self.data.settings().censor))
            .unwrap_or_default();
        let meta = match (&self.target, session) {
            (Some(target), Some(session)) => {
                let unsure = (0..session.cues().len())
                    .filter(|&i| session.unsure(i))
                    .count();
                i18n::editor_meta(
                    target.short.position,
                    session.duration(),
                    session.cues().len(),
                    unsure,
                )
            }
            _ => String::new(),
        };
        let status: Option<AnyElement> = match (&self.rendering, &self.save_error) {
            (Rendering::Running(fraction), _) => Some(
                div()
                    .w(px(150.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .text_color(c(theme::TEXT_DIM))
                    .child(i18n::rendering(*fraction))
                    .child(progress_bar(*fraction, theme::PURPLE, 4.))
                    .into_any_element(),
            ),
            (_, Some(error)) => Some(
                div()
                    .max_w(px(260.))
                    .text_size(px(12.))
                    .text_color(c(theme::RED_SOFT))
                    .child(error.clone())
                    .into_any_element(),
            ),
            (Rendering::Failed(error), _) => Some(
                div()
                    .max_w(px(260.))
                    .text_size(px(12.))
                    .text_color(c(theme::RED_SOFT))
                    .child(format!("{} {error}", i18n::t(K::RenderFailed)))
                    .into_any_element(),
            ),
            (Rendering::Done, _) => Some(
                div()
                    .text_size(px(12.))
                    .text_color(c(theme::GREEN))
                    .child(i18n::t(K::RenderDone))
                    .into_any_element(),
            ),
            (Rendering::Idle, None) if self.dirty || !self.history.is_empty() => Some(
                div()
                    .text_size(px(12.))
                    .text_color(c(theme::MUTED))
                    .child(i18n::t(if self.dirty { K::Saving } else { K::Saved }))
                    .into_any_element(),
            ),
            _ => None,
        };
        let running = matches!(self.rendering, Rendering::Running(_));
        div()
            .h(px(60.))
            .flex_none()
            .px(px(20.))
            .border_b_1()
            .border_color(c(theme::LINE))
            .bg(c(theme::SIDEBAR))
            .flex()
            .items_center()
            .gap(px(16.))
            .child(
                Button::new("editor-back", i18n::t(K::BackToReview), Kind::Outline)
                    .height(px(40.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.leave(cx);
                        cx.emit(EditorEvent::Back);
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .font_family(theme::HEADING_FONT)
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_size(px(17.))
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(c(theme::MUTED))
                            .child(meta),
                    ),
            )
            .child(
                div()
                    .ml(px(12.))
                    .flex()
                    .flex_none()
                    .gap(px(4.))
                    .p(px(3.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(c(theme::LINE_INPUT))
                    .bg(c(theme::FIELD))
                    .child(
                        tab("tab-captions", K::TabCaptions, self.tab == Tab::Captions).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.tab = Tab::Captions;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        tab("tab-framing", K::TabFraming, self.tab == Tab::Framing).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.tab = Tab::Framing;
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .children(status)
            .child(
                Button::new("undo-edit", "↶", Kind::Outline)
                    .height(px(40.))
                    .square()
                    .disabled(self.history.is_empty())
                    .on_click(cx.listener(|this, _, window, cx| this.undo(&UndoEdit, window, cx))),
            )
            .child(
                Button::new("redo-edit", "↷", Kind::Outline)
                    .height(px(40.))
                    .square()
                    .disabled(self.future.is_empty())
                    .on_click(cx.listener(|this, _, window, cx| this.redo(&RedoEdit, window, cx))),
            )
            .child(
                Button::new("save-render", i18n::t(K::SaveAndRender), Kind::Primary)
                    .height(px(40.))
                    .disabled(running || session.is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.save_and_render(cx))),
            )
    }

    fn preview(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let width = (window.viewport_size().width * 0.24).clamp(px(300.), px(460.));
        self.player.update(cx, |player, _| {
            player.compact(px(PREVIEW_RESERVE), width - px(32.))
        });
        div()
            .w(width)
            .flex_none()
            .overflow_hidden()
            .border_r_1()
            .border_color(c(theme::LINE))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .py(px(14.))
            .child(self.player.clone())
    }

    fn caption_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let Some(session) = &self.session else {
            return div().flex_1();
        };
        let rows: Vec<_> = self
            .fields
            .iter()
            .enumerate()
            .map(|(i, field)| {
                let cue = &session.cues()[i];
                let selected = self.selected == Some(i);
                div()
                    .id(("cue-row", i as u64))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(c(if selected {
                        theme::SELECT_LINE
                    } else {
                        theme::BG
                    }))
                    .when(selected, |row| row.bg(c(theme::SELECT_BG)))
                    .child(
                        div()
                            .id(("cue-time", i as u64))
                            .w(px(64.))
                            .h(px(36.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(7.))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(theme::NAV_ACTIVE)))
                            .text_size(px(12.))
                            .font_features(theme::tabular())
                            .text_color(c(if selected {
                                theme::PURPLE_LIGHT
                            } else {
                                theme::MUTED
                            }))
                            .child(tenths(cue.start))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                window.focus(&this.focus, cx);
                                this.select(i, true, cx);
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.))
                            .child(field.clone()),
                    )
                    .children(session.is_own(i).then(|| {
                        div()
                            .flex_none()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(6.))
                            .bg(c(theme::NAV_ACTIVE))
                            .text_size(px(11.))
                            .text_color(c(theme::PURPLE_LIGHT))
                            .child(i18n::t(K::OwnTag))
                    }))
                    .children(session.unsure(i).then(|| {
                        div()
                            .flex_none()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(c(theme::TAG_LINE))
                            .text_size(px(11.))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(c(theme::TAG))
                            .child(i18n::t(K::CheckIt))
                    }))
            })
            .collect();
        let empty = rows.is_empty();
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(c(theme::LINE))
            .child(
                div()
                    .px(px(20.))
                    .pt(px(16.))
                    .pb(px(10.))
                    .flex()
                    .justify_between()
                    .items_end()
                    .gap(px(12.))
                    .child(
                        div()
                            .font_family(theme::HEADING_FONT)
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_size(px(17.))
                            .child(i18n::t(K::Captions)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(c(theme::MUTED))
                            .child(i18n::t(K::CaptionsHint)),
                    ),
            )
            .child(
                div()
                    .id("cue-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.list_scroll)
                    .px(px(12.))
                    .pb(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(rows)
                    .when(empty, |list| {
                        list.child(
                            div()
                                .p(px(8.))
                                .text_size(px(13.))
                                .text_color(c(theme::MUTED))
                                .child(i18n::t(K::NoCaptions)),
                        )
                    }),
            )
    }

    fn panel(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let panel = div()
            .id("cue-panel")
            .w(px(300.))
            .flex_none()
            .overflow_y_scroll()
            .px(px(18.))
            .py(px(16.))
            .flex()
            .flex_col()
            .gap(px(14.));
        let (Some(session), Some(index)) = (&self.session, self.selected) else {
            return panel.child(
                div()
                    .text_size(px(13.))
                    .text_color(c(theme::MUTED))
                    .child(i18n::t(K::PickCaption)),
            );
        };
        let Some(cue) = session.cues().get(index) else {
            return panel;
        };
        let nudge = |id: &'static str, edge: Edge, value: f64, cx: &mut Context<Self>| {
            let button = |name: &'static str,
                          by: f64,
                          text: &'static str,
                          cx: &mut Context<Self>| {
                div()
                    .id(name)
                    .w(px(30.))
                    .h(px(32.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .border_1()
                    .border_color(c(theme::LINE_INPUT))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(theme::NAV_ACTIVE)))
                    .child(text)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.change(None, cx, |s| s.nudge(index, edge, by)) {
                            let at = this.session.as_ref().map(|s| match edge {
                                Edge::Start => s.cues()[index].start,
                                Edge::End => (s.cues()[index].end - 0.5).max(s.cues()[index].start),
                            });
                            if let Some(at) = at {
                                this.player.update(cx, |player, cx| player.seek_to(at, cx));
                            }
                        }
                    }))
            };
            let (minus, plus) = match id {
                "start" => ("start-minus", "start-plus"),
                _ => ("end-minus", "end-plus"),
            };
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(button(minus, -NUDGE_S, "−", cx))
                .child(
                    div()
                        .flex_1()
                        .text_center()
                        .text_size(px(13.))
                        .font_features(theme::tabular())
                        .child(tenths(value)),
                )
                .child(button(plus, NUDGE_S, "+", cx))
        };
        let words: Vec<_> = std::iter::once((None, i18n::t(K::InTurn).to_string()))
            .chain(
                cue.words
                    .iter()
                    .enumerate()
                    .map(|(i, w)| (Some(i), censor::shown(&w.text, session.edit().censor))),
            )
            .map(|(word, text)| {
                let on = cue.emphasis == word;
                div()
                    .id(("emphasis", word.map_or(0, |i| i as u64 + 1)))
                    .h(px(32.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(c(if on { theme::PURPLE } else { theme::LINE_INPUT }))
                    .bg(c(if on { theme::SELECT_BG } else { theme::FIELD }))
                    .text_size(px(13.))
                    .text_color(c(if word.is_none() && !on {
                        theme::MUTED
                    } else {
                        theme::TEXT
                    }))
                    .cursor_pointer()
                    .child(text)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change(None, cx, |s| s.set_emphasis(index, word));
                    }))
            })
            .collect();
        let accent = session.edit().captions.style.accent.to_ascii_uppercase();
        let mut swatches: Vec<String> = ACCENTS.iter().map(|s| (*s).to_string()).collect();
        if !swatches.contains(&accent) {
            swatches.insert(0, accent.clone());
        }
        let swatches: Vec<_> = swatches
            .into_iter()
            .enumerate()
            .map(|(i, color)| {
                let on = color == accent;
                div()
                    .id(("accent", i as u64))
                    .size(px(34.))
                    .rounded_full()
                    .border_2()
                    .border_color(c(if on { 0xFFFFFF } else { theme::BG }))
                    .bg(c(hex(&color)))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change(None, cx, |s| s.set_accent(&color).unwrap_or(false));
                    }))
            })
            .collect();
        let position = match session.place_of(index) {
            Place::Preset(position) => Some(position),
            Place::Free(_) => None,
        };
        let size = session.size_of(index);
        let own = session.is_own(index);
        let owns = session.owns();
        let positions = [
            (Position::Top, K::PositionTop),
            (Position::Middle, K::PositionMiddle),
            (Position::Bottom, K::PositionBottom),
        ];
        let sizes = [
            (Size::Small, K::SizeSmall),
            (Size::Medium, K::SizeMedium),
            (Size::Large, K::SizeLarge),
        ];
        panel
            .child(
                div()
                    .font_family(theme::HEADING_FONT)
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .text_size(px(17.))
                    .child(i18n::caption_number(index + 1)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(small_label(i18n::t(K::CueStart)))
                            .child(nudge("start", Edge::Start, cue.start, cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(small_label(i18n::t(K::CueEnd)))
                            .child(nudge("end", Edge::End, cue.end, cx)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(small_label(i18n::t(K::HighlightWord)))
                    .child(div().flex().flex_wrap().gap(px(6.)).children(words)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(small_label(i18n::t(K::AccentForAll)))
                    .child(div().flex().gap(px(8.)).children(swatches)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(small_label(i18n::t(if own {
                        K::PositionForThis
                    } else {
                        K::PositionForAll
                    })))
                    .child(segments(
                        "position",
                        positions.into_iter().map(|(value, key)| {
                            (
                                i18n::t(key),
                                Some(value) == position,
                                cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                                    let place = Place::Preset(value);
                                    this.change(None, cx, |s| {
                                        if s.is_own(index) {
                                            s.set_own_place(index, place)
                                        } else {
                                            s.set_place(place)
                                        }
                                    });
                                }),
                            )
                        }),
                    ))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(c(theme::MUTED))
                            .child(i18n::t(K::DragHint)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(small_label(i18n::t(if own {
                        K::SizeForThis
                    } else {
                        K::SizeForAll
                    })))
                    .child(segments(
                        "size",
                        sizes.into_iter().map(|(value, key)| {
                            (
                                i18n::t(key),
                                value == size,
                                cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                                    this.change(None, cx, |s| {
                                        if s.is_own(index) {
                                            s.set_own_size(index, value)
                                        } else {
                                            s.set_size(value)
                                        }
                                    });
                                }),
                            )
                        }),
                    )),
            )
            .child(
                div()
                    .id("only-this")
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .p(px(10.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(c(if own { theme::PURPLE } else { theme::LINE_INPUT }))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change(None, cx, |s| {
                            if s.is_own(index) {
                                s.follow(index)
                            } else {
                                s.make_own(index)
                            }
                        });
                    }))
                    .child(switch(own))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(c(theme::TEXT))
                                    .child(i18n::t(K::OnlyThis)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(c(theme::MUTED))
                                    .child(i18n::t(K::OnlyThisHint)),
                            ),
                    ),
            )
            .children(own.then(|| {
                div().child(
                    Button::new("back-to-shared", i18n::t(K::BackToShared), Kind::Link)
                        .small()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change(None, cx, |s| s.follow(index));
                        })),
                )
            }))
            .children((owns > 0).then(|| {
                div().child(
                    Button::new("reset-owns", i18n::reset_owns(owns), Kind::Link)
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.change(None, cx, |s| s.follow_all());
                        })),
                )
            }))
    }

    fn timeline(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let now = self.player.read(cx).now();
        let playing = self.player.read(cx).is_playing();
        if playing && self.zoom > 0 && self.drag.is_none() {
            let (start, span) = self.view();
            if now < start || now > start + span {
                self.view_start = now - span * 0.1;
            }
        }
        let (start, span) = self.view();
        let share = move |t: f64| ((t - start) / span) as f32;
        let selected = self.selected;
        let can_split = selected
            .and_then(|i| self.session.as_ref()?.cues().get(i))
            .is_some_and(|c| c.words.len() > 1);

        let framing = self.tab == Tab::Framing;
        let look = self.look_now(cx);
        let (split_text, delete_text, hint, can_delete) = if framing {
            (K::SplitHere, K::DeleteSection, K::FramingKeys, look > 0)
        } else {
            (K::Split, K::DeleteCue, K::EditorHint, selected.is_some())
        };
        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                tool_button("split", i18n::t(split_text), "S", framing || can_split)
                    .on_click(cx.listener(|this, _, window, cx| this.split(&SplitCue, window, cx))),
            )
            .child(
                tool_button("delete-cue", i18n::t(delete_text), "⌫", can_delete).on_click(
                    cx.listener(|this, _, window, cx| this.delete(&DeleteCue, window, cx)),
                ),
            )
            .when(!framing, |d| {
                d.child(tool_button(
                    "cut-silences",
                    i18n::t(K::CutSilences),
                    "",
                    false,
                ))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(8.))
                    .truncate()
                    .text_size(px(11.))
                    .text_color(c(theme::FAINT))
                    .child(i18n::t(hint)),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(c(theme::MUTED))
                    .child(i18n::showing(start, start + span)),
            )
            .child(
                tool_button("zoom-out", "−", "", self.zoom > 0).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.zoom = this.zoom.saturating_sub(1);
                        cx.notify();
                    },
                )),
            )
            .child(
                tool_button("zoom-in", "+", "", self.zoom < ZOOMS.len()).on_click(cx.listener(
                    |this, _, _, cx| {
                        if this.zoom < ZOOMS.len() {
                            let now = this.player.read(cx).now();
                            this.zoom += 1;
                            this.view_start = now - ZOOMS[this.zoom - 1] * 0.3;
                            cx.notify();
                        }
                    },
                )),
            );

        let names = div()
            .w(px(64.))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(6.))
            .pt(px(22.))
            .text_size(px(12.))
            .text_color(c(theme::MUTED))
            .child(
                div()
                    .h(px(44.))
                    .flex()
                    .items_center()
                    .child(i18n::t(K::TrackVideo)),
            )
            .when(!framing, |d| {
                d.child(
                    div()
                        .h(px(40.))
                        .flex()
                        .items_center()
                        .child(i18n::t(K::TrackCaptions)),
                )
                .child(
                    div()
                        .h(px(28.))
                        .flex()
                        .items_center()
                        .child(i18n::t(K::TrackChat)),
                )
            })
            .when(framing, |d| {
                d.child(
                    div()
                        .h(px(74.))
                        .flex()
                        .items_center()
                        .child(i18n::t(K::TrackFraming)),
                )
            })
            .child(
                div()
                    .h(px(44.))
                    .flex()
                    .items_center()
                    .child(i18n::t(K::TrackAudio)),
            );

        let Some(session) = &self.session else {
            return div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(toolbar)
                .child(names);
        };
        let edit = session.edit();
        let censored = edit.censor;
        let step = tick_step(span);
        let first = (start / step).ceil() as i64;
        let last = ((start + span) / step).floor() as i64;
        let ticks = (first..=last).map(|k| {
            let t = k as f64 * step;
            div()
                .absolute()
                .top_0()
                .h(px(14.))
                .left(relative(share(t)))
                .pl(px(3.))
                .border_l_1()
                .border_color(c(theme::LINE_DASHED))
                .whitespace_nowrap()
                .child(seconds(t))
        });

        let mut at = 0.0;
        let mut clips = Vec::new();
        for (i, &(from, to)) in edit.ranges.iter().enumerate() {
            let length = to - from;
            let handle = |edge: Edge, cx: &mut Context<Self>| {
                div()
                    .id(match edge {
                        Edge::Start => ("clip-start", i as u64),
                        Edge::End => ("clip-end", i as u64),
                    })
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .w(px(8.))
                    .when(edge == Edge::Start, |d| d.left_0().rounded_l(px(7.)))
                    .when(edge == Edge::End, |d| d.right_0().rounded_r(px(7.)))
                    .bg(c(0x33384D))
                    .cursor(CursorStyle::ResizeLeftRight)
                    .hover(|s| s.bg(c(theme::PURPLE_SOFT)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            window.focus(&this.focus, cx);
                            this.begin_drag(i, edge, cx);
                        }),
                    )
            };
            let wide = self
                .tracks
                .get()
                .map_or(0.0, |b| f64::from(b.size.width) * length / span);
            let label = match wide {
                w if w >= 130.0 => Some(i18n::clip(i + 1, from)),
                w if w >= 36.0 => Some((i + 1).to_string()),
                _ => None,
            };
            clips.push(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(share(at)))
                    .w(relative((length / span) as f32))
                    .px(px(1.))
                    .child(
                        div()
                            .relative()
                            .size_full()
                            .rounded(px(7.))
                            .border_1()
                            .border_color(c(0x33384D))
                            .bg(c(0x232635))
                            .overflow_hidden()
                            .px(px(12.))
                            .py(px(4.))
                            .text_size(px(11.))
                            .text_color(c(theme::TEXT_DIM))
                            .whitespace_nowrap()
                            .children(label.map(|label| div().w_full().truncate().child(label)))
                            .child(handle(Edge::Start, cx))
                            .child(handle(Edge::End, cx)),
                    ),
            );
            at += length;
        }

        let blocks: Vec<_> = session
            .cues()
            .iter()
            .enumerate()
            .filter(|(_, cue)| cue.end >= start && cue.start <= start + span)
            .map(|(i, cue)| {
                let on = selected == Some(i);
                let unsure = session.unsure(i);
                let (bg, line) = match (on, unsure) {
                    (true, _) => (theme::PURPLE, theme::PURPLE_SOFT),
                    (false, true) => (0x3A2E14, 0x7A5A20),
                    (false, false) => (0x2A2440, theme::SELECT_LINE),
                };
                let text = censor::shown(&cue_text(session, i), censored);
                div()
                    .id(("cue-block", i as u64))
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(share(cue.start)))
                    .w(relative(((cue.end - cue.start) / span) as f32))
                    .pr(px(2.))
                    .child(
                        div()
                            .size_full()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(c(line))
                            .bg(c(bg))
                            .px(px(5.))
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(11.))
                            .text_color(c(theme::TEXT))
                            .cursor_pointer()
                            .child(text),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            window.focus(&this.focus, cx);
                            this.select(i, true, cx);
                        }),
                    )
            })
            .collect();

        let chat = edit.chat.as_ref().map(|chat| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(share(chat.at)))
                .w(relative((chat.seconds / span) as f32))
                .rounded(px(6.))
                .border_1()
                .border_color(c(0x4A3577))
                .bg(c(0x2A1F45))
                .px(px(6.))
                .flex()
                .items_center()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(11.))
                .text_color(c(theme::PURPLE_LIGHT))
                .child(chat.user.clone())
        });

        let stitch = Stitch::new(&edit.ranges);
        let (floor, top) = self
            .levels
            .as_ref()
            .and_then(|l| l.spread(&edit.ranges))
            .map_or((0.0, 1.0), |(low, high)| {
                (f32::from(low) / 255.0, f32::from(high.max(low + 1)) / 255.0)
            });
        let bars = (0..BARS).map(|k| {
            let from = start + span * k as f64 / BARS as f64;
            let to = from + span / BARS as f64;
            let level = match (&self.levels, stitch.to_source(from)) {
                (Some(levels), Some(source)) => {
                    let peak = levels.peak(source, source + (to - from));
                    ((peak - floor) / (top - floor)).clamp(0.0, 1.0).powf(1.5)
                }
                _ => 0.0,
            };
            div()
                .flex_1()
                .h(px(2. + level * 36.))
                .rounded(px(1.))
                .bg(c(if level > 0.55 {
                    theme::TEXT_DIM
                } else {
                    theme::LINE_DASHED
                }))
        });

        let playhead = (now >= start && now <= start + span).then(|| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(share(now)))
                .w(px(2.))
                .bg(c(theme::GREEN))
        });

        let looks = if framing {
            self.framing_track(share, span, cx)
        } else {
            Vec::new()
        };
        let bounds = self.tracks.clone();
        let weak = cx.weak_entity();
        let dragging = self.drag.is_some();
        let tracks = div()
            .id("tracks")
            .flex_1()
            .min_w_0()
            .relative()
            .flex()
            .flex_col()
            .gap(px(6.))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_tracks_down))
            .on_scroll(cx.listener(Self::on_wheel))
            .child(
                canvas(
                    move |b, _, _| bounds.set(Some(b)),
                    move |_, _, window, _| {
                        if !dragging {
                            return;
                        }
                        let moved = weak.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                moved
                                    .update(cx, |this, cx| this.drag_to(event.position.x, cx))
                                    .ok();
                            }
                        });
                        let released = weak.clone();
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                            if phase == DispatchPhase::Bubble {
                                released
                                    .update(cx, |this, cx| this.end_drag(window, cx))
                                    .ok();
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .relative()
                    .h(px(16.))
                    .text_size(px(11.))
                    .text_color(c(theme::MUTED))
                    .font_features(theme::tabular())
                    .children(ticks),
            )
            .child(div().relative().h(px(44.)).children(clips))
            .when(!framing, |d| {
                d.child(div().relative().h(px(40.)).children(blocks))
                    .child(div().relative().h(px(28.)).children(chat))
            })
            .when(framing, |d| {
                d.child(
                    div()
                        .relative()
                        .h(px(74.))
                        .pt(px(10.))
                        .child(div().relative().size_full().children(looks)),
                )
            })
            .child(
                div()
                    .h(px(44.))
                    .rounded(px(7.))
                    .bg(c(theme::FIELD))
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(1.))
                    .children(bars),
            )
            .children(playhead);

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(toolbar)
            .child(div().flex().gap(px(10.)).child(names).child(tracks))
    }
}

fn tab(id: &'static str, key: K, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(32.))
        .px(px(14.))
        .flex()
        .items_center()
        .rounded(px(7.))
        .text_size(px(13.))
        .cursor_pointer()
        .when(on, |d| {
            d.bg(c(theme::SEGMENT_ACTIVE))
                .font_weight(FontWeight::EXTRA_BOLD)
        })
        .when(!on, |d| {
            d.text_color(c(theme::MUTED))
                .hover(|s| s.text_color(c(theme::TEXT)))
        })
        .child(i18n::t(key))
}

pub(crate) fn font_family(font: Font) -> &'static str {
    match font {
        Font::Inter => theme::UI_FONT,
        Font::Bricolage => theme::HEADING_FONT,
    }
}

pub(crate) fn switch(on: bool) -> impl IntoElement {
    div()
        .mt(px(1.))
        .w(px(30.))
        .h(px(18.))
        .flex_none()
        .p(px(2.))
        .rounded_full()
        .bg(c(if on { theme::PURPLE } else { theme::LINE_INPUT }))
        .flex()
        .when(on, |d| d.justify_end())
        .child(div().size(px(14.)).rounded_full().bg(c(0xFFFFFF)))
}

fn small_label(text: &'static str) -> impl IntoElement {
    div()
        .text_size(px(12.))
        .text_color(c(theme::MUTED))
        .child(text)
}

fn tool_button(
    id: &'static str,
    text: &'static str,
    key: &'static str,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(34.))
        .min_w(px(34.))
        .px(px(12.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .rounded(px(8.))
        .border_1()
        .border_color(c(theme::LINE_INPUT))
        .bg(c(theme::FIELD))
        .text_size(px(13.))
        .text_color(c(if enabled {
            theme::TEXT
        } else {
            theme::DISABLED
        }))
        .when(enabled, |d| {
            d.cursor_pointer().hover(|s| s.bg(c(theme::NAV_ACTIVE)))
        })
        .child(text)
        .when(!key.is_empty(), |d| {
            d.child(div().text_color(c(theme::MUTED)).child(key))
        })
}

type Listener = Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static>;

pub(crate) fn segments<L>(
    id: &'static str,
    choices: impl Iterator<Item = (&'static str, bool, L)>,
) -> impl IntoElement
where
    L: Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
{
    div()
        .flex()
        .gap(px(4.))
        .p(px(3.))
        .rounded(px(10.))
        .border_1()
        .border_color(c(theme::LINE_INPUT))
        .bg(c(theme::FIELD))
        .children(choices.enumerate().map(|(i, (text, on, listener))| {
            let listener: Listener = Box::new(listener);
            div()
                .id((id, i as u64))
                .flex_1()
                .h(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .text_size(px(12.))
                .text_color(c(if on { theme::TEXT } else { theme::MUTED }))
                .when(on, |d| d.bg(c(theme::SEGMENT_ACTIVE)))
                .cursor_pointer()
                .child(text)
                .on_click(listener)
        }))
}

impl Render for EditorScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .id("short-editor")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::toggle_play))
            .on_action(cx.listener(Self::split))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col();
        if self.source_gone {
            let stream_id = self.target.as_ref().map(|t| t.stream_id);
            return root.child(self.header(cx)).child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.))
                    .p(px(40.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(c(theme::AMBER))
                            .child(i18n::t(K::SourceGone)),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(c(theme::MUTED))
                            .child(i18n::t(K::SourceGoneBody)),
                    )
                    .children(stream_id.map(|id| {
                        Button::new(
                            "editor-redownload",
                            i18n::t(K::DownloadAgain),
                            Kind::Primary,
                        )
                        .small()
                        .on_click(
                            cx.listener(move |_, _, _, cx| cx.emit(EditorEvent::Redownload(id))),
                        )
                    })),
            );
        }
        if let Some(message) = self.missing.clone() {
            return root.child(self.header(cx)).child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(40.))
                    .text_size(px(14.))
                    .text_color(c(theme::MUTED))
                    .child(message),
            );
        }
        let timeline = self.timeline(cx);
        root.child(self.header(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.preview(window, cx))
                    .map(|body| match self.tab {
                        Tab::Captions => body.child(self.caption_list(cx)).child(self.panel(cx)),
                        Tab::Framing => body.child(self.framing_body(cx)),
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .border_t_1()
                    .border_color(c(theme::LINE))
                    .bg(c(theme::SIDEBAR))
                    .px(px(20.))
                    .pt(px(10.))
                    .pb(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(timeline),
            )
    }
}

//! The review desk: the stream's shorts, the player, and approving or rejecting each one.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use berber_core::framing::{Framing, Layout};
use berber_core::learn::{Learned, Lesson};
use berber_core::pipeline::Event;
use berber_core::remove;
use berber_core::store::{
    RejectReason, Short, ShortOrder, ShortQuery, ShortStatus, Stream, StreamStatus,
};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Image, KeyBinding,
    Subscription, Task, Window, actions, div, prelude::*, px,
};

use crate::components::button::{Button, Kind};
use crate::components::chip::{Chip, Tone};
use crate::components::dialog::{self, Dialog};
use crate::components::list_row::{ListRow, Mark};
use crate::components::text_field::{TextField, TextFieldEvent};
use crate::components::{label, tooltip};
use crate::data::{Data, Hub, thumbnail};
use crate::format::clock;
use crate::i18n::{self, K};
use crate::player::{Media, Player};
use crate::theme::{self, c};

actions!(
    review,
    [
        Previous,
        Next,
        TogglePlay,
        Back,
        Forward,
        Approve,
        Reject,
        Confirm,
        Cancel,
        Reason1,
        Reason2,
        Reason3,
        Reason4,
        Reason5,
        Reason6,
        ToggleMute,
        Edit,
        DeleteShort,
    ]
);

const CONTEXT: &str = "ReviewDesk";

/// Below this window width the side columns give the player room.
const NARROW: f32 = 1360.;

pub fn bind_keys(cx: &mut App) {
    let context = Some("ReviewDesk && !TextField");
    cx.bind_keys([
        KeyBinding::new("k", Previous, context),
        KeyBinding::new("j", Next, context),
        KeyBinding::new("space", TogglePlay, context),
        KeyBinding::new("left", Back, context),
        KeyBinding::new("right", Forward, context),
        KeyBinding::new("a", Approve, context),
        KeyBinding::new("x", Reject, context),
        KeyBinding::new("enter", Confirm, context),
        KeyBinding::new("escape", Cancel, context),
        KeyBinding::new("1", Reason1, context),
        KeyBinding::new("2", Reason2, context),
        KeyBinding::new("3", Reason3, context),
        KeyBinding::new("4", Reason4, context),
        KeyBinding::new("5", Reason5, context),
        KeyBinding::new("6", Reason6, context),
        KeyBinding::new("m", ToggleMute, context),
        KeyBinding::new("e", Edit, context),
        KeyBinding::new("delete", DeleteShort, context),
    ]);
}

const REASONS: [RejectReason; 6] = [
    RejectReason::TooLong,
    RejectReason::Boring,
    RejectReason::CutBadly,
    RejectReason::Personal,
    RejectReason::BadAv,
    RejectReason::Other,
];

pub enum ReviewEvent {
    /// A short was approved, rejected or edited.
    Changed,
    OpenStreams,
    OpenEditor {
        stream_id: i64,
        position: i64,
    },
    Redownload(i64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Pending,
    Approved,
    Rejected,
}

impl Filter {
    fn admits(self, short: &Short) -> bool {
        match self {
            Self::All => true,
            Self::Pending => short.status == ShortStatus::Pending,
            Self::Approved => short.status == ShortStatus::Approved,
            Self::Rejected => short.status == ShortStatus::Rejected,
        }
    }
}

struct Note {
    reason: RejectReason,
    text: String,
}

pub struct ReviewScreen {
    data: Rc<Data>,
    focus: FocusHandle,
    stream: Option<Stream>,
    shorts: Vec<Short>,
    filter: Filter,
    selected: Option<i64>,
    layouts: Vec<Layout>,
    default_layout: Option<Layout>,
    player: Entity<Player>,
    title: Entity<TextField>,
    description: Entity<TextField>,
    reject_note: Entity<TextField>,
    /// The reject panel is open, with the reason picked so far.
    rejecting: Option<Option<RejectReason>>,
    note: Option<Note>,
    error: Option<String>,
    deleting: Option<i64>,
    /// The short is not rendered and the stream's video was deleted to free up space.
    source_gone: bool,
    /// Pictures of the rendered shorts, by id.
    thumbnails: HashMap<i64, Arc<Image>>,
    scan: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ReviewEvent> for ReviewScreen {}

impl Focusable for ReviewScreen {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ReviewScreen {
    pub fn new(
        data: Rc<Data>,
        hub: Entity<Hub>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let player = cx.new(|_| Player::new(data.paths.clone()));
        let title = cx.new(|cx| TextField::new("", window, cx));
        let description = cx.new(|cx| TextField::new("", window, cx).multiline(4));
        let reject_note = cx.new(|cx| TextField::new(i18n::t(K::RejectNote), window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&title, window, |this, _, event, window, cx| match event {
                TextFieldEvent::Submit => {
                    this.save_fields(cx);
                    window.focus(&this.focus, cx);
                }
                TextFieldEvent::Blur => this.save_fields(cx),
                TextFieldEvent::Cancel => {
                    this.reset_fields(cx);
                    window.focus(&this.focus, cx);
                }
                TextFieldEvent::Focus | TextFieldEvent::Changed => {}
            }),
            cx.subscribe_in(
                &description,
                window,
                |this, _, event, window, cx| match event {
                    TextFieldEvent::Blur | TextFieldEvent::Submit => this.save_fields(cx),
                    TextFieldEvent::Cancel => {
                        this.save_fields(cx);
                        window.focus(&this.focus, cx);
                    }
                    TextFieldEvent::Focus | TextFieldEvent::Changed => {}
                },
            ),
            cx.subscribe_in(
                &reject_note,
                window,
                |this, _, event, window, cx| match event {
                    TextFieldEvent::Submit => this.confirm(&Confirm, window, cx),
                    TextFieldEvent::Cancel => this.cancel(&Cancel, window, cx),
                    TextFieldEvent::Blur | TextFieldEvent::Focus | TextFieldEvent::Changed => {}
                },
            ),
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.pause(cx);
                }
            }),
            cx.subscribe(&hub, |this, _, event: &Event, cx| {
                let Some(stream) = &this.stream else { return };
                let ours = event.stream_id() == stream.id;
                let finished_short =
                    matches!(event, Event::RenderProgress { fraction, .. } if *fraction >= 1.0);
                if ours
                    && (matches!(event, Event::ShortReady { .. })
                        || finished_short
                        || event.is_terminal())
                {
                    this.reload(cx);
                }
            }),
        ];
        Self {
            data,
            focus: cx.focus_handle(),
            stream: None,
            shorts: Vec::new(),
            filter: Filter::All,
            selected: None,
            layouts: Vec::new(),
            default_layout: None,
            player,
            title,
            description,
            reject_note,
            rejecting: None,
            note: None,
            error: None,
            deleting: None,
            source_gone: false,
            thumbnails: HashMap::new(),
            scan: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn stream_id(&self) -> Option<i64> {
        self.stream.as_ref().map(|s| s.id)
    }

    /// Opens `stream_id`, or the newest stream with shorts to decide when `None`.
    pub fn open(&mut self, stream_id: Option<i64>, cx: &mut Context<Self>) {
        let data = self.data.clone();
        let store = &data.store;
        let stream_id = stream_id.or_else(|| {
            let streams = store.streams().ok()?;
            let with_shorts = |pending: bool| {
                streams.iter().rev().find(|s| {
                    store.short_counts(s.id).is_ok_and(|n| {
                        if pending {
                            n.pending > 0
                        } else {
                            n.total() > 0
                        }
                    })
                })
            };
            with_shorts(true)
                .or_else(|| with_shorts(false))
                .map(|s| s.id)
        });
        if stream_id.is_some() && stream_id == self.stream_id() {
            self.reload(cx);
            return;
        }
        self.player.update(cx, |player, cx| player.unload(cx));
        self.stream = stream_id.and_then(|id| store.stream(id).ok().flatten());
        self.selected = None;
        self.deleting = None;
        self.source_gone = false;
        self.filter = Filter::All;
        self.note = None;
        self.rejecting = None;
        self.error = None;
        let framing = self
            .stream
            .as_ref()
            .and_then(|s| Framing::read(&self.data.paths.framing_path(s.id)).ok());
        let profile = self.data.settings().profile;
        self.layouts = framing
            .as_ref()
            .map(|f| f.layouts(profile))
            .unwrap_or_default();
        self.default_layout = framing.map(|f| f.default_layout(profile));
        self.reload(cx);
        let first = self.stream_id().and_then(|id| {
            store
                .next_pending(id, None, ShortOrder::Score)
                .ok()
                .flatten()
                .map(|s| s.id)
        });
        if let Some(id) = first.or_else(|| self.shorts.first().map(|s| s.id)) {
            self.select(id, cx);
        }
    }

    pub fn open_short(&mut self, stream_id: i64, short_id: i64, cx: &mut Context<Self>) {
        self.open(Some(stream_id), cx);
        if self.shorts.iter().any(|s| s.id == short_id) {
            self.filter = Filter::All;
            self.select(short_id, cx);
        }
    }

    pub fn forget_stream(&mut self, stream_id: i64, cx: &mut Context<Self>) {
        if self.stream_id() == Some(stream_id) {
            self.player.update(cx, |player, cx| player.unload(cx));
            self.stream = None;
            self.shorts.clear();
            self.selected = None;
            self.deleting = None;
            cx.notify();
        }
    }

    pub fn show_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error);
        cx.notify();
    }

    pub fn relabel(&mut self, cx: &mut Context<Self>) {
        self.reject_note.update(cx, |field, cx| {
            field.set_placeholder(i18n::t(K::RejectNote), cx)
        });
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(stream) = &self.stream else { return };
        let query = ShortQuery {
            order: ShortOrder::Score,
            ..ShortQuery::default()
        };
        match self.data.store.find_shorts(stream.id, &query) {
            Ok(shorts) => self.shorts = shorts,
            Err(err) => self.error = Some(i18n::error(err.kind()).into()),
        }
        self.load_thumbnails(cx);
        cx.notify();
    }

    /// Reads the rendered shorts' pictures off the UI thread, making the missing ones.
    fn load_thumbnails(&mut self, cx: &mut Context<Self>) {
        let wanted: Vec<(i64, i64, i64)> = self
            .shorts
            .iter()
            .map(|s| (s.id, s.stream_id, s.position))
            .collect();
        let paths = self.data.paths.clone();
        let ffmpeg = self.data.ffmpeg();
        let (tx, rx) = async_channel::unbounded();
        let spawned = std::thread::Builder::new()
            .name("review-thumbnails".into())
            .spawn(move || {
                for (id, stream_id, position) in wanted {
                    if !paths.short_video_path(stream_id, position).is_file() {
                        continue;
                    }
                    if let Some(image) = thumbnail(&ffmpeg, &paths, stream_id, position)
                        && tx.send_blocking((id, image)).is_err()
                    {
                        break;
                    }
                }
            });
        if let Err(err) = spawned {
            eprintln!("could not read the shorts' thumbnails: {err}");
            return;
        }
        self.scan = Some(cx.spawn(async move |this, cx| {
            while let Ok((id, image)) = rx.recv().await {
                let kept = this.update(cx, |this, cx| {
                    this.thumbnails.insert(id, image);
                    cx.notify();
                });
                if kept.is_err() {
                    break;
                }
            }
        }));
    }

    /// Stops the sound when the desk is left.
    pub fn pause(&mut self, cx: &mut Context<Self>) {
        self.player.update(cx, |player, cx| player.pause(cx));
    }

    fn current(&self) -> Option<&Short> {
        let id = self.selected?;
        self.shorts.iter().find(|s| s.id == id)
    }

    fn visible(&self) -> impl Iterator<Item = &Short> {
        self.shorts.iter().filter(|s| self.filter.admits(s))
    }

    /// Loads the short paused: playback only starts when asked for.
    fn select(&mut self, id: i64, cx: &mut Context<Self>) {
        self.save_fields(cx);
        if self.selected == Some(id) {
            return;
        }
        self.selected = Some(id);
        self.rejecting = None;
        self.error = None;
        self.reset_fields(cx);
        self.source_gone = false;
        let Some(short) = self.current() else { return };
        let rendered = self
            .data
            .paths
            .short_video_path(short.stream_id, short.position);
        let media = if rendered.is_file() {
            Media::Rendered(rendered)
        } else {
            match &self.stream {
                Some(stream) if remove::video_removed(&self.data.paths, stream) => {
                    self.source_gone = true;
                    self.player.update(cx, |player, cx| player.unload(cx));
                    cx.notify();
                    return;
                }
                Some(stream) => Media::Source(self.data.paths.video_path(stream)),
                None => return,
            }
        };
        let ranges = short.ranges.clone();
        self.player
            .update(cx, |player, cx| player.load(media, &ranges, cx));
        cx.notify();
    }

    pub fn reload_short(&mut self, cx: &mut Context<Self>) {
        self.reload(cx);
        if let Some(id) = self.selected.take() {
            self.select(id, cx);
        }
    }

    fn reset_fields(&mut self, cx: &mut Context<Self>) {
        let (title, description) = match self.current() {
            Some(short) => (
                short.title.clone().unwrap_or_default(),
                short.description.clone().unwrap_or_default(),
            ),
            None => (String::new(), String::new()),
        };
        self.title.update(cx, |f, cx| f.set_text(&title, cx));
        self.description
            .update(cx, |f, cx| f.set_text(&description, cx));
    }

    fn save_fields(&mut self, cx: &mut Context<Self>) {
        let Some(short) = self.current().cloned() else {
            return;
        };
        let title = self.title.read(cx).text().trim().to_string();
        let description = self.description.read(cx).text().trim().to_string();
        let store = &self.data.store;
        let mut updated = None;
        if title != short.title.as_deref().unwrap_or_default().trim() {
            match store.set_title(short.id, Some(&title)) {
                Ok(short) => updated = Some(short),
                Err(err) => {
                    self.error = Some(i18n::error(err.kind()).into());
                    let old = short.title.clone().unwrap_or_default();
                    self.title.update(cx, |f, cx| f.set_text(&old, cx));
                }
            }
        }
        if description != short.description.as_deref().unwrap_or_default().trim() {
            match store.set_description(short.id, Some(&description)) {
                Ok(short) => updated = Some(short),
                Err(err) => self.error = Some(i18n::error(err.kind()).into()),
            }
        }
        if let Some(short) = updated {
            self.replace(short);
            cx.emit(ReviewEvent::Changed);
            cx.notify();
        }
    }

    fn replace(&mut self, short: Short) {
        if let Some(slot) = self.shorts.iter_mut().find(|s| s.id == short.id) {
            *slot = short;
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let ids: Vec<i64> = self.visible().map(|s| s.id).collect();
        if ids.is_empty() {
            return;
        }
        let at = self
            .selected
            .and_then(|id| ids.iter().position(|&i| i == id));
        let next = match at {
            Some(at) => (at as isize + by).clamp(0, ids.len() as isize - 1) as usize,
            None => 0,
        };
        self.select(ids[next], cx);
    }

    fn previous(&mut self, _: &Previous, _: &mut Window, cx: &mut Context<Self>) {
        self.step(-1, cx);
    }

    fn next(&mut self, _: &Next, _: &mut Window, cx: &mut Context<Self>) {
        self.step(1, cx);
    }

    fn toggle_play(&mut self, _: &TogglePlay, _: &mut Window, cx: &mut Context<Self>) {
        self.player.update(cx, |player, cx| player.toggle(cx));
    }

    fn back(&mut self, _: &Back, _: &mut Window, cx: &mut Context<Self>) {
        self.player
            .update(cx, |player, cx| player.seek_by(-5.0, cx));
    }

    fn forward(&mut self, _: &Forward, _: &mut Window, cx: &mut Context<Self>) {
        self.player.update(cx, |player, cx| player.seek_by(5.0, cx));
    }

    fn approve(&mut self, _: &Approve, _: &mut Window, cx: &mut Context<Self>) {
        if self.rejecting.is_some() || self.deleting.is_some() {
            return;
        }
        let Some(id) = self.selected else { return };
        self.save_fields(cx);
        match self.data.store.approve(id) {
            Ok(short) => {
                self.replace(short);
                self.note = None;
                self.decided(id, cx);
            }
            Err(err) => self.error = Some(i18n::error(err.kind()).into()),
        }
        cx.notify();
    }

    fn reject(&mut self, _: &Reject, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_none() || self.deleting.is_some() {
            return;
        }
        if self.rejecting.is_none() {
            self.rejecting = Some(None);
            self.reject_note.update(cx, |f, cx| f.set_text("", cx));
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn pick(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(reason) = self.rejecting.as_mut() {
            *reason = Some(REASONS[index]);
            cx.notify();
        }
    }

    fn confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        if self.deleting.is_some() {
            return self.delete_short(cx);
        }
        let Some(reason) = self.rejecting.flatten() else {
            return;
        };
        self.reject_with(reason, window, cx);
    }

    fn reject_with(&mut self, reason: RejectReason, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected else { return };
        self.save_fields(cx);
        let note = self.reject_note.read(cx).text().to_string();
        let data = self.data.clone();
        let channel = self.stream.as_ref().and_then(|s| s.channel.clone());
        let learned = || {
            Learned::for_stream(&data.store, &data.settings(), channel.as_deref())
                .map(|l| l.lessons())
                .unwrap_or_default()
        };
        let before = learned();
        match self.data.store.reject(id, reason, Some(&note)) {
            Ok(short) => {
                self.replace(short);
                let after = learned();
                self.note = lesson_for(reason, &before, &after).map(|text| Note { reason, text });
                self.rejecting = None;
                window.focus(&self.focus, cx);
                self.decided(id, cx);
            }
            Err(err) => self.error = Some(i18n::error(err.kind()).into()),
        }
        cx.notify();
    }

    fn cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.deleting.take().is_some() {
            cx.notify();
            return;
        }
        if self.rejecting.take().is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn edit(&mut self, _: &Edit, _: &mut Window, cx: &mut Context<Self>) {
        if self.rejecting.is_some() || self.deleting.is_some() || self.source_gone {
            return;
        }
        let Some(short) = self.current() else { return };
        let (stream_id, position) = (short.stream_id, short.position);
        self.save_fields(cx);
        self.pause(cx);
        cx.emit(ReviewEvent::OpenEditor {
            stream_id,
            position,
        });
    }

    fn ask_delete(&mut self, _: &DeleteShort, _: &mut Window, cx: &mut Context<Self>) {
        if self.rejecting.is_some() || self.selected.is_none() {
            return;
        }
        self.save_fields(cx);
        self.deleting = self.selected;
        cx.notify();
    }

    fn stream_running(&self) -> bool {
        self.stream_id()
            .and_then(|id| self.data.store.stream(id).ok().flatten())
            .is_some_and(|s| s.status == StreamStatus::Running)
    }

    fn delete_short(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.deleting.take() else {
            return;
        };
        let ids: Vec<i64> = self.visible().map(|s| s.id).collect();
        let after = ids
            .iter()
            .position(|&i| i == id)
            .and_then(|at| {
                ids.get(at + 1)
                    .or_else(|| at.checked_sub(1).and_then(|i| ids.get(i)))
            })
            .copied();
        if self.selected == Some(id) {
            self.player.update(cx, |player, cx| player.unload(cx));
        }
        match remove::short(&self.data.store, &self.data.paths, id) {
            Ok(removed) => {
                self.note = None;
                self.error = removed
                    .left
                    .map(|left| i18n::left_behind(&left.display().to_string()));
                self.reload(cx);
                if self.selected == Some(id) {
                    self.selected = None;
                    match after {
                        Some(next) => self.select(next, cx),
                        None => self.reset_fields(cx),
                    }
                }
                cx.emit(ReviewEvent::Changed);
            }
            Err(err) => {
                self.error = Some(i18n::error(err.kind()).into());
                if self.selected == Some(id) {
                    self.selected = None;
                    self.select(id, cx);
                }
            }
        }
        cx.notify();
    }

    fn delete_dialog(&self, cx: &mut Context<Self>) -> Option<Dialog> {
        let short = self.shorts.iter().find(|s| Some(s.id) == self.deleting)?;
        let running = self.stream_running();
        let close = |this: &mut Self, cx: &mut Context<Self>| {
            this.deleting = None;
            cx.notify();
        };
        let exported = short
            .exported_to
            .as_ref()
            .map(|path| i18n::exported_copy_stays(&crate::format::short_path(path)));
        Some(
            Dialog::new("delete-short", i18n::delete_short_title(short.position))
                .on_dismiss(cx.listener(move |this, _, _, cx| close(this, cx)))
                .child(dialog::line(
                    self.shown(short.title.as_deref().unwrap_or_default()),
                    theme::TEXT,
                ))
                .child(dialog::line(i18n::t(K::DeleteShortBody), theme::BODY))
                .children(exported.map(|text| dialog::line(text, theme::BODY)))
                .child(dialog::line(i18n::t(K::DeleteNoUndo), theme::RED_SOFT))
                .when(running, |d| {
                    d.child(dialog::line(i18n::t(K::DeleteShortBusy), theme::AMBER))
                })
                .button(
                    Button::new("delete-short-cancel", i18n::t(K::Cancel), Kind::Outline)
                        .small()
                        .on_click(cx.listener(move |this, _, _, cx| close(this, cx))),
                )
                .button(
                    Button::new("delete-short-confirm", i18n::t(K::Delete), Kind::Danger)
                        .small()
                        .disabled(running)
                        .on_click(cx.listener(|this, _, _, cx| this.delete_short(cx))),
                ),
        )
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected else { return };
        match self.data.store.reset_decision(id) {
            Ok(short) => {
                self.replace(short);
                self.note = None;
                cx.emit(ReviewEvent::Changed);
            }
            Err(err) => self.error = Some(i18n::error(err.kind()).into()),
        }
        cx.notify();
    }

    /// After a decision on `id`: on to the next short waiting for one.
    fn decided(&mut self, id: i64, cx: &mut Context<Self>) {
        cx.emit(ReviewEvent::Changed);
        let Some(stream) = self.stream_id() else {
            return;
        };
        match self
            .data
            .store
            .next_pending(stream, Some(id), ShortOrder::Score)
        {
            Ok(Some(next)) => {
                if !self.filter.admits(&next) {
                    self.filter = Filter::All;
                }
                self.select(next.id, cx);
            }
            Ok(None) => {
                self.player.update(cx, |player, cx| player.pause(cx));
            }
            Err(err) => self.error = Some(i18n::error(err.kind()).into()),
        }
    }

    fn shown(&self, text: &str) -> String {
        berber_core::censor::shown(text, self.data.settings().censor)
    }

    fn list(&self, narrow: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let decided = self
            .shorts
            .iter()
            .filter(|s| s.status != ShortStatus::Pending)
            .count();
        let filters = [
            (Filter::All, K::FilterAll),
            (Filter::Pending, K::FilterPending),
            (Filter::Approved, K::FilterApproved),
            (Filter::Rejected, K::FilterRejected),
        ];
        let rows: Vec<_> = self
            .visible()
            .map(|short| {
                let id = short.id;
                let selected = self.selected == Some(id);
                let mark = match (selected, short.status) {
                    (true, _) => Mark::Current,
                    (_, ShortStatus::Pending) => Mark::Pending,
                    (_, ShortStatus::Approved) => Mark::Approved,
                    (_, ShortStatus::Rejected) => Mark::Rejected,
                };
                let (meta, color) = match short.reject_reason {
                    Some(reason) if short.status == ShortStatus::Rejected => {
                        (i18n::rejected_meta(reason), theme::RED_SOFT)
                    }
                    _ => (
                        i18n::short_meta(short.position, short.duration(), short.score),
                        theme::MUTED,
                    ),
                };
                ListRow::new(
                    ("short", id as u64),
                    self.shown(short.title.as_deref().unwrap_or_default()),
                    meta,
                )
                .mark(mark)
                .meta_color(color)
                .selected(selected)
                .thumbnail(self.thumbnails.get(&id).cloned())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select(id, cx);
                    window.focus(&this.focus, cx);
                }))
            })
            .collect();
        let empty = rows.is_empty();
        div()
            .w(px(if narrow { 250. } else { 292. }))
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(c(theme::LINE))
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(16.))
                    .pt(px(20.))
                    .pb(px(12.))
                    .flex()
                    .items_end()
                    .justify_between()
                    .child(
                        div()
                            .font_family(theme::HEADING_FONT)
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_size(px(18.))
                            .child(i18n::t(K::Shorts)),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(c(theme::MUTED))
                            .child(i18n::decided_of(decided, self.shorts.len())),
                    ),
            )
            .child(
                div()
                    .px(px(16.))
                    .pb(px(12.))
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(filters.into_iter().map(|(filter, key)| {
                        Chip::new(i18n::t(key), i18n::t(key), Tone::Filter)
                            .selected(self.filter == filter)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.filter = filter;
                                cx.notify();
                            }))
                    })),
            )
            .child(
                div()
                    .id("short-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(8.))
                    .pb(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(rows)
                    .when(empty, |list| {
                        list.child(
                            div()
                                .p(px(12.))
                                .text_size(px(13.))
                                .text_color(c(theme::MUTED))
                                .child(i18n::t(K::NoShortsHere)),
                        )
                    }),
            )
    }

    fn center(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let stream = self.stream.as_ref();
        let title = stream
            .and_then(|s| s.title.clone())
            .map(|t| self.shown(&t))
            .unwrap_or_else(|| stream.map(|s| s.source.to_string()).unwrap_or_default());
        let date = stream.map(|s| i18n::day(&s.created_at)).unwrap_or_default();
        let position = self
            .selected
            .and_then(|id| self.shorts.iter().position(|s| s.id == id))
            .map(|i| i18n::short_of(i + 1, self.shorts.len()))
            .unwrap_or_default();
        let span = self.current().map(|s| {
            let start = s.ranges.first().map_or(s.start_s, |r| r.0);
            let end = s.ranges.last().map_or(s.end_s, |r| r.1);
            (start, end)
        });
        let all_done =
            !self.shorts.is_empty() && self.shorts.iter().all(|s| s.status != ShortStatus::Pending);
        let hint = i18n::t(if self.rejecting.is_some() {
            K::RejectHint
        } else {
            K::ShortcutHint
        });
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .px(px(24.))
            .pt(px(18.))
            .pb(px(14.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .justify_between()
                    .gap(px(12.))
                    .text_size(px(13.))
                    .text_color(c(theme::MUTED))
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .overflow_hidden()
                            .gap(px(6.))
                            .child(
                                div()
                                    .id("crumb")
                                    .flex_none()
                                    .text_color(c(theme::PURPLE_SOFT))
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(c(theme::PURPLE_LIGHT)))
                                    .on_click(
                                        cx.listener(|_, _, _, cx| {
                                            cx.emit(ReviewEvent::OpenStreams)
                                        }),
                                    )
                                    .child(i18n::t(K::NavStreams)),
                            )
                            .child("›")
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(c(theme::TEXT))
                                    .child(title),
                            )
                            .child(div().flex_none().child(format!("· {date}"))),
                    )
                    .child(div().flex_none().child(position)),
            )
            .map(|center| {
                if !self.source_gone {
                    return center.child(self.player.clone());
                }
                let stream_id = self.stream_id();
                center.child(
                    div()
                        .w_full()
                        .max_w(px(560.))
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(10.))
                        .p(px(24.))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(c(theme::AMBER_LINE))
                        .bg(c(theme::AMBER_BG))
                        .child(
                            div()
                                .text_size(px(15.))
                                .font_weight(FontWeight::EXTRA_BOLD)
                                .text_color(c(theme::AMBER))
                                .text_center()
                                .child(i18n::t(K::SourceGone)),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(c(theme::BODY))
                                .text_center()
                                .child(i18n::t(K::SourceGoneBody)),
                        )
                        .children(stream_id.map(|id| {
                            Button::new("redownload", i18n::t(K::DownloadAgain), Kind::Primary)
                                .small()
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(ReviewEvent::Redownload(id))
                                }))
                        })),
                )
            })
            .children(span.filter(|_| !self.source_gone).map(|(start, end)| {
                div()
                    .w_full()
                    .max_w(px(560.))
                    .mt(px(-8.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(12.))
                    .text_color(c(theme::MUTED))
                    .font_features(theme::tabular())
                    .child(i18n::start_at(start))
                    .child(
                        Button::new("edit-short", i18n::t(K::EditShort), Kind::Outline)
                            .small()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.edit(&Edit, window, cx)),
                            ),
                    )
                    .child(i18n::end_at(end))
            }))
            .children(all_done.then(|| {
                div()
                    .text_size(px(13.))
                    .text_color(c(theme::GREEN))
                    .child(i18n::t(K::AllDecided))
            }))
            .child(
                div()
                    .mt_auto()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap_x(px(16.))
                    .gap_y(px(2.))
                    .text_size(px(12.))
                    .text_color(c(theme::MUTED))
                    .children(hint.split("   ·   ").map(|key| {
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .child(key.trim().to_string())
                    })),
            )
    }

    fn reject_panel(
        &self,
        picked: Option<RejectReason>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(12.))
            .rounded(px(12.))
            .border_1()
            .border_color(c(theme::RED_LINE))
            .bg(c(theme::FIELD))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .child(i18n::t(K::RejectWhy)),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(c(theme::MUTED))
                    .child(i18n::t(K::RejectExplain)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(REASONS.iter().enumerate().map(|(i, &reason)| {
                        Chip::new(("reason", i as u64), i18n::reason(reason), Tone::Reason)
                            .key((i + 1).to_string())
                            .selected(picked == Some(reason))
                            .on_click(cx.listener(move |this, _, _, cx| this.pick(i, cx)))
                    })),
            )
            .child(div().text_size(px(13.)).child(self.reject_note.clone()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        Button::new("reject-plain", i18n::t(K::RejectPlain), Kind::Link)
                            .small()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.reject_with(RejectReason::Other, window, cx)
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                Button::new("reject-cancel", i18n::t(K::Cancel), Kind::Outline)
                                    .small()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.cancel(&Cancel, window, cx)
                                    })),
                            )
                            .children(picked.map(|_| {
                                Button::new("reject-confirm", i18n::t(K::Reject), Kind::Danger)
                                    .small()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm(&Confirm, window, cx)
                                    }))
                            })),
                    ),
            )
    }

    fn details(&self, narrow: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let short = self.current();
        let current_layout = short.and_then(|s| s.layout).or(self.default_layout);
        let mut layouts = self.layouts.clone();
        if let Some(layout) = current_layout
            && !layouts.contains(&layout)
        {
            layouts.push(layout);
        }
        let status = short.map(|s| {
            let mut text = i18n::short_status(s.status).to_string();
            if let Some(reason) = s
                .reject_reason
                .filter(|_| s.status == ShortStatus::Rejected)
            {
                text.push_str(" · ");
                text.push_str(i18n::reason(reason));
            }
            (s.status, text)
        });
        let decided = short.is_some_and(|s| s.status != ShortStatus::Pending);
        let why = short.and_then(|s| s.why.clone()).map(|why| {
            let (start, end) = (s_start(short), s_end(short));
            card()
                .child(label(i18n::t(K::WhyPicked)))
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .text_color(c(theme::BODY))
                        .child(self.shown(&why)),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(c(theme::MUTED))
                        .child(i18n::in_stream(start, end)),
                )
        });
        let chat = short.and_then(|s| s.chat_message.clone()).map(|message| {
            let color = message
                .color
                .as_deref()
                .and_then(|hex| u32::from_str_radix(hex.trim_start_matches('#'), 16).ok())
                .unwrap_or(theme::PURPLE_SOFT);
            card().child(label(i18n::t(K::ChatAnswered))).child(
                div()
                    .text_size(px(13.))
                    .line_height(px(19.))
                    .text_color(c(theme::BODY))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_color(c(color))
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .child(message.user.clone()),
                            )
                            .child(
                                div()
                                    .text_color(c(theme::FAINT))
                                    .child(clock(message.offset_s)),
                            ),
                    )
                    .child(self.shown(&message.text)),
            )
        });
        let fields = div()
            .id("details")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(20.))
            .pb(px(12.))
            .flex()
            .flex_col()
            .gap(px(16.))
            .children(self.note.as_ref().map(|note| {
                div()
                    .flex()
                    .gap(px(10.))
                    .items_start()
                    .p(px(12.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(c(theme::NOTE_LINE))
                    .bg(c(theme::NOTE_BG))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_color(c(theme::GREEN))
                                    .child(i18n::noted(note.reason)),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .text_color(c(theme::BODY))
                                    .child(note.text.clone()),
                            ),
                    )
                    .child(
                        div()
                            .id("close-note")
                            .size(px(28.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .text_color(c(theme::MUTED))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(0x1E3A12)))
                            .child("×")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.note = None;
                                cx.notify();
                            })),
                    )
            }))
            .children(self.error.clone().map(|error| {
                div()
                    .text_size(px(12.))
                    .text_color(c(theme::RED_SOFT))
                    .child(error)
            }))
            .child(
                field_group(i18n::t(K::Title))
                    .child(div().text_size(px(14.)).child(self.title.clone())),
            )
            .child(
                field_group(i18n::t(K::Description))
                    .child(div().text_size(px(14.)).child(self.description.clone())),
            )
            .children((!layouts.is_empty()).then(|| {
                field_group(i18n::t(K::Layout)).child(
                    div()
                        .flex()
                        .gap(px(4.))
                        .p(px(3.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(c(theme::LINE_INPUT))
                        .bg(c(theme::FIELD))
                        .children(layouts.iter().map(|&layout| {
                            let on = Some(layout) == current_layout;
                            div()
                                .flex_1()
                                .h(px(34.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(7.))
                                .text_size(px(12.))
                                .text_color(c(if on { theme::TEXT } else { theme::MUTED }))
                                .when(on, |d| d.bg(c(theme::SEGMENT_ACTIVE)))
                                .child(i18n::layout(layout))
                        })),
                )
            }))
            .when(self.rejecting.is_none(), |d| d.children(why).children(chat));
        // The decision stays in view however long the details above it get.
        let actions = div()
            .flex_none()
            .px(px(20.))
            .pb(px(20.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(status.map(|(state, text)| {
                let (fg, bg, line) = match state {
                    ShortStatus::Pending => (theme::AMBER, theme::AMBER_BG, theme::AMBER_LINE),
                    ShortStatus::Approved => (theme::GREEN, theme::GREEN_BG, theme::NOTE_LINE),
                    ShortStatus::Rejected => (theme::RED, theme::RED_BG, theme::RED_LINE),
                };
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(10.))
                    .bg(c(bg))
                    .border_1()
                    .border_color(c(line))
                    .child(div().size(px(10.)).flex_none().rounded_full().bg(c(fg)))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(c(fg))
                            .child(i18n::status_line(&text)),
                    )
            }))
            .children(self.rejecting.map(|picked| self.reject_panel(picked, cx)))
            .when(self.rejecting.is_none() && short.is_some(), |d| {
                d.child(
                    div()
                        .flex()
                        .gap(px(10.))
                        .child(
                            Button::new("reject", i18n::t(K::Reject), Kind::Danger)
                                .grow()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.reject(&Reject, window, cx)
                                })),
                        )
                        .child(
                            div().flex().flex_grow(1.4).flex_basis(px(0.)).child(
                                Button::new("approve", i18n::t(K::Approve), Kind::Approve)
                                    .grow()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.approve(&Approve, window, cx)
                                    })),
                            ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .justify_center()
                        .gap(px(12.))
                        .when(decided, |d| {
                            d.child(
                                Button::new("undo", i18n::t(K::Undo), Kind::Link)
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
                            )
                        })
                        .child(
                            div()
                                .id("delete-short-tip")
                                .tooltip(tooltip(i18n::t(K::DeleteShortKey)))
                                .child(
                                    Button::new(
                                        "delete-short",
                                        i18n::t(K::DeleteShort),
                                        Kind::Link,
                                    )
                                    .small()
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.ask_delete(&DeleteShort, window, cx)
                                        },
                                    )),
                                ),
                        ),
                )
            });
        div()
            .w(px(if narrow { 290. } else { 320. }))
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(c(theme::LINE))
            .flex()
            .flex_col()
            .child(fields)
            .child(actions)
    }
}

fn s_start(short: Option<&Short>) -> f64 {
    short.map_or(0.0, |s| s.ranges.first().map_or(s.start_s, |r| r.0))
}

fn s_end(short: Option<&Short>) -> f64 {
    short.map_or(0.0, |s| s.ranges.last().map_or(s.end_s, |r| r.1))
}

fn card() -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(12.))
        .rounded(px(10.))
        .border_1()
        .border_color(c(theme::LINE_INPUT))
        .bg(c(theme::FIELD))
}

fn field_group(title: &'static str) -> gpui::Div {
    div().flex().flex_col().gap(px(6.)).child(label(title))
}

/// What to tell the user after rejecting for `reason`: a lesson that is new, or how far
/// berber is from learning one.
fn lesson_for(reason: RejectReason, before: &[Lesson], after: &[Lesson]) -> Option<String> {
    let new = after.iter().find(|lesson| {
        !before.contains(lesson)
            && !matches!(
                lesson,
                Lesson::NotLearned { .. } | Lesson::NotesLeftOut { .. }
            )
    });
    let waiting = || {
        after.iter().find(|lesson| {
            matches!(lesson, Lesson::NotLearned { reason: r, needed: Some(_), .. } if *r == reason)
        })
    };
    new.or_else(waiting).map(i18n::lesson)
}

impl Render for ReviewScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = window.viewport_size().width < px(NARROW);
        let desk = div()
            .id("review")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::previous))
            .on_action(cx.listener(Self::next))
            .on_action(cx.listener(Self::toggle_play))
            .on_action(cx.listener(Self::back))
            .on_action(cx.listener(Self::forward))
            .on_action(cx.listener(Self::approve))
            .on_action(cx.listener(Self::reject))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::edit))
            .on_action(cx.listener(Self::ask_delete))
            .on_action(cx.listener(|this, _: &ToggleMute, _, cx| {
                this.player.update(cx, |player, cx| player.toggle_mute(cx))
            }))
            .on_action(cx.listener(|this, _: &Reason1, _, cx| this.pick(0, cx)))
            .on_action(cx.listener(|this, _: &Reason2, _, cx| this.pick(1, cx)))
            .on_action(cx.listener(|this, _: &Reason3, _, cx| this.pick(2, cx)))
            .on_action(cx.listener(|this, _: &Reason4, _, cx| this.pick(3, cx)))
            .on_action(cx.listener(|this, _: &Reason5, _, cx| this.pick(4, cx)))
            .on_action(cx.listener(|this, _: &Reason6, _, cx| this.pick(5, cx)))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex();
        if self.stream.is_none() {
            return desk.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .font_family(theme::HEADING_FONT)
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_size(px(22.))
                            .child(i18n::t(K::NothingToReview)),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(c(theme::MUTED))
                            .child(i18n::t(K::NothingToReviewBody)),
                    ),
            );
        }
        let dialog = self.delete_dialog(cx);
        desk.child(self.list(narrow, cx))
            .child(self.center(cx))
            .child(self.details(narrow, cx))
            .children(dialog)
    }
}

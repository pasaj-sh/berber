use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use berber_core::pipeline::Event;
use berber_core::store::{Job, JobStatus, Short, ShortOrder, ShortQuery, Stream, StreamStatus};
use berber_core::{Pipeline, Source, SourceKind};
use gpui::{
    Context, Entity, EventEmitter, FontWeight, SharedString, Subscription, Task, Window, div,
    prelude::*, px, relative,
};

use crate::components::button::{Button, Kind};
use crate::components::{Step, progress_bar, step_dot};
use crate::data::{Data, Hub};
use crate::format::{clock, seconds};
use crate::i18n::{self, K};
use crate::theme::{self, c};

pub enum ProcessingEvent {
    OpenStreams,
    OpenReview {
        stream_id: i64,
        short_id: Option<i64>,
    },
    /// The stream was started, stopped or finished.
    Changed,
}

pub struct ProcessingScreen {
    data: Rc<Data>,
    hub: Entity<Hub>,
    stages: Vec<&'static str>,
    stream: Option<Stream>,
    jobs: Vec<Job>,
    shorts: Vec<Short>,
    rendered: HashSet<i64>,
    /// The short being rendered and how far it is.
    rendering: Option<(i64, f64)>,
    since: Option<Instant>,
    /// How long the last run took, once it ended while on this screen.
    took: Option<Duration>,
    error: Option<String>,
    tick: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ProcessingEvent> for ProcessingScreen {}

impl ProcessingScreen {
    pub fn new(data: Rc<Data>, hub: Entity<Hub>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![cx.subscribe(&hub, |this, _, event: &Event, cx| {
            let Some(id) = this.stream_id() else { return };
            if event.stream_id() != id {
                return;
            }
            match event {
                Event::Progress { .. } => {}
                Event::RenderProgress {
                    short_id, fraction, ..
                } => {
                    if *fraction >= 1.0 {
                        this.rendering = None;
                        this.reload_shorts();
                    } else {
                        this.rendering = Some((*short_id, *fraction));
                    }
                }
                Event::ShortReady { .. } => this.reload_shorts(),
                Event::StageStarted { .. } => {
                    this.reload_jobs();
                    this.keep_time(cx);
                }
                Event::StageFinished { .. } => this.reload_jobs(),
                Event::StreamFinished { .. }
                | Event::StreamFailed { .. }
                | Event::StreamCancelled { .. } => {
                    this.took = this.since.take().map(|since| since.elapsed());
                    this.rendering = None;
                    this.tick = None;
                    this.reload();
                    cx.emit(ProcessingEvent::Changed);
                }
            }
            cx.notify();
        })];
        Self {
            data,
            hub,
            stages: Pipeline::standard().stage_names(),
            stream: None,
            jobs: Vec::new(),
            shorts: Vec::new(),
            rendered: HashSet::new(),
            rendering: None,
            since: None,
            took: None,
            error: None,
            tick: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn stream_id(&self) -> Option<i64> {
        self.stream.as_ref().map(|s| s.id)
    }

    pub fn open(&mut self, stream_id: i64, cx: &mut Context<Self>) {
        if self.stream_id() != Some(stream_id) {
            self.since = None;
            self.took = None;
            self.rendering = None;
            self.error = None;
        }
        self.stream = self.data.store.stream(stream_id).ok().flatten();
        self.reload();
        self.keep_time(cx);
        cx.notify();
    }

    pub fn leave(&mut self) {
        self.tick = None;
    }

    fn reload(&mut self) {
        let Some(id) = self.stream_id() else { return };
        match self.data.store.stream(id) {
            Ok(Some(stream)) => self.stream = Some(stream),
            Ok(None) => {
                self.stream = None;
                return;
            }
            Err(err) => self.error = Some(i18n::error(err.kind()).into()),
        }
        self.reload_jobs();
        self.reload_shorts();
    }

    fn reload_jobs(&mut self) {
        let Some(id) = self.stream_id() else { return };
        match self.data.store.jobs(id) {
            Ok(jobs) => self.jobs = jobs,
            Err(err) => self.error = Some(i18n::error(err.kind()).into()),
        }
        if let Ok(Some(stream)) = self.data.store.stream(id) {
            self.stream = Some(stream);
        }
    }

    fn reload_shorts(&mut self) {
        let Some(id) = self.stream_id() else { return };
        let query = ShortQuery {
            order: ShortOrder::Score,
            ..ShortQuery::default()
        };
        match self.data.store.find_shorts(id, &query) {
            Ok(shorts) => self.shorts = shorts,
            Err(err) => self.error = Some(i18n::error(err.kind()).into()),
        }
        let paths = &self.data.paths;
        self.rendered = self
            .shorts
            .iter()
            .filter(|s| paths.short_video_path(s.stream_id, s.position).is_file())
            .map(|s| s.id)
            .collect();
    }

    fn is_live(&self, cx: &Context<Self>) -> bool {
        self.stream_id()
            .is_some_and(|id| self.hub.read(cx).live(id).is_some())
    }

    /// Redraws every second while the stream runs, for the elapsed time.
    fn keep_time(&mut self, cx: &mut Context<Self>) {
        let since = self
            .stream_id()
            .and_then(|id| self.hub.read(cx).live(id).map(|live| live.since));
        let Some(since) = since else {
            self.tick = None;
            return;
        };
        self.since = Some(since);
        if self.tick.is_some() {
            return;
        }
        self.tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }

    pub fn start(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.stream_id() else { return };
        if self.data.enqueue(id) {
            self.took = None;
            self.hub.update(cx, |hub, cx| hub.queued(id, cx));
            self.keep_time(cx);
            cx.emit(ProcessingEvent::Changed);
        }
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.stream_id() {
            self.data.cancel(id);
        }
        cx.notify();
    }

    fn state(&self, stage: &str, cx: &Context<Self>) -> StageState {
        let live = self.stream_id().and_then(|id| self.hub.read(cx).live(id));
        if let Some(live) = live
            && live.stage == Some(stage)
        {
            let meta = match &live.message {
                Some(message) => format!(
                    "{} · {}",
                    i18n::percent(live.fraction),
                    i18n::message(message)
                ),
                None => i18n::percent(live.fraction),
            };
            return StageState::Running {
                fraction: live.fraction,
                meta,
            };
        }
        let job = self.jobs.iter().find(|job| job.stage == stage);
        match job.map(|job| job.status) {
            Some(JobStatus::Done) => StageState::Done,
            Some(JobStatus::Failed) => StageState::Failed(
                job.and_then(|job| job.error_kind)
                    .map(i18n::error)
                    .unwrap_or_default(),
            ),
            Some(JobStatus::Cancelled) => StageState::Stopped,
            // Another berber is running it; only its stored progress is known here.
            Some(JobStatus::Running) if live.is_none() => StageState::Running {
                fraction: job.map_or(0.0, |job| job.progress),
                meta: i18n::percent(job.map_or(0.0, |job| job.progress)),
            },
            _ => StageState::Waiting,
        }
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(stream) = &self.stream else {
            return div();
        };
        let censor = self.data.settings().censor;
        let title = stream
            .title
            .as_deref()
            .map(|t| berber_core::censor::shown(t, censor))
            .unwrap_or_else(|| match &stream.source {
                Source::File(path) => path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| stream.source.to_string()),
                Source::Twitch { .. } => stream.source.to_string(),
            });
        let mut crumb = vec![match stream.source.kind() {
            SourceKind::Twitch => "Twitch".to_string(),
            SourceKind::File => i18n::t(K::SourceFile).to_string(),
        }];
        crumb.extend(stream.channel.clone());
        crumb.push(i18n::day(&stream.created_at));
        crumb.extend(stream.duration_s.map(clock));
        let live = self.is_live(cx);
        let elapsed = if live {
            self.since.map(|since| since.elapsed())
        } else {
            self.took
        };
        let (state, color) = match stream.status {
            _ if live => (None, theme::TEXT),
            StreamStatus::Done => (Some(i18n::t(K::StatusDone)), theme::GREEN),
            StreamStatus::Failed => (Some(i18n::t(K::StatusFailed)), theme::RED),
            StreamStatus::Queued if self.stopped() => {
                (Some(i18n::t(K::StatusStopped)), theme::AMBER)
            }
            StreamStatus::Queued | StreamStatus::Running => {
                (Some(i18n::t(K::StatusWaiting)), theme::MUTED)
            }
        };
        let worker = self.data.worker.is_some();
        let action = if live {
            Some(
                Button::new("stop", i18n::t(K::Stop), Kind::Danger)
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
            )
        } else if worker && stream.status != StreamStatus::Done {
            let label = match stream.status {
                StreamStatus::Failed => K::Retry,
                StreamStatus::Queued if self.stopped() => K::Resume,
                _ => K::Start,
            };
            Some(
                Button::new("start", i18n::t(label), Kind::Outline)
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
            )
        } else {
            None
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .text_size(px(13.))
                    .text_color(c(theme::MUTED))
                    .child(
                        div()
                            .id("crumb")
                            .flex_none()
                            .text_color(c(theme::PURPLE_SOFT))
                            .cursor_pointer()
                            .hover(|s| s.text_color(c(theme::PURPLE_LIGHT)))
                            .on_click(
                                cx.listener(|_, _, _, cx| cx.emit(ProcessingEvent::OpenStreams)),
                            )
                            .child(i18n::t(K::NavStreams)),
                    )
                    .child("›")
                    .child(div().min_w_0().truncate().child(crumb.join(" · "))),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .min_w_0()
                            .font_family(theme::HEADING_FONT)
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_size(px(32.))
                            .line_height(px(38.))
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(14.))
                            .text_size(px(14.))
                            .children(state.map(|state| {
                                div()
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_color(c(color))
                                    .child(state)
                            }))
                            .children(elapsed.map(|elapsed| {
                                div()
                                    .flex()
                                    .gap(px(5.))
                                    .text_color(c(theme::TEXT_DIM))
                                    .child(i18n::t(K::Elapsed))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::EXTRA_BOLD)
                                            .font_features(theme::tabular())
                                            .text_color(c(theme::TEXT))
                                            .child(seconds(elapsed.as_secs_f64())),
                                    )
                            }))
                            .children(action),
                    ),
            )
    }

    /// The run was stopped part way: a stage was cancelled and nothing runs now.
    fn stopped(&self) -> bool {
        self.jobs
            .iter()
            .any(|job| job.status == JobStatus::Cancelled)
    }

    fn stage_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.stages.len();
        let worker = self.data.worker.is_some();
        let rows: Vec<_> = self
            .stages
            .iter()
            .enumerate()
            .map(|(i, &stage)| {
                let state = self.state(stage, cx);
                let (step, meta) = match &state {
                    StageState::Waiting => (Step::Waiting, i18n::t(K::StageWaiting).to_string()),
                    StageState::Running { meta, .. } => (Step::Current, meta.clone()),
                    StageState::Done => (Step::Done, i18n::t(K::StageDone).to_string()),
                    StageState::Failed(_) => (Step::Failed, i18n::t(K::StageFailed).to_string()),
                    StageState::Stopped => (Step::Stopped, i18n::t(K::StageStopped).to_string()),
                };
                let name_color = match state {
                    StageState::Waiting => theme::MUTED,
                    _ => theme::TEXT,
                };
                let meta_color = match state {
                    StageState::Failed(_) => theme::RED_SOFT,
                    StageState::Stopped => theme::AMBER,
                    _ => theme::MUTED,
                };
                let note = div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(c(theme::MUTED))
                    .child(i18n::stage_note(stage));
                let failure = match &state {
                    StageState::Failed(reason) => Some(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(13.))
                                    .line_height(px(18.))
                                    .text_color(c(theme::RED_SOFT))
                                    .child(*reason),
                            )
                            .children(worker.then(|| {
                                Button::new(("retry", i as u64), i18n::t(K::Retry), Kind::Outline)
                                    .small()
                                    .height(px(30.))
                                    .on_click(cx.listener(|this, _, _, cx| this.start(cx)))
                            })),
                    ),
                    _ => None,
                };
                let bar = match state {
                    StageState::Running { fraction, .. } => {
                        Some(progress_bar(fraction, theme::PURPLE, 6.))
                    }
                    _ => None,
                };
                div()
                    .flex()
                    .gap(px(14.))
                    .py(px(14.))
                    .when(i + 1 < count, |row| {
                        row.border_b_1().border_color(c(theme::LINE))
                    })
                    .child(step_dot(step, i + 1, 28.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .gap(px(12.))
                                    .child(
                                        div()
                                            .flex_none()
                                            .font_weight(FontWeight::EXTRA_BOLD)
                                            .text_color(c(name_color))
                                            .child(i18n::stage(stage)),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(c(meta_color))
                                            .font_features(theme::tabular())
                                            .child(meta),
                                    ),
                            )
                            .child(note)
                            .children(failure)
                            .children(bar),
                    )
            })
            .collect();
        div()
            .flex_1()
            .min_w_0()
            .px(px(20.))
            .py(px(8.))
            .rounded(px(14.))
            .border_1()
            .border_color(c(theme::LINE_TABLE))
            .bg(c(theme::FIELD))
            .children(rows)
    }

    fn ready(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(stream) = &self.stream else {
            return div();
        };
        let stream_id = stream.id;
        let done = stream.status == StreamStatus::Done;
        let live = self.is_live(cx);
        let render_left = !done
            && self
                .jobs
                .iter()
                .all(|job| job.stage != "render" || job.status != JobStatus::Done);
        let censor = self.data.settings().censor;
        let tiles: Vec<_> = self
            .shorts
            .iter()
            .map(|short| {
                let id = short.id;
                let title =
                    berber_core::censor::shown(short.title.as_deref().unwrap_or_default(), censor);
                let rendered = self.rendered.contains(&id);
                div()
                    .id(("ready", id as u64))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(ProcessingEvent::OpenReview {
                            stream_id,
                            short_id: Some(id),
                        })
                    }))
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .aspect_ratio(9. / 16.)
                            .rounded(px(10.))
                            .overflow_hidden()
                            .border_1()
                            .border_color(c(theme::LINE_INPUT))
                            .hover(|s| s.border_color(c(theme::SELECT_LINE)))
                            .flex()
                            .flex_col()
                            .when(!rendered, |d| d.opacity(0.55))
                            .child(div().flex_1().bg(c(theme::THUMB_TOP)))
                            .child(div().flex_1().bg(c(theme::THUMB_BOTTOM)))
                            .child(
                                div()
                                    .absolute()
                                    .left(px(6.))
                                    .right(px(6.))
                                    .top(relative(0.42))
                                    .flex()
                                    .justify_center()
                                    .text_center()
                                    .font_family(theme::HEADING_FONT)
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_size(px(11.))
                                    .line_height(px(12.))
                                    .text_color(c(0xFFFFFF))
                                    .line_clamp(3)
                                    .child(title.to_uppercase()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .line_clamp(2)
                            .child(title),
                    )
                    .child(div().text_size(px(12.)).text_color(c(theme::MUTED)).child(
                        if rendered {
                            i18n::tile_meta(short.duration(), short.score)
                        } else {
                            i18n::t(K::NotRenderedYet).to_string()
                        },
                    ))
            })
            .collect();
        let empty = tiles.is_empty();
        let next = (live && render_left && !empty).then(|| {
            let progress = self.rendering.map(|(_, fraction)| i18n::percent(fraction));
            div()
                .w_full()
                .aspect_ratio(9. / 16.)
                .rounded(px(10.))
                .border(px(1.5))
                .border_dashed()
                .border_color(c(theme::LINE_DASHED))
                .p(px(8.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .items_center()
                .justify_center()
                .text_center()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(c(theme::MUTED))
                .child(i18n::t(K::NextRendering))
                .children(progress)
        });
        let summary: SharedString =
            i18n::rendered_of(self.rendered.len(), self.shorts.len()).into();
        let (cta, hint) = if done {
            (K::GoToReview, K::GoToReviewHint)
        } else {
            (K::StartReview, K::StartReviewHint)
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_end()
                    .child(
                        div()
                            .font_family(theme::HEADING_FONT)
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_size(px(19.))
                            .child(i18n::t(K::Ready)),
                    )
                    .when(!empty, |d| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .text_color(c(theme::MUTED))
                                .child(summary),
                        )
                    }),
            )
            .when(empty, |d| {
                d.child(
                    div()
                        .p(px(18.))
                        .rounded(px(12.))
                        .border(px(1.5))
                        .border_dashed()
                        .border_color(c(theme::LINE_DASHED))
                        .text_size(px(13.))
                        .text_color(c(theme::MUTED))
                        .child(i18n::t(if done {
                            K::NoShortsMade
                        } else {
                            K::ShortsAppearHere
                        })),
                )
            })
            .when(!empty, |d| {
                d.child(
                    div()
                        .grid()
                        .grid_cols(4)
                        .gap(px(12.))
                        .children(tiles)
                        .children(next),
                )
                .child(
                    div()
                        .mt(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            Button::new("review", i18n::t(cta), Kind::Primary)
                                .height(px(46.))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(ProcessingEvent::OpenReview {
                                        stream_id,
                                        short_id: None,
                                    })
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(13.))
                                .line_height(px(19.))
                                .text_color(c(theme::MUTED))
                                .child(i18n::t(hint)),
                        ),
                )
            })
    }
}

enum StageState {
    Waiting,
    Running { fraction: f64, meta: String },
    Done,
    Failed(&'static str),
    Stopped,
}

impl Render for ProcessingScreen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = div()
            .id("processing")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px(px(40.))
            .py(px(28.))
            .flex()
            .flex_col()
            .gap(px(22.));
        if self.stream.is_none() {
            return page.child(super::heading(i18n::t(K::NavProcessing)));
        }
        page.child(self.header(cx))
            .children(self.error.clone().map(|error| {
                div()
                    .text_size(px(13.))
                    .text_color(c(theme::RED_SOFT))
                    .child(error)
            }))
            .children(self.data.worker.is_none().then(|| {
                div()
                    .p(px(12.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(c(theme::RED_LINE))
                    .text_size(px(13.))
                    .text_color(c(theme::RED_SOFT))
                    .child(i18n::t(K::WorkerOff))
            }))
            .child(
                div()
                    .flex()
                    .gap(px(24.))
                    .items_start()
                    .child(self.stage_list(cx))
                    .child(self.ready(cx)),
            )
    }
}

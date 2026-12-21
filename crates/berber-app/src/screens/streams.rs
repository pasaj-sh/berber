use std::path::Path;
use std::rc::Rc;

use berber_core::pipeline::Event;
use berber_core::remove::{self, StreamFootprint};
use berber_core::store::{JobStatus, ShortCounts, Stream, StreamStatus};
use berber_core::{Source, SourceKind, Store};
use gpui::{
    Context, Entity, EventEmitter, ExternalPaths, FontWeight, PathPromptOptions, SharedString,
    Subscription, Window, div, prelude::*, px, relative,
};

use crate::components::button::{Button, Kind};
use crate::components::dialog::{self, Dialog};
use crate::components::text_field::{TextField, TextFieldEvent};
use crate::components::{label, tooltip};
use crate::data::{Data, Hub};
use crate::format::{clock, short_path};
use crate::i18n::{self, K};
use crate::theme::{self, c};

pub enum StreamsEvent {
    OpenReview(i64),
    OpenProcessing(i64),
    /// Streams or their shorts changed.
    Changed,
    Removed(i64),
}

struct Row {
    stream: Stream,
    counts: ShortCounts,
    /// The stage and progress stored for a stream another berber is processing.
    stored_stage: Option<(String, f64)>,
    video_gone: bool,
}

struct Deleting {
    id: i64,
    title: String,
    running: bool,
    done: bool,
    footprint: Option<StreamFootprint>,
    busy: bool,
    error: Option<String>,
}

pub struct StreamsScreen {
    data: Rc<Data>,
    hub: Entity<Hub>,
    input: Entity<TextField>,
    rows: Vec<Row>,
    disk: Option<u64>,
    notice: Option<(String, bool)>,
    deleting: Option<Deleting>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<StreamsEvent> for StreamsScreen {}

impl StreamsScreen {
    pub fn new(
        data: Rc<Data>,
        hub: Entity<Hub>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| TextField::new(i18n::t(K::AddPlaceholder), window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event, window, cx| {
                if let TextFieldEvent::Submit = event {
                    this.submit(window, cx);
                }
            }),
            cx.subscribe(&hub, |this, _, event: &Event, cx| match event {
                Event::Progress { .. } | Event::RenderProgress { .. } => cx.notify(),
                _ => {
                    this.reload(cx);
                    cx.emit(StreamsEvent::Changed);
                }
            }),
        ];
        let mut screen = Self {
            data,
            hub,
            input,
            rows: Vec::new(),
            disk: None,
            notice: None,
            deleting: None,
            _subscriptions: subscriptions,
        };
        screen.reload(cx);
        screen.measure_disk(cx);
        screen
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let store = &self.data.store;
        let streams = match store.streams() {
            Ok(streams) => streams,
            Err(err) => {
                self.notice = Some((i18n::error(err.kind()).into(), true));
                return;
            }
        };
        self.rows = streams
            .into_iter()
            .rev()
            .map(|stream| {
                let counts = store.short_counts(stream.id).unwrap_or_default();
                let stored_stage = (stream.status == StreamStatus::Running)
                    .then(|| store.jobs(stream.id).ok())
                    .flatten()
                    .and_then(|jobs| {
                        jobs.into_iter()
                            .find(|job| job.status == JobStatus::Running)
                            .map(|job| (job.stage, job.progress))
                    });
                Row {
                    video_gone: remove::video_removed(&self.data.paths, &stream),
                    stream,
                    counts,
                    stored_stage,
                }
            })
            .collect();
        cx.notify();
    }

    fn ask_delete(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(row) = self.rows.iter().find(|r| r.stream.id == id) else {
            return;
        };
        let running =
            self.hub.read(cx).live(id).is_some() || row.stream.status == StreamStatus::Running;
        self.deleting = Some(Deleting {
            id,
            title: self.title(&row.stream),
            running,
            done: row.stream.status == StreamStatus::Done,
            footprint: None,
            busy: false,
            error: None,
        });
        let paths = self.data.paths.clone();
        let measured = cx.background_spawn(async move {
            Store::open(&paths.db_path()).and_then(|store| remove::footprint(&store, &paths, id))
        });
        cx.spawn(async move |this, cx| {
            let measured = measured.await;
            this.update(cx, |this, cx| {
                if let Some(deleting) = this.deleting.as_mut().filter(|d| d.id == id) {
                    match measured {
                        Ok(footprint) => deleting.footprint = Some(footprint),
                        Err(err) => deleting.error = Some(i18n::error(err.kind()).into()),
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn delete(&mut self, video_only: bool, cx: &mut Context<Self>) {
        let Some(deleting) = self.deleting.as_mut().filter(|d| !d.busy) else {
            return;
        };
        deleting.busy = true;
        deleting.error = None;
        let id = deleting.id;
        let paths = self.data.paths.clone();
        let remover = self.data.worker.as_ref().map(|worker| worker.remover());
        let removed = cx.background_spawn(async move {
            if video_only {
                let store = Store::open(&paths.db_path())?;
                return remove::source_video(&store, &paths, id).map(|freed| (freed, None));
            }
            let removed = match remover {
                Some(remover) => remover.remove_stream(id),
                None => Store::open(&paths.db_path())
                    .and_then(|store| remove::stream(&store, &paths, id)),
            }?;
            Ok((removed.freed, removed.left))
        });
        cx.spawn(async move |this, cx| {
            let removed = removed.await;
            this.update(cx, |this, cx| this.deleted(id, video_only, removed, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    fn deleted(
        &mut self,
        id: i64,
        video_only: bool,
        removed: berber_core::Result<(u64, Option<std::path::PathBuf>)>,
        cx: &mut Context<Self>,
    ) {
        let (freed, left) = match removed {
            Ok(removed) => removed,
            Err(err) => {
                if let Some(deleting) = self.deleting.as_mut() {
                    deleting.busy = false;
                    deleting.error = Some(i18n::error(err.kind()).into());
                }
                cx.notify();
                return;
            }
        };
        self.deleting = None;
        let mut notice = if video_only {
            i18n::video_deleted(id, freed)
        } else {
            i18n::stream_deleted(id, freed)
        };
        if let Some(left) = left {
            notice.push(' ');
            notice.push_str(&i18n::left_behind(&left.display().to_string()));
        }
        self.notice = Some((notice, false));
        if !video_only {
            self.hub.update(cx, |hub, cx| hub.forget(id, cx));
            cx.emit(StreamsEvent::Removed(id));
        }
        self.reload(cx);
        self.measure_disk(cx);
        cx.emit(StreamsEvent::Changed);
    }

    fn delete_dialog(&self, cx: &mut Context<Self>) -> Option<Dialog> {
        let deleting = self.deleting.as_ref()?;
        let busy = deleting.busy;
        let footprint = deleting.footprint.as_ref();
        let video = footprint
            .and_then(|f| f.video)
            .filter(|_| deleting.done && !deleting.running);
        let export_dir = short_path(&self.data.settings().resolved_output_dir());
        let close = cx.listener(|this, _, _, cx| {
            if this.deleting.as_ref().is_some_and(|d| !d.busy) {
                this.deleting = None;
                cx.notify();
            }
        });
        let goes: Vec<String> = match footprint {
            None => vec![i18n::t(K::Measuring).into()],
            Some(f) => f
                .video
                .map(i18n::downloaded_video)
                .into_iter()
                .chain([i18n::t(K::DeleteTranscript).into()])
                .chain(
                    (f.shorts > 0)
                        .then(|| i18n::delete_shorts_line(f.shorts, f.approved, f.exported)),
                )
                .chain((f.total > 0).then(|| i18n::delete_frees(f.total)))
                .collect(),
        };
        let own_file = footprint
            .and_then(|f| f.own_file.as_ref())
            .map(|path| i18n::own_file_stays(&short_path(path)));
        let mut dialog = Dialog::new("delete-stream", i18n::delete_stream_title(&deleting.title))
            .on_dismiss(close)
            .when(deleting.running, |d| {
                d.child(dialog::line(i18n::t(K::DeleteStopsFirst), theme::AMBER))
            })
            .child(label(i18n::t(K::DeleteGoes)))
            .children(
                goes.into_iter()
                    .map(|text| dialog::line(format!("· {text}"), theme::BODY)),
            )
            .child(label(i18n::t(K::DeleteStays)))
            .children(own_file.map(|text| dialog::line(format!("· {text}"), theme::BODY)))
            .child(dialog::line(
                format!("· {}", i18n::exports_stay(&export_dir)),
                theme::BODY,
            ))
            .when(video.is_some(), |d| {
                d.child(dialog::line(i18n::t(K::FreeUpNote), theme::MUTED))
            })
            .child(dialog::line(i18n::t(K::DeleteNoUndo), theme::RED_SOFT))
            .children(
                deleting
                    .error
                    .clone()
                    .map(|error| dialog::line(error, theme::RED_SOFT)),
            )
            .when(busy, |d| {
                let text = if deleting.running {
                    K::StoppingAndDeleting
                } else {
                    K::Deleting
                };
                d.child(dialog::line(i18n::t(text), theme::MUTED))
            })
            .button(
                Button::new("delete-stream-cancel", i18n::t(K::Cancel), Kind::Outline)
                    .small()
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.deleting = None;
                        cx.notify();
                    })),
            );
        if let Some(bytes) = video {
            dialog = dialog.button(
                Button::new("delete-stream-video", i18n::free_up(bytes), Kind::Outline)
                    .small()
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.delete(true, cx))),
            );
        }
        Some(
            dialog.button(
                Button::new(
                    "delete-stream-confirm",
                    i18n::t(K::DeleteStream),
                    Kind::Danger,
                )
                .small()
                .disabled(busy || footprint.is_none())
                .on_click(cx.listener(|this, _, _, cx| this.delete(false, cx))),
            ),
        )
    }

    fn title(&self, stream: &Stream) -> String {
        let censor = self.data.settings().censor;
        stream
            .title
            .as_deref()
            .map(|t| berber_core::censor::shown(t, censor))
            .unwrap_or_else(|| match &stream.source {
                Source::File(path) => path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| stream.source.to_string()),
                Source::Twitch { .. } => stream.source.to_string(),
            })
    }

    fn measure_disk(&mut self, cx: &mut Context<Self>) {
        let dir = self.data.paths.data_dir().join("streams");
        let size = cx.background_spawn(async move { folder_size(&dir) });
        cx.spawn(async move |this, cx| {
            let size = size.await;
            this.update(cx, |this, cx| {
                this.disk = Some(size);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn submit(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().trim().to_string();
        if text.is_empty() {
            return;
        }
        if self.add(&text, cx) {
            self.input.update(cx, |input, cx| input.set_text("", cx));
        }
    }

    fn add(&mut self, input: &str, cx: &mut Context<Self>) -> bool {
        let added = match self.data.add_stream(input) {
            Ok(added) => added,
            Err(err) => {
                self.notice = Some((i18n::error(err.kind()).into(), true));
                cx.notify();
                return false;
            }
        };
        let id = added.id;
        if added.queued {
            self.hub.update(cx, |hub, cx| hub.queued(id, cx));
        }
        self.notice = Some(if added.is_new {
            (i18n::added(id), false)
        } else {
            (i18n::already_added(id), false)
        });
        self.reload(cx);
        cx.emit(StreamsEvent::Changed);
        if added.queued {
            cx.emit(StreamsEvent::OpenProcessing(id));
        }
        true
    }

    fn start(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.data.enqueue(id) {
            self.hub.update(cx, |hub, cx| hub.queued(id, cx));
        }
        cx.emit(StreamsEvent::OpenProcessing(id));
        cx.notify();
    }

    pub fn relabel(&mut self, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.set_placeholder(i18n::t(K::AddPlaceholder), cx)
        });
    }

    fn choose_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(i18n::t(K::ChooseFilePrompt).into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            this.update(cx, |this, cx| {
                for path in paths {
                    this.add(&path.to_string_lossy(), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn drop_files(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        for path in paths.paths() {
            self.add(&path.to_string_lossy(), cx);
        }
    }

    fn add_area(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("add")
            .p(px(18.))
            .rounded(px(14.))
            .border(px(1.5))
            .border_dashed()
            .border_color(c(theme::LINE_DASHED))
            .bg(c(theme::SURFACE))
            .flex()
            .flex_col()
            .gap(px(12.))
            .drag_over::<ExternalPaths>(|style, _, _, _| {
                style.border_color(c(theme::PURPLE)).bg(c(theme::SELECT_BG))
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.drop_files(paths, cx)))
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(div().flex_1().text_size(px(15.)).child(self.input.clone()))
                    .child(
                        Button::new("add-button", i18n::t(K::Add), Kind::Primary)
                            .height(px(40.))
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(c(theme::MUTED))
                            .child(i18n::t(K::DropHint)),
                    )
                    .child(
                        Button::new("choose-file", i18n::t(K::ChooseFile), Kind::Outline)
                            .small()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_file(window, cx)),
                            ),
                    ),
            )
            .children(self.notice.as_ref().map(|(text, error)| {
                div()
                    .text_size(px(13.))
                    .text_color(c(if *error { theme::RED_SOFT } else { theme::BODY }))
                    .child(text.clone())
            }))
    }

    fn status(&self, row: &Row, cx: &mut Context<Self>) -> gpui::AnyElement {
        let id = row.stream.id;
        let live = self.hub.read(cx).live(id).cloned();
        let progress = live
            .as_ref()
            .and_then(|live| {
                live.stage
                    .map(|stage| (stage.to_string(), live.fraction, live.message.clone()))
            })
            .or_else(|| {
                row.stored_stage
                    .clone()
                    .map(|(stage, fraction)| (stage, fraction, None))
            });
        if let Some((stage, fraction, message)) = progress {
            let mut meta = format!("%{:.0}", fraction * 100.0);
            if let Some(message) = message {
                meta.push_str(" · ");
                meta.push_str(&i18n::message(&message));
            }
            return div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .child(
                            div()
                                .flex_none()
                                .text_color(c(theme::TEXT))
                                .font_weight(FontWeight::EXTRA_BOLD)
                                .child(i18n::stage(&stage)),
                        )
                        .child(div().text_color(c(theme::MUTED)).truncate().child(meta)),
                )
                .child(crate::components::progress_bar(fraction, theme::PURPLE, 6.))
                .into_any_element();
        }
        if live.is_some() {
            return state_line(theme::MUTED, i18n::t(K::StatusQueued), None).into_any_element();
        }
        let counts = row.counts;
        match row.stream.status {
            StreamStatus::Done if counts.pending > 0 => state_line(
                theme::PURPLE_SOFT,
                i18n::t(K::StatusInReview),
                Some(i18n::shorts_decided(
                    counts.total(),
                    counts.total() - counts.pending,
                )),
            )
            .into_any_element(),
            StreamStatus::Done => {
                let mut detail = i18n::shorts_done(counts.approved, counts.rejected);
                if row.video_gone {
                    detail.push_str(" · ");
                    detail.push_str(i18n::t(K::VideoGone));
                }
                state_line(theme::GREEN, i18n::t(K::StatusDone), Some(detail)).into_any_element()
            }
            StreamStatus::Failed => {
                let reason = row.stream.error_kind.map(i18n::error).unwrap_or_default();
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_none()
                            .text_color(c(theme::RED))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .child(i18n::t(K::StatusFailed)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(c(theme::MUTED))
                            .truncate()
                            .child(reason),
                    )
                    .child(
                        Button::new(("retry", id as u64), i18n::t(K::Retry), Kind::Outline)
                            .small()
                            .height(px(30.))
                            .on_click(cx.listener(move |this, _, _, cx| this.start(id, cx))),
                    )
                    .into_any_element()
            }
            StreamStatus::Queued | StreamStatus::Running => div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .text_color(c(theme::MUTED))
                        .child(i18n::t(K::StatusWaiting)),
                )
                .children(self.data.worker.is_some().then(|| {
                    Button::new(("start", id as u64), i18n::t(K::Start), Kind::Outline)
                        .small()
                        .height(px(30.))
                        .on_click(cx.listener(move |this, _, _, cx| this.start(id, cx)))
                }))
                .into_any_element(),
        }
    }

    fn table(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let header = div()
            .flex()
            .border_b_1()
            .border_color(c(theme::LINE_TABLE))
            .text_size(px(12.))
            .font_weight(FontWeight::EXTRA_BOLD)
            .text_color(c(theme::MUTED))
            .child(cell(0.40).child(i18n::t(K::ColStream)))
            .child(cell(0.12).child(i18n::t(K::ColSource)))
            .child(cell(0.10).justify_end().child(i18n::t(K::ColLength)))
            .child(cell(0.32).child(i18n::t(K::ColStatus)))
            .child(cell(0.06));
        let count = self.rows.len();
        let mut rows = Vec::with_capacity(count);
        for (i, row) in self.rows.iter().enumerate() {
            rows.push(self.row(row, i + 1 == count, cx));
        }
        div()
            .w_full()
            .rounded(px(12.))
            .border_1()
            .border_color(c(theme::LINE_TABLE))
            .bg(c(theme::SURFACE))
            .overflow_hidden()
            .child(header)
            .children(rows)
    }

    fn row(&self, row: &Row, last: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        let stream = &row.stream;
        let id = stream.id;
        let title = self.title(stream);
        let mut date = i18n::day(&stream.created_at);
        let (source, source_color) = match stream.source.kind() {
            SourceKind::Twitch => ("Twitch", theme::PURPLE_LIGHT),
            SourceKind::File => {
                date.push_str(" · ");
                date.push_str(i18n::t(K::LocalFile));
                (i18n::t(K::SourceFile), theme::BODY)
            }
        };
        let live = self.hub.read(cx).live(id).is_some();
        let reviewable = !live && stream.status == StreamStatus::Done && row.counts.total() > 0;
        let status = self.status(row, cx);
        div()
            .id(("stream", id as u64))
            .flex()
            .items_center()
            .when(!last, |r| r.border_b_1().border_color(c(theme::LINE)))
            .cursor_pointer()
            .hover(|s| s.bg(c(0x16161B)))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(if reviewable {
                    StreamsEvent::OpenReview(id)
                } else {
                    StreamsEvent::OpenProcessing(id)
                })
            }))
            .child(
                cell(0.40)
                    .gap(px(12.))
                    .child(
                        div()
                            .w(px(64.))
                            .h(px(36.))
                            .flex_none()
                            .rounded(px(6.))
                            .bg(c(theme::THUMB_TOP)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_color(c(theme::TEXT))
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(c(theme::MUTED))
                                    .child(date),
                            ),
                    ),
            )
            .child(cell(0.12).text_color(c(source_color)).child(source))
            .child(
                cell(0.10)
                    .justify_end()
                    .font_features(theme::tabular())
                    .text_color(c(theme::BODY))
                    .child(stream.duration_s.map(clock).unwrap_or_else(|| "–".into())),
            )
            .child(cell(0.32).block().child(status))
            .child(
                cell(0.06).justify_end().pl_0().child(
                    div()
                        .id(("stream-actions-tip", id as u64))
                        .tooltip(tooltip(i18n::t(K::StreamActions)))
                        .child(
                            Button::new(("stream-actions", id as u64), "⋯", Kind::Outline)
                                .small()
                                .square()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.ask_delete(id, cx);
                                })),
                        ),
                ),
            )
            .into_any_element()
    }
}

fn cell(width: f32) -> gpui::Div {
    div()
        .w(relative(width))
        .min_w_0()
        .px(px(16.))
        .py(px(12.))
        .flex()
        .items_center()
}

fn state_line(color: u32, state: &'static str, detail: Option<String>) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(
            div()
                .flex_none()
                .text_color(c(color))
                .font_weight(FontWeight::EXTRA_BOLD)
                .child(state),
        )
        .children(detail.map(|detail| {
            div()
                .text_size(px(12.))
                .text_color(c(theme::MUTED))
                .truncate()
                .child(detail)
        }))
}

fn folder_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => folder_size(&entry.path()),
            Ok(_) => entry.metadata().map(|m| m.len()).unwrap_or(0),
            Err(_) => 0,
        })
        .sum()
}

impl Render for StreamsScreen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shorts: usize = self.rows.iter().map(|r| r.counts.total()).sum();
        let summary: SharedString =
            i18n::streams_summary(self.rows.len(), shorts, self.disk).into();
        let body = if self.rows.is_empty() {
            div()
                .p(px(24.))
                .rounded(px(12.))
                .border_1()
                .border_color(c(theme::LINE_TABLE))
                .bg(c(theme::SURFACE))
                .text_color(c(theme::MUTED))
                .child(i18n::t(K::NoStreams))
                .into_any_element()
        } else {
            self.table(cx).into_any_element()
        };
        div()
            .id("streams")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px(px(40.))
            .py(px(32.))
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_end()
                    .gap(px(16.))
                    .child(super::heading(i18n::t(K::NavStreams)))
                    .child(
                        div()
                            .pb(px(6.))
                            .text_size(px(13.))
                            .text_color(c(theme::MUTED))
                            .child(summary),
                    ),
            )
            .children(self.data.worker_error.as_ref().map(|failure| {
                div()
                    .p(px(12.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(c(theme::RED_LINE))
                    .text_size(px(13.))
                    .text_color(c(theme::RED_SOFT))
                    .child(format!(
                        "{} {}",
                        i18n::t(K::WorkerDown),
                        i18n::error(failure.kind)
                    ))
            }))
            .child(self.add_area(cx))
            .child(body)
            .children(self.delete_dialog(cx))
    }
}

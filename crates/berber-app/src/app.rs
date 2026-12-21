use std::rc::Rc;

use gpui::{Context, Entity, FocusHandle, Focusable, Subscription, Window, div, prelude::*, px};

use crate::components::frame;
use crate::components::sidebar::Sidebar;
use crate::components::title_bar::{self, TitleBar};
use crate::data::{Data, Hub};
use crate::downloads::Downloads;
use crate::i18n;
use crate::screens::approved::{ApprovedEvent, ApprovedScreen};
use crate::screens::brand::{BrandEvent, BrandScreen};
use crate::screens::editor::{EditorEvent, EditorScreen};
use crate::screens::processing::{ProcessingEvent, ProcessingScreen};
use crate::screens::review::{ReviewEvent, ReviewScreen};
use crate::screens::settings::{SettingsEvent, SettingsScreen};
use crate::screens::setup::{SetupEvent, SetupScreen};
use crate::screens::streams::{StreamsEvent, StreamsScreen};
use crate::screens::{self, Screen};
use crate::theme::{self, c};

/// The window: the sidebar and the screen picked in it.
pub struct Berber {
    data: Rc<Data>,
    hub: Entity<Hub>,
    screen: Screen,
    streams: Entity<StreamsScreen>,
    processing: Entity<ProcessingScreen>,
    review: Entity<ReviewScreen>,
    editor: Entity<EditorScreen>,
    approved: Entity<ApprovedScreen>,
    brand: Entity<BrandScreen>,
    settings: Entity<SettingsScreen>,
    setup: Entity<SetupScreen>,
    title_bar: Entity<TitleBar>,
    pending: usize,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Berber {
    pub fn new(
        data: Rc<Data>,
        events: Option<async_channel::Receiver<berber_core::pipeline::Event>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = cx.new(|cx| {
            let mut hub = Hub::default();
            if let Some(events) = events {
                hub.listen(events, cx);
            }
            hub
        });
        let streams = cx.new(|cx| StreamsScreen::new(data.clone(), hub.clone(), window, cx));
        let processing = cx.new(|cx| ProcessingScreen::new(data.clone(), hub.clone(), cx));
        let review = cx.new(|cx| ReviewScreen::new(data.clone(), hub.clone(), window, cx));
        let downloads = cx.new(|_| Downloads::new(data.clone()));
        let setup =
            cx.new(|cx| SetupScreen::new(data.clone(), hub.clone(), downloads.clone(), window, cx));
        let settings = cx.new(|cx| SettingsScreen::new(data.clone(), downloads, window, cx));
        let editor = cx.new(|cx| EditorScreen::new(data.clone(), cx));
        let approved = cx.new(|cx| ApprovedScreen::new(data.clone(), hub.clone(), window, cx));
        let brand = cx.new(|cx| BrandScreen::new(data.clone(), window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&streams, window, |this, _, event, window, cx| match event {
                StreamsEvent::OpenReview(id) => this.review(*id, window, cx),
                StreamsEvent::OpenProcessing(id) => this.process(*id, window, cx),
                StreamsEvent::Changed => this.count_pending(cx),
                StreamsEvent::Removed(id) => {
                    let id = *id;
                    this.review
                        .update(cx, |review, cx| review.forget_stream(id, cx));
                    this.approved.update(cx, |approved, cx| approved.reload(cx));
                }
            }),
            cx.subscribe_in(
                &processing,
                window,
                |this, _, event, window, cx| match event {
                    ProcessingEvent::OpenStreams => this.navigate(Screen::Streams, window, cx),
                    ProcessingEvent::OpenReview {
                        stream_id,
                        short_id: Some(short_id),
                    } => {
                        this.review.update(cx, |review, cx| {
                            review.open_short(*stream_id, *short_id, cx)
                        });
                        this.navigate(Screen::Review, window, cx);
                    }
                    ProcessingEvent::OpenReview {
                        stream_id,
                        short_id: None,
                    } => this.review(*stream_id, window, cx),
                    ProcessingEvent::Changed => {
                        this.count_pending(cx);
                        this.streams.update(cx, |streams, cx| streams.reload(cx));
                    }
                },
            ),
            cx.subscribe_in(&setup, window, |this, _, event, window, cx| match event {
                SetupEvent::LanguageChanged => this.relabel(window, cx),
                SetupEvent::SettingsChanged => cx.notify(),
                SetupEvent::Finished(Some(id)) => this.process(*id, window, cx),
                SetupEvent::Finished(None) => this.navigate(Screen::Streams, window, cx),
            }),
            cx.subscribe_in(&review, window, |this, _, event, window, cx| match event {
                ReviewEvent::Changed => {
                    this.count_pending(cx);
                    this.streams.update(cx, |streams, cx| streams.reload(cx));
                }
                ReviewEvent::OpenStreams => this.navigate(Screen::Streams, window, cx),
                ReviewEvent::OpenEditor {
                    stream_id,
                    position,
                } => this.edit(*stream_id, *position, window, cx),
                ReviewEvent::Redownload(id) => this.redownload(*id, window, cx),
            }),
            cx.subscribe_in(&editor, window, |this, _, event, window, cx| match event {
                EditorEvent::Back => {
                    this.review.update(cx, |review, cx| review.reload_short(cx));
                    this.navigate(Screen::Review, window, cx);
                }
                EditorEvent::Changed => this.review.update(cx, |review, cx| review.reload(cx)),
                EditorEvent::Redownload(id) => this.redownload(*id, window, cx),
            }),
            cx.subscribe_in(
                &approved,
                window,
                |this, _, event, window, cx| match event {
                    ApprovedEvent::OpenReview => this.navigate(Screen::Review, window, cx),
                    ApprovedEvent::Changed => {
                        this.count_pending(cx);
                        this.review.update(cx, |review, cx| review.reload(cx));
                        this.streams.update(cx, |streams, cx| streams.reload(cx));
                    }
                },
            ),
            cx.subscribe_in(
                &settings,
                window,
                |this, _, event, window, cx| match event {
                    SettingsEvent::LanguageChanged => this.relabel(window, cx),
                    SettingsEvent::Changed => cx.notify(),
                    SettingsEvent::OpenSetup => this.setup(0, window, cx),
                    SettingsEvent::OpenBrand => this.navigate(Screen::Brand, window, cx),
                },
            ),
            cx.subscribe_in(&brand, window, |this, _, event, _, cx| match event {
                BrandEvent::ShortsChanged => {
                    this.review.update(cx, |review, cx| review.reload(cx));
                }
            }),
        ];
        let mut berber = Self {
            data,
            hub,
            screen: Screen::Streams,
            streams,
            processing,
            review,
            editor,
            approved,
            brand,
            settings,
            setup,
            title_bar: cx.new(|cx| TitleBar::new(Screen::Streams, cx)),
            pending: 0,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        berber.count_pending(cx);
        berber
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Opens the review desk on stream `id`.
    pub fn review(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.review
            .update(cx, |review, cx| review.open(Some(id), cx));
        self.navigate(Screen::Review, window, cx);
    }

    pub fn edit(
        &mut self,
        stream_id: i64,
        position: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.review.read(cx).stream_id() != Some(stream_id) {
            self.review
                .update(cx, |review, cx| review.open(Some(stream_id), cx));
        }
        self.editor.update(cx, |editor, cx| {
            editor.open(stream_id, position, window, cx)
        });
        self.navigate(Screen::Editor, window, cx);
    }

    pub fn approved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Screen::Approved, window, cx);
    }

    pub fn brand(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Screen::Brand, window, cx);
    }

    pub fn settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Screen::Settings, window, cx);
    }

    pub fn show_framing(&mut self, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| editor.show_framing(cx));
    }

    /// Downloads again the video deleted from a finished stream, and shows it downloading.
    fn redownload(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        match self.data.redownload(id) {
            Ok(queued) => {
                if queued {
                    self.hub.update(cx, |hub, cx| hub.queued(id, cx));
                }
                self.process(id, window, cx);
            }
            Err(err) => {
                let error = i18n::error(err.kind()).to_string();
                self.review
                    .update(cx, |review, cx| review.show_error(error, cx));
            }
        }
    }

    pub fn process(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.processing
            .update(cx, |processing, cx| processing.open(id, cx));
        self.navigate(Screen::Processing, window, cx);
    }

    pub fn start_processing(&mut self, cx: &mut Context<Self>) {
        self.processing
            .update(cx, |processing, cx| processing.start(cx));
    }

    pub fn setup(&mut self, step: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.setup.update(cx, |setup, cx| setup.open(step, cx));
        self.navigate(Screen::Setup, window, cx);
    }

    fn relabel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.streams.update(cx, |streams, cx| streams.relabel(cx));
        self.review.update(cx, |review, cx| review.relabel(cx));
        self.brand.update(cx, |brand, cx| brand.relabel(cx));
        self.settings
            .update(cx, |settings, cx| settings.relabel(cx));
        self.setup.update(cx, |setup, cx| setup.relabel(cx));
        self.title_bar.update(cx, |_, cx| cx.notify());
        self.set_title(window);
        window.refresh();
        cx.notify();
    }

    fn set_title(&self, window: &mut Window) {
        window.set_window_title(&format!(
            "{} · {}",
            i18n::t(i18n::K::AppTitle),
            self.screen.label()
        ));
    }

    fn count_pending(&mut self, cx: &mut Context<Self>) {
        let store = &self.data.store;
        self.pending = store
            .streams()
            .unwrap_or_default()
            .iter()
            .filter_map(|s| store.short_counts(s.id).ok())
            .map(|counts| counts.pending)
            .sum();
        cx.notify();
    }

    pub fn navigate(&mut self, screen: Screen, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen == Screen::Review && screen != Screen::Review {
            self.review.update(cx, |review, cx| review.pause(cx));
        }
        if self.screen == Screen::Editor && screen != Screen::Editor {
            self.editor.update(cx, |editor, cx| editor.leave(cx));
        }
        if self.screen == Screen::Approved && screen != Screen::Approved {
            self.approved.update(cx, |approved, cx| approved.pause(cx));
        }
        if self.screen == Screen::Processing && screen != Screen::Processing {
            self.processing
                .update(cx, |processing, _| processing.leave());
        }
        self.screen = screen;
        self.title_bar
            .update(cx, |bar, cx| bar.set_screen(screen, cx));
        self.set_title(window);
        match screen {
            Screen::Review => {
                self.review.update(cx, |review, cx| {
                    let id = review.stream_id();
                    review.open(id, cx);
                });
                let focus = self.review.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
            Screen::Streams => self.streams.update(cx, |streams, cx| streams.reload(cx)),
            Screen::Approved => {
                self.approved.update(cx, |approved, cx| approved.reload(cx));
                let focus = self.approved.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
            Screen::Editor => {
                let focus = self.editor.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
            Screen::Brand => {
                self.brand.update(cx, |brand, cx| brand.open(cx));
                window.focus(&self.focus, cx);
            }
            Screen::Settings => {
                self.settings.update(cx, |settings, cx| settings.open(cx));
                window.focus(&self.focus, cx);
            }
            _ => window.focus(&self.focus, cx),
        }
        cx.notify();
    }
}

impl Render for Berber {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.screen == Screen::Setup {
            let body = self.root(window).child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .when(frame::draws_title_bar(window), |body| {
                        body.child(self.title_bar.clone())
                    })
                    .child(div().flex_1().min_h_0().flex().child(self.setup.clone())),
            );
            return frame::frame(body, window);
        }
        let footer = {
            let settings = self.data.settings();
            [
                i18n::profile_line(settings.profile).into(),
                i18n::llm_line(settings.llm).into(),
            ]
        };
        let view = cx.entity().downgrade();
        let sidebar = Sidebar::new(
            self.screen.in_sidebar(),
            self.pending,
            footer,
            move |screen, window, cx| {
                view.update(cx, |this, cx| this.navigate(screen, window, cx))
                    .ok();
            },
        )
        .corner(frame::radii(window).bottom_left);
        let title_row = frame::draws_title_bar(window) && !cfg!(target_os = "macos");
        let sidebar = if title_row {
            sidebar.in_title_row(frame::radii(window).top_left)
        } else {
            sidebar
        };
        let content = match self.screen {
            Screen::Streams => self.streams.clone().into_any_element(),
            Screen::Processing => self.processing.clone().into_any_element(),
            Screen::Review => self.review.clone().into_any_element(),
            Screen::Editor => self.editor.clone().into_any_element(),
            Screen::Approved => self.approved.clone().into_any_element(),
            Screen::Brand => self.brand.clone().into_any_element(),
            Screen::Settings => self.settings.clone().into_any_element(),
            other => screens::coming_soon(other).into_any_element(),
        };
        let body = self.root(window).child(if title_row {
            div().flex_1().min_h_0().flex().child(sidebar).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(self.title_bar.clone())
                    .child(div().flex_1().min_h_0().flex().child(content)),
            )
        } else {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .when(frame::draws_title_bar(window), |body| {
                    body.child(self.title_bar.clone())
                })
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(sidebar)
                        .child(content),
                )
        });
        frame::frame(body, window)
    }
}

impl Berber {
    fn root(&self, window: &Window) -> gpui::Stateful<gpui::Div> {
        let radii = frame::radii(window);
        div()
            .id("berber")
            .track_focus(&self.focus)
            .on_action(|_: &title_bar::FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &title_bar::FocusPrevious, window, cx| window.focus_prev(cx))
            .size_full()
            .flex()
            .flex_col()
            .bg(c(theme::BG))
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .rounded_bl(radii.bottom_left)
            .rounded_br(radii.bottom_right)
            .text_color(c(theme::TEXT))
            .font_family(theme::UI_FONT)
            .text_size(px(14.))
    }
}

//! The first-launch walkthrough. Every choice is saved as soon as it is made.

use std::rc::Rc;

use berber_core::llm::ClaudeCodeProvider;
use berber_core::llm::keys::{ApiKey, KeySource};
use berber_core::models;
use berber_core::settings::{Key, Language, Llm, LlmModel, Profile, WhisperModel};
use gpui::{
    ClickEvent, Context, Entity, EventEmitter, FontWeight, SharedString, Subscription, Window, div,
    prelude::*, px,
};

use crate::api_key::{self, KeyState};
use crate::components::button::{Button, Kind};
use crate::components::chip::{Chip, Tone};
use crate::components::text_field::{TextField, TextFieldEvent};
use crate::components::{Step, big_logo, label, step_dot};
use crate::data::{Data, Hub};
use crate::downloads::{Downloads, Fetch, download_line};
use crate::i18n::{self, K};
use crate::theme::{self, c};

pub const STEPS: usize = 5;
const LANGUAGE: usize = 0;
const PROFILE: usize = 1;
const SPEECH: usize = 2;
const AI: usize = 3;
const READY: usize = 4;

pub const PROFILES: [Profile; 4] = [
    Profile::Software,
    Profile::JustChatting,
    Profile::Gaming,
    Profile::Mixed,
];
pub const WHISPER_MODELS: [WhisperModel; 3] = [
    WhisperModel::Fast,
    WhisperModel::Balanced,
    WhisperModel::Best,
];
const LLM_MODELS: [LlmModel; 3] = [LlmModel::Opus5_5, LlmModel::Sonnet5_5, LlmModel::Haiku5_5];

pub enum SetupEvent {
    LanguageChanged,
    /// A setting shown outside the walkthrough changed.
    SettingsChanged,
    /// Setup is over, with the stream added on the way out.
    Finished(Option<i64>),
}

pub struct SetupScreen {
    data: Rc<Data>,
    hub: Entity<Hub>,
    downloads: Entity<Downloads>,
    step: usize,
    key: Entity<TextField>,
    first: Entity<TextField>,
    claude_found: bool,
    stored_key: Option<KeySource>,
    looked_for_key: bool,
    key_state: KeyState,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SetupEvent> for SetupScreen {}

impl SetupScreen {
    pub fn new(
        data: Rc<Data>,
        hub: Entity<Hub>,
        downloads: Entity<Downloads>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let key = cx.new(|cx| TextField::new(i18n::KEY_PLACEHOLDER, window, cx).masked());
        let first = cx.new(|cx| TextField::new(i18n::t(K::FirstStreamPlaceholder), window, cx));
        let subscriptions = vec![
            cx.observe(&downloads, |_, _, cx| cx.notify()),
            cx.subscribe_in(&key, window, |this, _, event, _, cx| {
                if let TextFieldEvent::Submit = event {
                    this.check_key(cx);
                }
            }),
            cx.subscribe_in(&first, window, |this, _, event, _, cx| {
                if let TextFieldEvent::Submit = event {
                    this.finish(cx);
                }
            }),
        ];
        let mut screen = Self {
            data,
            hub,
            downloads,
            step: LANGUAGE,
            key,
            first,
            claude_found: false,
            stored_key: None,
            looked_for_key: false,
            key_state: KeyState::Idle,
            error: None,
            _subscriptions: subscriptions,
        };
        screen.look_around(cx);
        screen
    }

    pub fn open(&mut self, step: usize, cx: &mut Context<Self>) {
        self.step = step.min(READY);
        self.error = None;
        self.look_around(cx);
        if self.data.settings().llm == Llm::ApiKey {
            self.find_stored_key(cx);
        }
        cx.notify();
    }

    pub fn relabel(&mut self, cx: &mut Context<Self>) {
        self.first.update(cx, |field, cx| {
            field.set_placeholder(i18n::t(K::FirstStreamPlaceholder), cx)
        });
    }

    fn look_around(&mut self, cx: &mut Context<Self>) {
        let model = self.data.settings().llm_model;
        self.claude_found = ClaudeCodeProvider::locate(model).is_ok();
        self.downloads.update(cx, |downloads, _| downloads.rescan());
    }

    fn set(&mut self, key: Key, value: &str, cx: &mut Context<Self>) {
        match self.data.set(key, value) {
            Ok(()) => self.error = None,
            Err(err) => self.error = Some(i18n::error(err.kind()).into()),
        }
        cx.emit(SetupEvent::SettingsChanged);
        cx.notify();
    }

    fn go(&mut self, step: usize, cx: &mut Context<Self>) {
        if self.step == SPEECH && step > SPEECH {
            self.downloads.update(cx, |downloads, cx| {
                downloads.fetch_model(cx);
                downloads.fetch_tools(cx);
            });
        }
        self.step = step.min(READY);
        self.error = None;
        cx.notify();
    }

    fn pick_language(&mut self, language: Language, cx: &mut Context<Self>) {
        self.set(Key::Language, language.as_str(), cx);
        i18n::set_language(language);
        self.relabel(cx);
        cx.emit(SetupEvent::LanguageChanged);
    }

    fn pick_model(&mut self, model: WhisperModel, cx: &mut Context<Self>) {
        self.set(Key::WhisperModel, model.as_str(), cx);
        self.downloads
            .update(cx, |downloads, cx| downloads.fetch_model(cx));
    }

    fn pick_llm(&mut self, llm: Llm, cx: &mut Context<Self>) {
        self.set(Key::Llm, llm.as_str(), cx);
        if llm == Llm::ApiKey {
            self.find_stored_key(cx);
        }
    }

    fn find_stored_key(&mut self, cx: &mut Context<Self>) {
        if self.looked_for_key {
            return;
        }
        self.looked_for_key = true;
        let found = cx.background_spawn(async move { api_key::find() });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |this, cx| {
                this.stored_key = found;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Checks the key with a call that costs nothing and keeps it unless it is refused, as
    /// `berber auth set-key` does.
    fn check_key(&mut self, cx: &mut Context<Self>) {
        let Some(key) = ApiKey::new(self.key.read(cx).text()) else {
            return;
        };
        if matches!(self.key_state, KeyState::Checking) {
            return;
        }
        self.key_state = KeyState::Checking;
        let model = self.data.settings().llm_model;
        let checked = cx.background_spawn(async move { api_key::check_and_save(key, model) });
        cx.spawn(async move |this, cx| {
            let state = checked.await;
            this.update(cx, |this, cx| {
                this.key_state = state;
                if let KeyState::Saved(_) = state {
                    this.stored_key = Some(KeySource::Keyring);
                    this.key.update(cx, |field, cx| field.set_text("", cx));
                    this.set(Key::Llm, Llm::ApiKey.as_str(), cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        if let Err(err) = self.data.save_settings() {
            self.error = Some(i18n::error(err.kind()).into());
            cx.notify();
            return;
        }
        let text = self.first.read(cx).text().trim().to_string();
        if text.is_empty() {
            cx.emit(SetupEvent::Finished(None));
            return;
        }
        match self.data.add_stream(&text) {
            Ok(added) => {
                if added.queued {
                    self.hub.update(cx, |hub, cx| hub.queued(added.id, cx));
                }
                self.first.update(cx, |field, cx| field.set_text("", cx));
                cx.emit(SetupEvent::Finished(Some(added.id)));
            }
            Err(err) => {
                self.error = Some(i18n::error(err.kind()).into());
                cx.notify();
            }
        }
    }

    fn aside(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let names = [
            K::StepLanguage,
            K::StepProfile,
            K::StepSpeech,
            K::StepAi,
            K::StepReady,
        ];
        let steps = names.into_iter().enumerate().map(|(i, name)| {
            let (state, color) = match i.cmp(&self.step) {
                std::cmp::Ordering::Less => (Step::Done, theme::BODY),
                std::cmp::Ordering::Equal => (Step::Current, theme::TEXT),
                std::cmp::Ordering::Greater => (Step::Waiting, theme::MUTED),
            };
            let current = i == self.step;
            div()
                .id(("setup-step", i as u64))
                .flex()
                .items_center()
                .gap(px(12.))
                .min_h(px(44.))
                .px(px(10.))
                .rounded(px(10.))
                .cursor_pointer()
                .text_color(c(color))
                .when(current, |d| {
                    d.bg(c(theme::NAV_ACTIVE))
                        .font_weight(FontWeight::EXTRA_BOLD)
                })
                .when(!current, |d| d.hover(|s| s.bg(c(0x141418))))
                .on_click(cx.listener(move |this, _, _, cx| this.go(i, cx)))
                .child(step_dot(state, i + 1, 26.))
                .child(i18n::t(name))
        });
        div()
            .w(px(420.))
            .flex_none()
            .h_full()
            .px(px(44.))
            .py(px(48.))
            .bg(c(theme::SIDEBAR))
            .border_r_1()
            .border_color(c(theme::LINE))
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(big_logo())
            .child(
                div()
                    .text_size(px(17.))
                    .line_height(px(25.))
                    .text_color(c(theme::BODY))
                    .child(i18n::t(K::SetupTagline)),
            )
            .child(div().flex().flex_col().gap(px(4.)).children(steps))
            .child(
                div()
                    .mt_auto()
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .text_color(c(theme::MUTED))
                    .child(i18n::t(K::SetupLocal)),
            )
    }

    fn language(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.data.settings().language;
        let (tr, en) = i18n::LANGUAGE_HEADING;
        let cards = [Language::Turkish, Language::English].map(|language| {
            let on = language == current;
            let (name, sample, chosen) = i18n::language_card(language);
            card(("language", language as u64), on, 24.)
                .gap(px(10.))
                .on_click(cx.listener(move |this, _, _, cx| this.pick_language(language, cx)))
                .child(
                    div()
                        .font_family(theme::HEADING_FONT)
                        .font_weight(FontWeight::EXTRA_BOLD)
                        .text_size(px(28.))
                        .child(name),
                )
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(21.))
                        .text_color(c(theme::TEXT_DIM))
                        .child(sample),
                )
                .child(
                    div()
                        .h(px(18.))
                        .text_size(px(13.))
                        .font_weight(FontWeight::EXTRA_BOLD)
                        .text_color(c(theme::GREEN))
                        .when(on, |d| d.child(chosen)),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                title_line()
                    .flex()
                    .gap(px(12.))
                    .child(tr)
                    .child(div().text_color(c(theme::FAINT)).child("·"))
                    .child(en),
            )
            .child(description(i18n::t(K::LanguageDesc)))
            .child(
                div()
                    .max_w(px(680.))
                    .grid()
                    .grid_cols(2)
                    .gap(px(16.))
                    .children(cards),
            )
    }

    fn profile(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.data.settings().profile;
        let cards = PROFILES.map(|profile| {
            let on = profile == current;
            let (note, example) = i18n::profile_card(profile);
            card(("profile", profile as u64), on, 20.)
                .gap(px(8.))
                .on_click(
                    cx.listener(move |this, _, _, cx| this.set(Key::Profile, profile.as_str(), cx)),
                )
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_size(px(18.))
                                .font_weight(FontWeight::EXTRA_BOLD)
                                .child(i18n::profile(profile)),
                        )
                        .when(on, |d| {
                            d.child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(c(theme::GREEN))
                                    .child("✓"),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .text_color(c(theme::TEXT_DIM))
                        .child(note),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(c(theme::MUTED))
                        .child(example),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(title_line().child(i18n::t(K::ProfileTitle)))
            .child(description(i18n::t(K::ProfileDesc)))
            .child(
                div()
                    .max_w(px(720.))
                    .grid()
                    .grid_cols(2)
                    .gap(px(14.))
                    .children(cards),
            )
    }

    fn speech(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.data.settings().whisper_model;
        let (installed, fetch) = {
            let downloads = self.downloads.read(cx);
            (
                WHISPER_MODELS.map(|m| downloads.installed(m)),
                downloads.model,
            )
        };
        let rows = WHISPER_MODELS.map(|model| {
            let on = model == current;
            let (name, note) = i18n::whisper_model(model);
            let installed = installed[model as usize];
            let size = berber_core::paths::human_bytes(models::file(model).size);
            card(("speech", model as u64), on, 0.)
                .flex_row()
                .justify_between()
                .items_center()
                .gap(px(12.))
                .min_h(px(64.))
                .px(px(18.))
                .py(px(12.))
                .rounded(px(12.))
                .on_click(cx.listener(move |this, _, _, cx| this.pick_model(model, cx)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .text_size(px(15.))
                                .font_weight(FontWeight::EXTRA_BOLD)
                                .child(name),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(c(theme::MUTED))
                                .child(note),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(13.))
                        .text_color(c(if installed {
                            theme::GREEN
                        } else {
                            theme::TEXT_DIM
                        }))
                        .child(if installed {
                            i18n::t(K::Installed).to_string()
                        } else {
                            size
                        }),
                )
        });
        let progress = match fetch {
            Fetch::Idle => None,
            fetch => Some(download_line(fetch)),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(title_line().child(i18n::t(K::SpeechTitle)))
            .child(description(i18n::t(K::SpeechDesc)))
            .child(
                div()
                    .max_w(px(620.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .children(rows)
                    .children(progress.map(|line| div().mt(px(8.)).child(line))),
            )
    }

    fn ai(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.data.settings();
        let llm = settings.llm;
        let llm_model = settings.llm_model;
        drop(settings);
        let found = if self.claude_found {
            div()
                .text_size(px(13.))
                .text_color(c(theme::GREEN))
                .child(i18n::t(K::ClaudeFound))
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(c(theme::RED_SOFT))
                        .child(i18n::t(K::ClaudeMissing)),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(c(theme::MUTED))
                        .child(i18n::t(K::ClaudeInstallHint)),
                )
        };
        let subscription = card("llm-subscription", llm == Llm::ClaudeCode, 20.)
            .gap(px(8.))
            .on_click(cx.listener(|this, _, _, cx| this.pick_llm(Llm::ClaudeCode, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(17.))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .child(i18n::t(K::Subscription))
                    .child(
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(c(theme::TAG_LINE))
                            .text_size(px(11.))
                            .text_color(c(theme::TAG))
                            .child(i18n::t(K::Experimental)),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(19.))
                    .text_color(c(theme::TEXT_DIM))
                    .child(i18n::t(K::SubscriptionDesc)),
            )
            .child(found);
        let api = card("llm-key", llm == Llm::ApiKey, 20.)
            .gap(px(8.))
            .on_click(cx.listener(|this, _, _, cx| this.pick_llm(Llm::ApiKey, cx)))
            .child(
                div()
                    .text_size(px(17.))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .child(i18n::t(K::KeyTitle)),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(19.))
                    .text_color(c(theme::TEXT_DIM))
                    .child(i18n::t(K::KeyDesc)),
            );
        let key_status: Option<(u32, SharedString)> =
            api_key::status(self.key_state, self.stored_key);
        let key_entry = (llm == Llm::ApiKey).then(|| {
            div()
                .max_w(px(720.))
                .mt(px(8.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(label(i18n::t(K::ApiKey)))
                .child(
                    div()
                        .flex()
                        .gap(px(10.))
                        .child(div().flex_1().child(self.key.clone()))
                        .child(
                            Button::new("key-test", i18n::t(K::KeyTest), Kind::Outline)
                                .height(px(40.))
                                .on_click(cx.listener(|this, _, _, cx| this.check_key(cx))),
                        ),
                )
                .children(key_status.map(|(color, text)| {
                    div()
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .text_color(c(color))
                        .child(text)
                }))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(title_line().child(i18n::t(K::AiTitle)))
            .child(description(i18n::t(K::AiDesc)))
            .child(
                div()
                    .max_w(px(720.))
                    .grid()
                    .grid_cols(2)
                    .gap(px(14.))
                    .child(subscription)
                    .child(api),
            )
            .children(key_entry)
            .child(
                div()
                    .mt(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(label(i18n::t(K::ClaudeModel)))
                    .children(LLM_MODELS.map(|model| {
                        Chip::new(
                            ("llm-model", model as u64),
                            i18n::llm_model(model),
                            Tone::Filter,
                        )
                        .selected(model == llm_model)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set(Key::LlmModel, model.as_str(), cx);
                            this.look_around(cx);
                        }))
                    })),
            )
    }

    fn ready(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.data.settings().clone();
        let downloads = self.downloads.read(cx);
        let fetch_state = |fetch: Fetch, ready: bool| -> (String, u32) {
            match fetch {
                _ if ready => (i18n::t(K::FetchReady).into(), theme::GREEN),
                Fetch::Running { .. } => (
                    i18n::fetching_short((fetch.fraction() * 100.0) as u32),
                    theme::TEXT,
                ),
                Fetch::Done => (i18n::t(K::FetchReady).into(), theme::GREEN),
                Fetch::Failed(kind) => (
                    format!("{} · {}", i18n::t(K::FetchFailed), i18n::error(kind)),
                    theme::RED_SOFT,
                ),
                Fetch::Idle => (i18n::t(K::FetchWaiting).into(), theme::MUTED),
            }
        };
        let model_ready = downloads.installed(settings.whisper_model);
        let (model_state, model_color) = fetch_state(downloads.model, model_ready);
        let (tools_state, tools_color) = fetch_state(downloads.tools, false);
        let (ai, ai_state, ai_color) = match settings.llm {
            Llm::ClaudeCode if self.claude_found => {
                (i18n::t(K::SubscriptionShort), None, theme::TEXT)
            }
            Llm::ClaudeCode => (
                i18n::t(K::SubscriptionShort),
                Some(i18n::t(K::NotFound)),
                theme::RED_SOFT,
            ),
            Llm::ApiKey if self.stored_key.is_some() => (i18n::t(K::ApiKey), None, theme::TEXT),
            Llm::ApiKey => (i18n::t(K::ApiKey), Some(i18n::t(K::NoKeyYet)), theme::AMBER),
        };
        let rows: Vec<(K, String, Option<Shown>)> = vec![
            (
                K::StepLanguage,
                i18n::language(settings.language).into(),
                None,
            ),
            (K::StepProfile, i18n::profile(settings.profile).into(), None),
            (
                K::SummarySpeech,
                i18n::whisper_model_name(settings.whisper_model).into(),
                Some((model_state, model_color)),
            ),
            (
                K::StepAi,
                format!("{ai} · {}", i18n::llm_model(settings.llm_model)),
                ai_state.map(|state| (state.to_string(), ai_color)),
            ),
            (
                K::SummaryTools,
                String::new(),
                Some((tools_state, tools_color)),
            ),
        ];
        let count = rows.len();
        let table = div()
            .max_w(px(620.))
            .flex()
            .flex_col()
            .rounded(px(14.))
            .border_1()
            .border_color(c(theme::LINE_TABLE))
            .bg(c(theme::FIELD))
            .children(
                rows.into_iter()
                    .enumerate()
                    .map(|(i, (name, value, state))| {
                        div()
                            .flex()
                            .justify_between()
                            .gap(px(12.))
                            .px(px(18.))
                            .py(px(14.))
                            .when(i + 1 < count, |d| {
                                d.border_b_1().border_color(c(theme::LINE_TABLE))
                            })
                            .child(div().text_color(c(theme::MUTED)).child(i18n::t(name)))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .min_w_0()
                                    .child(div().font_weight(FontWeight::EXTRA_BOLD).child(value))
                                    .children(state.map(|(text, color)| {
                                        div().truncate().text_color(c(color)).child(text)
                                    })),
                            )
                    }),
            );
        let tools_progress = downloads
            .tools
            .running()
            .then(|| div().max_w(px(620.)).child(download_line(downloads.tools)));
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(title_line().child(i18n::t(K::ReadyTitle)))
            .child(description(i18n::t(K::ReadyDesc)))
            .child(table)
            .children(tools_progress)
            .child(div().mt(px(12.)).child(label(i18n::t(K::FirstStream))))
            .child(
                div()
                    .max_w(px(620.))
                    .text_size(px(15.))
                    .child(self.first.clone()),
            )
    }

    fn footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let back = if self.step == LANGUAGE {
            div()
                .h(px(48.))
                .px(px(22.))
                .flex()
                .items_center()
                .rounded(px(12.))
                .border_1()
                .border_color(c(theme::LINE_INPUT))
                .text_color(c(theme::DISABLED))
                .child(i18n::t(K::Back))
                .into_any_element()
        } else {
            Button::new("setup-back", i18n::t(K::Back), Kind::Outline)
                .height(px(48.))
                .on_click(cx.listener(|this, _, _, cx| {
                    let step = this.step.saturating_sub(1);
                    this.go(step, cx)
                }))
                .into_any_element()
        };
        let last = self.step == READY;
        let next = Button::new(
            "setup-next",
            i18n::t(if last { K::Begin } else { K::Continue }),
            Kind::Primary,
        )
        .height(px(48.))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if last {
                this.finish(cx);
            } else {
                let step = this.step + 1;
                this.go(step, cx);
            }
        }));
        div()
            .flex_none()
            .pt(px(16.))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(back)
            .child(next)
    }
}

/// A state as worded, with its colour.
type Shown = (String, u32);

fn card(id: impl Into<gpui::ElementId>, on: bool, pad: f32) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .p(px(pad))
        .rounded(px(14.))
        .border(px(1.5))
        .border_color(c(if on { theme::PURPLE } else { theme::LINE_TABLE }))
        .bg(c(if on { theme::SELECT_BG } else { theme::FIELD }))
        .text_color(c(theme::TEXT))
        .cursor_pointer()
        .when(!on, |d| d.hover(|s| s.border_color(c(theme::SELECT_LINE))))
}

fn title_line() -> gpui::Div {
    div()
        .font_family(theme::HEADING_FONT)
        .font_weight(FontWeight::EXTRA_BOLD)
        .text_size(px(38.))
        .line_height(px(42.))
}

fn description(text: &'static str) -> impl IntoElement {
    div()
        .max_w(px(620.))
        .mb(px(16.))
        .text_size(px(16.))
        .line_height(px(24.))
        .text_color(c(theme::TEXT_DIM))
        .child(text)
}

impl Render for SetupScreen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.step {
            LANGUAGE => self.language(cx).into_any_element(),
            PROFILE => self.profile(cx).into_any_element(),
            SPEECH => self.speech(cx).into_any_element(),
            AI => self.ai(cx).into_any_element(),
            _ => self.ready(cx).into_any_element(),
        };
        div()
            .id("setup")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .child(self.aside(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .px(px(72.))
                    .pt(px(56.))
                    .pb(px(40.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("setup-step")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(c(theme::MUTED))
                                    .child(i18n::step_of(self.step + 1, STEPS)),
                            )
                            .child(body)
                            .children(self.error.clone().map(|error| {
                                div()
                                    .text_size(px(13.))
                                    .text_color(c(theme::RED_SOFT))
                                    .child(error)
                            })),
                    )
                    .child(self.footer(cx)),
            )
    }
}

//! Every setting, laid out from the core's schema: grouped as it groups them, with a control
//! for each kind of value and richer ones where a plain control would not do. Each change is
//! saved as soon as it is made.

use std::collections::HashMap;
use std::rc::Rc;

use berber_core::llm::ClaudeCodeProvider;
use berber_core::llm::keys::{ApiKey, KeySource, OsKeyring};
use berber_core::settings::{Group, Key, Kind as SettingKind, Llm, Meta, WhisperModel};
use berber_core::{Models, models, remove};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FontWeight, PathPromptOptions, SharedString,
    Subscription, Window, div, prelude::*, px,
};

use super::editor::switch;
use super::setup::WHISPER_MODELS;
use crate::api_key::{self, KeyState};
use crate::components::button::{Button, Kind};
use crate::components::chip::{Chip, Tone};
use crate::components::dialog::{self, Dialog};
use crate::components::text_field::{TextField, TextFieldEvent};
use crate::components::tooltip;
use crate::data::Data;
use crate::downloads::{Downloads, download_line};
use crate::i18n::{self, K};
use crate::theme::{self, c};

pub enum SettingsEvent {
    LanguageChanged,
    Changed,
    OpenSetup,
    OpenBrand,
}

/// Settings with a control of their own rather than the one their kind gets.
fn custom(key: Key) -> bool {
    matches!(
        key,
        Key::WhisperModel | Key::Vocabulary | Key::Llm | Key::OutputDir
    )
}

fn typed(kind: SettingKind) -> bool {
    !matches!(
        kind,
        SettingKind::Choice(_) | SettingKind::Bool | SettingKind::Directory
    )
}

fn groups() -> impl Iterator<Item = Group> {
    Group::NAMES.iter().filter_map(|name| Group::parse(name))
}

fn metas(group: Group) -> impl Iterator<Item = Meta> {
    Key::all().map(Key::meta).filter(move |m| m.group == group)
}

pub struct SettingsScreen {
    data: Rc<Data>,
    downloads: Entity<Downloads>,
    fields: Vec<(Key, Entity<TextField>)>,
    word: Entity<TextField>,
    key: Entity<TextField>,
    errors: HashMap<Key, String>,
    claude_found: Option<bool>,
    stored_key: Option<KeySource>,
    key_state: KeyState,
    deleting_model: Option<WhisperModel>,
    model_notice: Option<(String, bool)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SettingsEvent> for SettingsScreen {}

impl SettingsScreen {
    pub fn new(
        data: Rc<Data>,
        downloads: Entity<Downloads>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let word = cx.new(|cx| TextField::new(i18n::t(K::VocabularyPlaceholder), window, cx));
        let key = cx.new(|cx| TextField::new(i18n::KEY_PLACEHOLDER, window, cx).masked());
        let mut subscriptions = vec![
            cx.observe(&downloads, |_, _, cx| cx.notify()),
            cx.subscribe_in(&word, window, |this, _, event, _, cx| {
                if let TextFieldEvent::Submit = event {
                    this.add_words(cx);
                }
            }),
            cx.subscribe_in(&key, window, |this, _, event, _, cx| {
                if let TextFieldEvent::Submit = event {
                    this.save_key(cx);
                }
            }),
        ];
        let mut fields = Vec::new();
        for meta in groups()
            .filter(|g| *g != Group::BrandKit)
            .flat_map(metas)
            .filter(|m| !custom(m.key) && typed(m.kind))
        {
            let field = cx.new(|cx| TextField::new("", window, cx));
            let key = meta.key;
            subscriptions.push(cx.subscribe_in(
                &field,
                window,
                move |this, field, event, window, cx| match event {
                    TextFieldEvent::Changed => {
                        if this.errors.remove(&key).is_some() {
                            cx.notify();
                        }
                    }
                    TextFieldEvent::Submit | TextFieldEvent::Blur => {
                        let text = field.read(cx).text().trim().to_string();
                        if this.commit(meta, &text, cx) && matches!(event, TextFieldEvent::Submit) {
                            window.blur(cx);
                        }
                    }
                    _ => {}
                },
            ));
            fields.push((key, field));
        }
        Self {
            data,
            downloads,
            fields,
            word,
            key,
            errors: HashMap::new(),
            claude_found: None,
            stored_key: None,
            key_state: KeyState::Idle,
            deleting_model: None,
            model_notice: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.errors.clear();
        self.key_state = KeyState::Idle;
        self.deleting_model = None;
        self.model_notice = None;
        self.fill_fields(cx);
        self.downloads.update(cx, |d, _| d.rescan());
        self.look_for_claude(cx);
        self.look_for_key(cx);
        cx.notify();
    }

    pub fn relabel(&mut self, cx: &mut Context<Self>) {
        self.word.update(cx, |field, cx| {
            field.set_placeholder(i18n::t(K::VocabularyPlaceholder), cx)
        });
        self.key_placeholder(cx);
        self.fill_fields(cx);
    }

    fn fill_fields(&mut self, cx: &mut Context<Self>) {
        let settings = self.data.settings().clone();
        for (key, field) in &self.fields {
            let (text, placeholder) = match key {
                Key::MinScore => (
                    settings
                        .min_score
                        .map(|s| s.to_string())
                        .unwrap_or_default(),
                    i18n::profile_default(settings.profile.spec().min_score),
                ),
                _ => (settings.value(*key), String::new()),
            };
            field.update(cx, |field, cx| {
                field.set_text(&text, cx);
                field.set_placeholder(placeholder, cx);
            });
        }
    }

    fn look_for_claude(&mut self, cx: &mut Context<Self>) {
        let model = self.data.settings().llm_model;
        let found = cx.background_spawn(async move { ClaudeCodeProvider::locate(model).is_ok() });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |this, cx| {
                this.claude_found = Some(found);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn look_for_key(&mut self, cx: &mut Context<Self>) {
        let found = cx.background_spawn(async move { api_key::find() });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |this, cx| {
                this.stored_key = found;
                this.key_placeholder(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn key_placeholder(&mut self, cx: &mut Context<Self>) {
        let placeholder = match self.stored_key {
            Some(KeySource::Keyring) => i18n::t(K::KeyNewPlaceholder),
            _ => i18n::KEY_PLACEHOLDER,
        };
        self.key
            .update(cx, |field, cx| field.set_placeholder(placeholder, cx));
    }

    /// Saves the value, or keeps why it was refused to show under the control.
    fn set(&mut self, key: Key, value: &str, cx: &mut Context<Self>) -> bool {
        let result = self.data.set(key, value);
        cx.notify();
        if let Err(err) = result {
            let message = match err.kind() {
                berber_core::ErrorKind::InvalidSetting => i18n::invalid(key.meta().kind),
                kind => i18n::error(kind).into(),
            };
            self.errors.insert(key, message);
            return false;
        }
        self.errors.remove(&key);
        match key {
            Key::Language => {
                i18n::set_language(self.data.settings().language);
                self.relabel(cx);
                cx.emit(SettingsEvent::LanguageChanged);
            }
            Key::LlmModel => self.look_for_claude(cx),
            Key::WhisperModel => self.downloads.update(cx, |d, cx| d.fetch_model(cx)),
            Key::Profile => self.fill_fields(cx),
            _ => {}
        }
        cx.emit(SettingsEvent::Changed);
        true
    }

    fn commit(&mut self, meta: Meta, text: &str, cx: &mut Context<Self>) -> bool {
        let unchanged = match meta.key {
            Key::MinScore => {
                let current = self.data.settings().min_score;
                current.map(|s| s.to_string()).unwrap_or_default() == text
            }
            key => self.data.settings().value(key) == text,
        };
        if unchanged {
            self.errors.remove(&meta.key);
            cx.notify();
            return true;
        }
        if text.is_empty() && !meta.resettable {
            self.errors.insert(meta.key, i18n::invalid(meta.kind));
            cx.notify();
            return false;
        }
        let saved = self.set(meta.key, text, cx);
        if saved {
            self.fill_fields(cx);
        }
        saved
    }

    fn words(&self) -> Vec<String> {
        self.data.settings().vocabulary.clone()
    }

    fn add_words(&mut self, cx: &mut Context<Self>) {
        let typed = self.word.read(cx).text().to_string();
        let mut words = self.words();
        for word in typed.split(',').map(str::trim).filter(|w| !w.is_empty()) {
            if !words.iter().any(|w| w.eq_ignore_ascii_case(word)) {
                words.push(word.to_string());
            }
        }
        if self.set(Key::Vocabulary, &words.join(","), cx) {
            self.word.update(cx, |field, cx| field.set_text("", cx));
        }
    }

    fn remove_word(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut words = self.words();
        if index < words.len() {
            words.remove(index);
            self.set(Key::Vocabulary, &words.join(","), cx);
        }
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(i18n::t(K::ChooseFolderPrompt).into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let picked = match paths.await {
                Ok(Ok(Some(paths))) => Ok(paths),
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(err)) => Err(format!("{}: {err:#}", i18n::t(K::FolderPickerFailed))),
            };
            this.update(cx, |this, cx| match picked {
                Ok(paths) => {
                    if let Some(dir) = paths.first() {
                        this.set(Key::OutputDir, &dir.to_string_lossy(), cx);
                    }
                }
                Err(message) => {
                    eprintln!("{message}");
                    this.errors.insert(Key::OutputDir, message);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn open_folder(&mut self, cx: &mut Context<Self>) {
        let dir = self.data.settings().resolved_output_dir();
        match std::fs::create_dir_all(&dir) {
            Ok(()) => cx.open_with_system(&dir),
            Err(err) => {
                self.errors.insert(Key::OutputDir, err.to_string());
                cx.notify();
            }
        }
    }

    fn save_key(&mut self, cx: &mut Context<Self>) {
        let Some(key) = ApiKey::new(self.key.read(cx).text()) else {
            return;
        };
        if self.key_state == KeyState::Checking {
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
                    this.key_placeholder(cx);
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

    fn remove_key(&mut self, cx: &mut Context<Self>) {
        let removed = cx.background_spawn(async move {
            let state = api_key::remove(&OsKeyring);
            (state, api_key::find())
        });
        cx.spawn(async move |this, cx| {
            let (state, found) = removed.await;
            this.update(cx, |this, cx| {
                this.key_state = state;
                this.stored_key = found;
                this.key_placeholder(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn control(&self, meta: Meta, cx: &mut Context<Self>) -> AnyElement {
        match meta.key {
            Key::WhisperModel => return self.whisper(cx).into_any_element(),
            Key::Vocabulary => return self.vocabulary(cx).into_any_element(),
            Key::Llm => return self.connection(cx).into_any_element(),
            Key::OutputDir => return self.output_dir(cx).into_any_element(),
            _ => {}
        }
        let key = meta.key;
        let value = self.data.settings().value(key);
        match meta.kind {
            SettingKind::Choice(names) => div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .children(names.iter().enumerate().map(|(i, name)| {
                    Chip::new(
                        (key.as_str(), i as u64),
                        i18n::choice(key, name),
                        Tone::Filter,
                    )
                    .selected(*name == value)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set(key, name, cx);
                    }))
                }))
                .into_any_element(),
            SettingKind::Bool => {
                let on = value == "true";
                div()
                    .id(key.as_str())
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .text_color(c(theme::BODY))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set(key, if on { "false" } else { "true" }, cx);
                    }))
                    .child(switch(on))
                    .child(i18n::t(if on { K::SettingOn } else { K::SettingOff }))
                    .into_any_element()
            }
            _ => match self.fields.iter().find(|(k, _)| *k == key) {
                Some((_, field)) => div()
                    .max_w(px(320.))
                    .text_size(px(14.))
                    .child(field.clone())
                    .into_any_element(),
                None => div()
                    .text_size(px(13.))
                    .text_color(c(theme::BODY))
                    .child(value)
                    .into_any_element(),
            },
        }
    }

    fn whisper(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.data.settings().whisper_model;
        let (installed, fetch, fetching) = {
            let d = self.downloads.read(cx);
            (WHISPER_MODELS.map(|m| d.installed(m)), d.model, d.fetching)
        };
        let busy = self.model_busy(cx);
        let rows = WHISPER_MODELS
            .into_iter()
            .zip(installed)
            .map(|(model, installed)| {
                let on = model == current;
                let (name, note) = i18n::whisper_model(model);
                let state = if installed {
                    (i18n::t(K::Installed).to_string(), theme::GREEN)
                } else if fetching == Some(model) {
                    (
                        i18n::fetching_short((fetch.fraction() * 100.0) as u32),
                        theme::TEXT,
                    )
                } else {
                    (
                        berber_core::paths::human_bytes(models::file(model).size),
                        theme::TEXT_DIM,
                    )
                };
                div()
                    .id(("whisper", model as u64))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(c(if on { theme::PURPLE } else { theme::LINE_TABLE }))
                    .bg(c(if on { theme::SELECT_BG } else { theme::BG }))
                    .cursor_pointer()
                    .when(!on, |d| d.hover(|s| s.border_color(c(theme::SELECT_LINE))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set(Key::WhisperModel, model.as_str(), cx);
                    }))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(c(theme::MUTED))
                                    .child(note),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_features(theme::tabular())
                                    .text_color(c(state.1))
                                    .child(state.0),
                            )
                            .when(installed, |d| {
                                let delete = Button::new(
                                    ("whisper-delete", model as u64),
                                    i18n::t(K::Delete),
                                    Kind::Link,
                                )
                                .small()
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.deleting_model = Some(model);
                                    this.model_notice = None;
                                    cx.notify();
                                }));
                                d.child(
                                    div()
                                        .id(("whisper-delete-tip", model as u64))
                                        .when(busy, |d| {
                                            d.tooltip(tooltip(i18n::t(K::ModelDeleteBusy)))
                                        })
                                        .child(delete),
                                )
                            }),
                    )
            });
        let missing = !installed[current as usize] && !fetch.running();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(rows)
            .children(self.model_notice.as_ref().map(|(text, error)| {
                div()
                    .text_size(px(13.))
                    .text_color(c(if *error { theme::RED_SOFT } else { theme::BODY }))
                    .child(text.clone())
            }))
            .when(
                fetch.running() || matches!(fetch, crate::downloads::Fetch::Failed(_)),
                |d| d.child(div().mt(px(4.)).child(download_line(fetch))),
            )
            .when(missing, |d| {
                d.child(
                    div().flex().child(
                        Button::new("whisper-download", i18n::t(K::Download), Kind::Outline)
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.downloads.update(cx, |d, cx| d.fetch_model(cx));
                            })),
                    ),
                )
            })
    }

    /// A model is downloading or a transcription may be reading one.
    fn model_busy(&self, cx: &App) -> bool {
        self.downloads.read(cx).model.running()
            || self.data.store.stage_running("transcript").unwrap_or(true)
    }

    fn delete_model(&mut self, model: WhisperModel, cx: &mut Context<Self>) {
        self.deleting_model = None;
        if self.model_busy(cx) {
            self.model_notice = Some((i18n::t(K::ModelDeleteBusy).into(), true));
            cx.notify();
            return;
        }
        let removed = Models::new(&self.data.paths)
            .and_then(|models| remove::model(&self.data.store, &models, model));
        self.model_notice = Some(match removed {
            Ok(freed) => (i18n::model_deleted(model, freed), false),
            Err(err) => (i18n::error(err.kind()).into(), true),
        });
        self.downloads.update(cx, |d, _| d.rescan());
        cx.notify();
    }

    fn model_dialog(&self, cx: &mut Context<Self>) -> Option<Dialog> {
        let model = self.deleting_model?;
        let current = model == self.data.settings().whisper_model;
        let busy = self.model_busy(cx);
        Some(
            Dialog::new("delete-model", i18n::model_delete_title(model))
                .on_dismiss(cx.listener(|this, _, _, cx| {
                    this.deleting_model = None;
                    cx.notify();
                }))
                .child(dialog::line(
                    i18n::model_delete_frees(models::file(model).size),
                    theme::BODY,
                ))
                .when(current, |d| {
                    d.child(dialog::line(i18n::t(K::ModelDeleteCurrent), theme::AMBER))
                })
                .when(busy, |d| {
                    d.child(dialog::line(i18n::t(K::ModelDeleteBusy), theme::RED_SOFT))
                })
                .button(
                    Button::new("delete-model-cancel", i18n::t(K::Cancel), Kind::Outline)
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.deleting_model = None;
                            cx.notify();
                        })),
                )
                .button(
                    Button::new("delete-model-confirm", i18n::t(K::Delete), Kind::Danger)
                        .small()
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| this.delete_model(model, cx))),
                ),
        )
    }

    fn vocabulary(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let words = self.words();
        let list = if words.is_empty() {
            div()
                .text_size(px(13.))
                .text_color(c(theme::FAINT))
                .child(i18n::t(K::VocabularyEmpty))
        } else {
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .children(words.into_iter().enumerate().map(|(i, word)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .pl(px(10.))
                        .pr(px(4.))
                        .py(px(3.))
                        .rounded(px(14.))
                        .border_1()
                        .border_color(c(theme::LINE_INPUT))
                        .bg(c(theme::BG))
                        .text_size(px(13.))
                        .child(word)
                        .child(
                            div()
                                .id(("vocabulary-remove", i as u64))
                                .size(px(18.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .cursor_pointer()
                                .text_color(c(theme::MUTED))
                                .hover(|s| s.bg(c(theme::LINE_TABLE)).text_color(c(theme::TEXT)))
                                .tooltip(tooltip(i18n::t(K::RemoveWord)))
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.remove_word(i, cx)),
                                )
                                .child("×"),
                        )
                }))
        };
        div().flex().flex_col().gap(px(10.)).child(list).child(
            div()
                .max_w(px(420.))
                .text_size(px(14.))
                .child(self.word.clone()),
        )
    }

    fn output_dir(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.data.settings();
        let dir = settings.resolved_output_dir();
        let custom = settings.output_dir.is_some();
        drop(settings);
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .id("settings-output-dir")
                    .group("settings-output-dir")
                    .flex()
                    .gap(px(6.))
                    .min_w_0()
                    .text_size(px(13.))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| this.choose_folder(window, cx)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(c(theme::TEXT))
                            .group_hover("settings-output-dir", |s| {
                                s.text_color(c(theme::PURPLE_LIGHT)).underline()
                            })
                            .child(dir.display().to_string()),
                    )
                    .when(!custom, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_color(c(theme::FAINT))
                                .child(i18n::t(K::DefaultFolder)),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        Button::new("settings-change-folder", i18n::t(K::Change), Kind::Outline)
                            .small()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_folder(window, cx)),
                            ),
                    )
                    .child(
                        Button::new(
                            "settings-open-folder",
                            i18n::t(K::OpenFolder),
                            Kind::Outline,
                        )
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| this.open_folder(cx))),
                    )
                    .when(custom, |d| {
                        d.child(
                            Button::new(
                                "settings-default-folder",
                                i18n::t(K::UseDefault),
                                Kind::Link,
                            )
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set(Key::OutputDir, "", cx);
                            })),
                        )
                    }),
            )
    }

    fn connection(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let llm = self.data.settings().llm;
        let claude = match self.claude_found {
            None => div(),
            Some(true) => div()
                .text_size(px(12.))
                .text_color(c(theme::GREEN))
                .child(i18n::t(K::ClaudeFound)),
            Some(false) => div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(c(theme::RED_SOFT))
                        .child(i18n::t(K::ClaudeMissing)),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(c(theme::MUTED))
                        .child(i18n::t(K::ClaudeInstallHint)),
                ),
        };
        let subscription = option_card("llm-claude-code", llm == Llm::ClaudeCode)
            .on_click(cx.listener(|this, _, _, cx| {
                this.set(Key::Llm, Llm::ClaudeCode.as_str(), cx);
            }))
            .child(card_name(i18n::t(K::Subscription)))
            .child(card_note(i18n::t(K::SubscriptionDesc)))
            .child(claude)
            .child(
                div().flex().child(
                    Button::new("claude-look-again", i18n::t(K::LookAgain), Kind::Link)
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.claude_found = None;
                            this.look_for_claude(cx);
                        })),
                ),
            );
        let api = option_card("llm-api-key", llm == Llm::ApiKey)
            .on_click(cx.listener(|this, _, _, cx| {
                this.set(Key::Llm, Llm::ApiKey.as_str(), cx);
                this.look_for_key(cx);
            }))
            .child(card_name(i18n::t(K::KeyTitle)))
            .child(card_note(i18n::t(K::KeyDesc)));
        let status = api_key::status(self.key_state, self.stored_key);
        let in_keyring = self.stored_key == Some(KeySource::Keyring);
        let key_entry = (llm == Llm::ApiKey).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(crate::components::label(i18n::t(K::ApiKey)))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(14.))
                                .child(self.key.clone()),
                        )
                        .child(
                            Button::new(
                                "settings-key-save",
                                i18n::t(K::KeySaveAndTest),
                                Kind::Outline,
                            )
                            .height(px(40.))
                            .disabled(self.key_state == KeyState::Checking)
                            .on_click(cx.listener(|this, _, _, cx| this.save_key(cx))),
                        ),
                )
                .children(status.map(|(color, text)| {
                    div()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(c(color))
                        .child(text)
                }))
                .when(in_keyring, |d| {
                    d.child(
                        div().flex().child(
                            Button::new("settings-key-remove", i18n::t(K::KeyRemove), Kind::Danger)
                                .small()
                                .on_click(cx.listener(|this, _, _, cx| this.remove_key(cx))),
                        ),
                    )
                })
        });
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .grid()
                    .grid_cols(2)
                    .gap(px(10.))
                    .child(subscription)
                    .child(api),
            )
            .children(key_entry)
    }

    fn row(&self, meta: Meta, first: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let (name, about) = i18n::setting(meta.key);
        let error = self.errors.get(&meta.key).cloned();
        div()
            .flex()
            .gap(px(24.))
            .py(px(14.))
            .when(!first, |d| {
                d.border_t_1().border_color(c(theme::LINE_TABLE))
            })
            .child(
                div()
                    .w(px(230.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(c(theme::TEXT))
                            .child(name),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(c(theme::MUTED))
                            .child(about),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(self.control(meta, cx))
                    .children(error.map(|error| {
                        div()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(c(theme::RED_SOFT))
                            .child(error)
                    })),
            )
    }

    fn group_card(&self, group: Group, cx: &mut Context<Self>) -> AnyElement {
        if group == Group::BrandKit {
            let names: Vec<&str> = metas(group).map(|m| i18n::setting(m.key).0).collect();
            return card(i18n::group(group))
                .child(card_note(i18n::t(K::SettingsBrandBody)))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(c(theme::BODY))
                        .child(names.join(" · ")),
                )
                .child(
                    div().flex().child(
                        Button::new("settings-open-brand", i18n::t(K::OpenBrand), Kind::Outline)
                            .small()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::OpenBrand))),
                    ),
                )
                .into_any_element();
        }
        let rows: Vec<_> = metas(group)
            .enumerate()
            .map(|(i, meta)| self.row(meta, i == 0, cx).into_any_element())
            .collect();
        card(i18n::group(group))
            .gap(px(0.))
            .children(rows)
            .into_any_element()
    }
}

fn card(title: &'static str) -> gpui::Div {
    div()
        .px(px(20.))
        .py(px(16.))
        .rounded(px(14.))
        .border_1()
        .border_color(c(theme::LINE_TABLE))
        .bg(c(theme::FIELD))
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .pb(px(4.))
                .text_size(px(16.))
                .font_weight(FontWeight::EXTRA_BOLD)
                .child(title),
        )
}

fn option_card(id: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .gap(px(6.))
        .p(px(14.))
        .rounded(px(12.))
        .border(px(1.5))
        .border_color(c(if on { theme::PURPLE } else { theme::LINE_TABLE }))
        .bg(c(if on { theme::SELECT_BG } else { theme::BG }))
        .cursor_pointer()
        .when(!on, |d| d.hover(|s| s.border_color(c(theme::SELECT_LINE))))
}

fn card_name(text: &'static str) -> impl IntoElement {
    div()
        .text_size(px(14.))
        .font_weight(FontWeight::EXTRA_BOLD)
        .child(text)
}

fn card_note(text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(c(theme::TEXT_DIM))
        .child(text.into())
}

impl Render for SettingsScreen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cards: Vec<_> = groups().map(|g| self.group_card(g, cx)).collect();
        let model_dialog = self.model_dialog(cx);
        div()
            .id("settings-main")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px(px(32.))
            .py(px(28.))
            .child(
                div()
                    .max_w(px(860.))
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(super::heading(i18n::t(K::NavSettings)))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .text_color(c(theme::TEXT_DIM))
                                    .child(i18n::t(K::SettingsIntro)),
                            ),
                    )
                    .children(cards)
                    .child(
                        card(i18n::t(K::NavSetup))
                            .child(card_note(i18n::t(K::SettingsSetupBody)))
                            .child(
                                div().flex().child(
                                    Button::new(
                                        "setup-again",
                                        i18n::t(K::SetupAgain),
                                        Kind::Outline,
                                    )
                                    .small()
                                    .on_click(
                                        cx.listener(|_, _, _, cx| {
                                            cx.emit(SettingsEvent::OpenSetup)
                                        }),
                                    ),
                                ),
                            ),
                    ),
            )
            .children(model_dialog)
    }
}

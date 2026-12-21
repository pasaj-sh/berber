use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use berber_core::censor;
use berber_core::framing::{CropBox, Framing, Layout};
use berber_core::render::ass;
use berber_core::render::captions::{Cue, CueWord};
use berber_core::render::compose::{self, Composition, HEIGHT, WIDTH};
use berber_core::render::edit::{
    self, Bubble, BubbleStyle, Captions, Corner, Edit, Font, Highlight, Placement, Position, Size,
};
use berber_core::render::graph::{LOGO_MARGIN, LOGO_W};
use berber_core::render::images;
use berber_core::render::session::{self, Kept};
use berber_core::settings::{Key, Kind as SettingKind, Settings};
use berber_core::store::ShortStatus;
use berber_core::{ErrorKind, Paths};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, ExternalPaths, FontWeight, HighlightStyle, Image,
    ImageFormat, PathPromptOptions, Pixels, StyledText, Subscription, Task, Window, div, img,
    prelude::*, px,
};

use super::editor::{ACCENTS, font_family, hex, pieces, segments, switch};
use crate::components::button::{Button, Kind};
use crate::components::text_field::{TextField, TextFieldEvent};
use crate::data::Data;
use crate::i18n::{self, K};
use crate::player::{Media, Player};
use crate::theme::{self, c};

const PREVIEW_W: f32 = 252.;
const SECONDS_STEP: f64 = 0.5;
const SCAN_AFTER: Duration = Duration::from_millis(250);

pub enum BrandEvent {
    ShortsChanged,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Short,
    EndCard,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Pending,
    PendingAndApproved,
}

#[derive(Clone, Copy)]
struct Target {
    stream_id: i64,
    position: i64,
    status: ShortStatus,
}

/// What the preview shows the brand kit on: a short's edit paused on one of its captions, or a
/// made-up one when there are no shorts.
struct Sample {
    edit: Edit,
    looks: Vec<(f64, Composition)>,
    at: f64,
    cue: Option<usize>,
    word: usize,
    made_up: bool,
}

impl Sample {
    fn composition_at(&self, at: f64) -> &Composition {
        &self.looks[self.edit.look_index(at).min(self.looks.len() - 1)].1
    }
}

struct LogoImage {
    image: Arc<Image>,
    size: (u32, u32),
}

struct BubbleImage {
    style: BubbleStyle,
    image: Arc<Image>,
    size: (u32, u32),
}

pub struct BrandScreen {
    data: Rc<Data>,
    accent: Entity<TextField>,
    end_text: Entity<TextField>,
    player: Entity<Player>,
    sample: Option<Sample>,
    sample_task: Option<Task<()>>,
    bubble: Option<BubbleImage>,
    logo: Option<LogoImage>,
    tab: Tab,
    error: Option<String>,
    logo_error: Option<String>,
    accent_error: bool,
    scope: Scope,
    targets: Option<Vec<Target>>,
    scan_task: Option<Task<()>>,
    applied: Option<Vec<Kept>>,
    notice: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<BrandEvent> for BrandScreen {}

fn made_up_sample() -> Edit {
    let text = i18n::t(K::BrandSampleCaption);
    let count = text.split_whitespace().count().max(1) as f64;
    let words = text
        .split_whitespace()
        .enumerate()
        .map(|(i, word)| CueWord {
            start: 1.0 + i as f64 * 2.0 / count,
            end: 1.0 + (i + 1) as f64 * 2.0 / count,
            text: word.to_string(),
        })
        .collect();
    let crop = |x, y, w, h| CropBox { x, y, w, h };
    Edit {
        version: edit::VERSION,
        source: PathBuf::new(),
        ranges: vec![(0.0, 10.0)],
        layout: Layout::FaceScreen,
        screen: Some(crop(0, 0, 1440, 1080)),
        face: Some(crop(1500, 40, 390, 220)),
        placement: Placement::default(),
        sections: Vec::new(),
        captions: Captions {
            position: Position::Middle,
            y: None,
            size: Size::Medium,
            highlight: Highlight::Color,
            style: edit::BrandKit::default(),
            language: match i18n::lang() {
                i18n::Lang::Tr => "tr".into(),
                i18n::Lang::En => "en".into(),
            },
            cues: vec![Cue {
                start: 1.0,
                end: 3.0,
                words,
                ..Cue::default()
            }],
        },
        hook: None,
        chat: Some(Bubble {
            user: "viewer_one".into(),
            color: None,
            text: i18n::t(K::BrandSampleChat).into(),
            style: BubbleStyle::Twitch,
            at: 0.0,
            seconds: 4.0,
        }),
        logo: None,
        end_card: None,
        censor: false,
    }
}

/// The paused moment: the middle word of the first caption of three words or more.
fn sample_of(edit: Edit, video: (u32, u32), made_up: bool) -> Sample {
    let cues = &edit.captions.cues;
    let cue = cues
        .iter()
        .position(|c| c.words.len() >= 3)
        .or_else(|| cues.iter().position(|c| !c.words.is_empty()));
    let (at, word) = match cue {
        Some(index) => {
            let words = &cues[index].words;
            let word = words.len() / 2;
            ((words[word].start + words[word].end) / 2.0, word)
        }
        None => (edit.duration() / 2.0, 0),
    };
    let looks = compose::looks(&edit, video.0, video.1);
    Sample {
        edit,
        looks,
        at,
        cue,
        word,
        made_up,
    }
}

/// A short to show the brand kit on, by stream and position: one answering a chat message if
/// there is one, as that shows the bubble too.
fn find_sample(paths: &Paths, shorts: &[(i64, i64)]) -> Option<(Edit, (u32, u32))> {
    let mut first = None;
    for &(stream_id, position) in shorts {
        let Ok(edit) = Edit::read(&paths.edit_path(stream_id, position)) else {
            continue;
        };
        if !edit.source.is_file() || edit.captions.cues.is_empty() {
            continue;
        }
        let video = Framing::read(&paths.framing_path(stream_id))
            .map(|f| (f.video.width, f.video.height))
            .unwrap_or((1920, 1080));
        if edit.chat.is_some() {
            return Some((edit, video));
        }
        if first.is_none() {
            first = Some((edit, video));
        }
    }
    first
}

fn corner_label(corner: Corner) -> &'static str {
    i18n::t(match corner {
        Corner::TopLeft => K::CornerTopLeft,
        Corner::TopRight => K::CornerTopRight,
        Corner::BottomLeft => K::CornerBottomLeft,
        Corner::BottomRight => K::CornerBottomRight,
    })
}

fn bubble_label(style: BubbleStyle) -> &'static str {
    i18n::t(match style {
        BubbleStyle::Twitch => K::BubbleTwitch,
        BubbleStyle::Kick => K::BubbleKick,
        BubbleStyle::Plain => K::BubblePlain,
    })
}

fn font_name(font: Font) -> &'static str {
    match font {
        Font::Inter => "Inter",
        Font::Bricolage => "Bricolage",
    }
}

fn card() -> gpui::Div {
    div()
        .p(px(16.))
        .rounded(px(14.))
        .border_1()
        .border_color(c(theme::LINE_TABLE))
        .bg(c(theme::FIELD))
        .flex()
        .flex_col()
        .gap(px(12.))
}

fn card_title(text: &'static str) -> impl IntoElement {
    div()
        .text_size(px(15.))
        .font_weight(FontWeight::EXTRA_BOLD)
        .child(text)
}

fn note(text: impl Into<gpui::SharedString>) -> impl IntoElement {
    div()
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(c(theme::MUTED))
        .child(text.into())
}

fn row_label(text: &'static str) -> impl IntoElement {
    div()
        .text_size(px(13.))
        .text_color(c(theme::BODY))
        .child(text)
}

fn error_line(text: String) -> impl IntoElement {
    div()
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(c(theme::RED_SOFT))
        .child(text)
}

fn choice(id: (&'static str, u64), on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .rounded(px(8.))
        .border_1()
        .border_color(c(if on { theme::PURPLE } else { theme::LINE_INPUT }))
        .bg(c(if on { theme::SELECT_BG } else { theme::BG }))
        .text_color(c(theme::TEXT))
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
}

impl BrandScreen {
    pub fn new(data: Rc<Data>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let accent = cx.new(|cx| TextField::new("#RRGGBB", window, cx));
        let end_text = cx.new(|cx| TextField::new(i18n::t(K::BrandEndCardDefault), window, cx));
        let player = cx.new(|_| {
            let mut player = Player::new(data.ffmpeg.clone(), data.ffprobe.clone());
            player.still(px(PREVIEW_W));
            player
        });
        let brand = cx.weak_entity();
        player.update(cx, |player, _| {
            player.set_overlay(Some(Rc::new(move |_, _, width, _, cx| {
                brand
                    .upgrade()
                    .map(|brand| brand.read(cx).overlay(width))
                    .unwrap_or_else(|| div().into_any_element())
            })));
        });
        let subscriptions = vec![
            cx.subscribe_in(&accent, window, Self::on_accent),
            cx.subscribe_in(&end_text, window, Self::on_end_text),
        ];
        Self {
            data,
            accent,
            end_text,
            player,
            sample: None,
            sample_task: None,
            bubble: None,
            logo: None,
            tab: Tab::Short,
            error: None,
            logo_error: None,
            accent_error: false,
            scope: Scope::Pending,
            targets: None,
            scan_task: None,
            applied: None,
            notice: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.logo_error = None;
        self.accent_error = false;
        self.notice = None;
        self.applied = None;
        let (accent, end_card) = {
            let settings = self.data.settings();
            (settings.caption_accent.clone(), settings.end_card.clone())
        };
        self.accent
            .update(cx, |field, cx| field.set_text(&accent, cx));
        if !end_card.is_empty() {
            self.end_text
                .update(cx, |field, cx| field.set_text(&end_card, cx));
        }
        self.load_logo();
        self.load_sample(cx);
        self.scan(cx);
        cx.notify();
    }

    pub fn relabel(&mut self, cx: &mut Context<Self>) {
        self.end_text.update(cx, |field, cx| {
            field.set_placeholder(i18n::t(K::BrandEndCardDefault), cx)
        });
        if self.sample.as_ref().is_some_and(|s| s.made_up) {
            self.sample = Some(sample_of(made_up_sample(), (1920, 1080), true));
            self.bubble = None;
            self.draw_bubble();
        }
    }

    fn shorts(&self) -> Vec<(i64, i64, ShortStatus)> {
        let store = &self.data.store;
        let mut streams = store.streams().unwrap_or_default();
        streams.sort_by_key(|s| std::cmp::Reverse(s.id));
        streams
            .iter()
            .flat_map(|stream| store.shorts(stream.id).unwrap_or_default())
            .filter(|s| s.status != ShortStatus::Rejected)
            .map(|s| (s.stream_id, s.position, s.status))
            .collect()
    }

    fn load_sample(&mut self, cx: &mut Context<Self>) {
        let shorts: Vec<(i64, i64)> = self.shorts().iter().map(|s| (s.0, s.1)).collect();
        let paths = self.data.paths.clone();
        self.sample_task = Some(cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { find_sample(&paths, &shorts) })
                .await;
            this.update(cx, |this, cx| this.show_sample(found, cx)).ok();
        }));
    }

    fn show_sample(&mut self, found: Option<(Edit, (u32, u32))>, cx: &mut Context<Self>) {
        let sample = match found {
            Some((edit, video)) => sample_of(edit, video, false),
            None => sample_of(made_up_sample(), (1920, 1080), true),
        };
        if sample.made_up {
            self.player.update(cx, |player, cx| player.unload(cx));
        } else {
            let media = Media::Framed(
                sample.edit.source.clone(),
                sample
                    .looks
                    .iter()
                    .map(|(at, c)| (*at, pieces(c)))
                    .collect(),
            );
            let ranges = sample.edit.ranges.clone();
            let at = sample.at;
            self.player.update(cx, |player, cx| {
                player.load(media, &ranges, cx);
                player.seek_to(at, cx);
            });
        }
        self.sample = Some(sample);
        self.bubble = None;
        self.draw_bubble();
        cx.notify();
    }

    fn draw_bubble(&mut self) {
        let style = self.data.settings().bubble_style;
        if self.bubble.as_ref().is_some_and(|b| b.style == style) {
            return;
        }
        let Some(chat) = self.sample.as_ref().and_then(|s| s.edit.chat.clone()) else {
            self.bubble = None;
            return;
        };
        let censored = self.sample.as_ref().is_some_and(|s| s.edit.censor);
        self.bubble = match images::bubble(&Bubble { style, ..chat }, censored) {
            Ok(png) => Some(BubbleImage {
                style,
                image: Arc::new(Image::from_bytes(ImageFormat::Png, png.data)),
                size: (png.width, png.height),
            }),
            Err(err) => {
                self.error = Some(err.to_string());
                None
            }
        };
    }

    fn load_logo(&mut self) {
        let path = self.data.settings().logo.clone();
        self.logo = None;
        let Some(path) = path else { return };
        let read = std::fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                let size = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
                    .map(|picture| (picture.width(), picture.height()))
                    .map_err(|e| e.to_string())?;
                Ok((bytes, size))
            });
        match read {
            Ok((bytes, size)) if size.0 > 0 && size.1 > 0 => {
                self.logo = Some(LogoImage {
                    image: Arc::new(Image::from_bytes(ImageFormat::Png, bytes)),
                    size,
                });
            }
            Ok(_) => self.logo_error = Some(i18n::t(K::BrandLogoNotPng).into()),
            Err(err) => {
                eprintln!("could not read the logo {}: {err}", path.display());
                self.logo_error = Some(i18n::t(K::BrandLogoMissing).into());
            }
        }
    }

    /// Finds the shorts whose edits do not have the brand kit, a moment after the last change.
    fn scan(&mut self, cx: &mut Context<Self>) {
        let shorts = self.shorts();
        let paths = self.data.paths.clone();
        let settings = self.data.settings().clone();
        self.scan_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SCAN_AFTER).await;
            let targets = cx
                .background_executor()
                .spawn(async move { off_brand(&paths, &shorts, &settings) })
                .await;
            this.update(cx, |this, cx| {
                this.targets = Some(targets);
                cx.notify();
            })
            .ok();
        }));
    }

    fn set(&mut self, key: Key, value: &str, cx: &mut Context<Self>) -> bool {
        let result = self.data.set(key, value);
        if let Err(err) = &result {
            self.error = Some(i18n::error(err.kind()).into());
            cx.notify();
            return false;
        }
        self.error = None;
        self.draw_bubble();
        self.scan(cx);
        self.player.update(cx, |_, cx| cx.notify());
        cx.notify();
        true
    }

    fn set_accent(&mut self, color: &str, cx: &mut Context<Self>) {
        if self.set(Key::CaptionAccent, color, cx) {
            self.accent_error = false;
            let accent = self.data.settings().caption_accent.clone();
            self.accent
                .update(cx, |field, cx| field.set_text(&accent, cx));
        }
    }

    fn on_accent(
        &mut self,
        field: &Entity<TextField>,
        event: &TextFieldEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = field.read(cx).text().trim().to_string();
        let valid = self
            .data
            .settings()
            .validate(Key::CaptionAccent, &text)
            .ok();
        match event {
            TextFieldEvent::Changed => {
                if let Some(color) = valid {
                    self.accent_error = false;
                    if color != self.data.settings().caption_accent {
                        self.set(Key::CaptionAccent, &color, cx);
                    }
                }
            }
            TextFieldEvent::Submit | TextFieldEvent::Blur => {
                self.accent_error = valid.is_none();
                if matches!(event, TextFieldEvent::Submit) && valid.is_some() {
                    window.blur(cx);
                }
                cx.notify();
            }
            TextFieldEvent::Cancel => {
                let accent = self.data.settings().caption_accent.clone();
                field.update(cx, |field, cx| field.set_text(&accent, cx));
                self.accent_error = false;
                window.blur(cx);
                cx.notify();
            }
            TextFieldEvent::Focus => {}
        }
    }

    fn on_end_text(
        &mut self,
        field: &Entity<TextField>,
        event: &TextFieldEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = field.read(cx).text().trim().to_string();
        match event {
            TextFieldEvent::Changed if !text.is_empty() => {
                self.set(Key::EndCard, &text, cx);
            }
            TextFieldEvent::Blur if text.is_empty() => {
                self.set(Key::EndCard, "", cx);
            }
            TextFieldEvent::Submit | TextFieldEvent::Cancel => window.blur(cx),
            _ => {}
        }
    }

    fn toggle_end_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.data.settings().end_card.is_empty() {
            let mut text = self.end_text.read(cx).text().trim().to_string();
            if text.is_empty() {
                text = i18n::t(K::BrandEndCardDefault).to_string();
                self.end_text
                    .update(cx, |field, cx| field.set_text(&text, cx));
            }
            if self.set(Key::EndCard, &text, cx) {
                self.tab = Tab::EndCard;
            }
        } else {
            window.blur(cx);
            self.set(Key::EndCard, "", cx);
            self.tab = Tab::Short;
        }
    }

    fn step_seconds(&mut self, by: f64, cx: &mut Context<Self>) {
        let SettingKind::Seconds { min, max } = Key::EndCardSeconds.meta().kind else {
            return;
        };
        let now = self.data.settings().end_card_seconds;
        let next = ((now + by) / SECONDS_STEP).round() * SECONDS_STEP;
        let next = next.clamp(min, max);
        if next != now {
            self.set(Key::EndCardSeconds, &next.to_string(), cx);
        }
    }

    fn use_logo(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.logo_error = None;
        match self.data.set(Key::Logo, &path.to_string_lossy()) {
            Ok(()) => {
                self.load_logo();
                self.set_done(cx);
            }
            Err(err) => {
                self.logo_error = Some(match err.kind() {
                    ErrorKind::InvalidSetting => i18n::t(K::BrandLogoNotPng).into(),
                    kind => i18n::error(kind).into(),
                });
                cx.notify();
            }
        }
    }

    fn remove_logo(&mut self, cx: &mut Context<Self>) {
        self.logo_error = None;
        if self.set(Key::Logo, "", cx) {
            self.load_logo();
        }
    }

    /// After a setting was saved without [`Self::set`].
    fn set_done(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.scan(cx);
        self.player.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn choose_logo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(i18n::t(K::BrandLogoPrompt).into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let chosen = match paths.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(err)) => {
                    let message = format!("{}: {err:#}", i18n::t(K::BrandLogoPickerFailed));
                    eprintln!("{message}");
                    this.update(cx, |this, cx| {
                        this.logo_error = Some(message);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            this.update(cx, |this, cx| {
                if let Some(path) = chosen.first() {
                    this.use_logo(path, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn drop_logo(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        match paths.paths() {
            [path] => self.use_logo(path, cx),
            _ => {
                self.logo_error = Some(i18n::t(K::BrandLogoOneFile).into());
                cx.notify();
            }
        }
    }

    fn chosen(&self) -> Vec<Target> {
        let scope = self.scope;
        self.targets
            .iter()
            .flatten()
            .filter(|t| scope == Scope::PendingAndApproved || t.status == ShortStatus::Pending)
            .copied()
            .collect()
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        let chosen = self.chosen();
        let settings = self.data.settings().clone();
        let paths = &self.data.paths;
        let mut streams: Vec<i64> = chosen.iter().map(|t| t.stream_id).collect();
        streams.dedup();
        let mut kept = Vec::new();
        for stream_id in streams {
            let positions: Vec<i64> = chosen
                .iter()
                .filter(|t| t.stream_id == stream_id)
                .map(|t| t.position)
                .collect();
            match session::apply_brand_in(paths, stream_id, &positions, &settings) {
                Ok(changed) => kept.extend(changed),
                Err(err) => {
                    let mut message = i18n::error(err.kind()).to_string();
                    if let Err(err) = session::put_back(&kept) {
                        message = format!("{message} {}", i18n::error(err.kind()));
                    }
                    eprintln!("could not apply the brand kit to #{stream_id}: {err}");
                    self.error = Some(message);
                    self.scan(cx);
                    cx.notify();
                    return;
                }
            }
        }
        self.error = None;
        self.notice = Some(i18n::brand_applied(kept.len()));
        self.applied = Some(kept);
        self.scan(cx);
        cx.emit(BrandEvent::ShortsChanged);
        cx.notify();
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        let Some(kept) = self.applied.take() else {
            return;
        };
        match session::put_back(&kept) {
            Ok(()) => {
                self.error = None;
                self.notice = Some(i18n::t(K::BrandUndone).into());
            }
            Err(err) => self.error = Some(i18n::error(err.kind()).into()),
        }
        self.scan(cx);
        cx.emit(BrandEvent::ShortsChanged);
        cx.notify();
    }
}

fn off_brand(
    paths: &Paths,
    shorts: &[(i64, i64, ShortStatus)],
    settings: &Settings,
) -> Vec<Target> {
    let mut streams: Vec<i64> = shorts.iter().map(|s| s.0).collect();
    streams.dedup();
    streams
        .into_iter()
        .flat_map(|stream_id| {
            let positions: Vec<i64> = shorts
                .iter()
                .filter(|s| s.0 == stream_id)
                .map(|s| s.1)
                .collect();
            session::off_brand(paths, stream_id, &positions, settings)
                .into_iter()
                .filter_map(move |position| {
                    let status = shorts
                        .iter()
                        .find(|s| s.0 == stream_id && s.1 == position)?
                        .2;
                    Some(Target {
                        stream_id,
                        position,
                        status,
                    })
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

impl BrandScreen {
    fn overlay(&self, width: Pixels) -> AnyElement {
        let Some(sample) = &self.sample else {
            return div().into_any_element();
        };
        let settings = self.data.settings();
        let scale = f32::from(width) / WIDTH as f32;
        let mut layer = div().size_full().relative();
        if let (Some(bubble), Some(chat)) = (&self.bubble, &sample.edit.chat) {
            let (w, h) = bubble.size;
            let x = (WIDTH - w.min(WIDTH)) / 2;
            let y = sample.composition_at(chat.at).bubble.y(h);
            layer = layer.child(
                img(bubble.image.clone())
                    .absolute()
                    .left(px(x as f32 * scale))
                    .top(px(y as f32 * scale))
                    .w(px(w as f32 * scale))
                    .h(px(h as f32 * scale)),
            );
        }
        layer = layer.children(caption(sample, &settings, scale));
        layer
            .children(self.logo_element(settings.logo_corner, scale))
            .into_any_element()
    }

    fn logo_element(&self, corner: Corner, scale: f32) -> Option<AnyElement> {
        let logo = self.logo.as_ref()?;
        let w = LOGO_W as f32 * scale;
        let h = w * logo.size.1 as f32 / logo.size.0 as f32;
        let margin = px(LOGO_MARGIN as f32 * scale);
        let image = img(logo.image.clone()).absolute().w(px(w)).h(px(h));
        let image = match corner {
            Corner::TopLeft => image.top(margin).left(margin),
            Corner::TopRight => image.top(margin).right(margin),
            Corner::BottomLeft => image.bottom(margin).left(margin),
            Corner::BottomRight => image.bottom(margin).right(margin),
        };
        Some(image.into_any_element())
    }

    fn end_card_preview(&self, width: Pixels) -> AnyElement {
        let settings = self.data.settings();
        let scale = f32::from(width) / WIDTH as f32;
        let language = self
            .sample
            .as_ref()
            .map_or("", |s| s.edit.captions.language.as_str());
        let mut text = censor::shown(&settings.end_card, settings.censor);
        if settings.caption_uppercase {
            text = ass::uppercase(&text, language);
        }
        let size = ass::END_SIZE as f32 * scale;
        div()
            .size_full()
            .relative()
            .bg(c(theme::PLAYER_BG))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .px(px(90. * scale))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_center()
                            .font_family(font_family(settings.caption_font))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_size(px(size))
                            .line_height(px(size * 1.2))
                            .text_color(c(0xFFFFFF))
                            .child(text),
                    ),
            )
            .children(self.logo_element(settings.logo_corner, scale))
            .into_any_element()
    }

    fn made_up_picture(sample: &Sample, width: Pixels) -> AnyElement {
        let scale = f32::from(width) / WIDTH as f32;
        let composition = sample.composition_at(sample.at);
        let parts = composition.parts.iter().map(|part| {
            let frame = div()
                .absolute()
                .left(px(part.x as f32 * scale))
                .top(px(part.y as f32 * scale))
                .w(px(part.w as f32 * scale))
                .h(px(part.h as f32 * scale))
                .overflow_hidden();
            if part.camera {
                let head = part.h as f32 * scale * 0.34;
                frame.bg(c(theme::THUMB_BOTTOM)).child(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_end()
                        .child(div().size(px(head)).rounded_full().bg(c(0x8C7A92)))
                        .child(
                            div()
                                .mt(px(head * 0.15))
                                .w(px(head * 2.4))
                                .h(px(head * 1.2))
                                .rounded_t(px(head * 1.2))
                                .bg(c(0x43385A)),
                        ),
                )
            } else {
                let line = |indent: f32, spans: &[(f32, u32)]| {
                    div().flex().gap(px(5.)).pl(px(indent)).children(
                        spans.iter().map(|&(w, color)| {
                            div().w(px(w)).h(px(5.)).rounded(px(3.)).bg(c(color))
                        }),
                    )
                };
                frame
                    .bg(c(theme::THUMB_TOP))
                    .pt(px(part.h as f32 * scale * 0.45))
                    .px(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .child(line(0., &[(28., 0xBB9AF7), (90., 0x7AA2F7)]))
                    .child(line(12., &[(44., 0x9ECE6A), (64., 0xC0CAF5)]))
                    .child(line(12., &[(24., 0xBB9AF7), (100., 0xE0AF68)]))
                    .child(line(0., &[(36., 0x7AA2F7)]))
            }
        });
        div()
            .size_full()
            .relative()
            .bg(c(if composition.background.is_some() {
                0x17171D
            } else {
                theme::PLAYER_BG
            }))
            .children(parts)
            .into_any_element()
    }
}

/// The paused caption in the brand kit's font, case and accent, where the short puts it.
fn caption(sample: &Sample, settings: &Settings, scale: f32) -> Option<AnyElement> {
    let edit = &sample.edit;
    let captions = &edit.captions;
    let cue = captions.cues.get(sample.cue?)?;
    let words: Vec<String> = cue
        .words
        .iter()
        .map(|w| {
            let text = censor::shown(&w.text, edit.censor);
            if settings.caption_uppercase {
                ass::uppercase(&text, &captions.language)
            } else {
                text
            }
        })
        .collect();
    let lit = cue
        .emphasis
        .filter(|&i| i < words.len())
        .or(match captions.highlight {
            Highlight::Off => None,
            Highlight::Color => Some(sample.word.min(words.len().saturating_sub(1))),
        });
    let text = words.join(" ");
    let range = lit.map(|i| {
        let from: usize = words[..i].iter().map(|w| w.len() + 1).sum();
        from..from + words[i].len()
    });
    let size_kind = cue.size.unwrap_or(captions.size);
    let size = ass::font_size(size_kind) as f32 * scale;
    let middle = sample
        .composition_at(sample.at)
        .cue_y(captions.place_of(cue));
    let y = middle as f32 * scale;
    let edge = (ass::outline(size_kind) as f32 * scale * 0.7).max(1.);
    let lines = size * 1.15;
    let mut styled = StyledText::new(text.clone());
    if let Some(range) = range {
        styled = styled.with_highlights([(
            range,
            HighlightStyle {
                color: Some(c(hex(&settings.caption_accent)).into()),
                ..HighlightStyle::default()
            },
        )]);
    }
    let shadows = [
        (-1., -1.),
        (0., -1.),
        (1., -1.),
        (-1., 0.),
        (1., 0.),
        (-1., 1.),
        (0., 1.),
        (1., 1.),
    ];
    Some(
        div()
            .absolute()
            .left(px(60. * scale))
            .right(px(60. * scale))
            .top(px(y - lines / 2.))
            .child(
                div()
                    .relative()
                    .text_center()
                    .font_family(font_family(settings.caption_font))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .text_size(px(size))
                    .line_height(px(lines))
                    .children(shadows.iter().map(|(dx, dy)| {
                        div()
                            .absolute()
                            .top(px(dy * edge))
                            .left(px(dx * edge))
                            .w_full()
                            .text_color(c(0x000000))
                            .child(text.clone())
                    }))
                    .child(div().relative().text_color(c(0xFFFFFF)).child(styled)),
            )
            .into_any_element(),
    )
}

impl BrandScreen {
    fn captions_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.data.settings();
        let fonts = Font::NAMES
            .iter()
            .filter_map(|name| Font::parse(name))
            .enumerate()
            .map(|(i, font)| {
                choice(("brand-font", i as u64), settings.caption_font == font)
                    .flex_1()
                    .flex_col()
                    .gap(px(2.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .child(
                        div()
                            .font_family(font_family(font))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_size(px(22.))
                            .child("Aa"),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(c(theme::MUTED))
                            .child(font_name(font)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set(Key::CaptionFont, font.as_str(), cx);
                    }))
            });
        let uppercase = settings.caption_uppercase;
        let accent = settings.caption_accent.to_ascii_uppercase();
        let mut swatches: Vec<String> = ACCENTS.iter().map(|s| (*s).to_string()).collect();
        if !swatches.contains(&accent) {
            swatches.push(accent.clone());
        }
        let swatches = swatches.into_iter().enumerate().map(|(i, color)| {
            let on = color == accent;
            div()
                .id(("brand-accent", i as u64))
                .size(px(28.))
                .flex_none()
                .rounded_full()
                .border_2()
                .border_color(c(if on { 0xFFFFFF } else { theme::FIELD }))
                .bg(c(hex(&color)))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.set_accent(&color, cx)))
        });
        card()
            .child(card_title(i18n::t(K::BrandCaptions)))
            .child(div().flex().gap(px(6.)).children(fonts))
            .child(
                div()
                    .id("brand-uppercase")
                    .flex()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .child(row_label(i18n::t(K::BrandUppercase)))
                    .child(switch(uppercase))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set(Key::CaptionUppercase, &(!uppercase).to_string(), cx);
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(row_label(i18n::t(K::BrandAccent)))
                    .child(div().flex().gap(px(6.)).children(swatches)),
            )
            .child(
                div().flex().justify_end().child(
                    div()
                        .w(px(120.))
                        .text_size(px(13.))
                        .child(self.accent.clone()),
                ),
            )
            .children(
                self.accent_error
                    .then(|| error_line(i18n::t(K::BrandAccentInvalid).into())),
            )
    }

    fn logo_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.data.settings();
        let corner = settings.logo_corner;
        let has_logo = settings.logo.is_some();
        let name = settings
            .logo
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string());
        let drop = div()
            .id("brand-logo-drop")
            .min_h(px(64.))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(10.))
            .border(px(1.5))
            .border_dashed()
            .border_color(c(theme::LINE_DASHED))
            .flex()
            .items_center()
            .gap(px(10.))
            .drag_over::<ExternalPaths>(|style, _, _, _| {
                style.border_color(c(theme::PURPLE)).bg(c(theme::SELECT_BG))
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.drop_logo(paths, cx)));
        let drop = match (&self.logo, name) {
            (Some(logo), Some(name)) => drop
                .flex_col()
                .items_start()
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .w(px(64.))
                                .h(px(40.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(img(logo.image.clone()).max_w(px(64.)).max_h(px(40.))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(13.))
                                .text_color(c(theme::BODY))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(name),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            Button::new(
                                "brand-logo-change",
                                i18n::t(K::BrandLogoChange),
                                Kind::Outline,
                            )
                            .small()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_logo(window, cx)),
                            ),
                        )
                        .child(
                            Button::new(
                                "brand-logo-remove",
                                i18n::t(K::BrandLogoRemove),
                                Kind::Outline,
                            )
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.remove_logo(cx))),
                        ),
                ),
            _ => drop
                .flex_col()
                .justify_center()
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(c(theme::MUTED))
                        .child(i18n::t(K::BrandLogoDrop)),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            Button::new(
                                "brand-logo-choose",
                                i18n::t(K::BrandLogoChoose),
                                Kind::Outline,
                            )
                            .small()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_logo(window, cx)),
                            ),
                        )
                        .when(has_logo, |row| {
                            row.child(
                                Button::new(
                                    "brand-logo-remove",
                                    i18n::t(K::BrandLogoRemove),
                                    Kind::Outline,
                                )
                                .small()
                                .on_click(cx.listener(|this, _, _, cx| this.remove_logo(cx))),
                            )
                        }),
                ),
        };
        let corners = Corner::NAMES
            .iter()
            .filter_map(|name| Corner::parse(name))
            .enumerate()
            .map(|(i, choice_corner)| {
                choice(("brand-corner", i as u64), choice_corner == corner)
                    .flex_1()
                    .h(px(34.))
                    .text_size(px(12.))
                    .child(corner_label(choice_corner))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set(Key::LogoCorner, choice_corner.as_str(), cx);
                    }))
            });
        card()
            .child(card_title(i18n::t(K::BrandLogo)))
            .child(drop)
            .children(self.logo_error.clone().map(error_line))
            .child(row_label(i18n::t(K::BrandCorner)))
            .child(div().flex().gap(px(6.)).children(corners))
    }

    fn bubble_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let style = self.data.settings().bubble_style;
        let choices = BubbleStyle::NAMES
            .iter()
            .filter_map(|name| BubbleStyle::parse(name))
            .map(|option| {
                (
                    bubble_label(option),
                    option == style,
                    cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                        this.set(Key::BubbleStyle, option.as_str(), cx);
                    }),
                )
            })
            .collect::<Vec<_>>();
        card()
            .child(card_title(i18n::t(K::BrandBubble)))
            .child(note(i18n::t(K::BrandBubbleBody)))
            .child(segments("brand-bubble", choices.into_iter()))
    }

    fn end_card_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.data.settings();
        let on = !settings.end_card.is_empty();
        let seconds = settings.end_card_seconds;
        let stepper = |id: &'static str, label: &'static str, by: f64| {
            div()
                .id(id)
                .size(px(32.))
                .rounded(px(8.))
                .border_1()
                .border_color(c(theme::LINE_INPUT))
                .bg(c(theme::BG))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(c(theme::NAV_ACTIVE)))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.step_seconds(by, cx)))
        };
        card()
            .child(
                div()
                    .id("brand-end-card")
                    .flex()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .child(card_title(i18n::t(K::BrandEndCard)))
                    .child(switch(on))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_end_card(window, cx))),
            )
            .child(note(i18n::end_card_note(seconds)))
            .child(crate::components::label(i18n::t(K::BrandEndCardText)))
            .child(div().text_size(px(13.)).child(self.end_text.clone()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(row_label(i18n::t(K::BrandEndCardLength)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(stepper("brand-seconds-less", "−", -SECONDS_STEP))
                            .child(
                                div()
                                    .w(px(52.))
                                    .text_center()
                                    .text_size(px(13.))
                                    .font_features(theme::tabular())
                                    .child(i18n::card_seconds(seconds)),
                            )
                            .child(stepper("brand-seconds-more", "+", SECONDS_STEP)),
                    ),
            )
    }

    fn apply_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (pending, all) = match &self.targets {
            Some(targets) => (
                targets
                    .iter()
                    .filter(|t| t.status == ShortStatus::Pending)
                    .count(),
                targets.len(),
            ),
            None => (0, 0),
        };
        let count = match self.scope {
            Scope::Pending => pending,
            Scope::PendingAndApproved => all,
        };
        let scopes = [
            (Scope::Pending, K::BrandApplyPending, pending),
            (Scope::PendingAndApproved, K::BrandApplyApproved, all),
        ]
        .map(|(scope, key, n)| {
            (
                i18n::brand_choice(i18n::t(key), n),
                scope == self.scope,
                scope,
            )
        });
        let scopes = scopes
            .into_iter()
            .enumerate()
            .map(|(i, (text, on, scope))| {
                choice(("brand-scope", i as u64), on)
                    .h(px(34.))
                    .px(px(12.))
                    .text_size(px(12.))
                    .child(text)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.scope = scope;
                        cx.notify();
                    }))
            });
        let status = match &self.targets {
            None => Some(i18n::t(K::BrandApplyCounting)),
            Some(_) if count == 0 && self.notice.is_none() => Some(i18n::t(K::BrandApplyUpToDate)),
            Some(_) => None,
        };
        card()
            .child(card_title(i18n::t(K::BrandApply)))
            .child(note(i18n::t(K::BrandApplyBody)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .children(scopes)
                    .child(div().flex_1())
                    .child(
                        Button::new(
                            "brand-apply",
                            i18n::brand_apply_button(count),
                            Kind::Primary,
                        )
                        .small()
                        .disabled(count == 0)
                        .on_click(cx.listener(|this, _, _, cx| this.apply(cx))),
                    ),
            )
            .children(status.map(note))
            .children(self.notice.clone().map(|text| {
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.))
                            .line_height(px(19.))
                            .text_color(c(theme::BODY))
                            .child(text),
                    )
                    .children(self.applied.as_ref().filter(|k| !k.is_empty()).map(|_| {
                        Button::new("brand-undo", i18n::t(K::BrandUndo), Kind::Outline)
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.undo(cx)))
                    }))
            }))
    }

    fn preview(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.data.settings();
        let end_on = !settings.end_card.is_empty();
        let tab = if end_on { self.tab } else { Tab::Short };
        let width = px(PREVIEW_W);
        let height = px(PREVIEW_W * HEIGHT as f32 / WIDTH as f32);
        let tabs = [
            (Tab::Short, K::BrandPreviewShort),
            (Tab::EndCard, K::BrandPreviewEnd),
        ]
        .into_iter()
        .map(|(choice, key)| {
            let on = choice == tab;
            let enabled = choice == Tab::Short || end_on;
            div()
                .id(("brand-tab", choice as u64))
                .h(px(32.))
                .px(px(16.))
                .rounded(px(7.))
                .flex()
                .items_center()
                .text_size(px(12.))
                .text_color(c(if !enabled {
                    theme::DISABLED
                } else if on {
                    theme::TEXT
                } else {
                    theme::MUTED
                }))
                .when(on, |d| d.bg(c(theme::SEGMENT_ACTIVE)))
                .when(enabled, |d| d.cursor_pointer())
                .child(i18n::t(key))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if enabled {
                        this.tab = choice;
                        cx.notify();
                    }
                }))
        });
        let frame = div()
            .relative()
            .w(width)
            .h(height)
            .rounded(px(14.))
            .overflow_hidden();
        let frame = match (&self.sample, tab) {
            (_, Tab::EndCard) => frame
                .border_1()
                .border_color(c(theme::LINE_INPUT))
                .child(self.end_card_preview(width)),
            (Some(sample), Tab::Short) if sample.made_up => frame
                .border_1()
                .border_color(c(theme::LINE_INPUT))
                .child(Self::made_up_picture(sample, width))
                .child(div().absolute().inset_0().child(self.overlay(width))),
            (Some(_), Tab::Short) => frame.child(self.player.clone()),
            (None, Tab::Short) => frame
                .border_1()
                .border_color(c(theme::LINE_INPUT))
                .bg(c(theme::PLAYER_BG)),
        };
        let state = if end_on {
            i18n::end_card_on(settings.end_card_seconds)
        } else {
            i18n::t(K::BrandEndCardOff).to_string()
        };
        div()
            .w(px(360.))
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(c(theme::LINE))
            .bg(c(theme::SIDEBAR))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .p(px(3.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(c(theme::LINE_INPUT))
                    .bg(c(theme::FIELD))
                    .children(tabs),
            )
            .child(frame)
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(c(theme::MUTED))
                    .child(state),
            )
            .children(self.sample.as_ref().filter(|s| s.made_up).map(|_| {
                div()
                    .px(px(24.))
                    .text_center()
                    .text_size(px(12.))
                    .text_color(c(theme::FAINT))
                    .child(i18n::t(K::BrandSampleNone))
            }))
    }
}

impl Render for BrandScreen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let grid = div()
            .flex()
            .gap(px(14.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(self.captions_card(cx))
                    .child(self.bubble_card(cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(self.logo_card(cx))
                    .child(self.end_card_card(cx)),
            );
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .child(
                div()
                    .id("brand-main")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .px(px(32.))
                    .py(px(28.))
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(super::heading(i18n::t(K::NavBrand)))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .text_color(c(theme::TEXT_DIM))
                                    .child(i18n::t(K::BrandIntro)),
                            ),
                    )
                    .children(self.error.clone().map(error_line))
                    .child(grid)
                    .child(self.apply_card(cx)),
            )
            .child(self.preview(cx))
    }
}

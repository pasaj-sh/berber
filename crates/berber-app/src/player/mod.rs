//! A vertical video player: a rendered short as it is, or the source video across the
//! short's ranges, decoded at the size it is shown.

mod decoder;

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use berber_core::Paths;
use gpui::{
    AnyElement, App, Bounds, Context, Image, ImageFormat, MouseButton, MouseDownEvent, ObjectFit,
    Pixels, RenderImage, Task, Window, canvas, div, img, prelude::*, px, relative,
};

pub use decoder::locate;
use decoder::{Decoder, Picture, Request, VideoInfo};

use crate::components::button::{Button, Kind};
use crate::format::seconds;
use crate::i18n::{self, K};
use crate::theme::{self, c};

static PLAY: LazyLock<Arc<Image>> =
    LazyLock::new(|| icon(r##"<path d="M16 10v44l36-22z" fill="#FFFFFF"/>"##));
static PAUSE: LazyLock<Arc<Image>> = LazyLock::new(|| {
    icon(
        r##"<rect x="14" y="10" width="12" height="44" rx="2" fill="#FFFFFF"/><rect x="38" y="10" width="12" height="44" rx="2" fill="#FFFFFF"/>"##,
    )
});

static SOUND: LazyLock<Arc<Image>> = LazyLock::new(|| {
    icon(
        r##"<path d="M8 24h10l14-12v40L18 40H8z" fill="#B8B8C0"/><path d="M40 22c4 3 6 6 6 10s-2 7-6 10M46 14c7 5 10 11 10 18s-3 13-10 18" stroke="#B8B8C0" stroke-width="4" fill="none" stroke-linecap="round"/>"##,
    )
});
static MUTED: LazyLock<Arc<Image>> = LazyLock::new(|| {
    icon(
        r##"<path d="M8 24h10l14-12v40L18 40H8z" fill="#FF8A8A"/><path d="M40 24l16 16M56 24L40 40" stroke="#FF8A8A" stroke-width="4" stroke-linecap="round"/>"##,
    )
});

/// The level sound starts at: loud enough to follow, quiet enough not to startle.
const START_VOLUME: f32 = 0.5;
const VOLUME_STEPS: usize = 5;

fn icon(body: &str) -> Arc<Image> {
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64">{body}</svg>"#
    );
    Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))
}

/// `BERBER_DEBUG_PLAYER=1` prints what the player draws each second.
fn debugging() -> bool {
    std::env::var_os("BERBER_DEBUG_PLAYER").is_some_and(|v| v != "0")
}

pub enum Media {
    /// A finished short, played whole.
    Rendered(PathBuf),
    /// The stream's video, played across the short's ranges.
    Source(PathBuf),
    /// The stream's video across the short's ranges, put together from pieces; each set of
    /// pieces from where it starts on the short's clock.
    Framed(PathBuf, Vec<(f64, Vec<Piece>)>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    /// `(x, y, w, h)` in pixels of the source.
    pub crop: (u32, u32, u32, u32),
    /// `(x, y, w, h)` as shares of the frame's width and height.
    pub at: (f64, f64, f64, f64),
    pub blur: bool,
    pub round: bool,
}

struct RoundCut {
    /// The picture it was cut from, by address.
    from: usize,
    crop: (u32, u32, u32, u32),
    image: Arc<RenderImage>,
}

/// The longest sides a source is decoded at when pieces of it are drawn; pieces are cut out
/// of it while drawing, so moving them never restarts ffmpeg.
const FRAMED_MAX: (f64, f64) = (1280.0, 720.0);
const RESIZE_SETTLE: Duration = Duration::from_millis(150);

/// Drawn over the picture: given where the timeline is, whether it is playing and how wide the
/// picture is.
pub type Overlay = Rc<dyn Fn(f64, bool, Pixels, &mut Window, &mut App) -> AnyElement>;

struct Segment {
    /// Where the segment starts on the player's timeline.
    offset: f64,
    start: f64,
    end: f64,
}

struct Open {
    decoder: Decoder,
    segment: usize,
    size: (u32, u32),
    first_frame: bool,
}

pub struct Player {
    paths: Paths,
    /// Looked up again for each video, as berber may download it after the player is made.
    ffmpeg: PathBuf,
    path: Option<PathBuf>,
    info: Option<VideoInfo>,
    picture: Picture,
    /// Draws the looks' pieces cut from the whole source picture.
    framed: bool,
    /// A small copy of a recent picture, drawn stretched where the render blurs.
    small: Option<Arc<RenderImage>>,
    round: Option<RoundCut>,
    /// A size the picture should be decoded at, and since when.
    resizing: Option<((u32, u32), Instant)>,
    /// Plays parts of a longer video rather than a whole one.
    ranged: bool,
    /// Says the source is shown because there is no render yet.
    source_note: bool,
    compact: Option<(Pixels, Pixels)>,
    /// A picture to look at, `compact` wide, with no controls.
    still: bool,
    overlay: Option<Overlay>,
    segments: Vec<Segment>,
    ranges: Vec<(f64, f64)>,
    looks: Vec<(f64, Vec<Piece>)>,
    /// Where the short's parts meet, as shares of the timeline.
    cuts: Vec<f64>,
    total: f64,
    open: Option<Open>,
    /// Open at this timeline position on the next draw.
    reopen_at: Option<f64>,
    image: Option<Arc<RenderImage>>,
    position: f64,
    playing: bool,
    error: Option<String>,
    redraw: Option<Task<()>>,
    stats: Option<Stats>,
    bar: Rc<Cell<Option<Bounds<Pixels>>>>,
    level: f32,
    muted: bool,
    /// The gain the sound is played at, shared with the decoder.
    volume: Arc<AtomicU32>,
}

#[derive(Default)]
struct Second {
    draws: u32,
    shown: u32,
    skipped: u32,
    drift_ms_sum: f64,
    drift_ms_max: f64,
}

struct Stats {
    second: Second,
    started: Instant,
    shown: u64,
    skipped: u64,
    worst_drift_ms: f64,
}

fn framed_size(info: &VideoInfo) -> (u32, u32) {
    let (w, h) = (f64::from(info.width), f64::from(info.height));
    let scale = (FRAMED_MAX.0 / w).min(FRAMED_MAX.1 / h).min(1.0);
    let even = |v: f64| ((v * scale / 2.0).round() as u32 * 2).max(2);
    (even(w), even(h))
}

impl Player {
    pub fn new(paths: Paths) -> Self {
        let debug = debugging();
        Self {
            paths,
            ffmpeg: PathBuf::new(),
            path: None,
            info: None,
            picture: Picture::Fill,
            framed: false,
            small: None,
            round: None,
            resizing: None,
            ranged: false,
            source_note: false,
            compact: None,
            still: false,
            overlay: None,
            segments: Vec::new(),
            ranges: Vec::new(),
            looks: Vec::new(),
            cuts: Vec::new(),
            total: 0.0,
            open: None,
            reopen_at: None,
            image: None,
            position: 0.0,
            playing: false,
            error: None,
            redraw: None,
            stats: debug.then(|| Stats {
                second: Second::default(),
                started: Instant::now(),
                shown: 0,
                skipped: 0,
                worst_drift_ms: 0.0,
            }),
            bar: Rc::default(),
            level: START_VOLUME,
            muted: false,
            volume: Arc::new(AtomicU32::new(START_VOLUME.to_bits())),
        }
    }

    /// Shows `media` paused on its first picture; `ranges` are the parts of the stream the
    /// short is made of.
    pub fn load(&mut self, media: Media, ranges: &[(f64, f64)], cx: &mut Context<Self>) {
        self.unload(cx);
        let (path, picture, source_note) = match media {
            Media::Rendered(path) => (path, Picture::Fill, false),
            Media::Source(path) => (path, Picture::Letterbox, true),
            Media::Framed(path, looks) => {
                self.looks = looks;
                (path, Picture::Fill, false)
            }
        };
        self.framed = !self.looks.is_empty();
        let letterbox = picture != Picture::Fill || self.framed;
        let (ffmpeg, ffprobe) = locate(&self.paths);
        self.ffmpeg = ffmpeg;
        let info = match decoder::probe(&ffprobe, &path) {
            Ok(info) => info,
            Err(e) => {
                eprintln!("could not open {}: {e:#}", path.display());
                self.error = Some(i18n::t(K::PlayerFailed).into());
                cx.notify();
                return;
            }
        };
        self.ranged = letterbox;
        self.place(ranges, info.duration);
        if self.stats.is_some() {
            eprintln!(
                "playing {} ({}x{} @ {:.2} fps, {:.1} s, sound: {}, {})",
                path.display(),
                info.width,
                info.height,
                info.fps,
                self.total,
                if info.has_audio { "yes" } else { "no" },
                if letterbox {
                    "source ranges"
                } else {
                    "rendered"
                },
            );
        }
        self.path = Some(path);
        self.info = Some(info);
        self.picture = picture;
        self.source_note = source_note;
        self.playing = false;
        self.reopen_at = Some(0.0);
        cx.notify();
    }

    fn place(&mut self, ranges: &[(f64, f64)], duration: f64) {
        self.ranges = ranges.to_vec();
        let lengths: Vec<f64> = ranges.iter().map(|(a, b)| (b - a).max(0.0)).collect();
        let parts: f64 = lengths.iter().sum();
        self.segments = if self.ranged {
            let mut offset = 0.0;
            let mut segments = Vec::new();
            for &(start, end) in ranges {
                segments.push(Segment { offset, start, end });
                offset += end - start;
            }
            segments
        } else {
            vec![Segment {
                offset: 0.0,
                start: 0.0,
                end: duration,
            }]
        };
        self.total = self
            .segments
            .last()
            .map_or(0.0, |s| s.offset + s.end - s.start);
        self.cuts = if parts > 0.0 {
            lengths
                .iter()
                .scan(0.0, |at, len| {
                    *at += len;
                    Some(*at / parts)
                })
                .take(lengths.len().saturating_sub(1))
                .collect()
        } else {
            Vec::new()
        };
    }

    /// Plays other parts of the same video, from `at` on the new timeline.
    pub fn set_ranges(&mut self, ranges: &[(f64, f64)], at: f64, cx: &mut Context<Self>) {
        let Some(info) = &self.info else { return };
        if !self.ranged {
            return;
        }
        let duration = info.duration;
        self.place(ranges, duration);
        self.open = None;
        self.position = at.clamp(0.0, (self.total - 0.1).max(0.0));
        self.reopen_at = Some(self.position);
        cx.notify();
    }

    /// `reserve` shorter than the window and at most `width` wide, with only a play button and
    /// the time under it.
    pub fn compact(&mut self, reserve: Pixels, width: Pixels) {
        self.compact = Some((reserve, width));
    }

    pub fn still(&mut self, width: Pixels) {
        self.compact = Some((px(0.), width));
        self.still = true;
    }

    pub fn set_looks(&mut self, looks: Vec<(f64, Vec<Piece>)>, cx: &mut Context<Self>) {
        if self.framed && looks != self.looks {
            self.looks = looks;
            cx.notify();
        }
    }

    /// The whole source picture shown last, when pieces are cut from it.
    pub fn frame(&self) -> Option<Arc<RenderImage>> {
        self.framed.then(|| self.image.clone()).flatten()
    }

    pub fn set_overlay(&mut self, overlay: Option<Overlay>) {
        self.overlay = overlay;
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn unload(&mut self, cx: &mut Context<Self>) {
        self.report_totals();
        self.open = None;
        self.path = None;
        self.info = None;
        self.segments.clear();
        self.looks.clear();
        self.framed = false;
        self.small = None;
        self.round = None;
        self.resizing = None;
        self.cuts.clear();
        self.total = 0.0;
        self.reopen_at = None;
        self.image = None;
        self.position = 0.0;
        self.playing = false;
        self.error = None;
        self.redraw = None;
        cx.notify();
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.path.is_none() {
            return;
        }
        if !self.playing && self.open.is_none() && self.reopen_at.is_none() {
            // Played to the end: start over.
            self.reopen_at = Some(0.0);
        }
        self.playing = !self.playing;
        if let Some(open) = &mut self.open {
            open.decoder.set_paused(!self.playing);
        }
        cx.notify();
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        if self.playing {
            self.toggle(cx);
        }
    }

    pub fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.muted = !self.muted;
        self.apply_volume();
        cx.notify();
    }

    fn set_level(&mut self, level: f32, cx: &mut Context<Self>) {
        self.level = level.clamp(0.0, 1.0);
        self.muted = self.level == 0.0;
        self.apply_volume();
        cx.notify();
    }

    fn apply_volume(&self) {
        let gain = if self.muted { 0.0 } else { self.level };
        self.volume.store(gain.to_bits(), Ordering::Relaxed);
    }

    pub fn seek_by(&mut self, delta: f64, cx: &mut Context<Self>) {
        self.seek_to(self.now() + delta, cx);
    }

    pub fn seek_to(&mut self, at: f64, cx: &mut Context<Self>) {
        if self.path.is_none() {
            return;
        }
        let at = at.clamp(0.0, (self.total - 0.1).max(0.0));
        self.open = None;
        self.position = at;
        self.reopen_at = Some(at);
        cx.notify();
    }

    pub fn now(&self) -> f64 {
        match &self.open {
            Some(open) if !open.first_frame => {
                let segment = &self.segments[open.segment];
                let at = open.decoder.clock.now().clamp(segment.start, segment.end);
                segment.offset + at - segment.start
            }
            _ => self.position,
        }
    }

    fn segment_at(&self, at: f64) -> usize {
        self.segments
            .iter()
            .rposition(|s| s.offset <= at)
            .unwrap_or(0)
    }

    fn open_at(&mut self, at: f64, size: (u32, u32)) {
        let (Some(path), Some(info)) = (&self.path, &self.info) else {
            return;
        };
        let index = self.segment_at(at);
        let segment = &self.segments[index];
        let start = segment.start + (at - segment.offset);
        let request = Request {
            path,
            info,
            start,
            end: segment.end,
            size,
            picture: self.picture,
            paused: !self.playing,
            volume: self.volume.clone(),
            small: self.framed,
        };
        match Decoder::open(&self.ffmpeg, request) {
            Ok(decoder) => {
                self.open = Some(Open {
                    decoder,
                    segment: index,
                    size,
                    first_frame: true,
                });
                self.position = at;
            }
            Err(e) => {
                eprintln!("could not play {}: {e:#}", path.display());
                self.error = Some(i18n::t(K::PlayerFailed).into());
                self.playing = false;
            }
        }
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        let segment = &self.segments[open.segment];
        let (frame, skipped) = open.decoder.take_due_frame();
        let mut shown = false;
        if let Some(frame) = frame {
            shown = true;
            open.first_frame = false;
            if let Some(stats) = &mut self.stats {
                let drift_ms = (frame.pts - open.decoder.clock.now()) * 1000.0;
                stats.second.shown += 1;
                stats.second.drift_ms_sum += drift_ms;
                stats.second.drift_ms_max = stats.second.drift_ms_max.max(drift_ms.abs());
            }
            self.position = segment.offset + (frame.pts - segment.start);
            if let Some(small) = frame.small
                && let Some(old) = self.small.replace(small)
            {
                cx.drop_image(old, Some(window));
            }
            // Free the previous picture's texture; GPUI drops it once no frame uses it.
            if let Some(old) = self.image.replace(frame.image) {
                cx.drop_image(old, Some(window));
            }
        }
        if let Some(stats) = &mut self.stats {
            stats.second.draws += 1;
            stats.second.skipped += skipped;
            if stats.started.elapsed().as_secs_f64() >= 1.0 {
                let s = std::mem::take(&mut stats.second);
                if self.playing {
                    let avg = if s.shown > 0 {
                        s.drift_ms_sum / s.shown as f64
                    } else {
                        0.0
                    };
                    eprintln!(
                        "t={:5.1}s  drawn {:3}/s  shown {:2}/s  skipped {}  drift avg {:+.0} ms max {:.0} ms  sound underruns {}",
                        self.position,
                        s.draws,
                        s.shown,
                        s.skipped,
                        avg,
                        s.drift_ms_max,
                        open.decoder
                            .counters
                            .audio_underruns
                            .load(Ordering::Relaxed),
                    );
                    stats.shown += s.shown as u64;
                    stats.skipped += s.skipped as u64;
                    stats.worst_drift_ms = stats.worst_drift_ms.max(s.drift_ms_max);
                }
                stats.started = Instant::now();
            }
        }
        if self.playing && !shown && open.decoder.finished() {
            let next = open.segment + 1;
            let size = open.size;
            self.open = None;
            if next < self.segments.len() {
                self.open_at(self.segments[next].offset, size);
            } else {
                self.playing = false;
                self.position = self.total;
                self.report_totals();
            }
        }
    }

    fn report_totals(&mut self) {
        if let Some(stats) = &mut self.stats
            && stats.shown > 0
        {
            eprintln!(
                "done: shown {} pictures, skipped {}, worst drift {:.0} ms",
                stats.shown, stats.skipped, stats.worst_drift_ms
            );
            stats.shown = 0;
            stats.skipped = 0;
            stats.worst_drift_ms = 0.0;
        }
    }

    /// The picture's box for a window this big: as tall as fits, 9:16.
    fn box_size(&self, window: &Window) -> (Pixels, Pixels) {
        let height = match self.compact {
            Some((reserve, width)) => (window.viewport_size().height - reserve)
                .clamp(px(240.), px(960.))
                .min(width * 16. / 9.),
            None => (window.viewport_size().height - px(340.)).clamp(px(320.), px(960.)),
        };
        let height = height.round();
        ((height * 9. / 16.).round(), height)
    }

    /// Decodes the picture again once the window has kept a new size for a moment, without
    /// touching the sound.
    fn follow_size(&mut self, size: (u32, u32), window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            self.resizing = None;
            return;
        };
        if open.size == size {
            self.resizing = None;
            return;
        }
        match self.resizing {
            Some((wanted, since)) if wanted == size && since.elapsed() >= RESIZE_SETTLE => {}
            Some((wanted, _)) if wanted == size => return,
            _ => {
                self.resizing = Some((size, Instant::now()));
                cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(RESIZE_SETTLE).await;
                    this.update(cx, |_, cx| cx.notify()).ok();
                })
                .detach();
                return;
            }
        }
        self.resizing = None;
        let (Some(path), Some(info), Some(open)) = (&self.path, &self.info, &mut self.open) else {
            return;
        };
        let segment = &self.segments[open.segment];
        let request = Request {
            path,
            info,
            start: segment.start,
            end: segment.end,
            size,
            picture: self.picture,
            paused: !self.playing,
            volume: self.volume.clone(),
            small: self.framed,
        };
        match open.decoder.resize(&self.ffmpeg, request) {
            Ok(()) => {
                open.size = size;
                open.first_frame = true;
            }
            Err(e) => {
                eprintln!("could not play {}: {e:#}", path.display());
                self.reopen_at = Some(self.now());
                self.open = None;
            }
        }
    }

    fn draw_pieces(
        &mut self,
        width: Pixels,
        height: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (Some(image), Some(info)) = (self.image.clone(), &self.info) else {
            return Vec::new();
        };
        let now = self.now();
        let Some((_, pieces)) = self.looks.iter().rev().find(|(at, _)| *at <= now + 1e-6) else {
            return Vec::new();
        };
        let (source_w, source_h) = (info.width as f32, info.height as f32);
        let (width, height) = (f32::from(width), f32::from(height));
        let mut drawn = Vec::new();
        let mut round = None;
        for piece in pieces.clone() {
            let (cx0, cy0, cw, ch) = piece.crop;
            let (x, y, w, h) = piece.at;
            let (left, top) = (x as f32 * width, y as f32 * height);
            let (pw, ph) = (w as f32 * width, h as f32 * height);
            let place = div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(pw))
                .h(px(ph))
                .overflow_hidden();
            if piece.round {
                round = Some(piece.crop);
                if let Some(cut) = self.cut_round(&image, piece.crop, window, cx) {
                    drawn.push(
                        place
                            .child(
                                img(cut)
                                    .size_full()
                                    .rounded_full()
                                    .object_fit(ObjectFit::Fill),
                            )
                            .into_any_element(),
                    );
                }
                continue;
            }
            let (sx, sy) = (pw / cw.max(1) as f32, ph / ch.max(1) as f32);
            let shown = match (&self.small, piece.blur) {
                (Some(small), true) => small.clone(),
                _ => image.clone(),
            };
            drawn.push(
                place
                    .child(
                        img(shown)
                            .absolute()
                            .left(px(-(cx0 as f32) * sx))
                            .top(px(-(cy0 as f32) * sy))
                            .w(px(source_w * sx))
                            .h(px(source_h * sy))
                            .object_fit(ObjectFit::Fill),
                    )
                    .when(piece.blur, |d| {
                        d.child(div().absolute().inset_0().bg(theme::ca(0x00000040)))
                    })
                    .into_any_element(),
            );
        }
        if round.is_none()
            && let Some(old) = self.round.take()
        {
            cx.drop_image(old.image, Some(window));
        }
        drawn
    }

    /// The round piece's crop copied out of `image`, kept until the picture or the crop
    /// changes, since a drawn image cannot be clipped to a circle.
    fn cut_round(
        &mut self,
        image: &Arc<RenderImage>,
        crop: (u32, u32, u32, u32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        let key = Arc::as_ptr(image) as usize;
        if let Some(cut) = &self.round
            && cut.from == key
            && cut.crop == crop
        {
            return Some(cut.image.clone());
        }
        let info = self.info.as_ref()?;
        let size = image.size(0);
        let (fw, fh) = (size.width.0 as u32, size.height.0 as u32);
        let (sx, sy) = (
            fw as f64 / info.width as f64,
            fh as f64 / info.height as f64,
        );
        let (x, y, w, h) = crop;
        let x0 = ((x as f64 * sx) as u32).min(fw.saturating_sub(1));
        let y0 = ((y as f64 * sy) as u32).min(fh.saturating_sub(1));
        let w = ((w as f64 * sx).round() as u32).clamp(1, fw - x0);
        let h = ((h as f64 * sy).round() as u32).clamp(1, fh - y0);
        let bytes = image.as_bytes(0)?;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for row in y0..y0 + h {
            let at = ((row * fw + x0) * 4) as usize;
            out.extend_from_slice(&bytes[at..at + (w * 4) as usize]);
        }
        let cut = Arc::new(RenderImage::new([image::Frame::new(
            image::RgbaImage::from_raw(w, h, out)?,
        )]));
        let kept = RoundCut {
            from: key,
            crop,
            image: cut.clone(),
        };
        if let Some(old) = self.round.replace(kept) {
            cx.drop_image(old.image, Some(window));
        }
        Some(cut)
    }

    fn device_size(window: &Window, width: Pixels, height: Pixels) -> (u32, u32) {
        let scale = window.scale_factor();
        let even = |v: Pixels| ((f32::from(v) * scale / 2.).round() as u32 * 2).max(2);
        (even(width), even(height))
    }

    fn on_bar_down(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(bounds) = self.bar.get() else { return };
        let share = ((event.position.x - bounds.left()) / bounds.size.width).clamp(0., 1.);
        self.seek_to(share as f64 * self.total, cx);
    }

    fn controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let icon = if self.playing {
            PAUSE.clone()
        } else {
            PLAY.clone()
        };
        div()
            .w_full()
            .max_w(px(560.))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .id("play")
                    .size(px(44.))
                    .flex_none()
                    .rounded_full()
                    .bg(c(theme::PURPLE))
                    .hover(|s| s.bg(c(0xA066FF)))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(img(icon).size(px(16.)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
            )
            .child(
                div()
                    .font_features(theme::tabular())
                    .text_color(c(theme::TEXT_DIM))
                    .text_size(px(13.))
                    .child(format!("{} / {}", seconds(self.now()), seconds(self.total))),
            )
            .child(div().flex_1())
            .child(self.volume_control(cx))
            .child(
                Button::new("back", i18n::t(K::Back5), Kind::Outline)
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| this.seek_by(-5.0, cx))),
            )
            .child(
                Button::new("forward", i18n::t(K::Forward5), Kind::Outline)
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| this.seek_by(5.0, cx))),
            )
    }

    fn small_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let icon = if self.playing {
            PAUSE.clone()
        } else {
            PLAY.clone()
        };
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .id("play")
                    .size(px(40.))
                    .flex_none()
                    .rounded_full()
                    .bg(c(theme::PURPLE))
                    .hover(|s| s.bg(c(0xA066FF)))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(img(icon).size(px(14.)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
            )
            .child(
                div()
                    .font_features(theme::tabular())
                    .text_color(c(theme::TEXT_DIM))
                    .text_size(px(13.))
                    .child(format!(
                        "{} / {}",
                        crate::format::tenths(self.now()),
                        crate::format::tenths(self.total)
                    )),
            )
            .child(self.volume_control(cx))
    }

    fn volume_control(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let icon = if self.muted {
            MUTED.clone()
        } else {
            SOUND.clone()
        };
        let lit = if self.muted {
            0
        } else {
            (self.level * VOLUME_STEPS as f32).round() as usize
        };
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .id("mute")
                    .size(px(32.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(theme::NAV_ACTIVE)))
                    .child(img(icon).size(px(18.)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
            )
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(2.))
                    .children((1..=VOLUME_STEPS).map(|step| {
                        let level = step as f32 / VOLUME_STEPS as f32;
                        div()
                            .id(("volume", step as u64))
                            .w(px(6.))
                            .h(px(6. + 3. * step as f32))
                            .rounded(px(1.))
                            .cursor_pointer()
                            .bg(c(if step <= lit {
                                theme::PURPLE_SOFT
                            } else {
                                0x3A3A44
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| this.set_level(level, cx)))
                    })),
            )
    }

    fn bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let played = if self.total > 0.0 {
            (self.now() / self.total).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let bounds = self.bar.clone();
        let mut edges = vec![0.0];
        edges.extend(self.cuts.iter().copied());
        edges.push(1.0);
        let parts = edges.windows(2).map(|w| (w[0] as f32, w[1] as f32));
        div()
            .id("seek")
            .relative()
            .w_full()
            .h(px(48.))
            .rounded(px(8.))
            .bg(c(theme::TRACK))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_bar_down))
            .child(
                canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .children(parts.enumerate().map(move |(i, (from, to))| {
                let fill = ((played - from) / (to - from).max(1e-6)).clamp(0., 1.);
                div()
                    .absolute()
                    .top(px(14.))
                    .bottom(px(14.))
                    .left(relative(from))
                    .w(relative(to - from))
                    .px(px(if i == 0 { 0. } else { 2. }))
                    .child(
                        div()
                            .size_full()
                            .rounded(px(3.))
                            .bg(c(0x3A3A44))
                            .overflow_hidden()
                            .child(div().h_full().w(relative(fill)).bg(c(theme::PURPLE))),
                    )
            }))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(played))
                    .w(px(2.))
                    .bg(c(theme::GREEN)),
            )
    }
}

impl Render for Player {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (width, height) = self.box_size(window);
        let size = match (&self.info, self.framed) {
            (Some(info), true) => framed_size(info),
            _ => Self::device_size(window, width, height),
        };
        self.follow_size(size, window, cx);
        if let Some(at) = self.reopen_at.take() {
            self.open_at(at, size);
        }
        let waiting = self.open.as_ref().is_some_and(|open| open.first_frame);
        self.tick(window, cx);
        self.redraw = match &mut self.open {
            Some(open) if self.playing || waiting => {
                // Redraw when the next frame is due instead of on every vsync.
                let wait = if self.playing {
                    open.decoder.next_due_in()
                } else if !open.first_frame {
                    // Views drawn before the player, like the framing editor's source, get the
                    // picture that just arrived on one more draw.
                    Duration::ZERO
                } else {
                    Duration::from_millis(10)
                };
                Some(cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    this.update(cx, |_, cx| cx.notify()).ok();
                }))
            }
            _ => None,
        };

        let paused = !self.still && !self.playing && self.path.is_some() && self.error.is_none();
        let picture = div()
            .id("picture")
            .relative()
            .when(!self.still, |picture| {
                picture
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx)))
            })
            .w(width)
            .h(height)
            .flex_none()
            .rounded(px(14.))
            .overflow_hidden()
            .bg(c(theme::PLAYER_BG))
            .border_1()
            .border_color(c(theme::LINE_INPUT))
            .children(if self.framed {
                self.draw_pieces(width, height, window, cx)
            } else {
                self.image
                    .clone()
                    .map(|image| {
                        img(image)
                            .size_full()
                            .object_fit(ObjectFit::Fill)
                            .into_any_element()
                    })
                    .into_iter()
                    .collect()
            })
            .children(paused.then(|| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px(72.))
                            .rounded_full()
                            .bg(theme::ca(0x9146FFE6))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(img(PLAY.clone()).size(px(26.))),
                    )
            }))
            .children(self.overlay.clone().map(|overlay| {
                let now = self.now();
                div()
                    .absolute()
                    .inset_0()
                    .child(overlay(now, self.playing, width, window, cx))
            }))
            .children(self.source_note.then(|| {
                div()
                    .absolute()
                    .bottom(px(10.))
                    .left(px(10.))
                    .right(px(10.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .bg(theme::ca(0x0E0E10DD))
                    .text_size(px(11.5))
                    .text_color(c(theme::TEXT_DIM))
                    .child(i18n::t(K::PreviewSource))
            }))
            .children(self.error.clone().map(|error| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(c(theme::RED_SOFT))
                    .text_size(px(13.))
                    .child(error)
            }));

        if self.still {
            return div().child(picture);
        }
        if self.compact.is_some() {
            return div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(12.))
                .child(picture)
                .child(self.small_controls(cx));
        }
        div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.))
            .child(picture)
            .child(self.controls(cx))
            .child(div().w_full().max_w(px(560.)).child(self.bar(cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_never_split_the_decoding() {
        let mut player = Player::new(Paths::portable("unused"));
        player.ranged = true;
        player.looks = vec![(0.0, Vec::new()), (16.0, Vec::new()), (40.0, Vec::new())];
        player.place(&[(100.0, 130.0), (200.0, 220.0)], 300.0);
        let parts: Vec<(f64, f64, f64)> = player
            .segments
            .iter()
            .map(|s| (s.offset, s.start, s.end))
            .collect();
        assert_eq!(parts, vec![(0.0, 100.0, 130.0), (30.0, 200.0, 220.0)]);
        assert_eq!(player.total, 50.0);
    }

    #[test]
    fn pieces_come_from_a_picture_no_bigger_than_the_source() {
        let info = |width, height| VideoInfo {
            width,
            height,
            fps: 60.0,
            duration: 1.0,
            has_audio: false,
        };
        assert_eq!(framed_size(&info(1920, 1080)), (1280, 720));
        assert_eq!(framed_size(&info(2560, 1440)), (1280, 720));
        assert_eq!(framed_size(&info(1280, 1024)), (900, 720));
        assert_eq!(framed_size(&info(854, 480)), (854, 480));
    }
}

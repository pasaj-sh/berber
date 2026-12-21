//! The edit list: everything a short's render is made from besides the video, kept as
//! `shorts/<number>/edit.json`. Berber writes one from the short when there is none; after
//! that it is the user's, and a render reads nothing else.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::captions::{self, Cue, Stitch};
use crate::framing::{Activity, CamKind, CropBox, Framing, Layout};
use crate::moments::Ranges;
use crate::settings::{Profile, Settings};
use crate::store::Short;
use crate::transcript::Segment;
use crate::{Error, Result};

pub const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Edit {
    pub version: u32,
    /// The video the short is cut from.
    pub source: PathBuf,
    /// The parts of the video shown, `(start, end)` seconds, in order.
    pub ranges: Ranges,
    pub layout: Layout,
    /// The part of the screen shown, in pixels of the source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<CropBox>,
    /// The part of the picture showing the streamer, in pixels of the source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<CropBox>,
    #[serde(default, skip_serializing_if = "Placement::is_empty")]
    pub placement: Placement,
    /// Later stretches of the short framed another way, in order; the fields above frame it
    /// until the first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<Section>,
    pub captions: Captions,
    /// A line of text at the top for the first seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook: Option<Hook>,
    /// The viewer message the short answers, shown as a chat bubble.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<Bubble>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<Logo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_card: Option<EndCard>,
    /// Mask swear words in every text on screen.
    pub censor: bool,
}

/// A rectangle of the 1080x1920 frame, in its pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spot {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Where the camera and the screen go on the frame instead of where the layout puts them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placement {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<Spot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<Spot>,
}

impl Placement {
    pub fn is_empty(&self) -> bool {
        self.camera.is_none() && self.screen.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Look {
    pub layout: Layout,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<CropBox>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<CropBox>,
    #[serde(default, skip_serializing_if = "Placement::is_empty")]
    pub placement: Placement,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Section {
    /// Where it starts on the short's clock; it lasts until the next one.
    pub at: f64,
    #[serde(flatten)]
    pub look: Look,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Captions {
    pub position: Position,
    /// Like a cue's own `y`, for every cue that has no place of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    pub size: Size,
    pub highlight: Highlight,
    pub style: BrandKit,
    /// Whisper's code for the language they are in; decides how letters are uppercased.
    #[serde(default)]
    pub language: String,
    /// Times are on the short's clock.
    pub cues: Vec<Cue>,
}

/// How a channel's shorts look.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrandKit {
    pub font: Font,
    pub uppercase: bool,
    /// `#RRGGBB`: the word being said.
    pub accent: String,
}

impl BrandKit {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            font: settings.caption_font,
            uppercase: settings.caption_uppercase,
            accent: settings.caption_accent.clone(),
        }
    }
}

impl Default for BrandKit {
    fn default() -> Self {
        Self {
            font: Font::Inter,
            uppercase: false,
            accent: "#FFE500".into(),
        }
    }
}

text_enum! {
    pub enum Font {
        Inter => "inter",
        Bricolage => "bricolage",
    }
}

text_enum! {
    pub enum Position {
        Top => "top",
        Middle => "middle",
        Bottom => "bottom",
    }
}

/// The highest and lowest a dragged cue's middle may go, as shares of the frame's height.
pub const MIN_Y: f64 = 0.04;
pub const MAX_Y: f64 = 0.96;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Place {
    Preset(Position),
    Free(f64),
}

impl Captions {
    pub fn place_of(&self, cue: &Cue) -> Place {
        match (cue.y, cue.position, self.y) {
            (Some(y), _, _) => Place::Free(y),
            (None, Some(position), _) => Place::Preset(position),
            (None, None, Some(y)) => Place::Free(y),
            (None, None, None) => Place::Preset(self.position),
        }
    }
}

text_enum! {
    pub enum Size {
        Small => "small",
        Medium => "medium",
        Large => "large",
    }
}

text_enum! {
    pub enum Highlight {
        /// The word being said in the accent color.
        Color => "color",
        /// The whole cue in one color.
        Off => "none",
    }
}

text_enum! {
    pub enum BubbleStyle {
        Twitch => "twitch",
        Kick => "kick",
        Plain => "plain",
    }
}

text_enum! {
    pub enum Corner {
        TopLeft => "top_left",
        TopRight => "top_right",
        BottomLeft => "bottom_left",
        BottomRight => "bottom_right",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hook {
    pub text: String,
    pub seconds: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bubble {
    pub user: String,
    /// `#RRGGBB`, the name color the user picked in chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    pub text: String,
    pub style: BubbleStyle,
    /// When it appears, in seconds of the short.
    pub at: f64,
    pub seconds: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Logo {
    /// A PNG, ideally with transparency.
    pub path: PathBuf,
    pub corner: Corner,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EndCard {
    pub text: String,
    pub seconds: f64,
}

impl Logo {
    pub fn from_settings(settings: &Settings) -> Option<Self> {
        settings.logo.as_ref().map(|path| Self {
            path: path.clone(),
            corner: settings.logo_corner,
        })
    }
}

impl EndCard {
    pub fn from_settings(settings: &Settings) -> Option<Self> {
        (!settings.end_card.is_empty()).then(|| Self {
            text: settings.end_card.clone(),
            seconds: settings.end_card_seconds,
        })
    }
}

impl Edit {
    pub fn read(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(Error::io(path))?;
        let parse_error = |source| Error::EditFile {
            path: path.to_path_buf(),
            source,
        };
        let value: serde_json::Value = serde_json::from_str(&text).map_err(parse_error)?;
        let found = value
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        if found > u64::from(VERSION) {
            return Err(Error::EditTooNew {
                path: path.to_path_buf(),
                found: u32::try_from(found).unwrap_or(u32::MAX),
                supported: VERSION,
            });
        }
        serde_json::from_value(value).map_err(parse_error)
    }

    pub fn write(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            crate::paths::create(dir.to_path_buf())?;
        }
        crate::transcript::write_json(path, self)
    }

    pub fn duration(&self) -> f64 {
        Stitch::new(&self.ranges).duration()
    }

    pub fn look(&self) -> Look {
        Look {
            layout: self.layout,
            screen: self.screen,
            face: self.face,
            placement: self.placement,
        }
    }

    pub fn set_look(&mut self, look: Look) {
        self.layout = look.layout;
        self.screen = look.screen;
        self.face = look.face;
        self.placement = look.placement;
    }

    /// Every look with where it starts, the first at 0.
    pub fn looks(&self) -> Vec<(f64, Look)> {
        std::iter::once((0.0, self.look()))
            .chain(self.sections.iter().map(|s| (s.at, s.look)))
            .collect()
    }

    /// Puts `face` and `screen` in every look framed as `layout` that shows them.
    pub fn use_crops(
        &mut self,
        layout: Layout,
        face: Option<CropBox>,
        screen: Option<CropBox>,
    ) -> bool {
        let mut changed = false;
        let mut set = |look: &mut Look| {
            if look.layout != layout {
                return;
            }
            let before = *look;
            if look.face.is_some() && face.is_some() {
                look.face = face;
            }
            if look.screen.is_some() && screen.is_some() {
                look.screen = screen;
            }
            changed |= *look != before;
        };
        let mut first = self.look();
        set(&mut first);
        self.set_look(first);
        for section in &mut self.sections {
            set(&mut section.look);
        }
        changed
    }

    pub fn look_index(&self, at: f64) -> usize {
        self.sections.iter().filter(|s| s.at <= at).count()
    }

    /// Takes the settings' brand kit: the captions' font, case and accent, the chat bubble's
    /// style, the logo and the end card. The cut, the framing and the captions' words and
    /// places stay. Returns whether anything changed.
    pub fn apply_brand(&mut self, settings: &Settings) -> bool {
        let before = self.clone();
        self.captions.style = BrandKit::from_settings(settings);
        if let Some(chat) = &mut self.chat {
            chat.style = settings.bubble_style;
        }
        self.logo = Logo::from_settings(settings);
        self.end_card = EndCard::from_settings(settings);
        *self != before
    }
}

/// How long a chat bubble stays: long enough to read, at most 9 seconds.
pub fn bubble_seconds(text: &str) -> f64 {
    (2.5 + text.chars().count() as f64 / 20.0).clamp(4.0, 9.0)
}

/// What was seen in the short's own frames besides its framing.
#[derive(Default)]
pub struct Seen {
    /// Where things happen on the screen.
    pub activity: Option<Activity>,
}

/// The layout a short is made in: the one chosen for it, if what it shows allows it, or else
/// the one its framing starts as.
pub fn layout(short: &Short, framing: &Framing, profile: Profile) -> Layout {
    short
        .layout
        .filter(|layout| framing.layouts(profile).contains(layout))
        .unwrap_or_else(|| framing.default_layout(profile))
}

pub fn framed(layout: Layout, framing: &Framing, seen: &Seen) -> Look {
    let video = framing.video;
    let cam = framing.cam;
    let usual = match layout {
        Layout::Game => CropBox::fit(
            0.0,
            0.0,
            f64::from(video.width),
            f64::from(video.height),
            video.width,
            video.height,
        )
        .with_aspect(9.0 / 16.0, video.width, video.height),
        _ => framing.screen,
    };
    let avoid = cam
        .filter(|cam| cam.kind == CamKind::Overlay)
        .map(|cam| cam.crop);
    let screen = match &seen.activity {
        Some(activity) => activity.place(usual, video, avoid),
        None => usual,
    };
    let face = cam.map(|cam| match (layout, cam.kind) {
        (Layout::Face, CamKind::Overlay) => {
            let h = f64::from(cam.crop.h);
            let w = (h * 4.0 / 3.0).min(f64::from(cam.crop.w));
            let (cx, _) = cam.face.center();
            let left = f64::from(cam.crop.x);
            let x = (cx - w / 2.0).clamp(left, left + f64::from(cam.crop.w) - w);
            CropBox::fit(x, f64::from(cam.crop.y), w, h, video.width, video.height)
        }
        (Layout::Game, _) => {
            let side = f64::from(cam.crop.w.min(cam.crop.h));
            let (cx, cy) = cam.face.center();
            let (x0, y0) = (f64::from(cam.crop.x), f64::from(cam.crop.y));
            let x = (cx - side / 2.0).clamp(x0, x0 + f64::from(cam.crop.w) - side);
            let y = (cy - side / 2.0).clamp(y0, y0 + f64::from(cam.crop.h) - side);
            CropBox::fit(x, y, side, side, video.width, video.height)
        }
        _ => cam.crop,
    });
    Look {
        layout,
        screen: (layout != Layout::Face).then_some(screen),
        face: if layout == Layout::Screen { None } else { face },
        placement: Placement::default(),
    }
}

/// What a short starts as, from what its own frames show (`framing`): its layout, the part of
/// the screen where most happens, the captions from the transcript in the settings' style,
/// the chat message it answers, and the settings' logo and end card.
pub fn generate(
    short: &Short,
    source: &Path,
    framing: &Framing,
    seen: &Seen,
    segments: &[Segment],
    settings: &Settings,
) -> Edit {
    let stitch = Stitch::new(&short.ranges);
    let words = captions::glue(stitch.words(segments));
    let cam = framing.cam;
    let layout = layout(short, framing, settings.profile);
    let look = framed(layout, framing, seen);
    let position = match layout {
        Layout::FaceScreen => Position::Middle,
        Layout::Face if cam.is_some_and(|c| c.kind == CamKind::Full) => Position::Middle,
        _ => Position::Bottom,
    };
    let chat = short.chat_message.as_ref().map(|message| Bubble {
        user: message.user.clone(),
        color: message.color.clone(),
        text: message.text.clone(),
        style: settings.bubble_style,
        at: 0.0,
        seconds: bubble_seconds(&message.text),
    });
    Edit {
        version: VERSION,
        source: source.to_path_buf(),
        ranges: short.ranges.clone(),
        layout,
        screen: look.screen,
        face: look.face,
        placement: Placement::default(),
        sections: Vec::new(),
        captions: Captions {
            position,
            y: None,
            size: Size::Medium,
            highlight: Highlight::Color,
            style: BrandKit::from_settings(settings),
            language: captions::language(segments, &stitch),
            cues: captions::cues(&words),
        },
        hook: None,
        chat,
        logo: Logo::from_settings(settings),
        end_card: EndCard::from_settings(settings),
        censor: settings.censor,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::chat::ChatMessage;
    use crate::framing::Cam;
    use crate::framing::{Video, screen_box};
    use crate::store::ShortStatus;
    use crate::transcript::word;

    pub(crate) const HD: Video = Video {
        width: 1920,
        height: 1080,
        fps: 60.0,
    };

    pub(crate) fn overlay() -> Cam {
        Cam {
            kind: CamKind::Overlay,
            crop: CropBox {
                x: 1500,
                y: 40,
                w: 390,
                h: 220,
            },
            face: CropBox {
                x: 1650,
                y: 90,
                w: 60,
                h: 70,
            },
        }
    }

    pub(crate) fn framing(layout: Layout, cam: Option<Cam>) -> Framing {
        Framing {
            version: crate::framing::VERSION,
            video: HD,
            layout,
            screen: screen_box(HD, cam.as_ref()),
            cam,
            confidence: 0.9,
            samples: 12,
            faces_seen: 11,
            scenes: Vec::new(),
        }
    }

    pub(crate) fn short(ranges: Ranges) -> Short {
        Short {
            id: 1,
            stream_id: 1,
            position: 3,
            start_s: ranges[0].0,
            end_s: ranges[ranges.len() - 1].1,
            score: Some(8.0),
            title: Some("Bir başlık".into()),
            description: Some("Bir açıklama.".into()),
            why: None,
            status: ShortStatus::Pending,
            reject_reason: None,
            reject_note: None,
            decided_at: None,
            shared: false,
            shares: Vec::new(),
            exported_to: None,
            exported_at: None,
            original_title: None,
            original_description: None,
            created_at: "2026-12-20T10:00:00Z".into(),
            ranges,
            chat_message: Some(ChatMessage {
                offset_s: 90.0,
                user: "viewer_one".into(),
                color: Some("#1E1E80".into()),
                text: "hocam bu neden çalışmıyor?".into(),
                badges: Vec::new(),
                emotes: Vec::new(),
            }),
            model: None,
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: None,
            layout: None,
            layout_why: None,
        }
    }

    pub(crate) fn segments() -> Vec<Segment> {
        vec![
            Segment::from_words(
                vec![
                    word(100.2, 100.5, "Şimdi"),
                    word(100.6, 100.9, "bakalım"),
                    word(101.0, 101.4, "neden."),
                ],
                "tr",
            )
            .unwrap(),
            Segment::from_words(vec![word(130.5, 131.0, "Tamam")], "tr").unwrap(),
        ]
    }

    #[test]
    fn generated_from_the_short_and_the_framing() {
        let short = short(vec![(100.0, 110.0), (130.0, 140.0)]);
        let settings = Settings::default();
        let edit = generate(
            &short,
            Path::new("/videos/vod.mp4"),
            &framing(Layout::FaceScreen, Some(overlay())),
            &Seen::default(),
            &segments(),
            &settings,
        );
        assert_eq!(edit.layout, Layout::FaceScreen);
        assert_eq!(edit.face, Some(overlay().crop));
        assert_eq!(edit.screen.unwrap().w, 1200);
        assert_eq!(edit.captions.position, Position::Middle);
        assert_eq!(edit.captions.language, "tr");
        let cues: Vec<usize> = edit.captions.cues.iter().map(|c| c.words.len()).collect();
        assert_eq!(cues, [3, 1]);
        assert!((edit.captions.cues[1].start - 10.5).abs() < 1e-9);
        assert_eq!(edit.duration(), 20.0);
        let chat = edit.chat.as_ref().unwrap();
        assert_eq!((chat.user.as_str(), chat.at), ("viewer_one", 0.0));
        assert_eq!(chat.seconds, 4.0);
        assert!(edit.censor);

        let full = Cam {
            kind: CamKind::Full,
            crop: CropBox {
                x: 600,
                y: 0,
                w: 608,
                h: 1080,
            },
            face: CropBox {
                x: 800,
                y: 300,
                w: 200,
                h: 240,
            },
        };
        let scene = generate(
            &short,
            Path::new("/videos/vod.mp4"),
            &framing(Layout::Face, Some(full)),
            &Seen::default(),
            &segments(),
            &settings,
        );
        assert_eq!(
            (scene.layout, scene.face, scene.screen),
            (Layout::Face, Some(full.crop), None)
        );
        assert_eq!(scene.captions.position, Position::Middle);

        let screen_only = generate(
            &short,
            Path::new("/videos/vod.mp4"),
            &framing(Layout::Screen, None),
            &Seen::default(),
            &segments(),
            &settings,
        );
        assert_eq!(screen_only.layout, Layout::Screen);
        assert_eq!(screen_only.face, None);
        assert_eq!(screen_only.captions.position, Position::Bottom);
    }

    #[test]
    fn gaming_streams_get_the_round_camera() {
        let settings = Settings {
            profile: Profile::Gaming,
            censor: false,
            ..Settings::default()
        };
        let edit = generate(
            &short(vec![(100.0, 110.0)]),
            Path::new("/videos/vod.mp4"),
            &framing(Layout::FaceScreen, Some(overlay())),
            &Seen::default(),
            &segments(),
            &settings,
        );
        assert_eq!(edit.layout, Layout::Game);
        let face = edit.face.unwrap();
        assert_eq!(face.w, face.h, "square, for a round cut");
        assert_eq!(face.w, 220);
        let screen = edit.screen.unwrap();
        assert_eq!((screen.w, screen.h), (608, 1080));
        assert!(!edit.censor);
    }

    #[test]
    fn json_roundtrip_and_versions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shorts/3/edit.json");
        let mut edit = generate(
            &short(vec![(100.0, 110.0)]),
            Path::new("/videos/vod.mp4"),
            &framing(Layout::FaceScreen, Some(overlay())),
            &Seen::default(),
            &segments(),
            &Settings::default(),
        );
        edit.logo = Some(Logo {
            path: "/brand/logo.png".into(),
            corner: Corner::TopRight,
        });
        edit.end_card = Some(EndCard {
            text: "Takip et".into(),
            seconds: 2.0,
        });
        edit.write(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        for expected in [
            "\"version\": 1",
            "\"layout\": \"face_screen\"",
            "\"corner\": \"top_right\"",
            "\"accent\": \"#FFE500\"",
            "\"style\": \"twitch\"",
        ] {
            assert!(text.contains(expected), "{expected} in {text}");
        }
        assert!(!text.contains("\"hook\""), "{text}");
        assert_eq!(Edit::read(&path).unwrap(), edit);

        let newer = text.replace("\"version\": 1", "\"version\": 2");
        fs::write(&path, newer).unwrap();
        assert!(matches!(
            Edit::read(&path),
            Err(Error::EditTooNew {
                found: 2,
                supported: 1,
                ..
            })
        ));
        fs::write(&path, "{\"version\": 1}").unwrap();
        assert!(matches!(Edit::read(&path), Err(Error::EditFile { .. })));
    }

    #[test]
    fn the_short_s_own_layout_when_the_stream_allows_it() {
        let settings = Settings::default();
        let make = |layout: Option<Layout>, found: &Framing| {
            let mut short = short(vec![(100.0, 110.0)]);
            short.layout = layout;
            generate(
                &short,
                Path::new("/videos/vod.mp4"),
                found,
                &Seen::default(),
                &segments(),
                &settings,
            )
        };
        let with_cam = framing(Layout::FaceScreen, Some(overlay()));
        let face = make(Some(Layout::Face), &with_cam);
        assert_eq!((face.layout, face.screen), (Layout::Face, None));
        assert_eq!(
            face.face,
            Some(CropBox {
                x: 1534,
                y: 40,
                w: 294,
                h: 220
            }),
            "4:3 around the face, inside the camera box"
        );
        assert_eq!(face.captions.position, Position::Bottom);
        let screen = make(Some(Layout::Screen), &with_cam);
        assert_eq!((screen.layout, screen.face), (Layout::Screen, None));
        assert_eq!(screen.screen, Some(with_cam.screen));
        assert_eq!(
            make(Some(Layout::Game), &with_cam).layout,
            Layout::FaceScreen,
            "the round camera is for games"
        );
        assert_eq!(make(None, &with_cam).layout, Layout::FaceScreen);

        let no_cam = framing(Layout::Screen, None);
        for layout in [Layout::Face, Layout::FaceScreen] {
            let edit = make(Some(layout), &no_cam);
            assert_eq!((edit.layout, edit.face), (Layout::Screen, None), "{layout}");
        }

        let mut short = short(vec![(100.0, 110.0)]);
        short.layout = Some(Layout::Screen);
        let full = Cam {
            kind: CamKind::Full,
            ..overlay()
        };
        assert_eq!(
            layout(
                &short,
                &framing(Layout::Face, Some(full)),
                Profile::Software
            ),
            Layout::Face,
            "a camera filling this short's frames"
        );
        assert_eq!(layout(&short, &with_cam, Profile::Gaming), Layout::Screen);
    }

    #[test]
    fn the_screen_goes_where_things_happen() {
        use crate::framing::Gray;
        let (width, height) = (320, 180);
        let frame = |shade: u8| {
            let mut data = vec![20u8; width * height];
            for y in 30..150 {
                for x in 0..60 {
                    data[y * width + x] = shade.wrapping_add((x * 7 + y * 3) as u8);
                }
            }
            Gray {
                width,
                height,
                data,
            }
        };
        let activity = Activity::measure(&[vec![frame(10), frame(90), frame(170)]], 1920);
        let seen = Seen { activity };
        let edit = generate(
            &short(vec![(100.0, 110.0)]),
            Path::new("/videos/vod.mp4"),
            &framing(Layout::FaceScreen, Some(overlay())),
            &seen,
            &segments(),
            &Settings::default(),
        );
        let screen = edit.screen.unwrap();
        assert_eq!((screen.w, screen.h), (1200, 900));
        assert!(screen.x <= 60 && screen.x + screen.w >= 360, "{screen:?}");
        assert!(
            screen.x + screen.w <= overlay().crop.x,
            "clear of the camera"
        );
    }

    #[test]
    fn new_edits_take_the_brand_kit_from_the_settings() {
        let settings = Settings {
            caption_font: Font::Bricolage,
            caption_uppercase: true,
            caption_accent: "#00FF7F".into(),
            logo: Some("/brand/logo.png".into()),
            logo_corner: Corner::BottomLeft,
            end_card: "Takip et".into(),
            end_card_seconds: 3.0,
            bubble_style: BubbleStyle::Plain,
            ..Settings::default()
        };
        let edit = generate(
            &short(vec![(100.0, 110.0)]),
            Path::new("/videos/vod.mp4"),
            &framing(Layout::FaceScreen, Some(overlay())),
            &Seen::default(),
            &segments(),
            &settings,
        );
        assert_eq!(
            edit.captions.style,
            BrandKit {
                font: Font::Bricolage,
                uppercase: true,
                accent: "#00FF7F".into()
            }
        );
        assert_eq!(
            edit.logo,
            Some(Logo {
                path: "/brand/logo.png".into(),
                corner: Corner::BottomLeft
            })
        );
        assert_eq!(
            edit.end_card,
            Some(EndCard {
                text: "Takip et".into(),
                seconds: 3.0
            })
        );
        assert_eq!(edit.chat.unwrap().style, BubbleStyle::Plain);

        let plain = generate(
            &short(vec![(100.0, 110.0)]),
            Path::new("/videos/vod.mp4"),
            &framing(Layout::FaceScreen, Some(overlay())),
            &Seen::default(),
            &segments(),
            &Settings::default(),
        );
        assert_eq!(plain.captions.style, BrandKit::default());
        assert_eq!((plain.logo, plain.end_card), (None, None));
        assert_eq!(plain.chat.unwrap().style, BubbleStyle::Twitch);
    }

    #[test]
    fn the_brand_kit_goes_on_an_edit_without_touching_the_rest() {
        let short = short(vec![(100.0, 110.0), (130.0, 140.0)]);
        let mut edit = generate(
            &short,
            Path::new("/videos/vod.mp4"),
            &framing(Layout::FaceScreen, Some(overlay())),
            &Seen::default(),
            &segments(),
            &Settings::default(),
        );
        edit.ranges = vec![(101.0, 110.0), (130.0, 139.0)];
        edit.layout = Layout::Screen;
        edit.captions.position = Position::Top;
        edit.captions.size = Size::Large;
        edit.captions.cues[0].words[0].text = "Şimdi şimdi".into();
        edit.captions.cues[0].emphasis = Some(1);
        edit.hook = Some(Hook {
            text: "Bir kanca".into(),
            seconds: 3.0,
        });
        let mut before = edit.clone();
        assert!(
            !edit.apply_brand(&Settings::default()),
            "already the settings'"
        );

        let settings = Settings {
            caption_font: Font::Bricolage,
            caption_uppercase: true,
            caption_accent: "#00FF7F".into(),
            logo: Some("/brand/logo.png".into()),
            logo_corner: Corner::BottomLeft,
            end_card: "Takip et".into(),
            end_card_seconds: 3.0,
            bubble_style: BubbleStyle::Kick,
            censor: false,
            ..Settings::default()
        };
        assert!(edit.apply_brand(&settings));
        assert_eq!(edit.captions.style, BrandKit::from_settings(&settings));
        assert_eq!(edit.chat.as_ref().unwrap().style, BubbleStyle::Kick);
        assert_eq!(edit.logo, Logo::from_settings(&settings));
        assert_eq!(edit.end_card.as_ref().unwrap().seconds, 3.0);

        before.captions.style = edit.captions.style.clone();
        before.chat.as_mut().unwrap().style = BubbleStyle::Kick;
        before.logo = edit.logo.clone();
        before.end_card = edit.end_card.clone();
        assert_eq!(edit, before, "only the brand kit changed");
        assert!(edit.censor, "censoring is not part of the brand kit");

        assert!(edit.apply_brand(&Settings::default()));
        assert_eq!((edit.logo.as_ref(), edit.end_card.as_ref()), (None, None));
        edit.chat = None;
        assert!(!edit.apply_brand(&Settings {
            bubble_style: BubbleStyle::Plain,
            ..Settings::default()
        }));
        assert_eq!(edit.chat, None);
    }

    #[test]
    fn bubbles_stay_long_enough_to_read() {
        assert_eq!(bubble_seconds("selam"), 4.0);
        assert_eq!(bubble_seconds(&"a".repeat(100)), 7.5);
        assert_eq!(bubble_seconds(&"a".repeat(500)), 9.0);
    }
}

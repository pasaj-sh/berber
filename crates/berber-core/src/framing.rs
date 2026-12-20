//! Where the streamer is in the picture: the camera box, or a camera that fills the screen,
//! and the part of the screen worth showing. Found once per stream from frames sampled across
//! it and stored as `framing.json`; each short's edit starts from it.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::settings::Profile;
use crate::{Result, transcript};

pub mod activity;
pub mod boxes;
pub mod faces;

pub use activity::Activity;
pub use boxes::{Gray, Motion};
pub use faces::{Face, Faces};

pub const VERSION: u32 = 1;

/// Frames are looked at this wide; boxes are scaled back to the video's own pixels.
pub const ANALYSIS_WIDTH: usize = 960;
/// Moments sampled across a stream.
pub const SAMPLES: usize = 12;
/// Each moment is a burst of frames this long...
pub const BURST_S: f64 = 3.0;
/// ...at this rate.
pub const BURST_FPS: u32 = 4;

/// A face scoring this much counts.
const FACE_SCORE: f32 = 0.6;
/// A face this tall, as a share of the picture, means the camera fills the screen.
const FULL_CAM_FACE: f64 = 180.0 / 1080.0;
/// Checking a face inside a box, the box is enlarged to this size first, so a small camera works.
const CHECK_SIZE: (usize, usize) = (640, 360);
const CHECK_SCORE: f32 = 0.5;
/// How much of the camera box is cut off each side, so a slightly loose box shows no frame.
const INSET: f64 = 0.025;
/// Boxes this alike are one place.
const SAME_BOX: f64 = 0.5;

/// A rectangle in pixels of the analysed frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    fn iou(&self, other: &Rect) -> f64 {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.w).min(other.x + other.w);
        let y1 = (self.y + self.h).min(other.y + other.h);
        let shared = (x1.saturating_sub(x0) * y1.saturating_sub(y0)) as f64;
        shared / ((self.w * self.h + other.w * other.h) as f64 - shared).max(1.0)
    }
}

/// A rectangle of the source video, in its own pixels; always even, as video crops need.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CropBox {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl CropBox {
    /// `(x, y, w, h)` in any unit, rounded to even pixels and kept inside `width x height`.
    pub fn fit(x: f64, y: f64, w: f64, h: f64, width: u32, height: u32) -> Self {
        let even = |v: f64| ((v / 2.0).round() * 2.0).max(0.0) as u32;
        let w = even(w).clamp(2, width & !1);
        let h = even(h).clamp(2, height & !1);
        let x = even(x).min(width - w);
        let y = even(y).min(height - h);
        Self { x, y, w, h }
    }

    pub fn center(&self) -> (f64, f64) {
        (
            f64::from(self.x) + f64::from(self.w) / 2.0,
            f64::from(self.y) + f64::from(self.h) / 2.0,
        )
    }

    /// The largest box of `aspect` (width / height) inside this one, around its center.
    pub fn with_aspect(&self, aspect: f64, width: u32, height: u32) -> Self {
        let (w, h) = (f64::from(self.w), f64::from(self.h));
        let (w, h) = if w / h > aspect {
            (h * aspect, h)
        } else {
            (w, w / aspect)
        };
        let (cx, cy) = self.center();
        Self::fit(cx - w / 2.0, cy - h / 2.0, w, h, width, height)
    }
}

text_enum! {
    /// How a short is put together on the vertical frame.
    #[derive(schemars::JsonSchema)]
    pub enum Layout {
        /// The camera on top, the screen below.
        FaceScreen => "face_screen",
        /// The screen alone.
        Screen => "screen",
        /// The camera alone: a camera that fills the stream fills the short.
        Face => "face",
        /// The screen filling the short, the camera round in a corner.
        Game => "game",
    }
}

text_enum! {
    pub enum CamKind {
        /// A camera box over the screen.
        Overlay => "overlay",
        /// The camera is the whole picture.
        Full => "full",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Cam {
    pub kind: CamKind,
    /// What to show of the camera: the box for an overlay, a 9:16 cut around the face for a
    /// camera filling the picture.
    pub crop: CropBox,
    /// Where the face usually is.
    pub face: CropBox,
}

/// The size and rate of the video.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Video {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Framing {
    pub version: u32,
    pub video: Video,
    /// What shorts of this stream start as.
    pub layout: Layout,
    pub cam: Option<Cam>,
    /// The part of the screen shown under the camera, 4:3.
    pub screen: CropBox,
    /// `0.0..=1.0`: the share of sampled moments that agree with the result.
    pub confidence: f64,
    pub samples: usize,
    /// Moments with any face in them.
    pub faces_seen: usize,
}

impl Framing {
    /// The layouts this stream can be cut in: a camera filling the picture is all there is,
    /// and without a camera there is only the screen. The round camera is for games.
    pub fn layouts(&self, profile: Profile) -> Vec<Layout> {
        match self.cam {
            None => vec![Layout::Screen],
            Some(cam) if cam.kind == CamKind::Full => vec![Layout::Face],
            Some(_) => {
                let mut layouts = vec![Layout::FaceScreen, Layout::Face, Layout::Screen];
                if profile == Profile::Gaming {
                    layouts.push(Layout::Game);
                }
                layouts
            }
        }
    }

    /// What a short of this stream is when nothing was chosen for it.
    pub fn default_layout(&self, profile: Profile) -> Layout {
        match (self.layout, profile, self.cam) {
            (Layout::FaceScreen, Profile::Gaming, Some(_)) => Layout::Game,
            (layout, _, _) => layout,
        }
    }

    pub fn read(path: &Path) -> Result<Self> {
        transcript::read_json(path)
    }

    pub fn write(&self, path: &Path) -> Result<()> {
        transcript::write_json(path, self)
    }
}

/// One picture, three bytes (red, green, blue) per pixel, row by row.
#[derive(Debug, Clone, PartialEq)]
pub struct Rgb {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

impl Rgb {
    /// `rect` of this picture, scaled to `width x height`.
    pub fn crop_resized(&self, rect: Rect, width: usize, height: usize) -> Rgb {
        let mut data = vec![0u8; width * height * 3];
        let sx = rect.w as f64 / width as f64;
        let sy = rect.h as f64 / height as f64;
        for y in 0..height {
            let fy = (rect.y as f64 + (y as f64 + 0.5) * sy - 0.5).max(0.0);
            let y0 = (fy as usize).min(self.height - 1);
            let y1 = (y0 + 1).min(self.height - 1);
            let wy = fy - y0 as f64;
            for x in 0..width {
                let fx = (rect.x as f64 + (x as f64 + 0.5) * sx - 0.5).max(0.0);
                let x0 = (fx as usize).min(self.width - 1);
                let x1 = (x0 + 1).min(self.width - 1);
                let wx = fx - x0 as f64;
                for c in 0..3 {
                    let p = |x: usize, y: usize| f64::from(self.data[(y * self.width + x) * 3 + c]);
                    let top = p(x0, y0) * (1.0 - wx) + p(x1, y0) * wx;
                    let bottom = p(x0, y1) * (1.0 - wx) + p(x1, y1) * wx;
                    data[(y * width + x) * 3 + c] = (top * (1.0 - wy) + bottom * wy).round() as u8;
                }
            }
        }
        Rgb {
            width,
            height,
            data,
        }
    }
}

/// One sampled moment: a color frame and a burst of gray ones, all `ANALYSIS_WIDTH` wide.
pub struct Sample {
    pub at: f64,
    pub color: Rgb,
    pub gray: Vec<Gray>,
}

/// The size frames are analysed at for a video of `width x height`.
pub fn analysis_size(width: u32, height: u32) -> (usize, usize) {
    let h = (ANALYSIS_WIDTH as f64 * f64::from(height) / f64::from(width.max(1))).round() as usize;
    (ANALYSIS_WIDTH, (h & !1).max(2))
}

/// When to sample a stream `duration` long: spread out, away from the very start and end.
pub fn sample_times(duration: f64, count: usize) -> Vec<f64> {
    let span = (duration - BURST_S).max(0.0);
    (0..count)
        .map(|i| span * (0.05 + 0.9 * (i as f64 + 0.5) / count as f64))
        .collect()
}

/// Works out the framing from the sampled moments.
pub fn detect(
    samples: &[Sample],
    faces: &mut Faces,
    video: Video,
    profile: Profile,
) -> Result<Framing> {
    let found: Vec<Vec<Face>> = samples
        .iter()
        .map(|sample| faces.detect(&sample.color, FACE_SCORE))
        .collect::<Result<_>>()?;
    let scale = samples
        .first()
        .map_or(1.0, |s| f64::from(video.width) / s.color.width as f64);
    let mut framing = Framing {
        version: VERSION,
        video,
        layout: Layout::Screen,
        cam: None,
        screen: screen_box(video, None),
        confidence: 1.0,
        samples: samples.len(),
        faces_seen: found.iter().filter(|f| !f.is_empty()).count(),
    };
    if samples.is_empty() {
        framing.confidence = 0.0;
        return Ok(framing);
    }
    let n = samples.len() as f64;

    if let Some((cam, big)) = full_cam(&found, scale, video) {
        framing.layout = Layout::Face;
        framing.cam = Some(cam);
        framing.confidence = big as f64 / n;
        return Ok(framing);
    }
    if framing.faces_seen == 0 {
        framing.confidence = 1.0;
        return Ok(framing);
    }

    let mut candidates: Vec<(f64, Rect, Rect)> = Vec::new();
    for (sample, faces) in samples.iter().zip(&found) {
        let (Some(face), Some(motion)) = (faces.first(), Motion::new(&sample.gray)) else {
            continue;
        };
        let face = face_rect(face, motion.width(), motion.height());
        let width = motion.width();
        if let Some(best) = motion.search(face, (width / 10, width * 2 / 5)) {
            candidates.push((best.score, best.rect, face));
        }
    }
    let Some((rect, face)) = consensus(&candidates) else {
        return Ok(framing);
    };
    let inset = Rect {
        x: rect.x + (rect.w as f64 * INSET).round() as usize,
        y: rect.y + (rect.h as f64 * INSET).round() as usize,
        w: rect.w - 2 * (rect.w as f64 * INSET).round() as usize,
        h: rect.h - 2 * (rect.h as f64 * INSET).round() as usize,
    };
    let mut agree = 0;
    for sample in samples {
        let crop = sample.color.crop_resized(inset, CHECK_SIZE.0, CHECK_SIZE.1);
        if !faces.detect(&crop, CHECK_SCORE)?.is_empty() {
            agree += 1;
        }
    }
    let to_video = |r: Rect| {
        CropBox::fit(
            r.x as f64 * scale,
            r.y as f64 * scale,
            r.w as f64 * scale,
            r.h as f64 * scale,
            video.width,
            video.height,
        )
    };
    let cam = Cam {
        kind: CamKind::Overlay,
        crop: to_video(inset),
        face: to_video(face),
    };
    framing.layout = if profile == Profile::Gaming {
        Layout::Game
    } else {
        Layout::FaceScreen
    };
    framing.cam = Some(cam);
    framing.screen = screen_box(video, Some(&cam));
    framing.confidence = agree as f64 / n;
    Ok(framing)
}

/// Whether frames of one short show a camera filling the picture: a big face in most of them.
pub fn full_cam_in(frames: &[Rgb], faces: &mut Faces, video: Video) -> Result<Option<Cam>> {
    let found: Vec<Vec<Face>> = frames
        .iter()
        .map(|frame| faces.detect(frame, FACE_SCORE))
        .collect::<Result<_>>()?;
    let scale = frames
        .first()
        .map_or(1.0, |f| f64::from(video.width) / f.width as f64);
    Ok(full_cam(&found, scale, video).map(|(cam, _)| cam))
}

/// A camera filling the picture, if more than half the moments show a big face, or every
/// moment with a face does. Also says in how many moments.
fn full_cam(found: &[Vec<Face>], scale: f64, video: Video) -> Option<(Cam, usize)> {
    let min_h = FULL_CAM_FACE * f64::from(video.height);
    let big: Vec<Face> = found
        .iter()
        .filter_map(|faces| {
            faces
                .iter()
                .filter(|f| f64::from(f.h) * scale >= min_h)
                .max_by(|a, b| a.h.total_cmp(&b.h))
                .copied()
        })
        .collect();
    let with_face = found.iter().filter(|f| !f.is_empty()).count();
    if big.is_empty() || (big.len() * 2 <= found.len() && big.len() < with_face) {
        return None;
    }
    let median = |mut values: Vec<f64>| {
        values.sort_by(f64::total_cmp);
        values[values.len() / 2]
    };
    let cx = median(
        big.iter()
            .map(|f| f64::from(f.center().0) * scale)
            .collect(),
    );
    let h = f64::from(video.height);
    let w = h * 9.0 / 16.0;
    let crop = CropBox::fit(cx - w / 2.0, 0.0, w, h, video.width, video.height);
    let face = CropBox::fit(
        median(big.iter().map(|f| f64::from(f.x) * scale).collect()),
        median(big.iter().map(|f| f64::from(f.y) * scale).collect()),
        median(big.iter().map(|f| f64::from(f.w) * scale).collect()),
        median(big.iter().map(|f| f64::from(f.h) * scale).collect()),
        video.width,
        video.height,
    );
    Some((
        Cam {
            kind: CamKind::Full,
            crop,
            face,
        },
        big.len(),
    ))
}

fn face_rect(face: &Face, width: usize, height: usize) -> Rect {
    let x = (face.x.max(0.0) as usize).min(width - 1);
    let y = (face.y.max(0.0) as usize).min(height - 1);
    Rect {
        x,
        y,
        w: (face.w.ceil() as usize).clamp(1, width - x),
        h: (face.h.ceil() as usize).clamp(1, height - y),
    }
}

/// The place most moments agree on, and the best box found there with its face; a moving
/// widget fools the search now and then, a camera every time.
fn consensus(candidates: &[(f64, Rect, Rect)]) -> Option<(Rect, Rect)> {
    let agreeing = |rect: &Rect| {
        candidates
            .iter()
            .filter(|(_, other, _)| rect.iou(other) >= SAME_BOX)
            .count()
    };
    let (_, rect, _) = candidates.iter().max_by(|a, b| {
        agreeing(&a.1)
            .cmp(&agreeing(&b.1))
            .then(a.0.total_cmp(&b.0))
    })?;
    candidates
        .iter()
        .filter(|(_, other, _)| rect.iou(other) >= SAME_BOX)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, rect, face)| (*rect, *face))
}

/// A 4:3 part of the screen, five sixths of its height, as central as it can be without
/// showing the camera box.
pub fn screen_box(video: Video, cam: Option<&Cam>) -> CropBox {
    let (width, height) = (f64::from(video.width), f64::from(video.height));
    let h = (height * 5.0 / 6.0).min(width * 3.0 / 4.0);
    let w = h * 4.0 / 3.0;
    let y = (height - h) / 2.0;
    let center = (width - w) / 2.0;
    let x = match cam {
        Some(cam) if cam.kind == CamKind::Overlay => {
            let (cx0, cx1) = (
                f64::from(cam.crop.x),
                f64::from(cam.crop.x) + f64::from(cam.crop.w),
            );
            let overlap = |x: f64| ((x + w).min(cx1) - x.max(cx0)).max(0.0);
            let steps = (width - w).max(0.0) as usize / 2;
            (0..=steps)
                .map(|i| i as f64 * 2.0)
                .min_by(|a, b| {
                    overlap(*a)
                        .total_cmp(&overlap(*b))
                        .then((a - center).abs().total_cmp(&(b - center).abs()))
                })
                .unwrap_or(center)
        }
        _ => center,
    };
    CropBox::fit(x, y, w, h, video.width, video.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HD: Video = Video {
        width: 1920,
        height: 1080,
        fps: 60.0,
    };

    fn face(x: f32, y: f32, w: f32, h: f32) -> Face {
        Face {
            x,
            y,
            w,
            h,
            score: 0.9,
        }
    }

    #[test]
    fn the_screen_stays_clear_of_the_camera() {
        let cam = Cam {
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
        };
        assert_eq!(
            screen_box(HD, Some(&cam)),
            CropBox {
                x: 300,
                y: 90,
                w: 1200,
                h: 900
            }
        );
        assert_eq!(
            screen_box(HD, None),
            CropBox {
                x: 360,
                y: 90,
                w: 1200,
                h: 900
            }
        );
        let left = Cam {
            crop: CropBox { x: 0, ..cam.crop },
            ..cam
        };
        assert_eq!(screen_box(HD, Some(&left)).x, 390);
    }

    #[test]
    fn crop_boxes_are_even_and_inside() {
        assert_eq!(
            CropBox::fit(1801.0, -3.0, 301.0, 99.4, 1920, 1080),
            CropBox {
                x: 1618,
                y: 0,
                w: 302,
                h: 100
            }
        );
        let full = CropBox::fit(0.0, 0.0, 1920.0, 1080.0, 1920, 1080);
        assert_eq!(
            full.with_aspect(9.0 / 16.0, 1920, 1080),
            CropBox {
                x: 656,
                y: 0,
                w: 608,
                h: 1080
            }
        );
        assert_eq!(full.with_aspect(16.0 / 9.0, 1920, 1080), full);
    }

    #[test]
    fn big_faces_mean_a_camera_filling_the_picture() {
        let scale = 2.0;
        let big = |x: f32| vec![face(x, 120.0, 90.0, 110.0)];
        let found = vec![big(400.0), big(420.0), Vec::new(), big(410.0)];
        let (cam, count) = full_cam(&found, scale, HD).unwrap();
        assert_eq!(count, 3);
        assert_eq!(cam.kind, CamKind::Full);
        assert_eq!((cam.crop.w, cam.crop.h, cam.crop.y), (608, 1080, 0));
        let (cx, _) = cam.crop.center();
        assert!((cx - 2.0 * 455.0).abs() <= 2.0, "{cam:?}");

        let small = vec![face(800.0, 40.0, 20.0, 25.0)];
        let mixed = vec![big(400.0), small.clone(), small.clone(), small];
        assert!(full_cam(&mixed, scale, HD).is_none());
        assert!(full_cam(&[Vec::new(), Vec::new()], scale, HD).is_none());
    }

    #[test]
    fn the_box_most_moments_agree_on_wins() {
        let cam = Rect {
            x: 750,
            y: 20,
            w: 190,
            h: 107,
        };
        let widget = Rect {
            x: 20,
            y: 400,
            w: 190,
            h: 107,
        };
        let face = Rect {
            x: 800,
            y: 40,
            w: 20,
            h: 25,
        };
        let shifted = Rect { x: 752, ..cam };
        let candidates = [
            (40.0, cam, face),
            (90.0, widget, face),
            (45.0, shifted, face),
            (38.0, cam, face),
        ];
        assert_eq!(consensus(&candidates), Some((shifted, face)));
        assert_eq!(consensus(&[]), None);
    }

    #[test]
    fn sampling() {
        let times = sample_times(1000.0, 4);
        assert_eq!(times.len(), 4);
        assert!(times[0] > 40.0 && times[3] < 960.0, "{times:?}");
        assert!(sample_times(2.0, 3).iter().all(|t| *t == 0.0));
        assert_eq!(analysis_size(1920, 1080), (960, 540));
        assert_eq!(analysis_size(1280, 1024), (960, 768));
    }

    #[test]
    fn resizing_a_crop() {
        let frame = Rgb {
            width: 4,
            height: 2,
            data: (0..24).map(|i| (i * 10) as u8).collect(),
        };
        let whole = frame.crop_resized(
            Rect {
                x: 0,
                y: 0,
                w: 4,
                h: 2,
            },
            4,
            2,
        );
        assert_eq!(whole, frame);
        let half = frame.crop_resized(
            Rect {
                x: 2,
                y: 0,
                w: 2,
                h: 2,
            },
            1,
            1,
        );
        assert_eq!(half.data.len(), 3);
    }

    #[test]
    fn layouts_follow_what_was_found() {
        let overlay = Cam {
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
        };
        let framing = |layout, cam: Option<Cam>| Framing {
            version: VERSION,
            video: HD,
            layout,
            screen: screen_box(HD, cam.as_ref()),
            cam,
            confidence: 1.0,
            samples: 12,
            faces_seen: 12,
        };
        let found = framing(Layout::FaceScreen, Some(overlay));
        assert_eq!(
            found.layouts(Profile::Software),
            [Layout::FaceScreen, Layout::Face, Layout::Screen]
        );
        assert_eq!(
            found.layouts(Profile::Gaming),
            [
                Layout::FaceScreen,
                Layout::Face,
                Layout::Screen,
                Layout::Game
            ]
        );
        assert_eq!(found.default_layout(Profile::Software), Layout::FaceScreen);
        assert_eq!(found.default_layout(Profile::Gaming), Layout::Game);

        let none = framing(Layout::Screen, None);
        assert_eq!(none.layouts(Profile::Gaming), [Layout::Screen]);
        assert_eq!(none.default_layout(Profile::Gaming), Layout::Screen);

        let full = framing(
            Layout::Face,
            Some(Cam {
                kind: CamKind::Full,
                ..overlay
            }),
        );
        assert_eq!(full.layouts(Profile::Software), [Layout::Face]);
    }

    #[test]
    fn framing_json_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("framing.json");
        let framing = Framing {
            version: VERSION,
            video: HD,
            layout: Layout::FaceScreen,
            cam: Some(Cam {
                kind: CamKind::Overlay,
                crop: CropBox {
                    x: 1510,
                    y: 40,
                    w: 380,
                    h: 214,
                },
                face: CropBox {
                    x: 1650,
                    y: 90,
                    w: 60,
                    h: 70,
                },
            }),
            screen: screen_box(HD, None),
            confidence: 0.75,
            samples: 12,
            faces_seen: 10,
        };
        framing.write(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"layout\": \"face_screen\""), "{text}");
        assert!(text.contains("\"kind\": \"overlay\""), "{text}");
        assert_eq!(Framing::read(&path).unwrap(), framing);
    }
}

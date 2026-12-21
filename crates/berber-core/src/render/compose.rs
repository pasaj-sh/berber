//! Where everything goes on the 1080x1920 frame, for each layout.

use super::edit::{Edit, Look, MAX_Y, MIN_Y, Place, Position, Spot};
use crate::framing::{CropBox, Layout};

pub const WIDTH: u32 = 1080;
pub const HEIGHT: u32 = 1920;

/// Between the camera and the screen, room for one line of captions.
const CAPTION_BAND: u32 = 240;
/// Space kept free above and below the camera and screen together.
const MIN_MARGIN: u32 = 120;
/// Of the free space, this share goes above.
const TOP_SHARE: f64 = 0.57;
/// The camera may be at most 4:3 in the camera-and-screen layout.
const MAX_CAM_H: u32 = 810;
/// A crop scaled to full width at least this tall fills the frame instead.
const FILLS: f64 = 0.9;
pub const ROUND_CAM: u32 = 340;
pub const ROUND_RING: u32 = 8;
const ROUND_AT: (u32, u32) = (40, 150);
const BUBBLE_GAP: u32 = 28;

/// A part of the source scaled into a rectangle of the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub crop: CropBox,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    /// The streamer's camera, sharpened a little after scaling up.
    pub camera: bool,
}

/// Where the chat bubble goes, as it depends on how tall it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    /// Its top edge here.
    Top(u32),
    /// Its bottom edge here, but never above the top margin.
    Bottom(u32),
}

impl Anchor {
    pub fn y(self, height: u32) -> u32 {
        match self {
            Anchor::Top(y) => y,
            Anchor::Bottom(y) => y.saturating_sub(height).max(40),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Composition {
    /// The layout as it can be made from the crops the edit has.
    pub layout: Layout,
    /// Blurred and darkened behind everything, when the parts leave room.
    pub background: Option<CropBox>,
    pub parts: Vec<Placed>,
    /// The camera cut round, on top of the rest.
    pub round: Option<Placed>,
    /// Center line of captions at the top, middle and bottom.
    pub captions: [u32; 3],
    pub bubble: Anchor,
}

impl Composition {
    pub fn caption_y(&self, position: Position) -> u32 {
        match position {
            Position::Top => self.captions[0],
            Position::Middle => self.captions[1],
            Position::Bottom => self.captions[2],
        }
    }

    pub fn cue_y(&self, place: Place) -> u32 {
        match place {
            Place::Preset(position) => self.caption_y(position),
            Place::Free(share) => (share.clamp(MIN_Y, MAX_Y) * f64::from(HEIGHT)).round() as u32,
        }
    }
}

fn even(value: f64) -> u32 {
    ((value / 2.0).round() * 2.0).max(2.0) as u32
}

/// The height a crop takes when scaled to the full width.
fn full_width_height(crop: CropBox) -> u32 {
    even(f64::from(WIDTH) * f64::from(crop.h) / f64::from(crop.w.max(1)))
}

/// `crop` cut down around its center to the shape of `w x h`.
fn shaped(crop: CropBox, w: u32, h: u32) -> CropBox {
    let aspect = f64::from(w) / f64::from(h);
    let (cw, ch) = (f64::from(crop.w), f64::from(crop.h));
    let (nw, nh) = if cw / ch > aspect {
        (ch * aspect, ch)
    } else {
        (cw, cw / aspect)
    };
    let (cx, cy) = crop.center();
    let nw = even(nw).min(crop.w);
    let nh = even(nh).min(crop.h);
    let x = (even(cx - f64::from(nw) / 2.0)).clamp(crop.x, crop.x + crop.w - nw);
    let y = (even(cy - f64::from(nh) / 2.0)).clamp(crop.y, crop.y + crop.h - nh);
    CropBox { x, y, w: nw, h: nh }
}

fn fill(crop: CropBox, camera: bool) -> Placed {
    Placed {
        crop: shaped(crop, WIDTH, HEIGHT),
        x: 0,
        y: 0,
        w: WIDTH,
        h: HEIGHT,
        camera,
    }
}

/// One crop, full width: filling the frame when it is tall enough, otherwise centered on a
/// blurred copy of itself.
fn single(layout: Layout, crop: CropBox, camera: bool) -> Composition {
    let h = full_width_height(crop);
    if f64::from(h) >= f64::from(HEIGHT) * FILLS {
        return Composition {
            layout,
            background: None,
            parts: vec![fill(crop, camera)],
            round: None,
            captions: [300, 860, 1454],
            bubble: Anchor::Top(60),
        };
    }
    let h = h.min(HEIGHT);
    let y = even(f64::from(HEIGHT - h) / 2.0);
    Composition {
        layout,
        background: Some(crop),
        parts: vec![Placed {
            crop,
            x: 0,
            y,
            w: WIDTH,
            h,
            camera,
        }],
        round: None,
        captions: [
            y.saturating_sub(110).max(80),
            HEIGHT / 2,
            (y + h + 190).min(1700),
        ],
        bubble: Anchor::Bottom(y.saturating_sub(BUBBLE_GAP)),
    }
}

/// The whole picture of a `width x height` source.
pub fn whole(width: u32, height: u32) -> CropBox {
    CropBox {
        x: 0,
        y: 0,
        w: width & !1,
        h: height & !1,
    }
}

/// Lays out the start of the edit on a frame, for a source of `width x height`.
pub fn compose(edit: &Edit, width: u32, height: u32) -> Composition {
    compose_look(&edit.look(), width, height)
}

pub fn looks(edit: &Edit, width: u32, height: u32) -> Vec<(f64, Composition)> {
    edit.looks()
        .iter()
        .map(|(at, look)| (*at, compose_look(look, width, height)))
        .collect()
}

/// The smallest a part moved by hand can get on the frame.
pub const MIN_SPOT: u32 = 60;

pub fn fit_spot(spot: Spot) -> Spot {
    let w = spot.w.clamp(MIN_SPOT, WIDTH) & !1;
    let h = spot.h.clamp(MIN_SPOT, HEIGHT) & !1;
    Spot {
        x: spot.x.min(WIDTH - w) & !1,
        y: spot.y.min(HEIGHT - h) & !1,
        w,
        h,
    }
}

fn moved(part: &mut Placed, spot: Spot) {
    let spot = fit_spot(spot);
    part.crop = shaped(part.crop, spot.w, spot.h);
    (part.x, part.y, part.w, part.h) = (spot.x, spot.y, spot.w, spot.h);
}

/// A layout missing the crop it needs falls back to one it can make.
pub fn compose_look(look: &Look, width: u32, height: u32) -> Composition {
    let mut composition = laid_out(look, width, height);
    let placement = look.placement;
    if placement.is_empty() {
        return composition;
    }
    for part in &mut composition.parts {
        let spot = if part.camera {
            placement.camera
        } else {
            placement.screen
        };
        if let Some(spot) = spot {
            moved(part, spot);
        }
    }
    if let (Some(round), Some(spot)) = (&mut composition.round, placement.camera) {
        let side = spot.w.min(spot.h);
        moved(
            round,
            Spot {
                w: side,
                h: side,
                ..spot
            },
        );
        let side = round.w.min(WIDTH - 2 * ROUND_RING);
        (round.w, round.h) = (side, side);
        round.x = round.x.clamp(ROUND_RING, WIDTH - side - ROUND_RING);
        round.y = round.y.clamp(ROUND_RING, HEIGHT - side - ROUND_RING);
    }
    if composition.background.is_none() {
        let covers = composition
            .parts
            .iter()
            .any(|p| (p.x, p.y, p.w, p.h) == (0, 0, WIDTH, HEIGHT));
        if !covers {
            composition.background = composition.parts.first().map(|p| p.crop);
        }
    }
    composition
}

fn laid_out(look: &Look, width: u32, height: u32) -> Composition {
    let screen = look.screen;
    let face = look.face;
    match (look.layout, face, screen) {
        (Layout::FaceScreen, Some(face), Some(screen)) => face_screen(face, screen),
        (Layout::FaceScreen | Layout::Face, Some(face), _) => single(Layout::Face, face, true),
        (Layout::Game, face, screen) => {
            let screen = screen.unwrap_or_else(|| whole(width, height));
            let round = face.map(|face| Placed {
                crop: shaped(face, 1, 1),
                x: ROUND_AT.0 + ROUND_RING,
                y: ROUND_AT.1 + ROUND_RING,
                w: ROUND_CAM,
                h: ROUND_CAM,
                camera: true,
            });
            let below = ROUND_AT.1 + ROUND_CAM + 2 * ROUND_RING + 36;
            Composition {
                layout: Layout::Game,
                background: None,
                parts: vec![fill(screen, false)],
                round,
                captions: [below + 80, HEIGHT / 2, 1454],
                bubble: Anchor::Top(if round.is_some() { below } else { 60 }),
            }
        }
        (_, _, screen) => single(
            Layout::Screen,
            screen.unwrap_or_else(|| whole(width, height)),
            false,
        ),
    }
}

fn face_screen(face: CropBox, screen: CropBox) -> Composition {
    let mut cam_crop = face;
    let mut cam_h = full_width_height(face);
    if cam_h > MAX_CAM_H {
        cam_h = MAX_CAM_H;
        cam_crop = shaped(face, WIDTH, cam_h);
    }
    let mut screen_crop = screen;
    let mut screen_h = full_width_height(screen);
    let room = HEIGHT - MIN_MARGIN - CAPTION_BAND - cam_h;
    if screen_h > room {
        screen_h = room & !1;
        screen_crop = shaped(screen, WIDTH, screen_h);
    }
    let free = HEIGHT - cam_h - CAPTION_BAND - screen_h;
    let cam_y = even(f64::from(free) * TOP_SHARE);
    let screen_y = cam_y + cam_h + CAPTION_BAND;
    Composition {
        layout: Layout::FaceScreen,
        background: Some(cam_crop),
        parts: vec![
            Placed {
                crop: cam_crop,
                x: 0,
                y: cam_y,
                w: WIDTH,
                h: cam_h,
                camera: true,
            },
            Placed {
                crop: screen_crop,
                x: 0,
                y: screen_y,
                w: WIDTH,
                h: screen_h,
                camera: false,
            },
        ],
        round: None,
        captions: [
            (cam_y / 2).max(60),
            cam_y + cam_h + CAPTION_BAND / 2,
            (screen_y + screen_h).saturating_sub(170),
        ],
        // Over the top of the screen rather than the camera, so the streamer's face stays
        // in view while the question is read.
        bubble: Anchor::Top(screen_y + 24),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::edit::tests::{framing, overlay, segments, short};
    use crate::render::edit::{Seen, generate};
    use crate::settings::Settings;

    fn edit(layout: Layout) -> Edit {
        let mut edit = generate(
            &short(vec![(100.0, 110.0)]),
            std::path::Path::new("/videos/vod.mp4"),
            &framing(Layout::FaceScreen, Some(overlay())),
            &Seen::default(),
            &segments(),
            &Settings::default(),
        );
        edit.layout = layout;
        edit
    }

    #[test]
    fn camera_over_screen_like_the_streams_it_was_tuned_on() {
        let composition = compose(&edit(Layout::FaceScreen), 1920, 1080);
        assert_eq!(composition.layout, Layout::FaceScreen);
        let (cam, screen) = (composition.parts[0], composition.parts[1]);
        assert_eq!((cam.y, cam.w, cam.h), (148, 1080, 610));
        assert_eq!((screen.y, screen.h), (998, 810));
        assert_eq!(composition.captions, [74, 878, 1638]);
        assert_eq!(composition.background, Some(cam.crop));
        assert!(cam.camera && !screen.camera);
        assert_eq!(composition.bubble.y(300), 1022);
    }

    #[test]
    fn a_tall_camera_is_cut_to_fit() {
        let mut edit = edit(Layout::FaceScreen);
        edit.face = Some(CropBox {
            x: 1500,
            y: 0,
            w: 400,
            h: 400,
        });
        let composition = compose(&edit, 1920, 1080);
        let cam = composition.parts[0];
        assert_eq!(cam.h, MAX_CAM_H);
        assert_eq!((cam.crop.w, cam.crop.h), (400, 300));
        let bottom = composition.parts[1].y + composition.parts[1].h;
        assert!(bottom <= HEIGHT, "{composition:?}");
    }

    #[test]
    fn single_crops_fill_or_center() {
        let mut full = edit(Layout::Face);
        full.face = Some(CropBox {
            x: 656,
            y: 0,
            w: 608,
            h: 1080,
        });
        let composition = compose(&full, 1920, 1080);
        assert_eq!(composition.background, None);
        assert_eq!(
            (
                composition.parts[0].w,
                composition.parts[0].h,
                composition.parts[0].y
            ),
            (1080, 1920, 0)
        );
        assert_eq!(composition.caption_y(Position::Middle), 860);
        assert_eq!(composition.bubble.y(200), 60);

        let small = compose_for(Layout::Face);
        assert_eq!(small.layout, Layout::Face);
        assert_eq!(small.parts[0].y, 656);
        assert_eq!(small.captions, [546, 960, 1456]);
        assert_eq!(small.bubble.y(300), 328);
        assert_eq!(small.bubble.y(900), 40);

        let screen = compose_for(Layout::Screen);
        assert_eq!(screen.layout, Layout::Screen);
        assert_eq!((screen.parts[0].y, screen.parts[0].h), (556, 810));
        assert!(!screen.parts[0].camera);
    }

    fn compose_for(layout: Layout) -> Composition {
        compose(&edit(layout), 1920, 1080)
    }

    #[test]
    fn game_fills_with_the_screen_and_rounds_the_camera() {
        let mut edit = edit(Layout::Game);
        edit.screen = Some(CropBox {
            x: 656,
            y: 0,
            w: 608,
            h: 1080,
        });
        let composition = compose(&edit, 1920, 1080);
        assert_eq!(composition.parts.len(), 1);
        assert_eq!(
            (composition.parts[0].w, composition.parts[0].h),
            (1080, 1920)
        );
        let round = composition.round.unwrap();
        assert_eq!(round.crop.w, round.crop.h);
        assert_eq!((round.x, round.y, round.w), (48, 158, 340));
        assert_eq!(composition.bubble, Anchor::Top(542));

        edit.face = None;
        let composition = super::compose(&edit, 1920, 1080);
        assert!(composition.round.is_none());
        assert_eq!(composition.bubble, Anchor::Top(60));
    }

    #[test]
    fn parts_go_where_they_were_put() {
        let mut edit = edit(Layout::Game);
        edit.placement.camera = Some(Spot {
            x: 700,
            y: 1500,
            w: 300,
            h: 200,
        });
        let round = compose(&edit, 1920, 1080).round.unwrap();
        assert_eq!((round.x, round.y, round.w, round.h), (700, 1500, 200, 200));
        assert_eq!(round.crop.w, round.crop.h);

        edit.placement.camera = Some(Spot {
            x: 1070,
            y: 0,
            w: 900,
            h: 900,
        });
        let round = compose(&edit, 1920, 1080).round.unwrap();
        assert_eq!(
            (round.x, round.y),
            (WIDTH - 900 - ROUND_RING, ROUND_RING),
            "ring on the frame"
        );

        let mut edit = super::tests::edit(Layout::FaceScreen);
        edit.placement.screen = Some(Spot {
            x: 0,
            y: 1000,
            w: 1080,
            h: 600,
        });
        let composition = compose(&edit, 1920, 1080);
        let screen = composition.parts[1];
        assert_eq!((screen.y, screen.h), (1000, 600));
        assert!((f64::from(screen.crop.w) / f64::from(screen.crop.h) - 1.8).abs() < 0.02);
    }

    #[test]
    fn every_look_is_laid_out() {
        let mut edit = edit(Layout::FaceScreen);
        let mut look = edit.look();
        look.layout = Layout::Game;
        edit.sections
            .push(crate::render::edit::Section { at: 3.0, look });
        let looks = looks(&edit, 1920, 1080);
        assert_eq!(looks.len(), 2);
        assert_eq!(
            (looks[0].1.layout, looks[1].0, looks[1].1.layout),
            (Layout::FaceScreen, 3.0, Layout::Game)
        );
    }

    #[test]
    fn missing_crops_fall_back() {
        let mut edit = edit(Layout::FaceScreen);
        edit.face = None;
        assert_eq!(compose(&edit, 1920, 1080).layout, Layout::Screen);
        edit.screen = None;
        let composition = compose(&edit, 1920, 1080);
        assert_eq!(composition.parts[0].crop, whole(1920, 1080));
        let mut edit = self::edit(Layout::FaceScreen);
        edit.screen = None;
        assert_eq!(super::compose(&edit, 1920, 1080).layout, Layout::Face);
    }
}

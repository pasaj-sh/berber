//! Where things happen on the screen during one short: what changes between frames (typing,
//! scrolling, a cursor) and, less, where the picture has edges (text, code, UI). The part of
//! the screen a short shows is placed where most of it is.

use super::boxes::{Gray, sobel};
use super::{CropBox, Video};

/// A pixel changing this much between frames counts fully...
const MOTION_FULL: f32 = 48.0;
/// ...and an edge this strong.
const EDGE_FULL: f32 = 400.0;
const MOTION_POINTS: f32 = 1000.0;
const EDGE_POINTS: f32 = 250.0;
/// The usual place is kept unless another shows this much more.
const STAY: f64 = 1.25;
/// A pixel changing this much counts as moving...
const MOVING: f32 = 12.0;
/// ...and a row with this share of it moving is a band running across the
/// picture: a ticker, a scrolling overlay, a cut to another scene. It says nothing about
/// where on the screen to look.
const BAND: f64 = 0.5;
/// A band's own edges reach this many pixels past it.
const BAND_EDGE: usize = 2;

pub struct Activity {
    width: usize,
    height: usize,
    /// Pixels of the video per pixel looked at.
    scale: f64,
    /// Summed-area table of the points, `(height + 1) x (width + 1)`.
    table: Vec<u64>,
}

impl Activity {
    /// From bursts of frames taken across a short, each at least two frames of one size; a
    /// burst of another size than the first is left out. `None` without a usable burst.
    pub fn measure(bursts: &[Vec<Gray>], video_width: u32) -> Option<Self> {
        let usable = |burst: &&Vec<Gray>| {
            burst.len() >= 2
                && burst.iter().all(|f| {
                    f.width == burst[0].width
                        && f.height == burst[0].height
                        && f.width > 0
                        && f.height > 0
                        && f.data.len() == f.width * f.height
                })
        };
        let first = bursts.iter().find(usable)?;
        let (width, height) = (first[0].width, first[0].height);
        let mut points = vec![0u64; width * height];
        for burst in bursts
            .iter()
            .filter(usable)
            .filter(|b| b[0].width == width && b[0].height == height)
        {
            let pairs = (burst.len() - 1) as f32;
            let mut motion = vec![0f32; width * height];
            for pair in burst.windows(2) {
                for ((m, a), b) in motion.iter_mut().zip(&pair[0].data).zip(&pair[1].data) {
                    *m += f32::from(a.abs_diff(*b));
                }
            }
            motion.iter_mut().for_each(|m| *m /= pairs);
            let bands = bands(&motion, width, height);
            let gray: Vec<f32> = burst[0].data.iter().map(|&v| f32::from(v)).collect();
            let (gx, gy) = sobel(&gray, width, height);
            for (i, point) in points.iter_mut().enumerate() {
                if bands[i / width] {
                    continue;
                }
                let moved = motion[i].min(MOTION_FULL) / MOTION_FULL;
                let edge = (gx[i] + gy[i]).min(EDGE_FULL) / EDGE_FULL;
                *point += (moved * MOTION_POINTS + edge * EDGE_POINTS).round() as u64;
            }
        }
        let stride = width + 1;
        let mut table = vec![0u64; stride * (height + 1)];
        for y in 0..height {
            let mut run = 0;
            for x in 0..width {
                run += points[y * width + x];
                table[(y + 1) * stride + x + 1] = table[y * stride + x + 1] + run;
            }
        }
        Some(Self {
            width,
            height,
            scale: f64::from(video_width) / width as f64,
            table,
        })
    }

    /// Points inside `x0..x1, y0..y1` of the frames looked at.
    fn sum(&self, x0: usize, y0: usize, x1: usize, y1: usize) -> u64 {
        if x1 <= x0 || y1 <= y0 {
            return 0;
        }
        let stride = self.width + 1;
        let at = |x: usize, y: usize| self.table[y * stride + x];
        at(x1, y1) + at(x0, y0) - at(x1, y0) - at(x0, y1)
    }

    /// `crop`, in pixels of the video, in pixels looked at.
    fn bounds(&self, crop: CropBox) -> (usize, usize, usize, usize) {
        let to = |v: u32, limit: usize| ((f64::from(v) / self.scale).round() as usize).min(limit);
        (
            to(crop.x, self.width),
            to(crop.y, self.height),
            to(crop.x + crop.w, self.width),
            to(crop.y + crop.h, self.height),
        )
    }

    /// The activity `crop` shows, not counting what is inside `except`.
    pub fn inside(&self, crop: CropBox, except: Option<CropBox>) -> u64 {
        let (x0, y0, x1, y1) = self.bounds(crop);
        let all = self.sum(x0, y0, x1, y1);
        let Some(except) = except else { return all };
        let (ex0, ey0, ex1, ey1) = self.bounds(except);
        all - self.sum(x0.max(ex0), y0.max(ey0), x1.min(ex1), y1.min(ey1))
    }

    /// A box the size of `like` placed where it shows the most activity, clear of `avoid`
    /// when it can be. `like` stays where it is unless another place clearly shows more;
    /// between places showing the same, the one nearest `like` wins.
    pub fn place(&self, like: CropBox, video: Video, avoid: Option<CropBox>) -> CropBox {
        let (w, h) = (like.w.min(video.width & !1), like.h.min(video.height & !1));
        let clear = |crop: &CropBox| avoid.is_none_or(|a| !overlaps(crop, &a));
        let steps_x = ((f64::from(video.width - w) / self.scale).floor() as usize).min(self.width);
        let steps_y =
            ((f64::from(video.height - h) / self.scale).floor() as usize).min(self.height);
        let mut places: Vec<CropBox> = Vec::new();
        for y in 0..=steps_y {
            for x in 0..=steps_x {
                let crop = CropBox::fit(
                    x as f64 * self.scale,
                    y as f64 * self.scale,
                    f64::from(w),
                    f64::from(h),
                    video.width,
                    video.height,
                );
                if places.last() != Some(&crop) {
                    places.push(crop);
                }
            }
        }
        if places.iter().any(clear) {
            places.retain(clear);
        }
        let (cx, cy) = like.center();
        let distance = |crop: &CropBox| {
            let (x, y) = crop.center();
            (x - cx).powi(2) + (y - cy).powi(2)
        };
        let Some(best) = places.iter().copied().max_by(|a, b| {
            self.inside(*a, avoid)
                .cmp(&self.inside(*b, avoid))
                .then(distance(b).total_cmp(&distance(a)))
        }) else {
            return like;
        };
        let kept = CropBox { w, h, ..like };
        let stays = clear(&kept) || !places.iter().any(clear);
        if stays && self.inside(kept, avoid) as f64 * STAY >= self.inside(best, avoid) as f64 {
            return CropBox::fit(
                f64::from(kept.x),
                f64::from(kept.y),
                f64::from(w),
                f64::from(h),
                video.width,
                video.height,
            );
        }
        best
    }
}

/// The rows that are bands of motion.
fn bands(motion: &[f32], width: usize, height: usize) -> Vec<bool> {
    let mut rows = vec![0usize; height];
    for (i, m) in motion.iter().enumerate() {
        if *m >= MOVING {
            rows[i / width] += 1;
        }
    }
    let band = |counts: &[usize], length: usize| -> Vec<bool> {
        let moving: Vec<bool> = counts
            .iter()
            .map(|&n| n as f64 > length as f64 * BAND)
            .collect();
        (0..counts.len())
            .map(|i| {
                let near = i.saturating_sub(BAND_EDGE)..(i + BAND_EDGE + 1).min(counts.len());
                moving[near].iter().any(|&m| m)
            })
            .collect()
    };
    band(&rows, width)
}

fn overlaps(a: &CropBox, b: &CropBox) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

#[cfg(test)]
mod tests {
    use super::*;

    const HD: Video = Video {
        width: 1920,
        height: 1080,
        fps: 60.0,
    };

    /// A 320x180 burst: a still dark screen with a few faint stripes, and something changing
    /// in `busy` (x0, y0, x1, y1).
    fn burst(busy: Option<(usize, usize, usize, usize)>, seed: u32) -> Vec<Gray> {
        let (width, height) = (320, 180);
        let mut state = seed.max(1);
        let mut noise = move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state % 120) as u8
        };
        (0..3)
            .map(|_| {
                let mut data = vec![20u8; width * height];
                for y in (0..height).step_by(30) {
                    for x in 0..width {
                        data[y * width + x] = 26;
                    }
                }
                if let Some((x0, y0, x1, y1)) = busy {
                    for y in y0..y1 {
                        for x in x0..x1 {
                            data[y * width + x] = 60 + noise();
                        }
                    }
                }
                Gray {
                    width,
                    height,
                    data,
                }
            })
            .collect()
    }

    fn like() -> CropBox {
        CropBox {
            x: 360,
            y: 90,
            w: 1200,
            h: 900,
        }
    }

    fn contains(crop: CropBox, x0: u32, y0: u32, x1: u32, y1: u32) -> bool {
        crop.x <= x0 && crop.y <= y0 && crop.x + crop.w >= x1 && crop.y + crop.h >= y1
    }

    #[test]
    fn follows_what_changes_on_the_screen() {
        let busy = (10, 40, 90, 120);
        let bursts = [burst(Some(busy), 3), burst(Some(busy), 9)];
        let activity = Activity::measure(&bursts, 1920).unwrap();
        let crop = activity.place(like(), HD, None);
        assert_eq!((crop.w, crop.h), (1200, 900));
        assert!(contains(crop, 60, 240, 540, 720), "{crop:?}");
        assert!(
            crop.x >= 40,
            "as near the usual place as still shows it all: {crop:?}"
        );
        assert_eq!(
            activity.place(like(), HD, None),
            crop,
            "the same every time"
        );

        let right = (230, 20, 318, 170);
        let activity = Activity::measure(&[burst(Some(right), 5)], 1920).unwrap();
        let crop = activity.place(like(), HD, None);
        assert!(contains(crop, 1380, 120, 1908, 1020), "{crop:?}");
    }

    #[test]
    fn a_still_screen_keeps_the_usual_place() {
        let activity = Activity::measure(&[burst(None, 1)], 1920).unwrap();
        assert_eq!(activity.place(like(), HD, None), like());

        let small = (150, 80, 170, 100);
        let activity = Activity::measure(&[burst(Some(small), 1)], 1920).unwrap();
        assert_eq!(activity.place(like(), HD, None), like(), "already in view");
    }

    #[test]
    fn a_ticker_across_the_picture_is_not_where_to_look() {
        let ticker = (0, 168, 320, 178);
        let activity = Activity::measure(&[burst(Some(ticker), 4)], 1920).unwrap();
        assert_eq!(activity.place(like(), HD, None), like());

        let busy = (10, 40, 90, 120);
        let mut both = burst(Some(busy), 6);
        for (frame, other) in both.iter_mut().zip(burst(Some(ticker), 8)) {
            for y in ticker.1..ticker.3 {
                let row = y * 320;
                frame.data[row..row + 320].copy_from_slice(&other.data[row..row + 320]);
            }
        }
        let activity = Activity::measure(&[both], 1920).unwrap();
        let crop = activity.place(like(), HD, None);
        assert!(contains(crop, 60, 240, 540, 720), "{crop:?}");
        assert!(
            crop.y <= like().y,
            "not pulled down to the ticker: {crop:?}"
        );
    }

    #[test]
    fn stays_clear_of_the_camera() {
        let cam = CropBox {
            x: 1500,
            y: 40,
            w: 390,
            h: 220,
        };
        let busy = (250, 0, 320, 60);
        let activity = Activity::measure(&[burst(Some(busy), 7)], 1920).unwrap();
        let usual = CropBox { x: 300, ..like() };
        let crop = activity.place(usual, HD, Some(cam));
        assert!(!overlaps(&crop, &cam), "{crop:?}");
        assert!(crop.x >= 240, "as close as it gets: {crop:?}");

        let wide = CropBox {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        assert_eq!(
            activity.place(wide, HD, Some(cam)),
            wide,
            "no room to avoid it"
        );
    }

    #[test]
    fn game_crops_slide_across() {
        let tall = CropBox {
            x: 656,
            y: 0,
            w: 608,
            h: 1080,
        };
        let busy = (20, 0, 80, 180);
        let activity = Activity::measure(&[burst(Some(busy), 2)], 1920).unwrap();
        let crop = activity.place(tall, HD, None);
        assert_eq!((crop.w, crop.h, crop.y), (608, 1080, 0));
        assert!(contains(crop, 120, 0, 480, 1080), "{crop:?}");
    }

    #[test]
    fn needs_a_burst() {
        assert!(Activity::measure(&[], 1920).is_none());
        let mut one = burst(None, 1);
        one.truncate(1);
        assert!(Activity::measure(&[one.clone()], 1920).is_none());
        let mut odd = burst(None, 1);
        odd[1].width = 10;
        assert!(Activity::measure(&[odd], 1920).is_none());
        let activity = Activity::measure(&[one, burst(None, 1)], 1920).unwrap();
        assert_eq!(activity.scale, 6.0);
    }
}

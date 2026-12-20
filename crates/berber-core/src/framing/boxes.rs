//! Finding the camera box in a stream picture. The camera is the part of a stream that never
//! stops changing (sensor noise, movement), while the screen around it holds still between
//! frames: the box is active inside and quiet just outside, and its border has edges.

use super::Rect;

/// One grayscale frame, a byte per pixel, row by row.
#[derive(Debug, Clone, PartialEq)]
pub struct Gray {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

/// A pixel counts as changing when the frames differ by more than this on average.
const ACTIVE: f32 = 0.6;
const BLUR_SIGMA: f32 = 1.5;
/// How far around a box is looked at for quiet, in pixels of a 960 px wide frame.
const RING: usize = 6;

/// What a burst of frames shows: where the picture changes, and where its edges are.
pub struct Motion {
    width: usize,
    height: usize,
    /// Summed-area table of the changing pixels, `(height + 1) x (width + 1)`.
    active: Vec<u32>,
    /// Vertical edges summed down each column, `(height + 1) x width`.
    columns: Vec<f32>,
    /// Horizontal edges summed along each row, `height x (width + 1)`.
    rows: Vec<f32>,
}

/// The best box and how good it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Found {
    pub score: f64,
    pub rect: Rect,
}

impl Motion {
    /// `None` without at least two frames of the same size.
    pub fn new(frames: &[Gray]) -> Option<Self> {
        let first = frames.first()?;
        let (width, height) = (first.width, first.height);
        if frames.len() < 2
            || width == 0
            || height == 0
            || frames
                .iter()
                .any(|f| f.width != width || f.height != height || f.data.len() != width * height)
        {
            return None;
        }
        let mut diff = vec![0f32; width * height];
        for pair in frames.windows(2) {
            for ((d, a), b) in diff.iter_mut().zip(&pair[0].data).zip(&pair[1].data) {
                *d += f32::from(a.abs_diff(*b));
            }
        }
        let count = (frames.len() - 1) as f32;
        diff.iter_mut().for_each(|d| *d /= count);
        let blurred = blur(&diff, width, height, BLUR_SIGMA);

        let mut active = vec![0u32; (width + 1) * (height + 1)];
        for y in 0..height {
            let mut run = 0;
            for x in 0..width {
                run += u32::from(blurred[y * width + x] > ACTIVE);
                active[(y + 1) * (width + 1) + x + 1] = active[y * (width + 1) + x + 1] + run;
            }
        }

        let gray: Vec<f32> = first.data.iter().map(|&v| f32::from(v)).collect();
        let (gx, gy) = sobel(&gray, width, height);
        let gx = dilate(&gx, width, height, 2, 0);
        let gy = dilate(&gy, width, height, 0, 2);
        let mut columns = vec![0f32; (height + 1) * width];
        for y in 0..height {
            for x in 0..width {
                columns[(y + 1) * width + x] = columns[y * width + x] + gx[y * width + x];
            }
        }
        let mut rows = vec![0f32; height * (width + 1)];
        for y in 0..height {
            for x in 0..width {
                rows[y * (width + 1) + x + 1] = rows[y * (width + 1) + x] + gy[y * width + x];
            }
        }
        Some(Self {
            width,
            height,
            active,
            columns,
            rows,
        })
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    fn active_in(&self, x: usize, y: usize, w: usize, h: usize) -> f64 {
        let stride = self.width + 1;
        let at = |x: usize, y: usize| i64::from(self.active[y * stride + x]);
        (at(x + w, y + h) - at(x + w, y) - at(x, y + h) + at(x, y)) as f64
    }

    /// The mean edge strength along the four sides; the second weakest, as one side may be
    /// hidden by the frame's edge.
    fn border(&self, x: usize, y: usize, w: usize, h: usize) -> f64 {
        let column = |cx: usize| {
            f64::from(self.columns[(y + h) * self.width + cx] - self.columns[y * self.width + cx])
                / h as f64
        };
        let row = |ry: usize| {
            let stride = self.width + 1;
            f64::from(self.rows[ry * stride + x + w] - self.rows[ry * stride + x]) / w as f64
        };
        let mut sides = [column(x), column(x + w - 1), row(y), row(y + h - 1)];
        sides.sort_by(f64::total_cmp);
        sides[1]
    }

    /// How much more the inside of the box changes than a ring just outside it, plus a little
    /// for edges along its border.
    pub fn score(&self, rect: Rect) -> f64 {
        let Rect { x, y, w, h } = rect;
        let inside = self.active_in(x, y, w, h);
        let (x0, y0) = (x.saturating_sub(RING), y.saturating_sub(RING));
        let (x1, y1) = (
            (x + w + RING).min(self.width),
            (y + h + RING).min(self.height),
        );
        let outer = self.active_in(x0, y0, x1 - x0, y1 - y0);
        let ring_area = ((x1 - x0) * (y1 - y0) - w * h) as f64;
        let ring = if ring_area > 0.0 {
            (outer - inside) / ring_area
        } else {
            0.0
        };
        let motion = inside / (w * h) as f64 - ring;
        motion * 100.0 + self.border(x, y, w, h) * 0.05
    }

    /// The best 16:9 box, `widths` wide, that holds all of `face`.
    pub fn search(&self, face: Rect, widths: (usize, usize)) -> Option<Found> {
        let mut best: Option<Found> = None;
        let (min_w, max_w) = (widths.0.max(face.w).max(2), widths.1.min(self.width));
        for w in (min_w..=max_w).step_by(2) {
            let h = (w * 9 + 8) / 16;
            if h < face.h || h > self.height {
                continue;
            }
            let xs = (face.x + face.w).saturating_sub(w)..=face.x.min(self.width - w);
            let ys = (face.y + face.h).saturating_sub(h)..=face.y.min(self.height - h);
            for y in ys {
                for x in xs.clone() {
                    let rect = Rect { x, y, w, h };
                    let score = self.score(rect);
                    if best.is_none_or(|b| score > b.score) {
                        best = Some(Found { score, rect });
                    }
                }
            }
        }
        best
    }
}

fn blur(src: &[f32], width: usize, height: usize, sigma: f32) -> Vec<f32> {
    let radius = (sigma * 4.0).round() as isize;
    let kernel: Vec<f32> = (-radius..=radius)
        .map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp())
        .collect();
    let total: f32 = kernel.iter().sum();
    let kernel: Vec<f32> = kernel.iter().map(|k| k / total).collect();
    let pass = |src: &[f32], horizontal: bool| -> Vec<f32> {
        let mut out = vec![0f32; src.len()];
        for y in 0..height {
            for x in 0..width {
                let mut sum = 0.0;
                for (k, weight) in kernel.iter().enumerate() {
                    let offset = k as isize - radius;
                    let (sx, sy) = if horizontal {
                        (reflect(x as isize + offset, width), y)
                    } else {
                        (x, reflect(y as isize + offset, height))
                    };
                    sum += weight * src[sy * width + sx];
                }
                out[y * width + x] = sum;
            }
        }
        out
    };
    pass(&pass(src, true), false)
}

/// Mirrors an index that runs off either end, the way image filters treat borders.
fn reflect(i: isize, len: usize) -> usize {
    let len = len as isize;
    if len == 1 {
        return 0;
    }
    let mut i = i;
    while i < 0 || i >= len {
        i = if i < 0 { -i } else { 2 * (len - 1) - i };
    }
    i as usize
}

/// Absolute 3x3 Sobel gradients: across (vertical edges) and down (horizontal edges).
pub(crate) fn sobel(src: &[f32], width: usize, height: usize) -> (Vec<f32>, Vec<f32>) {
    let at = |x: isize, y: isize| src[reflect(y, height) * width + reflect(x, width)];
    let mut gx = vec![0f32; src.len()];
    let mut gy = vec![0f32; src.len()];
    for y in 0..height as isize {
        for x in 0..width as isize {
            let dx = (at(x + 1, y - 1) + 2.0 * at(x + 1, y) + at(x + 1, y + 1))
                - (at(x - 1, y - 1) + 2.0 * at(x - 1, y) + at(x - 1, y + 1));
            let dy = (at(x - 1, y + 1) + 2.0 * at(x, y + 1) + at(x + 1, y + 1))
                - (at(x - 1, y - 1) + 2.0 * at(x, y - 1) + at(x + 1, y - 1));
            let i = y as usize * width + x as usize;
            gx[i] = dx.abs();
            gy[i] = dy.abs();
        }
    }
    (gx, gy)
}

/// The largest value within `rx` pixels across and `ry` down.
fn dilate(src: &[f32], width: usize, height: usize, rx: usize, ry: usize) -> Vec<f32> {
    let mut out = vec![0f32; src.len()];
    for y in 0..height {
        for x in 0..width {
            let mut max = 0f32;
            for sy in y.saturating_sub(ry)..=(y + ry).min(height - 1) {
                for sx in x.saturating_sub(rx)..=(x + rx).min(width - 1) {
                    max = max.max(src[sy * width + sx]);
                }
            }
            out[y * width + x] = max;
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A static "screen" with text-like stripes, and a noisy, moving 16:9 "camera" with a
    /// light border at `cam`.
    pub(crate) fn frames(width: usize, height: usize, cam: Rect, count: usize) -> Vec<Gray> {
        let mut seed = 7u32;
        let mut noise = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed % 40) as u8
        };
        (0..count)
            .map(|_| {
                let mut data = vec![30u8; width * height];
                for y in 0..height {
                    for x in 0..width {
                        if y % 12 < 2 && x % 50 < 35 {
                            data[y * width + x] = 200;
                        }
                    }
                }
                for y in cam.y..cam.y + cam.h {
                    for x in cam.x..cam.x + cam.w {
                        let border = x < cam.x + 2
                            || x >= cam.x + cam.w - 2
                            || y < cam.y + 2
                            || y >= cam.y + cam.h - 2;
                        data[y * width + x] = if border { 240 } else { 90 + noise() };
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

    #[test]
    fn finds_the_moving_box_around_a_face() {
        let cam = Rect {
            x: 700,
            y: 20,
            w: 200,
            h: 113,
        };
        let frames = frames(960, 540, cam, 6);
        let motion = Motion::new(&frames).unwrap();
        let face = Rect {
            x: 780,
            y: 50,
            w: 30,
            h: 38,
        };
        let found = motion.search(face, (96, 384)).unwrap();
        let r = found.rect;
        assert!(
            r.x.abs_diff(cam.x) <= 3 && r.y.abs_diff(cam.y) <= 3 && r.w.abs_diff(cam.w) <= 4,
            "{found:?}"
        );
        assert!(found.score > 50.0, "{found:?}");

        let elsewhere = Rect {
            x: 100,
            y: 300,
            w: 200,
            h: 113,
        };
        let still = motion.score(elsewhere);
        assert!(still < found.score / 5.0, "{still} for a still part");
    }

    #[test]
    fn needs_two_frames_of_one_size() {
        let cam = Rect {
            x: 10,
            y: 10,
            w: 32,
            h: 18,
        };
        let one = frames(64, 36, cam, 1);
        assert!(Motion::new(&one).is_none());
        let mut two = frames(64, 36, cam, 2);
        two[1].width = 32;
        assert!(Motion::new(&two).is_none());
        assert!(Motion::new(&[]).is_none());
    }

    #[test]
    fn borders_reflect() {
        assert_eq!(reflect(-1, 5), 1);
        assert_eq!(reflect(5, 5), 3);
        assert_eq!(reflect(2, 5), 2);
        assert_eq!(reflect(-3, 1), 0);
    }
}

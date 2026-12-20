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

/// Borders that stay put while the rest of the picture changes, such as a camera box over a
/// game, found across frames seconds apart.
pub struct Lines {
    width: usize,
    height: usize,
    /// For each column `x`, how many rows have a border between `x - 1` and `x`, summed down;
    /// `(height + 1) x width`.
    columns: Vec<u32>,
    /// For each row `y`, how many columns have a border between `y - 1` and `y`, summed
    /// along; `height x (width + 1)`.
    rows: Vec<u32>,
}

/// An edge this strong in most frames is a border...
const EDGE: f32 = 60.0;
/// ...and so is a step this big in how much pixels change from frame to frame.
const CHANGE_STEP: f32 = 12.0;
/// The change on each side is measured this far from the line, over this many pixels.
const STRIP: (usize, usize) = (1, 4);
/// A box whose every side is a border for this share of its length is a drawn box.
pub(crate) const LINE: f64 = 0.7;
/// Each side of the box is looked for among this many of the strongest lines, this far apart.
const LINE_CANDIDATES: usize = 10;
const LINE_APART: usize = 3;
/// A side whose line goes on past the box this strongly is some other edge.
const RUNS_ON: f64 = 0.8;
/// Where a line is this strong in most places, lines say nothing.
const BUSY: f64 = 0.6;
/// Of boxes scoring nearly the best, the biggest is kept: lines inside a camera (a shelf, a
/// door) can frame a face too.
const NEARLY: f64 = 0.95;

impl Lines {
    /// `None` without a frame, or with frames of different sizes.
    pub fn new(frames: &[Gray]) -> Option<Self> {
        let first = frames.first()?;
        let (width, height) = (first.width, first.height);
        if width < 3
            || height < 3
            || frames
                .iter()
                .any(|f| f.width != width || f.height != height || f.data.len() != width * height)
        {
            return None;
        }
        let (gxs, gys): (Vec<Vec<f32>>, Vec<Vec<f32>>) = frames
            .iter()
            .map(|frame| {
                let gray: Vec<f32> = frame.data.iter().map(|&v| f32::from(v)).collect();
                sobel(&gray, width, height)
            })
            .unzip();
        let middle = (frames.len() - 1) / 2;
        let mut values = vec![0f32; frames.len()];
        let mut persistent = |all: &[Vec<f32>]| {
            (0..width * height)
                .map(|i| {
                    for (value, g) in values.iter_mut().zip(all) {
                        *value = g[i];
                    }
                    *values.select_nth_unstable_by(middle, f32::total_cmp).1
                })
                .collect::<Vec<f32>>()
        };
        let gx = persistent(&gxs);
        let gy = persistent(&gys);

        let n = frames.len() as f32;
        let spread: Vec<f32> = (0..width * height)
            .map(|i| {
                let mean = frames.iter().map(|f| f32::from(f.data[i])).sum::<f32>() / n;
                let var = frames
                    .iter()
                    .map(|f| (f32::from(f.data[i]) - mean).powi(2))
                    .sum::<f32>()
                    / n;
                var.sqrt()
            })
            .collect();
        // Sums of the spread along rows and down columns, to average strips beside a line.
        let mut along = vec![0f32; height * (width + 1)];
        for y in 0..height {
            for x in 0..width {
                along[y * (width + 1) + x + 1] = along[y * (width + 1) + x] + spread[y * width + x];
            }
        }
        let mut down = vec![0f32; (height + 1) * width];
        for y in 0..height {
            for x in 0..width {
                down[(y + 1) * width + x] = down[y * width + x] + spread[y * width + x];
            }
        }
        let (gap, strip) = STRIP;
        let strip_x = |y: usize, x0: usize, x1: usize| {
            let (x0, x1) = (x0.min(width), x1.min(width));
            if x1 <= x0 {
                return 0.0;
            }
            (along[y * (width + 1) + x1] - along[y * (width + 1) + x0]) / (x1 - x0) as f32
        };
        let strip_y = |x: usize, y0: usize, y1: usize| {
            let (y0, y1) = (y0.min(height), y1.min(height));
            if y1 <= y0 {
                return 0.0;
            }
            (down[y1 * width + x] - down[y0 * width + x]) / (y1 - y0) as f32
        };

        // A step in change shows a little either side of where it is; only its peak counts.
        let step_x = |y: usize, x: usize| {
            let before = strip_x(y, x.saturating_sub(gap + strip), x.saturating_sub(gap));
            (before - strip_x(y, x + gap, x + gap + strip)).abs()
        };
        let step_y = |x: usize, y: usize| {
            let before = strip_y(x, y.saturating_sub(gap + strip), y.saturating_sub(gap));
            (before - strip_y(x, y + gap, y + gap + strip)).abs()
        };
        let peak =
            |at: f32, before: f32, after: f32| at >= CHANGE_STEP && at >= before && at >= after;
        let mut columns = vec![0u32; (height + 1) * width];
        for y in 0..height {
            for x in 1..width {
                let edge = gx[y * width + x - 1].max(gx[y * width + x]) >= EDGE;
                let step = peak(step_x(y, x), step_x(y, x - 1), step_x(y, x + 1));
                columns[(y + 1) * width + x] = columns[y * width + x] + u32::from(edge || step);
            }
        }
        let mut rows = vec![0u32; height * (width + 1)];
        for y in 1..height {
            for x in 0..width {
                let edge = gy[(y - 1) * width + x].max(gy[y * width + x]) >= EDGE;
                let step = peak(step_y(x, y), step_y(x, y - 1), step_y(x, y + 1));
                rows[y * (width + 1) + x + 1] = rows[y * (width + 1) + x] + u32::from(edge || step);
            }
        }
        Some(Self {
            width,
            height,
            columns,
            rows,
        })
    }

    /// The share of rows `y0..y1` with a border just left of column `x`; at the picture's own
    /// edge, `None`.
    fn column(&self, x: usize, y0: usize, y1: usize) -> Option<f64> {
        if x == 0 || x >= self.width || y1 <= y0 {
            return None;
        }
        let at = |y: usize| f64::from(self.columns[y * self.width + x]);
        Some((at(y1) - at(y0)) / (y1 - y0) as f64)
    }

    /// The share of columns `x0..x1` with a border just above row `y`; at the picture's own
    /// edge, `None`.
    fn row(&self, y: usize, x0: usize, x1: usize) -> Option<f64> {
        if y == 0 || y >= self.height || x1 <= x0 {
            return None;
        }
        let at = |x: usize| f64::from(self.rows[y * (self.width + 1) + x]);
        Some((at(x1) - at(x0)) / (x1 - x0) as f64)
    }

    /// Whether a side of `rect` is part of a line that runs on well past it, like the edge
    /// of a bar across the screen: the edge of something else, not of a box.
    fn runs_on(&self, rect: Rect) -> bool {
        let Rect { x, y, w, h } = rect;
        let long = |from: usize, to: usize, length: usize| to >= from + (length / 2).max(8);
        let row_runs = |ry: usize| {
            (long(0, x, w) && self.row(ry, 0, x).is_some_and(|s| s >= RUNS_ON))
                || (long(x + w, self.width, w)
                    && self
                        .row(ry, x + w, self.width)
                        .is_some_and(|s| s >= RUNS_ON))
        };
        let column_runs = |cx: usize| {
            (long(0, y, h) && self.column(cx, 0, y).is_some_and(|s| s >= RUNS_ON))
                || (long(y + h, self.height, h)
                    && self
                        .column(cx, y + h, self.height)
                        .is_some_and(|s| s >= RUNS_ON))
        };
        row_runs(y) || row_runs(y + h) || column_runs(x) || column_runs(x + w)
    }

    /// How surely `rect` is a drawn box, `0.0..=1.0`: its weakest side, the picture's edges not
    /// counting. `None` when fewer than two sides are inside the picture.
    pub fn score(&self, rect: Rect) -> Option<f64> {
        let Rect { x, y, w, h } = rect;
        let sides = [
            self.column(x, y, y + h),
            self.column(x + w, y, y + h),
            self.row(y, x, x + w),
            self.row(y + h, x, x + w),
        ];
        let inside: Vec<f64> = sides.into_iter().flatten().collect();
        (inside.len() >= 2).then(|| inside.into_iter().fold(f64::INFINITY, f64::min))
    }

    /// The strongest lines across `range`, by `strength`, and the picture's edge `edge`; and
    /// how strong a line there usually is.
    fn candidates(
        range: std::ops::Range<usize>,
        edge: Option<usize>,
        strength: impl Fn(usize) -> Option<f64>,
    ) -> (Vec<usize>, f64) {
        let mut values: Vec<(usize, f64)> =
            range.filter_map(|i| strength(i).map(|s| (i, s))).collect();
        values.sort_by(|a, b| b.1.total_cmp(&a.1));
        let usual = values.get(values.len() / 2).map_or(0.0, |v| v.1);
        let mut found: Vec<usize> = Vec::new();
        for &(i, _) in &values {
            if found.len() == LINE_CANDIDATES {
                break;
            }
            if found.iter().all(|f| f.abs_diff(i) >= LINE_APART) {
                found.push(i);
            }
        }
        found.extend(edge);
        (found, usual)
    }

    /// `None` when no box is clear enough, or when the picture around the face is so busy
    /// (text, a frameless camera over a desktop) that lines are everywhere.
    pub fn frame_around(&self, face: Rect, max: (usize, usize)) -> Option<Found> {
        let (width, height) = (self.width, self.height);
        let face_x1 = (face.x + face.w).min(width);
        let face_y1 = (face.y + face.h).min(height);
        let (max_w, max_h) = (max.0.min(width), max.1.min(height));
        // Sides are first looked for beside the face and below it, where the camera surely
        // is: across the face's height and the next, and from one face width left of it to
        // one right.
        let band_y = (face.y, (face.y + 2 * face.h).min(height));
        let band_x = (face.x.saturating_sub(face.w), (face_x1 + face.w).min(width));
        let (lefts, lefts_usual) = Self::candidates(
            face_x1.saturating_sub(max_w)..face.x,
            (face_x1 <= max_w).then_some(0),
            |x| self.column(x, band_y.0, band_y.1),
        );
        let (rights, rights_usual) = Self::candidates(
            face_x1 + 1..(face.x + max_w).min(width),
            (face.x + max_w >= width).then_some(width),
            |x| self.column(x, band_y.0, band_y.1),
        );
        let (tops, tops_usual) = Self::candidates(
            face_y1.saturating_sub(max_h)..face.y,
            (face_y1 <= max_h).then_some(0),
            |y| self.row(y, band_x.0, band_x.1),
        );
        let (bottoms, bottoms_usual) = Self::candidates(
            face_y1 + 1..(face.y + max_h).min(height),
            (face.y + max_h >= height).then_some(height),
            |y| self.row(y, band_x.0, band_x.1),
        );
        if [lefts_usual, rights_usual, tops_usual, bottoms_usual]
            .iter()
            .any(|usual| *usual >= BUSY)
        {
            return None;
        }
        let mut found: Vec<Found> = Vec::new();
        for &x0 in &lefts {
            for &x1 in &rights {
                for &y0 in &tops {
                    for &y1 in &bottoms {
                        let (w, h) = (x1 - x0, y1 - y0);
                        let aspect = w as f64 / h as f64;
                        let small_face = (face.w * face.h) as f64 <= 0.15 * (w * h) as f64;
                        if w > max_w || h > max_h || !(0.75..=2.4).contains(&aspect) || !small_face
                        {
                            continue;
                        }
                        let rect = Rect { x: x0, y: y0, w, h };
                        if self.runs_on(rect) {
                            continue;
                        }
                        if let Some(score) = self.score(rect).filter(|s| *s >= LINE) {
                            found.push(Found { score, rect });
                        }
                    }
                }
            }
        }
        let best = found.iter().map(|f| f.score).fold(0.0, f64::max);
        found
            .into_iter()
            .filter(|f| f.score >= best * NEARLY)
            .max_by_key(|f| f.rect.w * f.rect.h)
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

    /// Frames of a game that keeps changing, with a camera box at `cam` showing a still room
    /// (soft shading, no drawn frame) and a face; frames seconds apart.
    fn game_frames(width: usize, height: usize, cam: Rect, count: usize) -> Vec<Gray> {
        let mut seed = 11u32;
        let mut noise = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        (0..count)
            .map(|k| {
                let mut data = vec![0u8; width * height];
                // A blob that moves from frame to frame, sometimes as dark as the room.
                let (bx, by) = (noise() as usize % width, noise() as usize % height);
                let shade = (noise() % 200) as u8;
                let (px, py) = (k * 5, k * 7);
                for y in 0..height {
                    for x in 0..width {
                        let near = x.abs_diff(bx) < 60 && y.abs_diff(by) < 40;
                        let base = (((x + px) / 16 + (y + py) / 16) * 23) % 256;
                        data[y * width + x] = if near { shade } else { base as u8 };
                    }
                }
                for y in cam.y..cam.y + cam.h {
                    for x in cam.x..cam.x + cam.w {
                        let room = 40 + ((x - cam.x) * 60 / cam.w) as u8 + (noise() % 4) as u8;
                        data[y * width + x] = room;
                    }
                }
                let face = (cam.x + cam.w / 2 - 10, cam.y + cam.h / 3);
                for y in face.1..face.1 + 26 {
                    for x in face.0..face.0 + 20 {
                        data[y * width + x] = 180 + (noise() % 20) as u8;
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
    fn finds_a_camera_box_over_a_game_from_its_border() {
        let (width, height) = (480, 270);
        let cam = Rect {
            x: 300,
            y: 150,
            w: 120,
            h: 110,
        };
        let frames = game_frames(width, height, cam, 7);
        let lines = Lines::new(&frames).unwrap();
        let face = Rect {
            x: cam.x + cam.w / 2 - 10,
            y: cam.y + cam.h / 3,
            w: 20,
            h: 26,
        };
        let found = lines.frame_around(face, (240, 189)).unwrap();
        let r = found.rect;
        assert!(
            r.x.abs_diff(cam.x) <= 2
                && r.y.abs_diff(cam.y) <= 2
                && (r.x + r.w).abs_diff(cam.x + cam.w) <= 2
                && (r.y + r.h).abs_diff(cam.y + cam.h) <= 2,
            "{found:?}"
        );
        assert!(found.score >= 0.9, "{found:?}");
        let inside = Rect {
            x: cam.x + 20,
            y: cam.y + 10,
            w: 80,
            h: 80,
        };
        assert!(
            lines.score(inside).unwrap() < 0.5,
            "no border inside the camera"
        );
    }

    #[test]
    fn a_camera_box_may_touch_the_picture_edge() {
        let (width, height) = (480, 270);
        let cam = Rect {
            x: 330,
            y: 140,
            w: 150,
            h: 130,
        };
        let frames = game_frames(width, height, cam, 5);
        let lines = Lines::new(&frames).unwrap();
        let face = Rect {
            x: cam.x + cam.w / 2 - 10,
            y: cam.y + cam.h / 3,
            w: 20,
            h: 26,
        };
        let r = lines.frame_around(face, (240, 189)).unwrap().rect;
        assert_eq!((r.x + r.w, r.y + r.h), (width, height), "{r:?}");
        assert!(
            r.x.abs_diff(cam.x) <= 2 && r.y.abs_diff(cam.y) <= 2,
            "{r:?}"
        );
    }

    #[test]
    fn lines_everywhere_say_nothing() {
        let (width, height) = (240, 135);
        let frame = |shift: usize| Gray {
            width,
            height,
            data: (0..width * height)
                .map(|i| if (i % width + shift) % 4 < 2 { 230 } else { 20 })
                .collect(),
        };
        let lines = Lines::new(&[frame(0), frame(1), frame(2)]).unwrap();
        let face = Rect {
            x: 100,
            y: 50,
            w: 16,
            h: 20,
        };
        assert_eq!(lines.frame_around(face, (120, 94)), None);
        assert!(Lines::new(&[]).is_none());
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

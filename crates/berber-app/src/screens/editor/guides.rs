#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    fn xs(&self) -> [f64; 3] {
        [self.x, self.x + self.w / 2.0, self.x + self.w]
    }

    fn ys(&self) -> [f64; 3] {
        [self.y, self.y + self.h / 2.0, self.y + self.h]
    }
}

/// A line something snapped to: an up-and-down one at `x = at` when `vertical`, else an
/// across one at `y = at`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Guide {
    pub vertical: bool,
    pub at: f64,
}

#[derive(Debug, Default)]
pub(super) struct Lines {
    xs: Vec<f64>,
    ys: Vec<f64>,
}

impl Lines {
    /// The frame's edges, a `margin` inside them, its thirds and middle, and every edge and
    /// middle of `others`.
    pub(super) fn new(width: f64, height: f64, margin: f64, others: &[Rect]) -> Self {
        let frame = |side: f64| {
            let mut lines = vec![0.0, side / 3.0, side / 2.0, side * 2.0 / 3.0, side];
            if margin > 0.0 {
                lines.extend([margin, side - margin]);
            }
            lines
        };
        let mut xs = frame(width);
        let mut ys = frame(height);
        for other in others {
            xs.extend(other.xs());
            ys.extend(other.ys());
        }
        Self { xs, ys }
    }
}

/// How far to shift so that one of `points` lands on one of `lines`, when one is within `reach`.
fn nearest(points: &[f64], lines: &[f64], reach: f64) -> Option<f64> {
    points
        .iter()
        .flat_map(|p| lines.iter().map(move |l| l - p))
        .filter(|shift| shift.abs() <= reach)
        .min_by(|a, b| a.abs().total_cmp(&b.abs()))
}

const ON_LINE: f64 = 0.5;

fn touching(rect: &Rect, lines: &Lines) -> Vec<Guide> {
    let on = |points: [f64; 3], lines: &[f64], vertical: bool| {
        let mut found: Vec<Guide> = Vec::new();
        for &at in lines {
            if points.iter().any(|p| (p - at).abs() <= ON_LINE)
                && !found.iter().any(|g| (g.at - at).abs() <= ON_LINE)
            {
                found.push(Guide { vertical, at });
            }
        }
        found
    };
    let mut guides = on(rect.xs(), &lines.xs, true);
    guides.extend(on(rect.ys(), &lines.ys, false));
    guides
}

/// Moves `rect` so its nearest edge or middle sits on a line within `reach`, on each axis.
pub(super) fn snap_move(mut rect: Rect, lines: &Lines, reach: f64) -> (Rect, Vec<Guide>) {
    if let Some(shift) = nearest(&rect.xs(), &lines.xs, reach) {
        rect.x += shift;
    }
    if let Some(shift) = nearest(&rect.ys(), &lines.ys, reach) {
        rect.y += shift;
    }
    (rect, touching(&rect, lines))
}

/// Like [`snap_move`] up and down only.
pub(super) fn snap_rise(mut rect: Rect, lines: &Lines, reach: f64) -> (Rect, Vec<Guide>) {
    if let Some(shift) = nearest(&rect.ys(), &lines.ys, reach) {
        rect.y += shift;
    }
    let guides = touching(&rect, lines)
        .into_iter()
        .filter(|g| !g.vertical)
        .collect();
    (rect, guides)
}

/// Grows or shrinks `rect` from its bottom-right corner so the right or bottom edge sits on a
/// line within `reach`, keeping `aspect` (width over height) when it is given.
pub(super) fn snap_resize(
    mut rect: Rect,
    lines: &Lines,
    reach: f64,
    aspect: Option<f64>,
) -> (Rect, Vec<Guide>) {
    let right = nearest(&[rect.x + rect.w], &lines.xs, reach);
    let bottom = nearest(&[rect.y + rect.h], &lines.ys, reach);
    match aspect {
        Some(aspect) => {
            let by_right = right.map(|dw| (dw, dw / aspect));
            let by_bottom = bottom.map(|dh| (dh * aspect, dh));
            let pick = match (by_right, by_bottom) {
                (Some(r), Some(b)) => Some(if right.unwrap().abs() <= bottom.unwrap().abs() {
                    r
                } else {
                    b
                }),
                (r, b) => r.or(b),
            };
            if let Some((dw, dh)) = pick {
                rect.w += dw;
                rect.h += dh;
            }
        }
        None => {
            rect.w += right.unwrap_or(0.0);
            rect.h += bottom.unwrap_or(0.0);
        }
    }
    let guides = touching(&rect, lines)
        .into_iter()
        .filter(|g| {
            if g.vertical {
                (g.at - (rect.x + rect.w)).abs() <= ON_LINE
            } else {
                (g.at - (rect.y + rect.h)).abs() <= ON_LINE
            }
        })
        .collect();
    (rect, guides)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn a_box_near_the_middle_lands_on_it() {
        let lines = Lines::new(1080.0, 1920.0, 40.0, &[]);
        let (moved, guides) = snap_move(rect(347.0, 905.0, 380.0, 100.0), &lines, 8.0);
        assert_eq!(moved, rect(350.0, 910.0, 380.0, 100.0));
        assert!(guides.contains(&Guide {
            vertical: true,
            at: 540.0
        }));
        assert!(guides.contains(&Guide {
            vertical: false,
            at: 960.0
        }));
    }

    #[test]
    fn a_box_far_from_every_line_stays_put() {
        let lines = Lines::new(1080.0, 1920.0, 40.0, &[]);
        let start = rect(120.0, 800.0, 100.0, 100.0);
        let (moved, guides) = snap_move(start, &lines, 8.0);
        assert_eq!(moved, start);
        assert!(guides.is_empty());
    }

    #[test]
    fn edges_go_to_the_margin_and_to_other_boxes() {
        let other = rect(100.0, 1200.0, 500.0, 300.0);
        let lines = Lines::new(1080.0, 1920.0, 40.0, &[other]);
        let (moved, _) = snap_move(rect(44.0, 1494.0, 200.0, 200.0), &lines, 8.0);
        assert_eq!(moved, rect(40.0, 1500.0, 200.0, 200.0));
    }

    #[test]
    fn the_nearest_line_wins() {
        let lines = Lines::new(1080.0, 1920.0, 0.0, &[]);
        let (moved, _) = snap_move(rect(352.0, 500.0, 10.0, 10.0), &lines, 8.0);
        assert_eq!(moved.x, 350.0);
    }

    #[test]
    fn rising_ignores_the_sides() {
        let lines = Lines::new(1080.0, 1920.0, 40.0, &[]);
        let (moved, guides) = snap_rise(rect(537.0, 1276.0, 960.0, 10.0), &lines, 8.0);
        assert_eq!(moved, rect(537.0, 1275.0, 960.0, 10.0));
        assert!(guides.iter().all(|g| !g.vertical));
    }

    #[test]
    fn resizing_keeps_the_shape() {
        let lines = Lines::new(1080.0, 1920.0, 40.0, &[]);
        let (grown, guides) = snap_resize(rect(640.0, 300.0, 396.0, 396.0), &lines, 8.0, Some(1.0));
        assert_eq!(grown, rect(640.0, 300.0, 400.0, 400.0));
        assert_eq!(
            guides,
            vec![Guide {
                vertical: true,
                at: 1040.0
            }]
        );
    }

    #[test]
    fn resizing_freely_snaps_each_edge() {
        let lines = Lines::new(1080.0, 1920.0, 0.0, &[]);
        let (grown, _) = snap_resize(rect(0.0, 0.0, 535.0, 955.0), &lines, 8.0, None);
        assert_eq!(grown, rect(0.0, 0.0, 540.0, 960.0));
    }
}

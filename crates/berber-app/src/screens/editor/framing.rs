use berber_core::framing::{CropBox, Framing, Layout};
use berber_core::render::captions::Stitch;
use berber_core::render::compose::{self, Composition, HEIGHT, WIDTH};
use berber_core::render::edit::{self, Look, Placement, Seen, Spot};
use berber_core::render::session;
use gpui::{
    AnyElement, Bounds, Context, CursorStyle, MouseButton, MouseDownEvent, ObjectFit, Pixels,
    Window, canvas, div, img, prelude::*, px, relative,
};

use super::guides::{Lines, Rect, snap_move, snap_resize};
use super::stage::{Grab, Shown, guide_lines, placed};
use super::{EditorScreen, Group, small_label};
use crate::components::button::{Button, Kind};
use crate::i18n::{self, K};
use crate::theme::{self, c};

const MIN_CROP: f64 = 32.0;
/// Enlarging a crop more than this many times shows as blurry.
const UPSCALE_WARN: f64 = 2.4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::screens::editor) enum Which {
    Face,
    Screen,
}

impl Which {
    pub(in crate::screens::editor) fn other(self) -> Self {
        match self {
            Which::Face => Which::Screen,
            Which::Screen => Which::Face,
        }
    }

    pub(in crate::screens::editor) fn color(self) -> u32 {
        match self {
            Which::Face => theme::GREEN,
            Which::Screen => theme::PURPLE,
        }
    }

    fn label(self) -> &'static str {
        i18n::t(match self {
            Which::Face => K::BoxFace,
            Which::Screen => K::BoxScreen,
        })
    }
}

pub(super) fn layout_name(layout: Layout) -> &'static str {
    i18n::t(match layout {
        Layout::FaceScreen => K::LayoutFaceScreen,
        Layout::Screen => K::LayoutScreen,
        Layout::Face => K::LayoutFace,
        Layout::Game => K::LayoutGame,
    })
}

pub(super) fn layout_color(layout: Layout) -> (u32, u32) {
    match layout {
        Layout::FaceScreen => (0x1F2A3A, 0x3B5A80),
        Layout::Screen => (0x2A2440, 0x4A3577),
        Layout::Face => (0x1A2E14, 0x3A6A20),
        Layout::Game => (0x3A2A14, 0x7A5A20),
    }
}

/// Space kept clear along the frame's edges, in frame pixels.
pub(super) const SAFE_MARGIN: f64 = 40.0;

pub(super) fn spot_rect(spot: &Spot) -> Rect {
    Rect {
        x: f64::from(spot.x),
        y: f64::from(spot.y),
        w: f64::from(spot.w),
        h: f64::from(spot.h),
    }
}

fn crop_rect(crop: &CropBox) -> Rect {
    Rect {
        x: f64::from(crop.x),
        y: f64::from(crop.y),
        w: f64::from(crop.w),
        h: f64::from(crop.h),
    }
}

/// The source's crop a composition shows for `which`, and whether the layout fixes its shape.
fn shown(composition: &Composition, look: &Look, which: Which) -> Option<(CropBox, bool, bool)> {
    let fills = |p: &compose::Placed| (p.w, p.h) == (WIDTH, HEIGHT);
    match which {
        Which::Face => {
            if let Some(round) = &composition.round {
                return Some((round.crop, true, true));
            }
            let part = composition.parts.iter().find(|p| p.camera)?;
            Some((
                part.crop,
                false,
                fills(part) || look.placement.camera.is_some(),
            ))
        }
        Which::Screen => {
            let part = composition.parts.iter().find(|p| !p.camera)?;
            Some((
                part.crop,
                false,
                fills(part) || look.placement.screen.is_some(),
            ))
        }
    }
}

impl EditorScreen {
    pub(super) fn look_now(&self, cx: &gpui::App) -> usize {
        let now = self.player.read(cx).now();
        self.session
            .as_ref()
            .map_or(0, |s| s.edit().look_index(now))
    }

    pub(super) fn edit_look(
        &mut self,
        group: Option<Group>,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Look),
    ) -> bool {
        let index = self.look_now(cx);
        self.change(group, cx, |s| {
            let Some((_, mut look)) = s.looks().get(index).copied() else {
                return false;
            };
            change(&mut look);
            s.set_look(index, look)
        })
    }

    /// Moves or resizes the camera or the screen on the frame by `dx`, `dy` frame pixels,
    /// snapping to guides within `reach` frame pixels unless it is `None`.
    pub(super) fn move_spot(
        &mut self,
        which: Which,
        resize: bool,
        from: Spot,
        (dx, dy): (f64, f64),
        reach: Option<f64>,
        cx: &mut Context<Self>,
    ) {
        let index = self.look_now(cx);
        let mut rect = Rect {
            x: f64::from(from.x),
            y: f64::from(from.y),
            w: f64::from(from.w),
            h: f64::from(from.h),
        };
        if resize {
            rect.w = (rect.w + dx).max(f64::from(compose::MIN_SPOT));
            rect.h = rect.w * f64::from(from.h) / f64::from(from.w.max(1));
        } else {
            rect.x = (rect.x + dx).max(0.0);
            rect.y = (rect.y + dy).max(0.0);
        }
        let mut guides = Vec::new();
        if let Some(reach) = reach {
            let others: Vec<Rect> = self
                .looks
                .get(index)
                .and_then(|(_, c)| placed(c, which.other()))
                .map(|spot| spot_rect(&spot))
                .into_iter()
                .collect();
            let lines = Lines::new(f64::from(WIDTH), f64::from(HEIGHT), SAFE_MARGIN, &others);
            (rect, guides) = if resize {
                snap_resize(rect, &lines, reach, Some(rect.w / rect.h.max(1.0)))
            } else {
                snap_move(rect, &lines, reach)
            };
        }
        let spot = compose::fit_spot(Spot {
            x: rect.x.round().max(0.0) as u32,
            y: rect.y.round().max(0.0) as u32,
            w: rect.w.round() as u32,
            h: rect.h.round() as u32,
        });
        self.shown = Some(Shown {
            rect: spot_rect(&spot),
            guides,
            on_source: false,
        });
        self.edit_look(Some(Group::Look(index)), cx, |look| match which {
            Which::Face => look.placement.camera = Some(spot),
            Which::Screen => look.placement.screen = Some(spot),
        });
        cx.notify();
    }

    fn center(&mut self, which: Which, across: bool, cx: &mut Context<Self>) {
        let index = self.look_now(cx);
        let Some(mut spot) = self.looks.get(index).and_then(|(_, c)| placed(c, which)) else {
            return;
        };
        if across {
            spot.x = WIDTH.saturating_sub(spot.w) / 2;
        } else {
            spot.y = HEIGHT.saturating_sub(spot.h) / 2;
        }
        let spot = compose::fit_spot(spot);
        self.edit_look(None, cx, |look| match which {
            Which::Face => look.placement.camera = Some(spot),
            Which::Screen => look.placement.screen = Some(spot),
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn move_crop(
        &mut self,
        which: Which,
        resize: bool,
        from: CropBox,
        (dx, dy): (f64, f64),
        aspect: Option<f64>,
        reach: Option<f64>,
        cx: &mut Context<Self>,
    ) {
        let (vw, vh) = (f64::from(self.video.0), f64::from(self.video.1));
        let mut rect = Rect {
            x: f64::from(from.x),
            y: f64::from(from.y),
            w: f64::from(from.w),
            h: f64::from(from.h),
        };
        if resize {
            rect.w = (rect.w + dx).clamp(MIN_CROP, vw - rect.x);
            rect.h = match aspect {
                Some(a) => rect.w / a,
                None => (rect.h + dy).clamp(MIN_CROP, vh - rect.y),
            };
            if let Some(a) = aspect
                && rect.y + rect.h > vh
            {
                rect.h = vh - rect.y;
                rect.w = rect.h * a;
            }
        } else {
            rect.x = (rect.x + dx).clamp(0.0, vw - rect.w);
            rect.y = (rect.y + dy).clamp(0.0, vh - rect.h);
        }
        let mut guides = Vec::new();
        if let Some(reach) = reach {
            let others: Vec<Rect> = self.detected_boxes().iter().map(crop_rect).collect();
            let lines = Lines::new(vw, vh, 0.0, &others);
            (rect, guides) = if resize {
                snap_resize(rect, &lines, reach, aspect)
            } else {
                snap_move(rect, &lines, reach)
            };
        }
        let crop = CropBox::fit(rect.x, rect.y, rect.w, rect.h, self.video.0, self.video.1);
        self.shown = Some(Shown {
            rect: crop_rect(&crop),
            guides,
            on_source: true,
        });
        let index = self.look_now(cx);
        self.edit_look(Some(Group::Look(index)), cx, |look| match which {
            Which::Face => look.face = Some(crop),
            Which::Screen => look.screen = Some(crop),
        });
        cx.notify();
    }

    fn detected_boxes(&self) -> Vec<CropBox> {
        let Some(found) = &self.found else {
            return Vec::new();
        };
        let mut boxes = vec![found.screen];
        if let Some(cam) = found.cam {
            boxes.push(cam.crop);
            boxes.push(cam.face);
        }
        boxes
    }

    /// The crops `layout` starts with: what was detected, else what the look has.
    fn look_for(&self, layout: Layout, current: Look) -> Look {
        let (vw, vh) = self.video;
        let mut look = match &self.found {
            Some(found) => edit::framed(layout, found, &Seen::default()),
            None => Look {
                layout,
                placement: Placement::default(),
                ..current
            },
        };
        if layout != Layout::Screen && look.face.is_none() {
            look.face = current.face.or_else(|| {
                let w = f64::from(vh) * 9.0 / 16.0;
                Some(CropBox::fit(
                    (f64::from(vw) - w) / 2.0,
                    0.0,
                    w,
                    f64::from(vh),
                    vw,
                    vh,
                ))
            });
        }
        if layout != Layout::Face && look.screen.is_none() {
            look.screen = current.screen.or(Some(compose::whole(vw, vh)));
        }
        look
    }

    pub(super) fn set_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let index = self.look_now(cx);
        let Some((_, current)) = session.looks().get(index).copied() else {
            return;
        };
        let look = self.look_for(layout, current);
        self.edit_look(None, cx, |l| *l = look);
    }

    fn grow(&mut self, which: Which, by: f64, cx: &mut Context<Self>) {
        let index = self.look_now(cx);
        let Some((_, look)) = self
            .session
            .as_ref()
            .and_then(|s| s.looks().get(index).copied())
        else {
            return;
        };
        let Some((crop, _, _)) = self
            .looks
            .get(index)
            .and_then(|(_, c)| shown(c, &look, which))
        else {
            return;
        };
        let (w, h) = (f64::from(crop.w) * by, f64::from(crop.h) * by);
        let (cx0, cy0) = crop.center();
        let crop = CropBox::fit(
            cx0 - w / 2.0,
            cy0 - h / 2.0,
            w,
            h,
            self.video.0,
            self.video.1,
        );
        self.edit_look(None, cx, |look| match which {
            Which::Face => look.face = Some(crop),
            Which::Screen => look.screen = Some(crop),
        });
    }

    pub(super) fn split_look(&mut self, at: f64, cx: &mut Context<Self>) {
        if self.change(None, cx, |s| s.split_look(at)) {
            self.player
                .update(cx, |player, cx| player.seek_to(at + 0.01, cx));
        }
    }

    pub(super) fn remove_look(&mut self, cx: &mut Context<Self>) {
        let index = self.look_now(cx);
        self.change(None, cx, |s| s.remove_look(index));
    }

    fn apply_to_stream(&mut self, cx: &mut Context<Self>) {
        let (Some(session), Some(target)) = (&self.session, &self.target) else {
            return;
        };
        let index = self.look_now(cx);
        let Some((_, look)) = session.looks().get(index).copied() else {
            return;
        };
        let stream_id = target.stream_id;
        let own = target.short.position;
        let positions: Vec<i64> = self
            .data
            .store
            .shorts(stream_id)
            .map(|shorts| {
                shorts
                    .iter()
                    .map(|s| s.position)
                    .filter(|p| *p != own)
                    .collect()
            })
            .unwrap_or_default();
        match session::use_crops_in(
            &self.data.paths,
            stream_id,
            &positions,
            look.layout,
            look.face,
            look.screen,
        ) {
            Ok(kept) => self.applied = Some(kept),
            Err(err) => self.save_error = Some(i18n::error(err.kind()).into()),
        }
        self.change(None, cx, |s| {
            s.use_crops(look.layout, look.face, look.screen)
        });
        cx.emit(super::EditorEvent::Changed);
        cx.notify();
    }

    fn undo_apply(&mut self, cx: &mut Context<Self>) {
        if let Some(kept) = self.applied.take()
            && let Err(err) = session::put_back(&kept)
        {
            self.save_error = Some(i18n::error(err.kind()).into());
        }
        cx.emit(super::EditorEvent::Changed);
        cx.notify();
    }

    pub(super) fn framing_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(session) = &self.session else {
            return div().into_any_element();
        };
        let index = self.look_now(cx);
        let (Some((_, look)), Some((_, composition))) =
            (session.looks().get(index).copied(), self.looks.get(index))
        else {
            return div().into_any_element();
        };
        let (vw, vh) = self.video;
        let suggested = self
            .found
            .as_ref()
            .map(|f: &Framing| f.layouts(self.data.settings().profile));

        let layouts = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .children(Layout::ALL.iter().map(|&layout| {
                let on = look.layout == layout;
                let fits = suggested.as_ref().is_none_or(|s| s.contains(&layout));
                div()
                    .id(("layout", layout as u64))
                    .h(px(36.))
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(c(if on { theme::PURPLE } else { theme::LINE_INPUT }))
                    .when(on, |d| d.bg(c(0x1F1A2E)))
                    .text_size(px(13.))
                    .text_color(c(match (on, fits) {
                        (true, _) => theme::TEXT,
                        (false, true) => theme::TEXT_DIM,
                        (false, false) => theme::FAINT,
                    }))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(theme::NAV_ACTIVE)))
                    .child(layout_name(layout))
                    .when(!fits, |d| {
                        d.child(div().text_color(c(theme::AMBER)).child("!"))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.set_layout(layout, cx)))
                    .into_any_element()
            }));

        let bounds = self.source_bounds.get();
        let (view_w, view_h) = match bounds {
            Some(b) => {
                let w = f32::from(b.size.width);
                let h = f32::from(b.size.height);
                let ratio = vw as f32 / vh.max(1) as f32;
                if w / h > ratio {
                    (h * ratio, h)
                } else {
                    (w, w / ratio)
                }
            }
            None => (480., 270.),
        };
        let per_px = vw as f32 / view_w.max(1.);
        let boxes: Vec<AnyElement> = [Which::Screen, Which::Face]
            .into_iter()
            .filter_map(|which| {
                let (crop, round, locked) = shown(composition, &look, which)?;
                let color = which.color();
                let aspect = locked.then(|| f64::from(crop.w) / f64::from(crop.h.max(1)));
                let grab = |resize: bool| {
                    let weak = cx.weak_entity();
                    move |event: &MouseDownEvent, _: &mut Window, cx: &mut gpui::App| {
                        cx.stop_propagation();
                        let grab = Grab::Crop {
                            which,
                            resize,
                            pointer: event.position,
                            from: crop,
                            scale: per_px,
                            aspect,
                        };
                        weak.update(cx, |this, cx| this.begin_grab(grab, cx)).ok();
                    }
                };
                let scale = 1.0 / per_px;
                Some(
                    div()
                        .id(("crop", which as u64))
                        .absolute()
                        .left(px(crop.x as f32 * scale))
                        .top(px(crop.y as f32 * scale))
                        .w(px(crop.w as f32 * scale))
                        .h(px(crop.h as f32 * scale))
                        .border_2()
                        .border_color(c(color))
                        .bg(theme::ca(color << 8 | 0x14))
                        .when(round, |d| d.rounded_full())
                        .cursor(CursorStyle::OpenHand)
                        .on_mouse_down(MouseButton::Left, grab(false))
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                // Inside the box when there is no room above it.
                                .top(px(if crop.y as f32 * scale < 10. {
                                    0.
                                } else {
                                    -20.
                                }))
                                .px(px(7.))
                                .py(px(2.))
                                .bg(c(color))
                                .whitespace_nowrap()
                                .text_size(px(11.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(c(if which == Which::Face {
                                    theme::BG
                                } else {
                                    0xFFFFFF
                                }))
                                .child(which.label()),
                        )
                        .child(
                            div()
                                .id(("crop-size", which as u64))
                                .absolute()
                                .right(px(-6.))
                                .bottom(px(-6.))
                                .size(px(12.))
                                .bg(c(0xFFFFFF))
                                .border_2()
                                .border_color(c(color))
                                .cursor(CursorStyle::ResizeUpLeftDownRight)
                                .on_mouse_down(MouseButton::Left, grab(true)),
                        )
                        .into_any_element(),
                )
            })
            .collect();

        let measure = self.source_bounds.clone();
        let view = div()
            .absolute()
            .top_0()
            .left_0()
            .w(px(view_w))
            .h(px(view_h))
            .flex_none()
            .rounded(px(8.))
            .border_1()
            .border_color(c(theme::LINE_INPUT))
            .bg(c(theme::PLAYER_BG))
            .children(
                self.player
                    .read(cx)
                    .frame()
                    .map(|image| img(image).size_full().object_fit(ObjectFit::Fill)),
            )
            .child(div().absolute().inset_0().bg(theme::ca(0x00000066)))
            .children(boxes)
            .children(self.shown.as_ref().filter(|s| s.on_source).map(|marks| {
                div()
                    .absolute()
                    .inset_0()
                    .children(guide_lines(&marks.guides, 1.0 / per_px))
            }));
        let area = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .relative()
            .child(
                canvas(
                    move |b: Bounds<Pixels>, window, _| {
                        if measure.get() != Some(b) {
                            measure.set(Some(b));
                            window.refresh();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(view);

        let mut warnings: Vec<String> = Vec::new();
        if suggested
            .as_ref()
            .is_some_and(|s| !s.contains(&look.layout))
        {
            warnings.push(i18n::t(K::NotForScene).into());
        }
        let enlarged = composition
            .parts
            .iter()
            .chain(&composition.round)
            .map(|p| f64::from(p.w) / f64::from(p.crop.w.max(1)))
            .fold(0.0, f64::max);
        if enlarged > UPSCALE_WARN {
            warnings.push(i18n::upscale(enlarged));
        }

        let card = || {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(12.))
                .rounded(px(12.))
                .border_1()
                .border_color(c(theme::LINE_INPUT))
                .bg(c(theme::FIELD))
        };
        let size_row = |which: Which, cx: &mut Context<Self>| {
            let present = shown(composition, &look, which).is_some();
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(13.))
                        .text_color(c(if present {
                            theme::TEXT
                        } else {
                            theme::DISABLED
                        }))
                        .child(which.label()),
                )
                .child(
                    Button::new(("shrink", which as u64), "−", Kind::Outline)
                        .small()
                        .square()
                        .disabled(!present)
                        .on_click(cx.listener(move |this, _, _, cx| this.grow(which, 0.9, cx))),
                )
                .child(
                    Button::new(("enlarge", which as u64), "+", Kind::Outline)
                        .small()
                        .square()
                        .disabled(!present)
                        .on_click(cx.listener(move |this, _, _, cx| this.grow(which, 1.1, cx))),
                )
        };
        let center_row = |which: Which, cx: &mut Context<Self>| {
            let present = shown(composition, &look, which).is_some();
            let button = |id: &'static str, key: K, across: bool, cx: &mut Context<Self>| {
                div().flex_1().child(
                    Button::new((id, which as u64), i18n::t(key), Kind::Outline)
                        .small()
                        .grow()
                        .disabled(!present)
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.center(which, across, cx)),
                        ),
                )
            };
            div()
                .flex()
                .gap(px(6.))
                .child(button("center-across", K::CenterAcross, true, cx))
                .child(button("center-down", K::CenterDown, false, cx))
        };
        let detected = match &self.found {
            Some(found) => {
                let what = match found.cam {
                    Some(_) => i18n::t(K::BoxFace),
                    None => i18n::t(K::BoxScreen),
                };
                i18n::detected(found.confidence, what)
            }
            None => i18n::t(K::NothingDetected).into(),
        };
        let side = div()
            .id("framing-side")
            .w(px(270.))
            .flex_none()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(c(theme::MUTED))
                    .child(i18n::output(layout_name(look.layout))),
            )
            .children(warnings.into_iter().map(|w| {
                div()
                    .p(px(10.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(c(theme::AMBER_LINE))
                    .bg(c(theme::AMBER_BG))
                    .text_size(px(12.))
                    .text_color(c(theme::AMBER))
                    .child(w)
            }))
            .child(
                card()
                    .child(small_label(i18n::t(K::BoxSize)))
                    .child(size_row(Which::Screen, cx))
                    .child(center_row(Which::Screen, cx))
                    .child(size_row(Which::Face, cx))
                    .child(center_row(Which::Face, cx))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(c(theme::MUTED))
                            .child(i18n::t(K::PreviewDragHint)),
                    )
                    .children((!look.placement.is_empty()).then(|| {
                        div().child(
                            Button::new("reset-placement", i18n::t(K::ResetPlacement), Kind::Link)
                                .small()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.edit_look(None, cx, |l| {
                                        l.placement = Placement::default()
                                    });
                                })),
                        )
                    })),
            )
            .child(
                card()
                    .child(small_label(i18n::t(K::Detected)))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(c(theme::TEXT_DIM))
                            .child(detected),
                    )
                    .child(
                        div().child(
                            Button::new("find-again", i18n::t(K::FindAgain), Kind::Outline)
                                .small()
                                .disabled(self.found.is_none())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_layout(look.layout, cx)
                                })),
                        ),
                    ),
            )
            .child(
                card()
                    .child(
                        Button::new("apply-stream", i18n::t(K::ApplyToStream), Kind::Outline)
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.apply_to_stream(cx))),
                    )
                    .children(self.applied.as_ref().map(|kept| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_size(px(12.))
                            .text_color(c(theme::TEXT_DIM))
                            .child(i18n::applied(kept.len()))
                            .child(
                                Button::new("undo-apply", i18n::t(K::UndoApply), Kind::Link)
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| this.undo_apply(cx))),
                            )
                    })),
            );

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(20.))
            .py(px(14.))
            .child(layouts)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(area)
                            .child(div().text_size(px(12.)).text_color(c(theme::MUTED)).child(
                                format!(
                                    "{} {}",
                                    i18n::t(K::FramingHint),
                                    i18n::source_size(vw, vh)
                                ),
                            )),
                    )
                    .child(side),
            )
            .into_any_element()
    }

    pub(super) fn framing_track(
        &self,
        share: impl Fn(f64) -> f32,
        span: f64,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(session) = &self.session else {
            return Vec::new();
        };
        let now_look = self.look_now(cx);
        let looks = session.looks();
        let mut items: Vec<AnyElement> = looks
            .iter()
            .enumerate()
            .map(|(i, (at, look))| {
                let end = session.look_end(i);
                let (bg, line) = layout_color(look.layout);
                let on = i == now_look;
                let at = *at;
                div()
                    .id(("look-block", i as u64))
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(share(at)))
                    .w(relative(((end - at) / span) as f32))
                    .pr(px(2.))
                    .child(
                        div()
                            .size_full()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(c(if on { theme::PURPLE_SOFT } else { line }))
                            .bg(c(bg))
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(11.))
                            .text_color(c(theme::TEXT))
                            .cursor_pointer()
                            .child(div().truncate().child(layout_name(look.layout))),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            window.focus(&this.focus, cx);
                            this.player
                                .update(cx, |player, cx| player.seek_to(at + 0.01, cx));
                            cx.notify();
                        }),
                    )
                    .into_any_element()
            })
            .collect();
        if let Some(found) = &self.found {
            let stitch = Stitch::new(&session.edit().ranges);
            for (k, t) in found
                .changes()
                .into_iter()
                .filter_map(|at| stitch.to_short(at))
                .enumerate()
            {
                items.push(
                    div()
                        .id(("suggested-cut", k as u64))
                        .absolute()
                        .top(px(-4.))
                        .left(relative(share(t)))
                        .ml(px(-6.))
                        .size(px(12.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.))
                        .text_color(c(theme::AMBER))
                        .cursor_pointer()
                        .child("◆")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                window.focus(&this.focus, cx);
                                this.split_look(t, cx);
                            }),
                        )
                        .into_any_element(),
                );
            }
        }
        items
    }
}

use berber_core::censor;
use berber_core::framing::CropBox;
use berber_core::render::ass::{self, LEAD_S};
use berber_core::render::compose::{self, Composition, HEIGHT, WIDTH};
use berber_core::render::edit::{Highlight, Place, Spot};
use gpui::{
    AnyElement, App, CursorStyle, DispatchPhase, Entity, FontWeight, HighlightStyle, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, StyledText, Window, canvas, div,
    prelude::*, px,
};

use super::framing::{SAFE_MARGIN, Which, spot_rect};
use super::guides::{Guide, Lines, Rect, snap_rise};
use super::{EditorScreen, Group, Tab, font_family, hex};
use crate::player::{Piece, Player};
use crate::theme::{self, c};

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Grab {
    /// The captions moved up or down, or only one cue when `own`: where its middle was, as a
    /// share of the height, and where the pointer was, in pixels of a picture this tall.
    Cue {
        index: usize,
        own: bool,
        from: f64,
        pointer: Pixels,
        height: Pixels,
    },
    /// The camera or the screen moved or resized on the frame: `scale` frame pixels to a
    /// pixel of the preview.
    Spot {
        which: Which,
        resize: bool,
        pointer: Point<Pixels>,
        from: Spot,
        scale: f32,
    },
    /// The camera's or the screen's box moved or resized on the source: `scale` source
    /// pixels to a pixel on screen, and the shape it keeps, if any.
    Crop {
        which: Which,
        resize: bool,
        pointer: Point<Pixels>,
        from: CropBox,
        scale: f32,
        aspect: Option<f64>,
    },
}

pub(super) struct Shown {
    pub rect: Rect,
    pub guides: Vec<Guide>,
    /// In source pixels on the source view, rather than on the frame.
    pub on_source: bool,
}

/// How near, in screen pixels, a dragged thing jumps to a guide.
const SNAP_REACH: f64 = 8.0;
const GUIDE: u32 = 0xFF3DDC;
const RULER: f32 = 10.0;
/// Frame pixels between ruler ticks; every fifth is longer.
const TICK: u32 = 100;

fn player_looks(looks: &[(f64, Composition)]) -> Vec<(f64, Vec<Piece>)> {
    looks.iter().map(|(at, c)| (*at, pieces(c))).collect()
}

pub(super) fn placed(composition: &Composition, which: Which) -> Option<Spot> {
    let part = match which {
        Which::Face => composition
            .round
            .as_ref()
            .or(composition.parts.iter().find(|p| p.camera)),
        Which::Screen => composition.parts.iter().find(|p| !p.camera),
    }?;
    Some(Spot {
        x: part.x,
        y: part.y,
        w: part.w,
        h: part.h,
    })
}

/// Lines across the frame where a dragged thing snapped, `scale` screen pixels to a frame pixel.
pub(super) fn guide_lines(guides: &[Guide], scale: f32) -> Vec<AnyElement> {
    guides
        .iter()
        .map(|g| {
            let at = px(g.at as f32 * scale);
            let line = div().absolute().bg(c(GUIDE));
            if g.vertical {
                line.top_0().bottom_0().left(at).w(px(1.))
            } else {
                line.left_0().right_0().top(at).h(px(1.))
            }
            .into_any_element()
        })
        .collect()
}

/// Rulers in frame pixels along the top and left edges, marking where `dragged` sits.
fn rulers(scale: f32, width: Pixels, height: Pixels, dragged: Option<Rect>) -> Vec<AnyElement> {
    let ruler = |across: bool| {
        let (side, length) = if across {
            (WIDTH, width)
        } else {
            (HEIGHT, height)
        };
        let bar = div().absolute().left_0().top_0().bg(theme::ca(0x000000B0));
        let bar = if across {
            bar.w(length).h(px(RULER))
        } else {
            bar.h(length).w(px(RULER))
        };
        let ticks = (0..=side).step_by(TICK as usize).map(move |v| {
            let at = px(v as f32 * scale);
            let long = v % (TICK * 5) == 0;
            let size = px(if long { 6. } else { 3. });
            let tick = div().absolute().bg(theme::ca(0xFFFFFF99));
            if across {
                tick.left(at).bottom_0().w(px(1.)).h(size)
            } else {
                tick.top(at).right_0().h(px(1.)).w(size)
            }
        });
        let marks = dragged.into_iter().flat_map(move |r| {
            let points = if across {
                [r.x, r.x + r.w / 2.0, r.x + r.w]
            } else {
                [r.y, r.y + r.h / 2.0, r.y + r.h]
            };
            points.map(|p| {
                let at = px(p as f32 * scale);
                let mark = div().absolute().bg(c(GUIDE));
                if across {
                    mark.left(at).top_0().w(px(1.)).h(px(RULER))
                } else {
                    mark.top(at).left_0().h(px(1.)).w(px(RULER))
                }
            })
        });
        bar.children(ticks).children(marks).into_any_element()
    };
    vec![ruler(true), ruler(false)]
}

fn spots(editor: &Entity<EditorScreen>, composition: &Composition, scale: f32) -> Vec<AnyElement> {
    [Which::Screen, Which::Face]
        .into_iter()
        .filter_map(|which| {
            let spot = placed(composition, which)?;
            let round = which == Which::Face && composition.round.is_some();
            let color = which.color();
            let grab = |resize: bool| {
                let weak = editor.downgrade();
                move |event: &MouseDownEvent, _: &mut Window, cx: &mut App| {
                    cx.stop_propagation();
                    let grab = Grab::Spot {
                        which,
                        resize,
                        pointer: event.position,
                        from: spot,
                        scale: 1.0 / scale,
                    };
                    weak.update(cx, |this, cx| this.begin_grab(grab, cx)).ok();
                }
            };
            Some(
                div()
                    .id(("spot", which as u64))
                    .absolute()
                    .left(px(spot.x as f32 * scale))
                    .top(px(spot.y as f32 * scale))
                    .w(px(spot.w as f32 * scale))
                    .h(px(spot.h as f32 * scale))
                    .border_2()
                    .border_color(theme::ca(color << 8 | 0xAA))
                    .when(round, |d| d.rounded_full())
                    .cursor(CursorStyle::OpenHand)
                    .on_mouse_down(MouseButton::Left, grab(false))
                    .child(
                        div()
                            .id(("spot-size", which as u64))
                            .absolute()
                            .right(px(-5.))
                            .bottom(px(-5.))
                            .size(px(10.))
                            .bg(c(0xFFFFFF))
                            .border_2()
                            .border_color(c(color))
                            .cursor(CursorStyle::ResizeUpLeftDownRight)
                            .on_mouse_down(MouseButton::Left, grab(true)),
                    )
                    .into_any_element(),
            )
        })
        .collect()
}

pub(crate) fn pieces(composition: &Composition) -> Vec<Piece> {
    let crop = |b: CropBox| (b.x, b.y, b.w, b.h);
    let (w, h) = (f64::from(WIDTH), f64::from(HEIGHT));
    let mut pieces: Vec<Piece> = composition
        .background
        .map(|b| Piece {
            crop: crop(b),
            at: (0.0, 0.0, 1.0, 1.0),
            blur: true,
            round: false,
        })
        .into_iter()
        .collect();
    let parts = composition.parts.iter().map(|p| (p, false));
    for (placed, round) in parts.chain(composition.round.iter().map(|p| (p, true))) {
        pieces.push(Piece {
            crop: crop(placed.crop),
            at: (
                f64::from(placed.x) / w,
                f64::from(placed.y) / h,
                f64::from(placed.w) / w,
                f64::from(placed.h) / h,
            ),
            blur: false,
            round,
        });
    }
    pieces
}

impl EditorScreen {
    pub(super) fn reframe(&mut self, cx: &mut gpui::Context<Self>) {
        let Some(session) = &self.session else { return };
        let (width, height) = self.video;
        let looks = compose::looks(session.edit(), width, height);
        if looks == self.looks {
            return;
        }
        self.looks = looks;
        let looks = player_looks(&self.looks);
        self.player
            .update(cx, |player: &mut Player, cx| player.set_looks(looks, cx));
    }

    pub(super) fn composition_at(&self, at: f64) -> Option<&Composition> {
        let index = self.session.as_ref()?.edit().look_index(at);
        self.looks.get(index).map(|(_, c)| c)
    }

    /// While paused, moves to the selected cue when the preview is not showing it.
    pub(super) fn reveal(&mut self, cx: &mut gpui::Context<Self>) {
        let (Some(session), Some(index)) = (&self.session, self.selected) else {
            return;
        };
        let Some(cue) = session.cues().get(index) else {
            return;
        };
        let player = self.player.read(cx);
        if player.is_playing() {
            return;
        }
        let now = player.now();
        if now < cue.start - LEAD_S || now >= cue.end - LEAD_S {
            let at = cue.start;
            self.player.update(cx, |player, cx| player.seek_to(at, cx));
        }
    }

    pub(super) fn begin_grab(&mut self, grab: Grab, cx: &mut gpui::Context<Self>) {
        self.player.update(cx, |player, cx| player.pause(cx));
        if let Grab::Cue { index, .. } = grab {
            self.selected = Some(index);
            self.list_scroll.scroll_to_item(index);
        }
        self.last_group = None;
        self.grab = Some(grab);
        cx.notify();
    }

    fn grab_to(&mut self, at: Point<Pixels>, free: bool, cx: &mut gpui::Context<Self>) {
        match self.grab {
            Some(Grab::Spot {
                which,
                resize,
                pointer,
                from,
                scale,
            }) => {
                let dx = f64::from(f32::from(at.x - pointer.x) * scale);
                let dy = f64::from(f32::from(at.y - pointer.y) * scale);
                let reach = (!free).then(|| SNAP_REACH * f64::from(scale));
                self.move_spot(which, resize, from, (dx, dy), reach, cx);
                return;
            }
            Some(Grab::Crop {
                which,
                resize,
                pointer,
                from,
                scale,
                aspect,
            }) => {
                let dx = f64::from(f32::from(at.x - pointer.x) * scale);
                let dy = f64::from(f32::from(at.y - pointer.y) * scale);
                let reach = (!free).then(|| SNAP_REACH * f64::from(scale));
                self.move_crop(which, resize, from, (dx, dy), aspect, reach, cx);
                return;
            }
            _ => {}
        }
        let Some(Grab::Cue {
            index,
            own,
            from,
            pointer,
            height,
        }) = self.grab
        else {
            return;
        };
        let mut share = from + f64::from((at.y - pointer) / height);
        let Some(session) = &self.session else { return };
        let tall = f64::from(ass::font_size(session.size_of(index))) * 1.15;
        let frame = f64::from(HEIGHT);
        let mut rect = Rect {
            x: 60.0,
            y: share * frame - tall / 2.0,
            w: f64::from(WIDTH) - 120.0,
            h: tall,
        };
        let mut guides = Vec::new();
        if !free {
            let now = self.player.read(cx).now();
            let others: Vec<Rect> = self
                .composition_at(now)
                .map(|c| {
                    [Which::Face, Which::Screen]
                        .into_iter()
                        .filter_map(|w| placed(c, w))
                        .map(|s| spot_rect(&s))
                        .collect()
                })
                .unwrap_or_default();
            let lines = Lines::new(f64::from(WIDTH), frame, SAFE_MARGIN, &others);
            let reach = SNAP_REACH * frame / f64::from(f32::from(height));
            (rect, guides) = snap_rise(rect, &lines, reach);
            share = (rect.y + tall / 2.0) / frame;
        }
        self.shown = Some(Shown {
            rect,
            guides,
            on_source: false,
        });
        let place = Place::Free(share);
        self.change(Some(Group::Move(index)), cx, |s| {
            if own {
                s.set_own_place(index, place)
            } else {
                s.set_place(place)
            }
        });
    }

    fn end_grab(&mut self, cx: &mut gpui::Context<Self>) {
        if self.grab.take().is_some() {
            self.last_group = None;
            self.shown = None;
            cx.notify();
        }
    }

    /// What the render burns in over the picture at `now`; while paused, the selected cue when
    /// none is on screen.
    pub(super) fn stage(
        editor: &Entity<Self>,
        now: f64,
        playing: bool,
        width: Pixels,
        cx: &App,
    ) -> AnyElement {
        let this = editor.read(cx);
        let (Some(session), Some(composition)) = (&this.session, this.composition_at(now)) else {
            return div().into_any_element();
        };
        let edit = session.edit();
        let scale = f32::from(width) / WIDTH as f32;
        let height = width * (HEIGHT as f32 / WIDTH as f32);
        let captions = &edit.captions;
        let grabbed = match this.grab {
            Some(Grab::Cue { index, .. }) => Some(index),
            _ => None,
        };
        let active = session
            .cues()
            .iter()
            .position(|c| c.start - LEAD_S <= now && now < c.end - LEAD_S);
        let shown = grabbed
            .or(active)
            .or(if playing { None } else { this.selected });
        let mut layer = div().size_full().relative();

        if this.grab.is_some() {
            let weak = editor.downgrade();
            layer = layer.child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let moved = weak.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                let free = event.modifiers.secondary(cx);
                                moved
                                    .update(cx, |this, cx| this.grab_to(event.position, free, cx))
                                    .ok();
                            }
                        });
                        let released = weak.clone();
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                released.update(cx, |this, cx| this.end_grab(cx)).ok();
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            );
        }

        if let Some(round) = &composition.round {
            let ring = compose::ROUND_RING as f32 * scale;
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(round.x as f32 * scale - ring))
                    .top(px(round.y as f32 * scale - ring))
                    .size(px(round.w as f32 * scale + 2. * ring))
                    .rounded_full()
                    .border(px(ring.max(1.)))
                    .border_color(c(0xFFFFFF)),
            );
        }

        if this.tab == Tab::Framing {
            layer = layer.children(spots(editor, composition, scale));
        }

        if let Some(hook) = edit.hook.as_ref().filter(|h| now < h.seconds) {
            let size = 50. * scale;
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(16. * scale))
                    .right(px(16. * scale))
                    .top(px(composition.captions[0] as f32 * scale - size))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px(px(14. * scale))
                            .py(px(8. * scale))
                            .rounded(px(10. * scale))
                            .bg(theme::ca(0x000000B0))
                            .text_center()
                            .font_family(font_family(captions.style.font))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_size(px(size))
                            .text_color(c(0xFFFFFF))
                            .child(censor::shown(&hook.text, edit.censor)),
                    ),
            );
        }

        if let Some(chat) = edit
            .chat
            .as_ref()
            .filter(|chat| chat.at <= now && now < chat.at + chat.seconds)
        {
            let top = composition.bubble.y(220) as f32 * scale;
            let color = chat.color.as_deref().map_or(theme::PURPLE_SOFT, hex);
            layer = layer.child(
                div()
                    .absolute()
                    .top(px(top))
                    .left(px(60. * scale))
                    .right(px(60. * scale))
                    .px(px(28. * scale))
                    .py(px(18. * scale))
                    .rounded(px(24. * scale))
                    .bg(c(theme::BG))
                    .border_1()
                    .border_color(c(theme::LINE_INPUT))
                    .text_size(px((34. * scale).max(9.)))
                    .line_height(px((46. * scale).max(12.)))
                    .text_color(c(theme::TEXT))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8. * scale))
                            .child(
                                div()
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_color(c(color))
                                    .child(chat.user.clone()),
                            )
                            .child(censor::shown(&chat.text, edit.censor)),
                    ),
            );
        }

        let marks = this.shown.as_ref().filter(|s| !s.on_source);
        if let Some(marks) = marks {
            layer = layer.children(guide_lines(&marks.guides, scale));
        }
        if this.tab == Tab::Framing || grabbed.is_some() {
            layer = layer.children(rulers(scale, width, height, marks.map(|m| m.rect)));
        }

        let Some(index) = shown else {
            return layer.into_any_element();
        };
        let cue = &session.cues()[index];
        if cue.words.is_empty() {
            return layer.into_any_element();
        }
        let words: Vec<String> = cue
            .words
            .iter()
            .map(|w| {
                let text = censor::shown(&w.text, edit.censor);
                if captions.style.uppercase {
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
                Highlight::Color if active == Some(index) => Some(
                    cue.words
                        .iter()
                        .rposition(|w| w.start - LEAD_S <= now)
                        .unwrap_or(0),
                ),
                Highlight::Color => Some(0),
            });
        let text = words.join(" ");
        let range = lit.map(|i| {
            let from: usize = words[..i].iter().map(|w| w.len() + 1).sum();
            from..from + words[i].len()
        });
        let place = session.place_of(index);
        let size = ass::font_size(session.size_of(index)) as f32 * scale;
        let middle = composition.cue_y(place);
        let y = middle as f32 * scale;
        let edge = (ass::outline(session.size_of(index)) as f32 * scale * 0.7).max(1.);
        let accent = hex(&captions.style.accent);
        let lines = size * 1.15;
        let mut styled = StyledText::new(text.clone());
        if let Some(range) = range {
            styled = styled.with_highlights([(
                range,
                HighlightStyle {
                    color: Some(c(accent).into()),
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
        let from = match place {
            Place::Free(share) => share,
            Place::Preset(_) => f64::from(middle) / f64::from(HEIGHT),
        };
        let weak = editor.downgrade();
        let grabbing = grabbed == Some(index);
        let own = session.is_own(index);
        layer
            .child(
                div()
                    .id("preview-cue")
                    .absolute()
                    .left(px(60. * scale))
                    .right(px(60. * scale))
                    .top(px(y - lines / 2.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if grabbing {
                        theme::ca(0xFFFFFFAA)
                    } else {
                        theme::ca(0x00000000)
                    })
                    .hover(|s| s.border_color(theme::ca(0xFFFFFF66)))
                    .cursor(CursorStyle::ResizeUpDown)
                    .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let grab = Grab::Cue {
                            index,
                            own: own || event.modifiers.alt,
                            from,
                            pointer: event.position.y,
                            height,
                        };
                        weak.update(cx, |this, cx| this.begin_grab(grab, cx)).ok();
                    })
                    .child(
                        div()
                            .relative()
                            .text_center()
                            .font_family(font_family(captions.style.font))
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
                    ),
            )
            .into_any_element()
    }
}

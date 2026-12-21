use berber_core::censor;
use berber_core::framing::CropBox;
use berber_core::render::ass::{self, LEAD_S};
use berber_core::render::compose::{self, Composition, HEIGHT, WIDTH};
use berber_core::render::edit::{Highlight, Place};
use gpui::{
    AnyElement, App, CursorStyle, DispatchPhase, Entity, FontWeight, HighlightStyle, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, StyledText, canvas, div, prelude::*, px,
};

use super::{EditorScreen, Group, font_family, hex};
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
}

pub(super) fn pieces(composition: &Composition) -> Vec<Piece> {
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
        let composition = compose::compose(session.edit(), width, height);
        if self.composition.as_ref() == Some(&composition) {
            return;
        }
        let moved = self
            .composition
            .as_ref()
            .is_some_and(|old| pieces(old) != pieces(&composition));
        if moved {
            let pieces = pieces(&composition);
            self.player
                .update(cx, |player: &mut Player, cx| player.set_pieces(pieces, cx));
        }
        self.composition = Some(composition);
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

    fn begin_grab(&mut self, grab: Grab, cx: &mut gpui::Context<Self>) {
        self.player.update(cx, |player, cx| player.pause(cx));
        let Grab::Cue { index, .. } = grab;
        self.selected = Some(index);
        self.list_scroll.scroll_to_item(index);
        self.last_group = None;
        self.grab = Some(grab);
        cx.notify();
    }

    fn grab_to(&mut self, y: Pixels, cx: &mut gpui::Context<Self>) {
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
        let share = from + f64::from((y - pointer) / height);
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
        let (Some(session), Some(composition)) = (&this.session, &this.composition) else {
            return div().into_any_element();
        };
        let edit = session.edit();
        let scale = f32::from(width) / WIDTH as f32;
        let height = width * (HEIGHT as f32 / WIDTH as f32);
        let captions = &edit.captions;
        let grabbed = this.grab.map(|Grab::Cue { index, .. }| index);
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
                                moved
                                    .update(cx, |this, cx| this.grab_to(event.position.y, cx))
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

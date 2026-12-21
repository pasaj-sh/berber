use super::{Kind, Spec, Weights};
use crate::settings::Profile;

pub(super) const SPEC: Spec = Spec {
    profile: Profile::Gaming,
    stream: "It is a gaming livestream: the streamer plays a game and talks to chat while \
             playing. The transcript is secondary: most of the action is in the game, so the \
             streamer's voice, chat's reaction and, where you get them, frames of the stream \
             are how you tell what happened.",
    good: "\
- a clutch play or a big win, with the streamer's reaction to it
- a fail: a stupid death, a missed shot, a plan going wrong, and the reaction to it
- rage: the streamer losing it at the game, a teammate or themselves
- something absurd or surprising happening in the game, and the streamer reacting to it
- a funny reaction or a funny exchange with teammates or chat, including a reaction to one \
viewer's message (it is shown on screen)
- a tense moment that builds up and pays off",
    weak: "\
- quiet gameplay with only callouts or muttering, and nothing happening on screen
- menus, queues, loading, settings, tech issues
- long lists of thanks for subs and donations with no joke or reaction in them
- a play that nobody reacts to; the reaction is what makes a gaming short
- jokes that happen only in chat, which the streamer never reacts to",
    reading: "- Lean on the signals: a loud stretch together with a chat burst is the strongest \
              hint of a moment. Use the words around it to tell what happened, and score a \
              moment by how big the reaction is.",
    cut: "\
- Build-up, then payoff: start a few seconds before the play or the situation that leads to \
the moment, so a viewer understands what is at stake, and end right after the reaction lands. \
Most gaming moments are short; 20 to 60 seconds is usually right.
- The ** loud and chat burst lines show where the peak is; the short must contain it.
- Score what a viewer will see and hear: the game on screen, the streamer's voice and the \
chat bubble. A payoff the frames show, with a loud reaction or a chat burst at it, is a strong \
moment even with few words. Reading chat is fine when the streamer reacts to what they read. \
Do not mark a moment down only because a new viewer does not know the game: a clear fail, \
win or freak-out reads without it. A real, clear reaction to something that happens on screen \
is worth a 7 even when the play itself is ordinary; keep scores under 5 for moments with no \
reaction or no payoff.",
    follow: "does the short end where the moment ends: the play has resolved and the \
             streamer's reaction to it has landed? Sometimes the reaction keeps going, or the \
             streamer explains what just happened.",
    layout_guide: "In a gaming stream, show the game with the round camera whenever there is \
                   gameplay, even while the streamer talks over it. Show the camera alone only \
                   when it is offered and the streamer talks with nothing worth seeing on \
                   screen (a menu, a loading or waiting screen).",
    kinds: &[
        Kind::Play,
        Kind::Fail,
        Kind::Rage,
        Kind::Funny,
        Kind::Reaction,
        Kind::Banter,
        Kind::Story,
        Kind::Other,
    ],
    segment_s: (15.0, 180.0),
    short_s: (15.0, 90.0),
    hard_min_s: 10.0,
    lead_s: 5.0,
    context_s: (30.0, 60.0),
    find_min_score: 6.0,
    min_score: 7,
    floor_every_s: 45.0 * 60.0,
    sees_frames: true,
    face_alone_h: 1.0 / 3.0,
    weights: Weights {
        chat: 1.5,
        loudness: 1.5,
        speech: 0.0,
    },
};

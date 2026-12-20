use super::{Kind, Spec, Weights};
use crate::settings::Profile;

pub(super) const SPEC: Spec = Spec {
    profile: Profile::Gaming,
    stream: "It is a gaming livestream: the streamer plays a game and talks to chat while \
             playing. The transcript is secondary: most of the action is in the game, which you \
             cannot see, so the streamer's voice and chat's reaction are how you tell what \
             happened.",
    good: "\
- a clutch play or a big win, with the streamer's reaction to it
- a fail: a stupid death, a missed shot, a plan going wrong, and the reaction to it
- rage: the streamer losing it at the game, a teammate or themselves
- a funny reaction or a funny exchange with teammates or chat
- a tense moment that builds up and pays off",
    weak: "\
- quiet gameplay with only callouts or muttering
- menus, queues, loading, settings, tech issues
- reading chat or thanking for subs and donations
- a play that nobody reacts to; the reaction is what makes a gaming short",
    reading: "- Lean on the signals: a loud stretch together with a chat burst is the strongest \
              hint of a moment. Use the words around it to tell what happened, and score a \
              moment by how big the reaction is.",
    cut: "\
- Build-up, then payoff: start a few seconds before the play or the situation that leads to \
the moment, so a viewer understands what is at stake, and end right after the reaction lands. \
Most gaming moments are short; 20 to 60 seconds is usually right.
- The ** loud and chat burst lines show where the peak is; the short must contain it.",
    follow: "does the short end where the moment ends: the play has resolved and the \
             streamer's reaction to it has landed? Sometimes the reaction keeps going, or the \
             streamer explains what just happened.",
    layout_guide: "In a gaming stream, show the game with the round camera while there is \
                   gameplay; show the camera alone when the streamer talks away from the game \
                   or the game shows a menu or a loading screen.",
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
    context_s: (30.0, 60.0),
    find_min_score: 6.0,
    min_score: 7,
    weights: Weights {
        chat: 1.5,
        loudness: 1.5,
        speech: 0.0,
    },
};

use super::{Kind, Spec, Weights};
use crate::settings::Profile;

pub(super) const SPEC: Spec = Spec {
    profile: Profile::Mixed,
    stream: "It is a variety livestream: the streamer moves between talking with chat, playing \
             games, working on something and reacting to things.",
    good: "\
- a clear opinion, a piece of advice or an explanation with a reason behind it
- a story with a setup and a payoff
- a good answer to a question from chat, or sharp banter with chat
- a funny moment or a strong reaction
- in games: a clutch play or a fail with the streamer's reaction to it",
    weak: "\
- reading text off the screen, muttering while busy, quiet gameplay
- greetings, thanking for subs and donations, setup and tech issues
- anything that needs the screen or earlier context to make sense",
    reading: "- When the talk is thin (gaming, working), lean on the signals: a loud stretch \
              together with a chat burst is a strong hint of a moment.",
    cut: "\
- The short must contain the whole moment: the whole take on a topic, a story up to its \
payoff, or a play up to the reaction to it. If the streamer drifts off and comes back to the \
same topic, the comeback belongs in the short too (as a second range).",
    follow: "does the short end where the moment ends? A take ends when the streamer has moved \
             on for good, a story after its payoff, a play after the reaction to it. They often \
             keep going with an example, the conclusion, or a comeback to the same topic.",
    layout_guide: "Decide from what the frames show: show the screen when what is on it goes \
                   with what is said, the camera alone when it does not.",
    kinds: &[
        Kind::Opinion,
        Kind::Story,
        Kind::ChatAnswer,
        Kind::Tip,
        Kind::Explanation,
        Kind::Funny,
        Kind::Banter,
        Kind::Reaction,
        Kind::Play,
        Kind::Fail,
        Kind::Other,
    ],
    segment_s: (20.0, 300.0),
    short_s: (20.0, 180.0),
    hard_min_s: 12.0,
    lead_s: 3.0,
    context_s: (45.0, 150.0),
    find_min_score: 6.0,
    min_score: 7,
    floor_every_s: 45.0 * 60.0,
    sees_frames: true,
    face_alone_h: 1.0 / 6.0,
    weights: Weights {
        chat: 0.75,
        loudness: 0.75,
        speech: 0.25,
    },
};

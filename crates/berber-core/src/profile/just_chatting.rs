use super::{Kind, Spec, Weights};
use crate::settings::Profile;

pub(super) const SPEC: Spec = Spec {
    profile: Profile::JustChatting,
    stream: "It is a just-chatting livestream: the streamer talks with chat, tells stories, \
             reacts to things and jokes around.",
    good: "\
- a story with a setup and a payoff: something that happened to the streamer, told well
- a funny moment: a joke that lands, an absurd situation, the streamer cracking up
- banter with chat: a viewer's message and the streamer's quick, sharp or funny comeback
- a strong reaction: surprise, outrage, laughter, a confession
- a clear opinion or a piece of advice with a reason behind it",
    weak: "\
- reading chat messages out without reacting, thanking for subs and donations, greetings
- long stretches of small talk that go nowhere, waiting, tech issues
- reacting to a video or clip the viewer of the short would not see or hear
- anything that needs earlier context to make sense",
    reading: "- A chat burst or a loud stretch right after a line often marks the punchline.",
    cut: "\
- A story needs its setup and its payoff: start where the story starts, end right after the \
punchline or the reaction to it. Do not stop before the payoff.
- Banter needs the message that started it: start where the streamer reads or answers it.",
    follow: "does the short end where the moment ends? A story ends after its payoff and the \
             streamer's reaction to it; banter ends when the streamer moves on. They often add \
             one more line, a twist or a callback that belongs in the short.",
    layout_guide: "In a just-chatting stream the streamer is the show: show the camera alone \
                   unless the screen shows something the talk is about, such as a video, a \
                   post or a picture they react to.",
    kinds: &[
        Kind::Story,
        Kind::Funny,
        Kind::Banter,
        Kind::Reaction,
        Kind::ChatAnswer,
        Kind::Opinion,
        Kind::Tip,
        Kind::Other,
    ],
    segment_s: (20.0, 300.0),
    short_s: (20.0, 150.0),
    hard_min_s: 12.0,
    lead_s: 0.0,
    context_s: (45.0, 120.0),
    find_min_score: 6.0,
    min_score: 7,
    floor_every_s: 45.0 * 60.0,
    sees_frames: false,
    face_alone_h: 1.0 / 6.0,
    weights: Weights {
        chat: 1.0,
        loudness: 0.75,
        speech: 0.25,
    },
};

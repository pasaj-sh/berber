use super::{Kind, Spec, Weights};
use crate::settings::Profile;

pub(super) const SPEC: Spec = Spec {
    profile: Profile::Software,
    stream: "It is a software-development livestream: mostly coding, reading AI agent output, \
             and talking with chat. The valuable parts are the TALK, not the jokes.",
    good: "\
- a clear opinion or hot take with a reason (\"bence X yanlış çünkü...\", \"I think X is wrong because...\")
- a personal story or experience from the streamer's career
- a good answer to a question from chat (the question and the answer make a perfect short)
- a practical tip, a lesson learned, or a crisp explanation of a concept
- a strong reaction about the industry, AI, careers or tools",
    weak: "\
- reading text off the screen aloud, muttering while coding (\"bir saniye bakıyorum\", \"one sec\")
- setup and tech issues, greetings, goodbyes
- anything that needs the screen or earlier context to make sense",
    reading: "",
    cut: "\
- The short must contain the streamer's WHOLE take on this topic. Read past the candidate \
segment: if they answer a chat message or drift off and then come back to the same topic, the \
comeback belongs in the short too (as a second range). It ends only when they have moved on \
to a different topic for good. A complete topic is worth more than a short one.",
    follow: "does the short end where the streamer's take on this topic ends? They often keep \
             going: a further example, the conclusion, or they answer a chat message about \
             something else and then come back to the same topic.",
    layout_guide: "In a software stream the screen usually matters: when the frames show code, \
                   a terminal, docs or a page the talk is about, show the screen with the \
                   camera. Show the camera alone when the talk is general and the screen \
                   shows nothing that goes with it.",
    kinds: &[
        Kind::Opinion,
        Kind::Story,
        Kind::ChatAnswer,
        Kind::Tip,
        Kind::Explanation,
        Kind::Reaction,
        Kind::Other,
    ],
    segment_s: (30.0, 300.0),
    short_s: (25.0, 180.0),
    hard_min_s: 15.0,
    lead_s: 0.0,
    context_s: (45.0, 180.0),
    find_min_score: 6.0,
    min_score: 7,
    floor_every_s: 45.0 * 60.0,
    sees_frames: false,
    face_alone_h: 1.0 / 6.0,
    weights: Weights {
        chat: 0.5,
        loudness: 0.25,
        speech: 0.5,
    },
};

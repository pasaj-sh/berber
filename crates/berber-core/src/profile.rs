//! What a good short is for each kind of stream: the prompts that find and cut moments, how
//! long shorts may be, and how much the measured signals count. Every prompt berber sends for
//! moments lives under `profile/`.

use schemars::JsonSchema;
use serde::Serialize;

use crate::framing::Layout;
use crate::settings::Profile;

mod gaming;
mod just_chatting;
mod mixed;
mod software;
mod templates;

pub use templates::{
    CHAT_INSTRUCTION, CHECK_INSTRUCTION, FIND_INSTRUCTION, LAYOUT_INSTRUCTION, PICK_INSTRUCTION,
};

text_enum! {
    /// What kind of moment a candidate is.
    #[derive(JsonSchema)]
    pub enum Kind {
        Opinion => "opinion",
        Story => "story",
        ChatAnswer => "chat_answer",
        Tip => "tip",
        Explanation => "explanation",
        Reaction => "reaction",
        Funny => "funny",
        Play => "play",
        Fail => "fail",
        Rage => "rage",
        Banter => "banter",
        Other => "other",
    }
}

/// How much each signal adds to a moment's score, as points on the 1-10 scale at full strength.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Weights {
    pub chat: f64,
    pub loudness: f64,
    /// Rewards stretches full of talk and costs ones with little.
    pub speech: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spec {
    pub profile: Profile,
    /// What kind of stream this is, for every prompt.
    pub stream: &'static str,
    /// What makes a good short, as a list of `- ` lines.
    pub good: &'static str,
    /// What does not, as a list of `- ` lines.
    pub weak: &'static str,
    /// Extra guidance for reading this kind of stream when finding moments.
    pub reading: &'static str,
    /// How to cut a short from a moment, as `- ` lines put before the shared rules.
    pub cut: &'static str,
    /// The question the completeness check asks about a cut.
    pub follow: &'static str,
    /// When to show the screen and when the camera alone.
    pub layout_guide: &'static str,
    pub kinds: &'static [Kind],
    /// How long the segments the find pass reports should be, in seconds.
    pub segment_s: (f64, f64),
    /// How long a short should be, in seconds; the upper bound is a hard limit.
    pub short_s: (f64, f64),
    /// Shorter than this, a cut is dropped.
    pub hard_min_s: f64,
    /// How much wordless build-up a short may start with, in seconds. Where the picture carries
    /// the moment it sets the scene; where talk does, it is a slow start.
    pub lead_s: f64,
    /// Transcript shown before and after a candidate when cutting it.
    pub context_s: (f64, f64),
    /// Candidates below this, signals included, are not cut.
    pub find_min_score: f64,
    /// Shorts below this are dropped, unless the `min_score` setting says otherwise.
    pub min_score: u8,
    /// A stream should give at least one short per this many seconds: when fewer reach the
    /// minimum score, the best of those one point below it are kept too, up to that many.
    pub floor_every_s: f64,
    /// Whether cutting a short also looks at frames of it: in games, what happens on screen is
    /// often the payoff.
    pub sees_frames: bool,
    /// A camera box at least this share of the picture's height may fill a short alone; a
    /// smaller one would be scaled up into a blur, so it is only shown small.
    pub face_alone_h: f64,
    pub weights: Weights,
}

impl Profile {
    pub fn spec(self) -> &'static Spec {
        match self {
            Profile::Software => &software::SPEC,
            Profile::JustChatting => &just_chatting::SPEC,
            Profile::Gaming => &gaming::SPEC,
            Profile::Mixed => &mixed::SPEC,
        }
    }
}

/// The English name of a Whisper language code, for prompts.
pub fn language_name(code: &str) -> &str {
    match code {
        "tr" => "Turkish",
        "en" => "English",
        "de" => "German",
        "es" => "Spanish",
        "fr" => "French",
        "pt" => "Portuguese",
        "" => "the stream's language",
        other => other,
    }
}

impl Spec {
    /// The system prompt of the pass that reads the whole stream for candidate moments.
    pub fn find_system(&self, language: &str) -> String {
        let kinds: Vec<&str> = self.kinds.iter().map(|kind| kind.as_str()).collect();
        self.render(templates::FIND, language)
            .replace("{kinds}", &kinds.join(", "))
    }

    /// The system prompt of the pass that cuts one short from a candidate.
    pub fn pick_system(&self, language: &str) -> String {
        self.render(templates::PICK, language)
    }

    /// The system prompt of the second look at whether a cut ends where the moment does.
    pub fn check_system(&self, language: &str) -> String {
        self.render(templates::CHECK, language)
    }

    /// The system prompt that finds the viewer message a short answers.
    pub fn chat_system(&self, language: &str) -> String {
        self.render(templates::CHAT, language)
    }

    /// The system prompt that picks one of `layouts` for a short.
    pub fn layout_system(&self, language: &str, layouts: &[Layout]) -> String {
        let lines: Vec<String> = layouts
            .iter()
            .map(|layout| format!("- {layout}: {}", describe(*layout)))
            .collect();
        self.render(templates::LAYOUT, language)
            .replace("{layouts}", &lines.join("\n"))
            .replace("{layout_guide}", self.layout_guide)
    }

    fn render(&self, template: &str, language: &str) -> String {
        let seconds = |value: f64| format!("{value:.0}");
        let minutes = |value: f64| {
            if value >= 60.0 && value % 60.0 == 0.0 {
                format!("{:.0} min", value / 60.0)
            } else {
                format!("{value:.0} s")
            }
        };
        template
            .replace("{stream}", self.stream)
            .replace("{good}", self.good)
            .replace("{weak}", self.weak)
            .replace("{reading}", self.reading)
            .replace("{cut}", self.cut)
            .replace("{follow}", self.follow)
            .replace("{segment_min}", &minutes(self.segment_s.0))
            .replace("{segment_max}", &minutes(self.segment_s.1))
            .replace("{short_min}", &seconds(self.short_s.0))
            .replace("{short_max}", &seconds(self.short_s.1))
            .replace(
                "{frames}",
                if self.sees_frames {
                    templates::FRAMES
                } else {
                    ""
                },
            )
            .replace("{dead_air}", &seconds(crate::moments::cut::DEAD_AIR_S))
            .replace("{language}", language_name(language))
    }
}

fn describe(layout: Layout) -> &'static str {
    match layout {
        Layout::FaceScreen => {
            "the camera on top, the screen below. For when the screen shows something the \
             streamer is working on or talking about, even if the talk itself is general."
        }
        Layout::Face => {
            "the camera alone. For when the screen shows nothing worth seeing during this \
             short: an idle desktop, a waiting screen, or something unrelated to the talk."
        }
        Layout::Screen => {
            "the screen alone. For when what happens on the screen carries the short and the \
             camera adds nothing, for example because it is empty or the streamer looks away."
        }
        Layout::Game => {
            "the game filling the frame, the camera small and round in a corner. For gameplay."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_profile_renders_complete_prompts() {
        for name in Profile::NAMES {
            let profile = Profile::parse(name).unwrap();
            let spec = profile.spec();
            assert_eq!(spec.profile, profile);
            assert!(spec.short_s.0 < spec.short_s.1 && spec.hard_min_s <= spec.short_s.0);
            assert!(spec.segment_s.0 < spec.segment_s.1);
            assert!((1..=10).contains(&spec.min_score));
            for prompt in [
                spec.find_system("tr"),
                spec.pick_system("tr"),
                spec.check_system("tr"),
                spec.chat_system("tr"),
                spec.layout_system("tr", &[Layout::FaceScreen, Layout::Face]),
            ] {
                assert!(
                    !prompt.contains('{'),
                    "{name}: unfilled placeholder in\n{prompt}"
                );
                assert!(prompt.contains("Turkish"), "{name}:\n{prompt}");
                assert!(prompt.contains("English"), "{name}:\n{prompt}");
            }
            let find = spec.find_system("en");
            assert!(find.contains("in English"), "{find}");
            assert!(
                find.contains("CHAT") && find.contains("chat burst"),
                "{find}"
            );
            let pick = spec.pick_system("tr");
            assert!(
                pick.contains(&format!("{:.0} seconds", spec.short_s.1)),
                "{pick}"
            );
            assert!(pick.contains("in natural Turkish"), "{pick}");
        }
    }

    #[test]
    fn the_layout_prompt_offers_only_what_the_stream_allows() {
        let spec = Profile::Software.spec();
        let prompt = spec.layout_system("en", &[Layout::FaceScreen, Layout::Face]);
        assert!(
            prompt.contains("\n- face_screen: the camera on top"),
            "{prompt}"
        );
        assert!(prompt.contains("\n- face: the camera alone"), "{prompt}");
        assert!(!prompt.contains("- screen:"), "{prompt}");
        assert!(!prompt.contains("- game:"), "{prompt}");
        assert!(prompt.contains(spec.layout_guide), "{prompt}");
        assert!(prompt.contains("one sentence in English"), "{prompt}");
        let gaming = Profile::Gaming
            .spec()
            .layout_system("tr", &[Layout::Game, Layout::Face]);
        assert!(
            gaming.contains("- game: the game filling the frame"),
            "{gaming}"
        );
    }

    #[test]
    fn profiles_differ_where_they_should() {
        let software = Profile::Software.spec();
        let gaming = Profile::Gaming.spec();
        assert!(gaming.weights.loudness > software.weights.loudness);
        assert!(gaming.weights.chat > software.weights.chat);
        assert!(gaming.short_s.1 < software.short_s.1);
        assert!(software.find_system("tr").contains("chat_answer"));
        assert!(gaming.find_system("tr").contains("fail"));
        assert!(gaming.find_system("tr").contains("secondary"));
        assert_eq!(software.min_score, 7);
    }

    #[test]
    fn language_names() {
        assert_eq!(language_name("tr"), "Turkish");
        assert_eq!(language_name("en"), "English");
        assert_eq!(language_name("ja"), "ja");
        assert_eq!(language_name(""), "the stream's language");
    }
}

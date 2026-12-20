//! What berber learns from the user's decisions on shorts, locally and without asking Claude:
//! numbers the shorts stage applies (how long a short may be, the score it needs, how much to
//! pad its ends) and a few lines of guidance added to the prompts that cut shorts.
//!
//! Only the latest approval or rejection of each short counts, and a short put back to pending
//! counts for nothing. A rejection note reaches Claude only when `learn_from_notes` is on and the
//! note is at most [`NOTE_MAX_CHARS`] long, word for word as written.

use std::collections::BTreeMap;
use std::fmt;

use crate::moments::cut::Ranges;
use crate::profile::Spec;
use crate::settings::Profile;
use crate::store::{Action, Decision, RejectReason};
use crate::{Result, Settings, Store};

/// Rejections for a reason needed before berber acts on it.
const TOO_LONG_MIN: usize = 2;
const BORING_MIN: usize = 2;
/// ...and the share of decided shorts the boring ones must be.
const BORING_SHARE: f64 = 0.2;
const CUT_BADLY_MIN: usize = 2;
const CUT_BADLY_MORE: usize = 4;
/// A channel with this many decided shorts learns from its own alone.
pub const CHANNEL_MIN: usize = 10;
/// A shorter maximum is this share of the typical length rejected as too long...
const SHORTER: f64 = 0.8;
/// ...but stays this much above the profile's preferred minimum.
const MAX_ABOVE_MIN_S: f64 = 10.0;
const MAX_TOPICS: usize = 8;
const MAX_NOTES: usize = 5;
pub const NOTE_MAX_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq)]
pub struct Learned {
    pub profile: Profile,
    /// Set when the channel had enough decisions to learn from its own alone.
    pub channel: Option<String>,
    /// Shorts whose latest approval or rejection counted.
    pub decided: usize,
    pub approved: usize,
    pub rejected: BTreeMap<RejectReason, usize>,
    /// The profile's longest short, and the shorter one learned.
    pub base_max_s: f64,
    pub max_s: Option<f64>,
    /// The score a short needs without learning, and the higher one learned.
    pub base_min_score: u8,
    pub min_score: Option<u8>,
    /// Ask for moments that hook the viewer at once.
    pub hook: bool,
    /// Seconds added before and after each short.
    pub pad_s: Option<f64>,
    /// Topics of shorts rejected as too personal.
    pub avoid: Vec<String>,
    /// Notes passed on to Claude as written.
    pub notes: Vec<String>,
    /// Notes left out: `learn_from_notes` is off, or they are too long.
    pub notes_left_out: usize,
}

/// One thing learned, or not, for showing the user.
#[derive(Debug, Clone, PartialEq)]
pub enum Lesson {
    MaxLength {
        seconds: f64,
        was: f64,
        from: usize,
    },
    Boring {
        min_score: Option<(u8, u8)>,
        from: usize,
    },
    Padding {
        seconds: f64,
        from: usize,
    },
    Avoid {
        topics: Vec<String>,
        from: usize,
    },
    Notes {
        count: usize,
    },
    NotesLeftOut {
        count: usize,
    },
    /// Nothing learned from these: too few yet, or a reason berber does not learn from.
    NotLearned {
        reason: RejectReason,
        count: usize,
        needed: Option<usize>,
    },
}

impl fmt::Display for Lesson {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MaxLength { seconds, was, from } => write!(
                f,
                "shorts at most {seconds:.0} s instead of {was:.0} s, from {from} rejected as too long"
            ),
            Self::Boring {
                min_score: Some((score, was)),
                from,
            } => write!(
                f,
                "minimum score {score} instead of {was}, and a hook in the first seconds, \
                 from {from} rejected as boring"
            ),
            Self::Boring {
                min_score: None,
                from,
            } => write!(
                f,
                "a hook in the first seconds, from {from} rejected as boring"
            ),
            Self::Padding { seconds, from } => write!(
                f,
                "{seconds:.1} s more before and after each short, and whole sentences at both \
                 ends, from {from} rejected as cut badly"
            ),
            Self::Avoid { topics, from } => write!(
                f,
                "stay away from topics like {}, from {from} rejected as too personal",
                topics.join(", ")
            ),
            Self::Notes { count } => {
                write!(f, "{count} rejection notes passed on to Claude as written")
            }
            Self::NotesLeftOut { count } => write!(
                f,
                "{count} rejection notes not passed on (they need learn_from_notes on and at most \
                 {NOTE_MAX_CHARS} characters)"
            ),
            Self::NotLearned {
                reason,
                count,
                needed: Some(needed),
            } => write!(
                f,
                "nothing learned yet from {count} rejected as {} (needs {needed})",
                reason.describe()
            ),
            Self::NotLearned {
                reason,
                count,
                needed: None,
            } => write!(
                f,
                "nothing learned from {count} rejected as {}",
                reason.describe()
            ),
        }
    }
}

impl Learned {
    /// Nothing learned, for `profile` without settings.
    pub fn nothing(spec: &Spec, base_min_score: u8) -> Self {
        Self {
            profile: spec.profile,
            channel: None,
            decided: 0,
            approved: 0,
            rejected: BTreeMap::new(),
            base_max_s: spec.short_s.1,
            max_s: None,
            base_min_score,
            min_score: None,
            hook: false,
            pad_s: None,
            avoid: Vec::new(),
            notes: Vec::new(),
            notes_left_out: 0,
        }
    }

    /// Learns from `history`, oldest first.
    pub fn derive(spec: &Spec, base_min_score: u8, history: &[Decision], use_notes: bool) -> Self {
        let mut learned = Self::nothing(spec, base_min_score);
        let current = latest_verdicts(history);
        learned.decided = current.len();
        let rejected = |reason| -> Vec<&Decision> {
            current
                .iter()
                .filter(|d| d.action == Action::Reject && d.reason == Some(reason))
                .copied()
                .collect()
        };
        learned.approved = current
            .iter()
            .filter(|d| d.action == Action::Approve)
            .count();
        for decision in &current {
            if let (Action::Reject, Some(reason)) = (decision.action, decision.reason) {
                *learned.rejected.entry(reason).or_default() += 1;
            }
        }

        let too_long = rejected(RejectReason::TooLong);
        if too_long.len() >= TOO_LONG_MIN {
            let lengths: Vec<f64> = too_long.iter().map(|d| d.duration_s).collect();
            let floor = spec.short_s.0 + MAX_ABOVE_MIN_S;
            let max = ((median(&lengths) * SHORTER).max(floor) / 5.0).floor() * 5.0;
            if max < spec.short_s.1 {
                learned.max_s = Some(max.max(floor.ceil()));
            }
        }

        let boring = rejected(RejectReason::Boring);
        if boring.len() >= BORING_MIN
            && boring.len() as f64 >= BORING_SHARE * learned.decided as f64
        {
            learned.hook = true;
            let scores: Vec<f64> = boring.iter().filter_map(|d| d.score).collect();
            let wanted = if scores.is_empty() {
                base_min_score + 1
            } else {
                (median(&scores).round() as u8).saturating_add(1)
            };
            let wanted = wanted.min(9);
            if wanted > base_min_score {
                learned.min_score = Some(wanted);
            }
        }

        let cut_badly = rejected(RejectReason::CutBadly).len();
        if cut_badly >= CUT_BADLY_MORE {
            learned.pad_s = Some(3.0);
        } else if cut_badly >= CUT_BADLY_MIN {
            learned.pad_s = Some(1.5);
        }

        let personal: Vec<&str> = rejected(RejectReason::Personal)
            .iter()
            .filter_map(|d| d.title.as_deref())
            .collect();
        let approved: Vec<&str> = current
            .iter()
            .filter(|d| d.action == Action::Approve)
            .filter_map(|d| d.title.as_deref())
            .collect();
        learned.avoid = topics(&personal, &approved);

        let mut notes: Vec<&Decision> = current
            .iter()
            .filter(|d| d.action == Action::Reject && d.text.is_some())
            .copied()
            .collect();
        notes.sort_by_key(|d| std::cmp::Reverse(d.id));
        for decision in notes {
            let note = decision.text.as_deref().unwrap_or_default();
            let note = note.split_whitespace().collect::<Vec<_>>().join(" ");
            let fits = note.chars().count() <= NOTE_MAX_CHARS;
            if use_notes && fits && learned.notes.len() < MAX_NOTES {
                if !learned.notes.contains(&note) {
                    learned.notes.push(note);
                }
            } else {
                learned.notes_left_out += 1;
            }
        }
        learned
    }

    /// What `settings` and the history say for a stream of `channel`.
    pub fn for_stream(store: &Store, settings: &Settings, channel: Option<&str>) -> Result<Self> {
        let spec = settings.profile.spec();
        let base = settings.min_score();
        if !settings.learn {
            return Ok(Self::nothing(spec, base));
        }
        let history = store.learning_decisions(settings.profile)?;
        if let Some(channel) = channel {
            let own: Vec<Decision> = history
                .iter()
                .filter(|d| d.channel.as_deref() == Some(channel))
                .cloned()
                .collect();
            if latest_verdicts(&own).len() >= CHANNEL_MIN {
                let mut learned = Self::derive(spec, base, &own, settings.learn_from_notes);
                learned.channel = Some(channel.to_string());
                return Ok(learned);
            }
        }
        Ok(Self::derive(
            spec,
            base,
            &history,
            settings.learn_from_notes,
        ))
    }

    /// The profile-wide lessons, then those of each channel with enough decisions of its own.
    pub fn all(store: &Store, settings: &Settings) -> Result<Vec<Self>> {
        let mut all = vec![Self::for_stream(store, settings, None)?];
        if !settings.learn {
            return Ok(all);
        }
        let mut channels: Vec<String> = store
            .learning_decisions(settings.profile)?
            .into_iter()
            .filter_map(|d| d.channel)
            .collect();
        channels.sort();
        channels.dedup();
        for channel in channels {
            let learned = Self::for_stream(store, settings, Some(&channel))?;
            if learned.channel.is_some() {
                all.push(learned);
            }
        }
        Ok(all)
    }

    pub fn is_empty(&self) -> bool {
        self.guidance().is_empty() && self.min_score.is_none() && self.pad_s.is_none()
    }

    /// The block added to the prompts that cut shorts; empty when there is nothing to add.
    /// It holds only what was learned, never counts, so it changes only when a lesson does.
    pub fn guidance(&self) -> String {
        let mut lines = Vec::new();
        if let Some(max) = self.max_s {
            lines.push(format!(
                "- Keep every short under {max:.0} seconds: longer ones were rejected as too long."
            ));
        }
        if self.hook {
            lines.push(
                "- Keep only moments that grab the viewer in the first seconds and stay lively \
                 to the end: dull shorts were rejected as boring."
                    .to_string(),
            );
        }
        if self.pad_s.is_some() {
            lines.push(
                "- Start a sentence before the moment begins and end only after its last \
                 sentence is finished: shorts were rejected for cutting off the start or the end."
                    .to_string(),
            );
        }
        if !self.avoid.is_empty() {
            lines.push(format!(
                "- Do not make shorts about personal or private matters like these, which were \
                 rejected as too personal: {}.",
                self.avoid.join(", ")
            ));
        }
        if !self.notes.is_empty() {
            lines.push("- The streamer's own notes on rejected shorts:".to_string());
            for note in &self.notes {
                lines.push(format!("  - \"{note}\""));
            }
        }
        if lines.is_empty() {
            return String::new();
        }
        format!(
            "LEARNED FROM THE STREAMER'S DECISIONS ON EARLIER SHORTS:\n{}",
            lines.join("\n")
        )
    }

    /// `base` with the shorter maximum learned.
    pub fn spec(&self, base: &Spec) -> Spec {
        let mut spec = *base;
        if let Some(max) = self.max_s {
            spec.short_s.1 = max;
        }
        spec
    }

    pub fn min_score(&self) -> u8 {
        self.min_score.unwrap_or(self.base_min_score)
    }

    /// `ranges` padded at both ends, not past `0` or `end_s`.
    pub fn pad(&self, ranges: &Ranges, end_s: Option<f64>) -> Ranges {
        let mut ranges = ranges.clone();
        let Some(pad) = self.pad_s else {
            return ranges;
        };
        if let Some(first) = ranges.first_mut() {
            first.0 = (first.0 - pad).max(0.0);
        }
        if let Some(last) = ranges.last_mut() {
            last.1 = end_s.map_or(last.1 + pad, |end| (last.1 + pad).min(end.max(last.1)));
        }
        ranges
    }

    /// What was learned, then what was not, then what became of the notes.
    pub fn lessons(&self) -> Vec<Lesson> {
        let mut learned = Vec::new();
        let mut not_learned = Vec::new();
        for reason in RejectReason::NAMES
            .iter()
            .filter_map(|name| RejectReason::parse(name))
        {
            let from = self.rejected.get(&reason).copied().unwrap_or(0);
            let (lesson, needed) = match reason {
                RejectReason::TooLong => (
                    self.max_s.map(|seconds| Lesson::MaxLength {
                        seconds,
                        was: self.base_max_s,
                        from,
                    }),
                    Some(TOO_LONG_MIN),
                ),
                RejectReason::Boring => (
                    self.hook.then(|| Lesson::Boring {
                        min_score: self.min_score.map(|score| (score, self.base_min_score)),
                        from,
                    }),
                    Some(BORING_MIN),
                ),
                RejectReason::CutBadly => (
                    self.pad_s.map(|seconds| Lesson::Padding { seconds, from }),
                    Some(CUT_BADLY_MIN),
                ),
                RejectReason::Personal => (
                    (!self.avoid.is_empty()).then(|| Lesson::Avoid {
                        topics: self.avoid.clone(),
                        from,
                    }),
                    None,
                ),
                RejectReason::BadAv | RejectReason::Other => (None, None),
            };
            match lesson {
                Some(lesson) => learned.push(lesson),
                None if from > 0 => not_learned.push(Lesson::NotLearned {
                    reason,
                    count: from,
                    needed: needed.filter(|needed| from < *needed),
                }),
                None => {}
            }
        }
        learned.append(&mut not_learned);
        if !self.notes.is_empty() {
            learned.push(Lesson::Notes {
                count: self.notes.len(),
            });
        }
        if self.notes_left_out > 0 {
            learned.push(Lesson::NotesLeftOut {
                count: self.notes_left_out,
            });
        }
        learned
    }
}

/// The latest approval or rejection of each short, oldest first; a short put back to pending
/// is left out.
fn latest_verdicts(history: &[Decision]) -> Vec<&Decision> {
    let mut latest: BTreeMap<i64, &Decision> = BTreeMap::new();
    for decision in history.iter().filter(|d| d.action.is_verdict()) {
        latest.insert(decision.short_id, decision);
    }
    let mut current: Vec<&Decision> = latest
        .into_values()
        .filter(|d| d.action != Action::Reset)
        .collect();
    current.sort_by_key(|d| d.id);
    current
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    match sorted.len() {
        0 => 0.0,
        n if n % 2 == 0 => (sorted[mid - 1] + sorted[mid]) / 2.0,
        _ => sorted[mid],
    }
}

/// The words that say most about what `titles` are about: the most frequent, then the first
/// seen, leaving out short and common words and any word of the `kept` titles.
pub fn topics(titles: &[&str], kept: &[&str]) -> Vec<String> {
    let kept: Vec<String> = kept.iter().flat_map(|title| words(title)).collect();
    let mut counts: Vec<(String, usize)> = Vec::new();
    for word in titles.iter().flat_map(|title| words(title)) {
        if kept.contains(&word) {
            continue;
        }
        match counts.iter_mut().find(|(seen, _)| *seen == word) {
            Some((_, n)) => *n += 1,
            None => counts.push((word, 1)),
        }
    }
    counts.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    counts
        .into_iter()
        .take(MAX_TOPICS)
        .map(|(word, _)| word)
        .collect()
}

/// The telling words of a title, lowercased, without suffixes after an apostrophe.
fn words(title: &str) -> Vec<String> {
    let mut words = Vec::new();
    for token in title.split_whitespace() {
        let token = token.split(['\'', '’']).next().unwrap_or_default();
        for word in lowercase(token).split(|c: char| !c.is_alphanumeric()) {
            if word.chars().count() >= 4
                && !word.chars().all(|c| c.is_ascii_digit())
                && !STOPWORDS.contains(&word)
            {
                words.push(word.to_string());
            }
        }
    }
    words
}

/// Lowercase that keeps Turkish dotted and dotless i apart.
fn lowercase(text: &str) -> String {
    text.chars()
        .flat_map(|c| match c {
            'I' => vec!['ı'],
            'İ' => vec!['i'],
            c => c.to_lowercase().collect(),
        })
        .collect()
}

const STOPWORDS: &[&str] = &[
    "always",
    "best",
    "büyük",
    "çalışmak",
    "easy",
    "every",
    "gerek",
    "gerekir",
    "good",
    "great",
    "kolay",
    "kötü",
    "küçük",
    "never",
    "olmaz",
    "thing",
    "things",
    "ways",
    "yapmak",
    "yeni",
    "yolu",
    "yolları",
    "ama",
    "ancak",
    "artık",
    "aslında",
    "bana",
    "bazı",
    "belki",
    "bence",
    "benim",
    "beni",
    "bile",
    "biraz",
    "bizim",
    "bunu",
    "buna",
    "bunlar",
    "burada",
    "çünkü",
    "daha",
    "değil",
    "diye",
    "gerçekten",
    "gibi",
    "hakkında",
    "hala",
    "hepsi",
    "herkes",
    "hiçbir",
    "için",
    "işte",
    "kadar",
    "kendi",
    "nasıl",
    "neden",
    "nedir",
    "neler",
    "nerede",
    "niye",
    "olan",
    "olarak",
    "olmak",
    "oldu",
    "olur",
    "onun",
    "orada",
    "sadece",
    "sizin",
    "sonra",
    "şey",
    "şeyi",
    "şimdi",
    "tabi",
    "yani",
    "yine",
    "zaten",
    "about",
    "after",
    "again",
    "also",
    "because",
    "been",
    "being",
    "could",
    "does",
    "doing",
    "from",
    "have",
    "here",
    "into",
    "just",
    "like",
    "more",
    "most",
    "much",
    "only",
    "really",
    "should",
    "some",
    "than",
    "that",
    "their",
    "them",
    "then",
    "there",
    "they",
    "this",
    "what",
    "when",
    "where",
    "which",
    "while",
    "with",
    "would",
    "your",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::SharePlatform;

    struct History {
        decisions: Vec<Decision>,
    }

    impl History {
        fn new() -> Self {
            Self {
                decisions: Vec::new(),
            }
        }

        fn add(
            &mut self,
            short_id: i64,
            action: Action,
            reason: Option<RejectReason>,
        ) -> &mut Decision {
            let id = self.decisions.len() as i64 + 1;
            self.decisions.push(Decision {
                id,
                short_id,
                stream_id: 1,
                action,
                reason,
                platform: None,
                text: None,
                profile: Some(Profile::Software),
                channel: Some("examplechannel".into()),
                duration_s: 60.0,
                score: Some(7.0),
                title: Some(format!("Short {short_id}")),
                learn: true,
                at: "2026-12-20T10:00:00.000Z".into(),
            });
            self.decisions.last_mut().unwrap()
        }

        fn approve(&mut self, short_id: i64) -> &mut Decision {
            self.add(short_id, Action::Approve, None)
        }

        fn reject(&mut self, short_id: i64, reason: RejectReason) -> &mut Decision {
            self.add(short_id, Action::Reject, Some(reason))
        }

        fn learned(&self, use_notes: bool) -> Learned {
            let spec = Profile::Software.spec();
            Learned::derive(spec, spec.min_score, &self.decisions, use_notes)
        }
    }

    #[test]
    fn nothing_decided_learns_nothing() {
        let learned = History::new().learned(true);
        assert!(learned.is_empty());
        assert_eq!(learned.guidance(), "");
        assert!(learned.lessons().is_empty());
        assert_eq!(learned.min_score(), 7);
        assert_eq!(
            learned.spec(Profile::Software.spec()),
            *Profile::Software.spec()
        );
        assert_eq!(learned.pad(&vec![(10.0, 20.0)], None), [(10.0, 20.0)]);
    }

    #[test]
    fn approvals_alone_learn_nothing() {
        let mut history = History::new();
        for short in 1..=5 {
            history.approve(short);
        }
        let learned = history.learned(true);
        assert_eq!((learned.decided, learned.approved), (5, 5));
        assert!(learned.is_empty());
    }

    #[test]
    fn too_long_lowers_the_maximum() {
        let mut history = History::new();
        history.reject(1, RejectReason::TooLong).duration_s = 150.0;
        let learned = history.learned(false);
        assert_eq!(learned.max_s, None, "one is not enough");
        assert_eq!(
            learned.lessons(),
            [Lesson::NotLearned {
                reason: RejectReason::TooLong,
                count: 1,
                needed: Some(2)
            }]
        );

        history.reject(2, RejectReason::TooLong).duration_s = 120.0;
        history.reject(3, RejectReason::TooLong).duration_s = 170.0;
        let learned = history.learned(false);
        assert_eq!(learned.max_s, Some(120.0), "80% of 150, on a 5 s step");
        let spec = learned.spec(Profile::Software.spec());
        assert_eq!(spec.short_s, (25.0, 120.0));
        assert!(spec.pick_system("tr").contains("120 seconds"));
        assert!(
            learned.guidance().contains("under 120 seconds"),
            "{}",
            learned.guidance()
        );
        assert_eq!(
            learned.lessons(),
            [Lesson::MaxLength {
                seconds: 120.0,
                was: 180.0,
                from: 3
            }]
        );
        assert_eq!(
            learned.lessons()[0].to_string(),
            "shorts at most 120 s instead of 180 s, from 3 rejected as too long"
        );

        let mut short = History::new();
        short.reject(1, RejectReason::TooLong).duration_s = 30.0;
        short.reject(2, RejectReason::TooLong).duration_s = 32.0;
        assert_eq!(
            short.learned(false).max_s,
            Some(35.0),
            "never below the preferred minimum plus 10 s"
        );
    }

    #[test]
    fn boring_raises_the_score_when_it_is_common() {
        let mut history = History::new();
        for short in 1..=12 {
            history.approve(short);
        }
        history.reject(13, RejectReason::Boring).score = Some(8.0);
        history.reject(14, RejectReason::Boring).score = Some(7.0);
        let learned = history.learned(false);
        assert!(!learned.hook, "2 of 14 is too rare");
        assert_eq!(learned.min_score, None);

        history.reject(15, RejectReason::Boring).score = Some(8.0);
        history.reject(16, RejectReason::Boring).score = Some(8.0);
        let learned = history.learned(false);
        assert!(learned.hook);
        assert_eq!(
            learned.min_score,
            Some(9),
            "one above the typical boring score"
        );
        assert_eq!(learned.min_score(), 9);
        assert!(learned.guidance().contains("grab the viewer"));

        let mut low = History::new();
        low.reject(1, RejectReason::Boring).score = Some(5.0);
        low.reject(2, RejectReason::Boring).score = Some(6.0);
        let learned = low.learned(false);
        assert!(learned.hook);
        assert_eq!(
            learned.min_score, None,
            "they already score under the threshold"
        );
        assert_eq!(
            learned.lessons(),
            [Lesson::Boring {
                min_score: None,
                from: 2
            }]
        );
    }

    #[test]
    fn cut_badly_pads_both_ends() {
        let mut history = History::new();
        history.reject(1, RejectReason::CutBadly);
        history.reject(2, RejectReason::CutBadly);
        let learned = history.learned(false);
        assert_eq!(learned.pad_s, Some(1.5));
        assert_eq!(
            learned.pad(&vec![(1.0, 20.0), (30.0, 40.0)], Some(41.0)),
            [(0.0, 20.0), (30.0, 41.0)]
        );
        assert_eq!(learned.pad(&vec![(10.0, 20.0)], None), [(8.5, 21.5)]);
        assert!(learned.guidance().contains("last sentence is finished"));
        history.reject(3, RejectReason::CutBadly);
        history.reject(4, RejectReason::CutBadly);
        assert_eq!(history.learned(false).pad_s, Some(3.0));
    }

    #[test]
    fn personal_rejections_become_topics_to_avoid() {
        let mut history = History::new();
        history.reject(1, RejectReason::Personal).title =
            Some("Annemin doğum günü ve Ankara'ya taşınmak".into());
        history.reject(2, RejectReason::Personal).title =
            Some("Why I am moving to ANKARA next year".into());
        history.approve(3).title = Some("Next year in Rust".into());
        let learned = history.learned(false);
        assert_eq!(
            learned.avoid,
            ["ankara", "annemin", "doğum", "günü", "taşınmak", "moving"],
            "words of approved titles are not topics to avoid"
        );
        assert!(
            learned
                .guidance()
                .contains("rejected as too personal: ankara, annemin"),
            "{}",
            learned.guidance()
        );
    }

    #[test]
    fn only_the_latest_verdict_of_a_short_counts() {
        let mut history = History::new();
        history.reject(1, RejectReason::TooLong);
        history.reject(2, RejectReason::TooLong);
        history.approve(2);
        history.reject(3, RejectReason::TooLong);
        history.add(3, Action::Reset, None);
        history.add(1, Action::Title, None);
        history.add(1, Action::Share, None).platform = Some(SharePlatform::YouTube);
        let learned = history.learned(false);
        assert_eq!((learned.decided, learned.approved), (2, 1));
        assert_eq!(learned.rejected.get(&RejectReason::TooLong), Some(&1));
        assert_eq!(learned.max_s, None);
    }

    #[test]
    fn notes_reach_claude_only_when_allowed_and_short() {
        let mut history = History::new();
        history.reject(1, RejectReason::Other).text =
            Some("too much  screen,\nnot enough talk".into());
        history.reject(2, RejectReason::Other).text = Some("x".repeat(NOTE_MAX_CHARS + 1));
        history.reject(3, RejectReason::BadAv);

        let off = history.learned(false);
        assert!(off.notes.is_empty());
        assert_eq!(off.notes_left_out, 2);
        assert!(!off.guidance().contains("screen"));

        let on = history.learned(true);
        assert_eq!(on.notes, ["too much screen, not enough talk"]);
        assert_eq!(on.notes_left_out, 1, "the long one");
        assert!(
            on.guidance()
                .contains("  - \"too much screen, not enough talk\""),
            "{}",
            on.guidance()
        );
        let lessons: Vec<String> = on.lessons().iter().map(ToString::to_string).collect();
        assert_eq!(
            lessons,
            [
                "nothing learned from 1 rejected as bad picture or sound",
                "nothing learned from 2 rejected as something else",
                "1 rejection notes passed on to Claude as written",
                "1 rejection notes not passed on (they need learn_from_notes on and at most 120 \
                 characters)",
            ]
        );
    }

    #[test]
    fn the_guidance_does_not_change_with_more_of_the_same() {
        let mut history = History::new();
        history.reject(1, RejectReason::CutBadly);
        history.reject(2, RejectReason::CutBadly);
        let before = history.learned(false).guidance();
        history.reject(3, RejectReason::CutBadly);
        history.approve(4);
        assert_eq!(history.learned(false).guidance(), before);
    }

    #[test]
    fn a_channel_with_enough_decisions_learns_alone() {
        let store = Store::open_in_memory().unwrap();
        let mut settings = Settings::default();
        let add = |vod: &str, channel: &str| {
            let id = store
                .add_stream(&crate::Source::Twitch { vod_id: vod.into() })
                .unwrap()
                .stream
                .id;
            store
                .set_stream_info(
                    id,
                    &crate::store::StreamInfo {
                        title: None,
                        channel: Some(channel.into()),
                        duration_s: None,
                    },
                )
                .unwrap();
            let shorts: Vec<crate::store::NewShort> = (0..CHANNEL_MIN)
                .map(|i| crate::store::NewShort {
                    ranges: vec![(i as f64 * 200.0, i as f64 * 200.0 + 150.0)],
                    score: 8.0,
                    title: format!("short {i}"),
                    description: String::new(),
                    why: String::new(),
                    chat_message: None,
                    model: String::new(),
                    input_tokens: 0,
                    output_tokens: 0,
                    cost_usd: None,
                })
                .collect();
            store.sync_shorts(id, &shorts).unwrap();
            store.shorts(id).unwrap()
        };
        let busy = add("1", "busychannel");
        let quiet = add("2", "quietchannel");
        for short in &busy {
            store.reject(short.id, RejectReason::TooLong, None).unwrap();
        }
        store.approve(quiet[0].id).unwrap();

        let busy_learned = Learned::for_stream(&store, &settings, Some("busychannel")).unwrap();
        assert_eq!(busy_learned.channel.as_deref(), Some("busychannel"));
        assert_eq!(busy_learned.max_s, Some(120.0));
        let quiet_learned = Learned::for_stream(&store, &settings, Some("quietchannel")).unwrap();
        assert_eq!(quiet_learned.channel, None, "falls back to the profile");
        assert_eq!(quiet_learned.decided, CHANNEL_MIN + 1);

        let all = Learned::all(&store, &settings).unwrap();
        let scopes: Vec<Option<&str>> = all.iter().map(|l| l.channel.as_deref()).collect();
        assert_eq!(scopes, [None, Some("busychannel")]);

        settings.learn = false;
        assert!(
            Learned::for_stream(&store, &settings, Some("busychannel"))
                .unwrap()
                .is_empty()
        );
        settings.learn = true;
        store.forget_learning(Profile::Software).unwrap();
        assert!(
            Learned::for_stream(&store, &settings, Some("busychannel"))
                .unwrap()
                .is_empty()
        );
    }
}

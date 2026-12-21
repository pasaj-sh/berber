//! Caption cues from the transcript: the words of the short's ranges on the short's own clock,
//! in chunks of one to three words that are read as they are said.

use serde::{Deserialize, Serialize};

use super::edit::{Position, Size};
use crate::transcript::Segment;

/// A word's place on the short's clock, in seconds from its start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CueWord {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// What is on screen at once; each of its words is highlighted in turn.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub words: Vec<CueWord>,
    /// The word kept in the accent color the whole time, instead of each word in turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emphasis: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    /// Where the middle of the cue sits, as a share of the frame's height from the top; set
    /// when it was dragged there, and then it wins over `position`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    /// The user went over its words, so the ones Whisper was unsure of are taken as right.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub checked: bool,
}

/// Where the parts of the source a short is made of land on the short's clock.
#[derive(Debug, Clone, PartialEq)]
pub struct Stitch {
    /// `(source start, source end, short time it starts at)`
    parts: Vec<(f64, f64, f64)>,
}

impl Stitch {
    pub fn new(ranges: &[(f64, f64)]) -> Self {
        let mut at = 0.0;
        let parts = ranges
            .iter()
            .filter(|(start, end)| end > start)
            .map(|&(start, end)| {
                let part = (start, end, at);
                at += end - start;
                part
            })
            .collect();
        Self { parts }
    }

    pub fn duration(&self) -> f64 {
        self.parts
            .last()
            .map_or(0.0, |&(start, end, at)| at + end - start)
    }

    /// Where a moment of the source shows in the short, if it does.
    pub fn to_short(&self, source: f64) -> Option<f64> {
        self.parts
            .iter()
            .find(|(start, end, _)| (*start..=*end).contains(&source))
            .map(|(start, _, at)| at + source - start)
    }

    /// Which moment of the source the short shows at `t`.
    pub fn to_source(&self, t: f64) -> Option<f64> {
        if !(0.0..=self.duration()).contains(&t) {
            return None;
        }
        self.parts
            .iter()
            .rfind(|(_, _, at)| *at <= t)
            .map(|(start, _, at)| start + t - at)
    }

    /// The words said inside the ranges, timed on the short's clock, with the part each is
    /// in. A word may run over the edge of its range a little; it is cut at the edge.
    pub fn words(&self, segments: &[Segment]) -> Vec<(CueWord, usize)> {
        let mut words = Vec::new();
        for (part, &(start, end, at)) in self.parts.iter().enumerate() {
            for word in segments.iter().flat_map(|s| &s.words) {
                let text = word.word.trim();
                if text.is_empty() || word.start < start - 0.05 || word.end > end + 0.3 {
                    continue;
                }
                let from = word.start.max(start) - start + at;
                let to = (word.end.min(end) - start + at).max(from);
                words.push((
                    CueWord {
                        start: from,
                        end: to,
                        text: text.to_string(),
                    },
                    part,
                ));
            }
        }
        words
    }
}

/// Puts back together what Whisper sometimes splits: a suffix after an apostrophe
/// (`agent` `'la`) and the decimals of a number (`99` `.7`).
pub fn glue(words: Vec<(CueWord, usize)>) -> Vec<(CueWord, usize)> {
    let mut out: Vec<(CueWord, usize)> = Vec::with_capacity(words.len());
    for (word, part) in words {
        let mut chars = word.text.chars();
        let first = chars.next();
        let decimal = first == Some('.') && chars.next().is_some_and(|c| c.is_ascii_digit());
        let suffix = matches!(first, Some('\'' | '’'));
        match out.last_mut() {
            Some((last, last_part)) if *last_part == part && (suffix || decimal) => {
                last.text.push_str(&word.text);
                last.end = word.end;
            }
            _ => out.push((word, part)),
        }
    }
    out
}

/// The most words in a cue.
const MAX_WORDS: usize = 3;
/// The most characters in a cue, spaces included.
const MAX_CHARS: usize = 24;
/// A pause this long starts a new cue.
const PAUSE_S: f64 = 0.5;
/// A cue stays this long after its last word...
const TAIL_S: f64 = 0.15;
/// ...and up to this much longer while nothing follows.
const LINGER_S: f64 = 0.3;

/// Whether a word is a number on its own, e.g. `3`, `%100`, `1-2`, `5.2`.
fn is_number(text: &str) -> bool {
    let core = text.trim_end_matches([',', '.']);
    core.chars().any(|c| c.is_ascii_digit())
        && core
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '%' | '-' | '/' | ':'))
}

/// Groups words into cues: a new one after three words or 24 characters, a pause, the end of a
/// sentence or clause, or a jump to another part of the stream. A number is never left
/// dangling at the end of a full cue: it moves on with the word it counts.
pub fn cues(words: &[(CueWord, usize)]) -> Vec<Cue> {
    let mut groups: Vec<Vec<&CueWord>> = Vec::new();
    let mut last_part = None;
    for (word, part) in words {
        let breaks = match groups.last() {
            None => true,
            Some(current) => {
                let last = current.last().expect("groups are never empty");
                let chars: usize = current
                    .iter()
                    .map(|w| w.text.chars().count() + 1)
                    .sum::<usize>()
                    + word.text.chars().count();
                let full = current.len() >= MAX_WORDS || chars > MAX_CHARS;
                let pause = word.start - last.end > PAUSE_S
                    || last.text.ends_with(['.', '?', '!', ',', ':', ';', '…'])
                    || last_part != Some(*part);
                if full && !pause && current.len() > 1 && is_number(&last.text) {
                    let number = groups.last_mut().and_then(Vec::pop).expect("checked above");
                    groups.push(vec![number]);
                    groups.last_mut().expect("just pushed").push(word);
                    last_part = Some(*part);
                    continue;
                }
                full || pause
            }
        };
        if breaks {
            groups.push(vec![word]);
        } else {
            groups.last_mut().expect("not empty").push(word);
        }
        last_part = Some(*part);
    }

    let mut cues: Vec<Cue> = Vec::with_capacity(groups.len());
    for (i, group) in groups.iter().enumerate() {
        let start = group[0].start;
        let last = group.last().expect("never empty").end;
        let end = match groups.get(i + 1) {
            Some(next) => (last + TAIL_S + LINGER_S).min(next[0].start).max(last),
            None => last + TAIL_S,
        };
        cues.push(Cue {
            start: millis(start),
            end: millis(end),
            words: group
                .iter()
                .map(|w| CueWord {
                    start: millis(w.start),
                    end: millis(w.end),
                    text: w.text.clone(),
                })
                .collect(),
            ..Cue::default()
        });
    }
    cues
}

/// Rounded to the millisecond, which keeps the edit file readable.
pub(crate) fn millis(seconds: f64) -> f64 {
    (seconds * 1000.0).round() / 1000.0
}

/// The language most of the short is said in, as Whisper's code.
pub fn language(segments: &[Segment], stitch: &Stitch) -> String {
    let mut seconds: Vec<(&str, f64)> = Vec::new();
    for segment in segments {
        let inside = segment
            .words
            .iter()
            .filter(|w| stitch.to_short(w.start).is_some())
            .map(|w| w.end - w.start)
            .sum::<f64>();
        if inside <= 0.0 {
            continue;
        }
        match seconds.iter_mut().find(|(lang, _)| *lang == segment.lang) {
            Some((_, total)) => *total += inside,
            None => seconds.push((&segment.lang, inside)),
        }
    }
    seconds
        .iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(lang, _)| lang.to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::word;

    fn w(start: f64, end: f64, text: &str) -> (CueWord, usize) {
        part(start, end, text, 0)
    }

    fn part(start: f64, end: f64, text: &str, part: usize) -> (CueWord, usize) {
        (
            CueWord {
                start,
                end,
                text: text.into(),
            },
            part,
        )
    }

    fn texts(cues: &[Cue]) -> Vec<String> {
        cues.iter()
            .map(|c| {
                c.words
                    .iter()
                    .map(|w| w.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    #[test]
    fn source_and_short_clocks() {
        let stitch = Stitch::new(&[(100.0, 110.0), (200.0, 205.0), (300.0, 300.0)]);
        assert_eq!(stitch.duration(), 15.0);
        assert_eq!(stitch.to_short(100.0), Some(0.0));
        assert_eq!(stitch.to_short(109.5), Some(9.5));
        assert_eq!(stitch.to_short(150.0), None);
        assert_eq!(stitch.to_short(201.0), Some(11.0));
        assert_eq!(stitch.to_source(0.0), Some(100.0));
        assert_eq!(stitch.to_source(10.0), Some(200.0));
        assert_eq!(stitch.to_source(12.5), Some(202.5));
        assert_eq!(stitch.to_source(15.5), None);
        assert_eq!(Stitch::new(&[]).duration(), 0.0);
    }

    #[test]
    fn words_move_onto_the_short_clock() {
        let segments = [
            Segment::from_words(
                vec![
                    word(99.0, 99.9, "before"),
                    word(99.97, 100.4, "Bugün"),
                    word(100.5, 101.0, "Rust"),
                    word(109.8, 110.25, "edge"),
                    word(110.5, 111.0, "skipped"),
                ],
                "tr",
            )
            .unwrap(),
            Segment::from_words(vec![word(200.2, 200.6, "sonra")], "en").unwrap(),
        ];
        let stitch = Stitch::new(&[(100.0, 110.0), (200.0, 205.0)]);
        let words = stitch.words(&segments);
        let summary: Vec<(f64, f64, &str, usize)> = words
            .iter()
            .map(|(w, p)| {
                (
                    (w.start * 100.0).round() / 100.0,
                    (w.end * 100.0).round() / 100.0,
                    w.text.as_str(),
                    *p,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (0.0, 0.4, "Bugün", 0),
                (0.5, 1.0, "Rust", 0),
                (9.8, 10.0, "edge", 0),
                (10.2, 10.6, "sonra", 1),
            ]
        );
        assert_eq!(language(&segments, &stitch), "tr");
    }

    #[test]
    fn glues_suffixes_and_decimals() {
        let glued = glue(vec![
            w(0.0, 0.4, "agent"),
            w(0.4, 0.6, "'la"),
            w(0.7, 0.9, "99"),
            w(0.9, 1.0, ".7"),
            w(1.1, 1.3, "."),
            w(1.4, 1.6, "Claude"),
            part(2.0, 2.2, "'a", 1),
        ]);
        let texts: Vec<&str> = glued.iter().map(|(w, _)| w.text.as_str()).collect();
        assert_eq!(texts, ["agent'la", "99.7", ".", "Claude", "'a"]);
        assert_eq!(glued[0].0.end, 0.6);
    }

    #[test]
    fn groups_like_spoken_chunks() {
        let words = [
            w(0.0, 0.3, "Bugün"),
            w(0.35, 0.6, "biraz"),
            w(0.65, 0.9, "Rust"),
            w(0.95, 1.2, "yazacağız."),
            w(1.3, 1.5, "Sonra"),
            w(2.5, 2.8, "uzun"),
            w(2.85, 3.5, "konfigürasyonlarıyla"),
            w(3.55, 3.8, "uğraşacağız"),
        ];
        let cues = cues(&words);
        assert_eq!(
            texts(&cues),
            [
                "Bugün biraz Rust",
                "yazacağız.",
                "Sonra",
                "uzun",
                "konfigürasyonlarıyla",
                "uğraşacağız"
            ]
        );
        assert_eq!(cues[0].start, 0.0);
        assert!((cues[0].end - 0.95).abs() < 1e-9, "up to the next cue");
        assert!((cues[2].end - 1.95).abs() < 1e-9, "lingers in a pause");
        assert!((cues[5].end - 3.95).abs() < 1e-9, "the last one");
    }

    #[test]
    fn numbers_stay_with_what_they_count() {
        let words = [
            w(0.0, 0.2, "bunu"),
            w(0.25, 0.4, "yap"),
            w(0.45, 0.6, "3"),
            w(0.65, 0.9, "tane"),
            w(0.95, 1.2, "test"),
        ];
        assert_eq!(texts(&cues(&words)), ["bunu yap", "3 tane test"]);
        assert!(is_number("%100") && is_number("1-2") && is_number("5.2,"));
        assert!(!is_number("v2ray") && !is_number("-"));
    }

    #[test]
    fn a_jump_in_the_stream_starts_a_new_cue() {
        let words = [part(0.0, 0.3, "ilk", 0), part(0.35, 0.6, "ikinci", 1)];
        assert_eq!(texts(&cues(&words)), ["ilk", "ikinci"]);
        assert!(cues(&[]).is_empty());
    }
}

//! Finding the moments of a stream worth a short: its words grouped into lines, merged with
//! chat and measured signals into the text Claude reads, and the candidates it finds there.

use serde::{Deserialize, Serialize};

use std::path::Path;

use crate::Result;
use crate::chat::ChatMessage;
use crate::profile::Kind;
use crate::settings::{Profile, Settings};
use crate::signals::Signals;
use crate::transcript::{Meta, Segment};

pub mod cut;
pub(crate) mod parts;

pub use cut::Ranges;

/// One spoken word, without the spaces around it.
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// Every word of the transcript, in order, leaving out empty ones.
pub fn words(segments: &[Segment]) -> Vec<Word> {
    segments
        .iter()
        .flat_map(|segment| &segment.words)
        .filter_map(|word| {
            let text = word.word.trim();
            (!text.is_empty()).then(|| Word {
                start: word.start,
                end: word.end,
                text: text.to_string(),
            })
        })
        .collect()
}

/// A sentence-ish run of words.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// A pause this long ends a line.
const LINE_GAP_S: f64 = 1.2;
/// A line ends at a full stop once it is this long.
const SENTENCE_MIN_S: f64 = 2.0;

/// Groups words into lines: a line ends at a pause, once it is `max_len` seconds long, or at
/// the end of a sentence.
pub fn lines(words: &[Word], max_len: f64) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut current: Vec<&Word> = Vec::new();
    let flush = |current: &mut Vec<&Word>, lines: &mut Vec<Line>| {
        if let (Some(first), Some(last)) = (current.first(), current.last()) {
            lines.push(Line {
                start: first.start,
                end: last.end,
                text: current
                    .iter()
                    .map(|w| w.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            });
        }
        current.clear();
    };
    for word in words {
        if let (Some(first), Some(last)) = (current.first(), current.last())
            && (word.start - last.end > LINE_GAP_S || word.end - first.start > max_len)
        {
            flush(&mut current, &mut lines);
        }
        current.push(word);
        if word.text.ends_with(['.', '?', '!']) && word.end - current[0].start > SENTENCE_MIN_S {
            flush(&mut current, &mut lines);
        }
    }
    flush(&mut current, &mut lines);
    lines
}

/// `h:mm:ss`, or `h:mm:ss.s` when `precise`.
pub fn clock(seconds: f64, precise: bool) -> String {
    let seconds = seconds.max(0.0);
    if precise {
        let tenths = (seconds * 10.0).round() as u64;
        let whole = tenths / 10;
        format!(
            "{}:{:02}:{:02}.{}",
            whole / 3600,
            whole / 60 % 60,
            whole % 60,
            tenths % 10
        )
    } else {
        let whole = seconds as u64;
        format!("{}:{:02}:{:02}", whole / 3600, whole / 60 % 60, whole % 60)
    }
}

/// Reads `h:mm:ss(.s)`, `m:ss` or plain seconds.
pub fn parse_clock(text: &str) -> Option<f64> {
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let mut seconds = 0.0;
    for part in parts {
        let value: f64 = part.trim().parse().ok()?;
        if !value.is_finite() || value < 0.0 {
            return None;
        }
        seconds = seconds * 60.0 + value;
    }
    Some(seconds)
}

/// Overlapping stretches of `size` seconds that cover `0..total`, each starting `size - overlap`
/// after the one before.
pub fn windows(total: f64, size: f64, overlap: f64) -> Vec<(f64, f64)> {
    let step = (size - overlap).max(1.0);
    let mut windows = Vec::new();
    let mut start = 0.0;
    while start < total {
        windows.push((start, (start + size).min(total)));
        start += step;
    }
    windows
}

/// A stretch of the stream the find pass thinks a short could be cut from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub start: f64,
    pub end: f64,
    pub topic: String,
    pub kind: Kind,
    /// Claude's 1-10 score.
    pub score: f64,
    pub why: String,
    /// What the measured signals add to the score, from the profile's weights.
    #[serde(default)]
    pub signal: f64,
}

impl Candidate {
    /// Claude's score with the signals added, to order candidates by.
    pub fn rank(&self) -> f64 {
        self.score + self.signal
    }

    /// Whether to cut a short from it: signals can lift a candidate over `min`, but not push
    /// one Claude rated high enough below it.
    pub fn worth_cutting(&self, min: f64) -> bool {
        self.score.max(self.rank()) >= min
    }
}

/// `moments.json`: what the find pass found, best kept, in stream order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidates {
    pub profile: Profile,
    /// The stream's main language as Whisper's code; titles are written in it.
    pub language: String,
    pub candidates: Vec<Candidate>,
}

impl Candidates {
    pub fn read(path: &Path) -> Result<Self> {
        crate::transcript::read_json(path)
    }

    pub fn write(&self, path: &Path) -> Result<()> {
        crate::transcript::write_json(path, self)
    }
}

/// The language most of the stream is in: what the transcript found, else the setting.
pub fn stream_language(meta: Option<&Meta>, settings: &Settings) -> String {
    meta.map(|meta| meta.primary.clone())
        .filter(|primary| !primary.is_empty())
        .unwrap_or_else(|| settings.language.as_str().to_string())
}

/// Overlapping windows report the same topic twice: of candidates that share more than half of
/// the shorter one, the better one stays. Returned in stream order.
pub fn dedupe(mut candidates: Vec<Candidate>) -> Vec<Candidate> {
    candidates.sort_by(|a, b| {
        b.rank()
            .total_cmp(&a.rank())
            .then(a.start.total_cmp(&b.start))
    });
    let mut kept: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        let clash = kept.iter().any(|k| {
            let shared = candidate.end.min(k.end) - candidate.start.max(k.start);
            shared > 0.5 * (candidate.end - candidate.start).min(k.end - k.start)
        });
        if !clash {
            kept.push(candidate);
        }
    }
    kept.sort_by(|a, b| a.start.total_cmp(&b.start));
    kept
}

/// Chat accounts that post on their own.
const BOTS: &[&str] = &[
    "fossabot",
    "nightbot",
    "streamelements",
    "streamlabs",
    "moobot",
    "wizebot",
    "sery_bot",
];

/// Whether a chat message is something a viewer wrote, not a bot or a command.
pub fn is_viewer_message(message: &ChatMessage) -> bool {
    let text = message.text.trim();
    !text.is_empty()
        && !text.starts_with('!')
        && !BOTS.contains(&message.user.to_lowercase().as_str())
}

/// Busy chats would drown the transcript; past this many messages a minute, only this many
/// spread over the minute are shown. Bursts still show as signal lines.
const CHAT_PER_MINUTE: usize = 20;

/// What Claude reads about a stretch of the stream: speech, chat and signals, merged by time.
pub struct Timeline<'a> {
    lines: Vec<Line>,
    chat: Vec<&'a ChatMessage>,
    signals: Option<&'a Signals>,
}

impl<'a> Timeline<'a> {
    pub fn new(lines: Vec<Line>, chat: &'a [ChatMessage], signals: Option<&'a Signals>) -> Self {
        let viewers: Vec<&ChatMessage> = chat.iter().filter(|m| is_viewer_message(m)).collect();
        Self {
            lines,
            chat: thin(viewers),
            signals,
        }
    }

    /// One `(time, text)` row per line, chat message and signal between `start` and `end`.
    pub fn rows(&self, start: f64, end: f64, precise: bool) -> Vec<(f64, String)> {
        let mut rows: Vec<(f64, u8, String)> = Vec::new();
        for line in &self.lines {
            if line.end >= start && line.start <= end {
                let text = format!("[{}] {}", clock(line.start, precise), line.text);
                rows.push((line.start, 1, text));
            }
        }
        for message in &self.chat {
            if (start..=end).contains(&message.offset_s) {
                let text: Vec<&str> = message.text.split_whitespace().collect();
                let text = format!(
                    "[{}] CHAT {}: {}",
                    clock(message.offset_s, precise),
                    message.user,
                    text.join(" ")
                );
                rows.push((message.offset_s, 2, text));
            }
        }
        if let Some(signals) = self.signals {
            for (at, text) in signals.markers(start, end) {
                rows.push((at, 0, format!("[{}] ** {text}", clock(at, precise))));
            }
        }
        rows.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        rows.into_iter().map(|(at, _, text)| (at, text)).collect()
    }

    pub fn render(&self, start: f64, end: f64, precise: bool) -> String {
        let rows: Vec<String> = self
            .rows(start, end, precise)
            .into_iter()
            .map(|(_, text)| text)
            .collect();
        rows.join("\n")
    }

    /// How many words were said between `start` and `end`.
    pub fn words(&self, start: f64, end: f64) -> usize {
        self.lines
            .iter()
            .filter(|line| line.end >= start && line.start <= end)
            .map(|line| line.text.split_whitespace().count())
            .sum()
    }
}

fn thin(messages: Vec<&ChatMessage>) -> Vec<&ChatMessage> {
    let mut kept = Vec::with_capacity(messages.len());
    let mut minute_start = 0;
    while minute_start < messages.len() {
        let minute = (messages[minute_start].offset_s / 60.0).floor();
        let minute_end = messages[minute_start..]
            .iter()
            .position(|m| (m.offset_s / 60.0).floor() != minute)
            .map_or(messages.len(), |n| minute_start + n);
        let count = minute_end - minute_start;
        if count <= CHAT_PER_MINUTE {
            kept.extend_from_slice(&messages[minute_start..minute_end]);
        } else {
            kept.extend(
                (0..CHAT_PER_MINUTE).map(|i| messages[minute_start + i * count / CHAT_PER_MINUTE]),
            );
        }
        minute_start = minute_end;
    }
    kept
}

#[cfg(test)]
pub(crate) fn word(start: f64, end: f64, text: &str) -> Word {
    Word {
        start,
        end,
        text: text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn message(offset_s: f64, user: &str, text: &str) -> ChatMessage {
        ChatMessage {
            offset_s,
            user: user.into(),
            color: None,
            text: text.into(),
            badges: Vec::new(),
            emotes: Vec::new(),
        }
    }

    fn candidate(start: f64, end: f64, score: f64) -> Candidate {
        Candidate {
            start,
            end,
            topic: format!("{start}"),
            kind: Kind::Opinion,
            score,
            why: String::new(),
            signal: 0.0,
        }
    }

    #[test]
    fn words_skip_blanks_and_trim() {
        let segments = [Segment::from_words(
            vec![
                crate::transcript::word(1.0, 1.4, " Selam"),
                crate::transcript::word(1.4, 1.5, " "),
                crate::transcript::word(1.5, 2.0, "chat."),
            ],
            "tr",
        )
        .unwrap()];
        let words = words(&segments);
        assert_eq!(words, [word(1.0, 1.4, "Selam"), word(1.5, 2.0, "chat.")]);
    }

    #[test]
    fn lines_break_on_pauses_length_and_sentences() {
        let words = [
            word(0.0, 0.5, "Bugün"),
            word(0.6, 1.0, "Rust"),
            word(1.1, 2.5, "yazıyoruz."),
            word(2.6, 3.0, "Tamam"),
            word(4.5, 5.0, "so"),
            word(5.1, 5.4, "anyway."),
            word(5.5, 6.0, "next"),
        ];
        let lines = lines(&words, 12.0);
        let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            texts,
            ["Bugün Rust yazıyoruz.", "Tamam", "so anyway. next"],
            "a full stop ends a line only once it is 2 s long"
        );
        assert_eq!((lines[0].start, lines[0].end), (0.0, 2.5));

        let long: Vec<Word> = (0..20)
            .map(|i| word(f64::from(i), f64::from(i) + 0.9, "kelime"))
            .collect();
        let lines = super::lines(&long, 8.0);
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|l| l.end - l.start <= 8.0));
    }

    #[test]
    fn clocks() {
        assert_eq!(clock(3725.0, false), "1:02:05");
        assert_eq!(clock(3725.46, true), "1:02:05.5");
        assert_eq!(clock(59.96, true), "0:01:00.0");
        assert_eq!(clock(-3.0, false), "0:00:00");
        assert_eq!(parse_clock("1:02:05"), Some(3725.0));
        assert_eq!(parse_clock(" 1:02:05.5 "), Some(3725.5));
        assert_eq!(parse_clock("2:05"), Some(125.0));
        assert_eq!(parse_clock("42"), Some(42.0));
        assert_eq!(parse_clock("1:2:3:4"), None);
        assert_eq!(parse_clock("1:xx:00"), None);
        assert_eq!(parse_clock("-1:00"), None);
        assert_eq!(parse_clock(""), None);
    }

    #[test]
    fn windows_overlap_and_cover_everything() {
        assert_eq!(
            windows(2500.0, 1200.0, 180.0),
            [(0.0, 1200.0), (1020.0, 2220.0), (2040.0, 2500.0)]
        );
        assert_eq!(windows(600.0, 1200.0, 180.0), [(0.0, 600.0)]);
        assert!(windows(0.0, 1200.0, 180.0).is_empty());
    }

    #[test]
    fn signals_lift_candidates_but_do_not_sink_them() {
        let mut lifted = candidate(0.0, 60.0, 5.0);
        lifted.signal = 1.5;
        let mut sunk = candidate(0.0, 60.0, 6.0);
        sunk.signal = -0.5;
        let mut low = candidate(0.0, 60.0, 4.0);
        low.signal = 1.0;
        assert!(lifted.worth_cutting(6.0));
        assert!(sunk.worth_cutting(6.0));
        assert_eq!(sunk.rank(), 5.5);
        assert!(!low.worth_cutting(6.0));
    }

    #[test]
    fn dedupe_keeps_the_better_of_overlapping_candidates() {
        let mut boosted = candidate(400.0, 500.0, 6.0);
        boosted.signal = 2.0;
        let kept = dedupe(vec![
            candidate(100.0, 200.0, 6.0),
            candidate(120.0, 210.0, 8.0),
            candidate(190.0, 300.0, 7.0),
            candidate(390.0, 480.0, 7.0),
            boosted,
        ]);
        let spans: Vec<(f64, f64, f64)> = kept.iter().map(|c| (c.start, c.end, c.score)).collect();
        assert_eq!(
            spans,
            [
                (120.0, 210.0, 8.0),
                (190.0, 300.0, 7.0),
                (400.0, 500.0, 6.0)
            ],
            "a little overlap is fine; signals count in the rank"
        );
    }

    #[test]
    fn timeline_merges_speech_chat_and_signals() {
        let words = [
            word(10.0, 11.0, "hello"),
            word(11.1, 13.0, "chat."),
            word(30.0, 31.0, "evet"),
        ];
        let chat = [
            message(12.0, "viewer_one", "naber\nhocam"),
            message(12.5, "Nightbot", "follow the socials"),
            message(13.0, "viewer_two", "!discord"),
            message(99.0, "viewer_one", "too late"),
        ];
        let timeline = Timeline::new(lines(&words, 12.0), &chat, None);
        assert_eq!(
            timeline.render(0.0, 60.0, false),
            "[0:00:10] hello chat.\n[0:00:12] CHAT viewer_one: naber hocam\n[0:00:30] evet"
        );
        assert_eq!(timeline.render(29.0, 31.0, true), "[0:00:30.0] evet");
        assert_eq!(timeline.words(0.0, 60.0), 3);
        assert_eq!(timeline.words(25.0, 35.0), 1);
        assert_eq!(timeline.words(40.0, 90.0), 0);
    }

    #[test]
    fn busy_chat_is_thinned_per_minute() {
        let busy: Vec<ChatMessage> = (0..120)
            .map(|i| message(60.0 + f64::from(i) * 0.5, "viewer_one", "KEKW"))
            .chain([message(130.0, "viewer_two", "quiet minute")])
            .collect();
        let timeline = Timeline::new(Vec::new(), &busy, None);
        let rows = timeline.rows(0.0, 200.0, false);
        assert_eq!(rows.len(), CHAT_PER_MINUTE + 1);
        assert!(rows.last().unwrap().1.contains("quiet minute"));
    }
}

//! What can be measured about a stream without asking anyone: how fast chat moves, how loud the
//! stream is, how much is said. Stored as `signals.json`; the prompts show them inline and
//! profiles weigh them into a moment's score.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::chat::ChatMessage;
use crate::moments::Word;
use crate::pipeline::Cancel;
use crate::profile::Weights;
use crate::transcript::wav::{SAMPLE_RATE, Wav};
use crate::{Error, Result};

/// Bumped when signals are measured differently, so stages that use them run again.
pub const VERSION: u32 = 2;
/// Chat and speech are counted per window of this many seconds; loudness per second.
pub const WINDOW_S: f64 = 10.0;

/// Loudness is compared with this many seconds on each side.
const BASELINE_S: usize = 60;
/// The share of those seconds that are quieter than the baseline. Speech is louder than the
/// pauses between it, so a median would make every sentence after a silence "loud".
const BASELINE_PERCENTILE: f64 = 0.8;
/// Silence, as far as loudness goes.
const FLOOR_DB: f32 = -80.0;
/// Quieter than this, a second is silence and left out of the baseline.
const SILENT_DB: f32 = -60.0;
/// With fewer sounding seconds around, there is nothing to compare a second with.
const BASELINE_MIN_S: usize = 10;
/// A second this much above the baseline is loud...
const LOUD_DB: f32 = 6.0;
/// ...and a loud stretch needs this many of them, at most this far apart.
const LOUD_MIN_S: usize = 2;
const LOUD_JOIN_S: usize = 2;

/// A chat window this many standard deviations above the stream's mean is a burst...
const BURST_Z: f64 = 3.0;
/// ...if it has at least this many messages.
const BURST_MIN: u32 = 4;
/// Chat reacts late: a burst this long after a moment still counts for it.
const CHAT_LAG_S: f64 = 15.0;

/// A gap without words this long is a silence worth marking.
pub const SILENCE_S: f64 = 30.0;
/// Words per second of brisk talk.
const BRISK_WPS: f64 = 2.5;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Signals {
    pub version: u32,
    pub duration_s: f64,
    /// Viewer messages per [`WINDOW_S`] window.
    pub chat: Vec<u32>,
    pub chat_mean: f64,
    pub chat_std: f64,
    /// RMS loudness per second, in dB below full scale.
    pub loudness_db: Vec<f32>,
    /// How much louder each second is than the minutes around it.
    pub excitement_db: Vec<f32>,
    /// Words spoken per second, per [`WINDOW_S`] window.
    pub words_per_s: Vec<f32>,
    /// Stretches of at least [`SILENCE_S`] without a word.
    pub silences: Vec<(f64, f64)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Burst {
    pub start: f64,
    pub end: f64,
    pub messages: u32,
    /// How many times the stream's usual rate.
    pub ratio: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Loud {
    pub start: f64,
    pub end: f64,
    pub peak_db: f32,
}

/// How strongly each signal speaks for a stretch, each `0.0..=1.0`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Strength {
    pub chat: f64,
    pub loudness: f64,
    pub speech: f64,
}

impl Signals {
    /// `chat` should hold viewer messages only; `loudness_db` is one value per second.
    pub fn compute(
        duration_s: f64,
        chat: &[&ChatMessage],
        loudness_db: Vec<f32>,
        words: &[Word],
    ) -> Self {
        let windows = (duration_s / WINDOW_S).ceil().max(0.0) as usize;
        let mut counts = vec![0u32; windows];
        for message in chat {
            if let Some(count) = counts.get_mut((message.offset_s / WINDOW_S).max(0.0) as usize) {
                *count += 1;
            }
        }
        let n = counts.len().max(1) as f64;
        let chat_mean = counts.iter().map(|&c| f64::from(c)).sum::<f64>() / n;
        let variance = counts
            .iter()
            .map(|&c| (f64::from(c) - chat_mean).powi(2))
            .sum::<f64>()
            / n;

        let mut spoken = vec![0u32; windows];
        for word in words {
            if let Some(count) = spoken.get_mut((word.start / WINDOW_S).max(0.0) as usize) {
                *count += 1;
            }
        }
        let words_per_s = spoken
            .iter()
            .map(|&c| round(f64::from(c) / WINDOW_S, 100.0) as f32)
            .collect();

        let mut silences = Vec::new();
        let mut last_end = 0.0;
        for word in words.iter().chain([&Word {
            start: duration_s,
            end: duration_s,
            text: String::new(),
        }]) {
            if word.start - last_end >= SILENCE_S {
                silences.push((round(last_end, 10.0), round(word.start, 10.0)));
            }
            last_end = f64::max(last_end, word.end);
        }

        let excitement_db = excitement(&loudness_db);
        Self {
            version: VERSION,
            duration_s,
            chat: counts,
            chat_mean: round(chat_mean, 1000.0),
            chat_std: round(variance.sqrt(), 1000.0),
            loudness_db: loudness_db.iter().map(|&db| round_f32(db)).collect(),
            excitement_db,
            words_per_s,
            silences,
        }
    }

    pub fn read(path: &Path) -> Result<Self> {
        crate::transcript::read_json(path)
    }

    /// Compact, unlike the other JSON files: it holds a few numbers per second of stream.
    pub fn write(&self, path: &Path) -> Result<()> {
        let dir = path.parent().unwrap_or(Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(dir).map_err(Error::io(dir))?;
        serde_json::to_writer(&mut file, self).map_err(|err| Error::io(path)(err.into()))?;
        file.persist(path)
            .map_err(|err| Error::io(path)(err.error))?;
        Ok(())
    }

    fn chat_z(&self, window: usize) -> f64 {
        let count = f64::from(self.chat.get(window).copied().unwrap_or(0));
        if self.chat_std <= 0.0 {
            return 0.0;
        }
        (count - self.chat_mean) / self.chat_std
    }

    fn is_burst(&self, window: usize) -> bool {
        self.chat.get(window).is_some_and(|&c| c >= BURST_MIN) && self.chat_z(window) >= BURST_Z
    }

    /// Runs of windows where chat moved much faster than usual.
    pub fn bursts(&self) -> Vec<Burst> {
        let mut bursts: Vec<Burst> = Vec::new();
        for window in 0..self.chat.len() {
            if !self.is_burst(window) {
                continue;
            }
            let start = window as f64 * WINDOW_S;
            let messages = self.chat[window];
            match bursts.last_mut() {
                Some(last) if last.end >= start => {
                    last.end = start + WINDOW_S;
                    last.messages += messages;
                }
                _ => bursts.push(Burst {
                    start,
                    end: start + WINDOW_S,
                    messages,
                    ratio: 0.0,
                }),
            }
        }
        for burst in &mut bursts {
            let usual = self.chat_mean.max(0.1) * (burst.end - burst.start) / WINDOW_S;
            burst.ratio = f64::from(burst.messages) / usual;
        }
        bursts
    }

    /// Stretches clearly louder than the minutes around them.
    pub fn loud(&self) -> Vec<Loud> {
        let mut spans: Vec<(usize, usize, f32)> = Vec::new();
        for (second, &db) in self.excitement_db.iter().enumerate() {
            if db < LOUD_DB {
                continue;
            }
            match spans.last_mut() {
                Some(last) if second - last.1 <= LOUD_JOIN_S => {
                    last.1 = second + 1;
                    last.2 = last.2.max(db);
                }
                _ => spans.push((second, second + 1, db)),
            }
        }
        spans
            .into_iter()
            .filter(|(start, end, _)| end - start >= LOUD_MIN_S)
            .map(|(start, end, peak_db)| Loud {
                start: start as f64,
                end: end as f64,
                peak_db,
            })
            .collect()
    }

    /// When the last loud stretch or chat burst ends.
    pub fn last_event(&self) -> f64 {
        let loud = self.loud().last().map_or(0.0, |l| l.end);
        self.bursts().last().map_or(0.0, |b| b.end).max(loud)
    }

    /// Whether anything loud or a chat burst starts between `start` and `end`.
    pub fn lively(&self, start: f64, end: f64) -> bool {
        let within = |at: f64| (start..=end).contains(&at);
        self.loud().iter().any(|l| within(l.start)) || self.bursts().iter().any(|b| within(b.start))
    }

    /// The signal lines shown among the transcript between `start` and `end`, each at its time.
    pub fn markers(&self, start: f64, end: f64) -> Vec<(f64, String)> {
        let within = |at: f64| (start..=end).contains(&at);
        let mut markers = Vec::new();
        for burst in self.bursts().into_iter().filter(|b| within(b.start)) {
            markers.push((
                burst.start,
                format!(
                    "chat burst: {} messages in {:.0} s, {:.0}x the usual rate",
                    burst.messages,
                    burst.end - burst.start,
                    burst.ratio
                ),
            ));
        }
        for loud in self.loud().into_iter().filter(|l| within(l.start)) {
            markers.push((
                loud.start,
                format!(
                    "loud for {:.0} s, up to {:.0} dB above the minutes around it",
                    loud.end - loud.start,
                    loud.peak_db
                ),
            ));
        }
        for &(from, to) in self.silences.iter().filter(|s| within(s.0)) {
            markers.push((from, format!("no speech for {:.0} s", to - from)));
        }
        markers.sort_by(|a, b| a.0.total_cmp(&b.0));
        markers
    }

    pub fn strength(&self, start: f64, end: f64) -> Strength {
        let windows = |from: f64, to: f64| {
            let first = (from / WINDOW_S).max(0.0) as usize;
            let last = ((to / WINDOW_S).ceil().max(0.0) as usize).max(first + 1);
            first..last
        };
        let chat = windows(start, end + CHAT_LAG_S)
            .filter(|&w| self.chat.get(w).is_some_and(|&c| c >= BURST_MIN))
            .map(|w| self.chat_z(w))
            .fold(0.0, f64::max);

        let first = start.max(0.0) as usize;
        let last = (end.ceil().max(0.0) as usize).min(self.excitement_db.len());
        let excited = self
            .excitement_db
            .get(first..last)
            .unwrap_or_default()
            .windows(3)
            .map(|three| three.iter().map(|&db| f64::from(db)).sum::<f64>() / 3.0)
            .fold(0.0, f64::max);

        let speech: Vec<f64> = windows(start, end)
            .filter_map(|w| self.words_per_s.get(w).map(|&v| f64::from(v)))
            .collect();
        let speech = speech.iter().sum::<f64>() / speech.len().max(1) as f64;

        Strength {
            chat: (chat / (2.0 * BURST_Z)).clamp(0.0, 1.0),
            loudness: (excited / (2.0 * f64::from(LOUD_DB))).clamp(0.0, 1.0),
            speech: (speech / BRISK_WPS).clamp(0.0, 1.0),
        }
    }

    /// What the signals add to a 1-10 score of the stretch, by the profile's weights. Talk
    /// counts both ways: a stretch with little of it loses points.
    pub fn bonus(&self, start: f64, end: f64, weights: &Weights) -> f64 {
        let strength = self.strength(start, end);
        let bonus = weights.chat * strength.chat
            + weights.loudness * strength.loudness
            + weights.speech * (2.0 * strength.speech - 1.0);
        round(bonus, 100.0)
    }
}

/// Each second's loudness above the [`BASELINE_PERCENTILE`] of the sounding seconds around it.
/// Silence is left out of the baseline: with a noise gate, most of a stream can be digital
/// silence, and every word after it would count as loud.
fn excitement(loudness_db: &[f32]) -> Vec<f32> {
    let mut around = Vec::with_capacity(2 * BASELINE_S + 1);
    (0..loudness_db.len())
        .map(|second| {
            if loudness_db[second] < SILENT_DB {
                return 0.0;
            }
            let from = second.saturating_sub(BASELINE_S);
            let to = (second + BASELINE_S + 1).min(loudness_db.len());
            around.clear();
            around.extend(loudness_db[from..to].iter().filter(|&&db| db >= SILENT_DB));
            if around.len() < BASELINE_MIN_S {
                return 0.0;
            }
            around.sort_by(f32::total_cmp);
            let at = ((around.len() - 1) as f64 * BASELINE_PERCENTILE).round() as usize;
            round_f32((loudness_db[second] - around[at]).max(0.0))
        })
        .collect()
}

/// RMS loudness of each second of a 16 kHz mono WAV file, in dB below full scale.
pub fn loudness(path: &Path, cancel: &Cancel, mut progress: impl FnMut(f64)) -> Result<Vec<f32>> {
    const BLOCK_S: usize = 60;
    let mut wav = Wav::open(path)?;
    let total = wav.duration();
    let per_second = SAMPLE_RATE as usize;
    let mut db = Vec::with_capacity(total.ceil() as usize);
    let mut at = 0.0;
    while at < total {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let samples = wav.read(at, at + BLOCK_S as f64)?;
        for second in samples.chunks(per_second) {
            let power = second.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>()
                / second.len().max(1) as f64;
            let level = if power > 0.0 {
                (10.0 * power.log10()) as f32
            } else {
                FLOOR_DB
            };
            db.push(level.max(FLOOR_DB));
        }
        at += BLOCK_S as f64;
        progress((at / total).min(1.0));
    }
    Ok(db)
}

fn round(value: f64, scale: f64) -> f64 {
    (value * scale).round() / scale
}

fn round_f32(value: f32) -> f32 {
    (value * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::moments::word;

    fn message(offset_s: f64) -> ChatMessage {
        ChatMessage {
            offset_s,
            user: "viewer_one".into(),
            color: None,
            text: "KEKW".into(),
            badges: Vec::new(),
            emotes: Vec::new(),
        }
    }

    /// Ten minutes: a message every 30 s, and 12 messages between 300 and 320 s. Talk all
    /// along except a minute's silence from 400 s; a shout at 200 s.
    fn sample() -> Signals {
        let chat: Vec<ChatMessage> = (0..20)
            .map(|i| message(f64::from(i) * 30.0 + 1.0))
            .chain((0..12).map(|i| message(300.0 + f64::from(i) * 1.5)))
            .collect();
        let chat: Vec<&ChatMessage> = chat.iter().collect();
        let mut loudness = vec![-30.0f32; 600];
        for second in &mut loudness[200..204] {
            *second = -15.0;
        }
        loudness[100] = -10.0;
        let words: Vec<Word> = (0..1200)
            .map(|i| f64::from(i) * 0.5)
            .filter(|at| !(400.0..460.0).contains(at))
            .map(|at| word(at, at + 0.4, "laf"))
            .collect();
        Signals::compute(600.0, &chat, loudness, &words)
    }

    #[test]
    fn chat_bursts_stand_out_from_the_usual_rate() {
        let signals = sample();
        assert_eq!(signals.chat.len(), 60);
        assert_eq!(
            signals.chat[30], 8,
            "300-310 s: 7 from the burst and 1 usual"
        );
        let bursts = signals.bursts();
        assert_eq!(bursts.len(), 1, "{bursts:?}");
        assert_eq!((bursts[0].start, bursts[0].end), (300.0, 320.0));
        assert_eq!(bursts[0].messages, 13);
        assert!(bursts[0].ratio > 10.0, "{bursts:?}");
    }

    #[test]
    fn a_quiet_stream_has_no_bursts() {
        let chat: Vec<ChatMessage> = (0..60).map(|i| message(f64::from(i) * 10.0)).collect();
        let chat: Vec<&ChatMessage> = chat.iter().collect();
        let signals = Signals::compute(600.0, &chat, vec![-30.0; 600], &[]);
        assert!(signals.bursts().is_empty());
        assert_eq!(signals.chat_std, 0.0);
        assert_eq!(signals.silences, [(0.0, 600.0)]);
    }

    #[test]
    fn loud_stretches_are_measured_against_their_surroundings() {
        let signals = sample();
        assert_eq!(signals.excitement_db[200], 15.0);
        assert_eq!(signals.excitement_db[150], 0.0);
        let loud = signals.loud();
        assert_eq!(
            loud,
            [Loud {
                start: 200.0,
                end: 204.0,
                peak_db: 15.0
            }],
            "a single loud second is a click, not a moment"
        );
    }

    #[test]
    fn digital_silence_is_not_the_baseline() {
        let mut gated = vec![FLOOR_DB; 300];
        for second in (100..140).step_by(3) {
            gated[second] = -28.0;
            gated[second + 1] = -26.0;
        }
        gated[150] = -25.0;
        gated[160] = -14.0;
        gated[161] = -13.0;
        let signals = Signals::compute(300.0, &[], gated, &[]);
        assert_eq!(
            signals.excitement_db[100], 0.0,
            "talk after silence is not loud"
        );
        assert_eq!(signals.excitement_db[50], 0.0);
        assert_eq!(signals.excitement_db[161], 13.0);
        assert_eq!(signals.loud().len(), 1);
    }

    #[test]
    fn speech_density_and_silences() {
        let signals = sample();
        assert_eq!(signals.words_per_s[0], 2.0);
        assert_eq!(signals.words_per_s[41], 0.0);
        assert_eq!(signals.silences, [(399.9, 460.0)]);
    }

    #[test]
    fn markers_and_bonus() {
        let signals = sample();
        let markers = signals.markers(0.0, 600.0);
        let texts: Vec<&str> = markers.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(texts.len(), 3, "{texts:?}");
        assert!(
            texts[0].starts_with("loud for 4 s, up to 15 dB"),
            "{texts:?}"
        );
        assert!(
            texts[1].starts_with("chat burst: 13 messages in 20 s"),
            "{texts:?}"
        );
        assert_eq!(texts[2], "no speech for 60 s");
        assert!(signals.markers(500.0, 600.0).is_empty());
        assert_eq!(signals.last_event(), 320.0);
        assert!(signals.lively(190.0, 210.0) && signals.lively(290.0, 310.0));
        assert!(!signals.lively(400.0, 600.0), "silence is not an event");

        let gaming = crate::settings::Profile::Gaming.spec().weights;
        let software = crate::settings::Profile::Software.spec().weights;
        let burst = signals.strength(280.0, 300.0);
        assert!(burst.chat > 0.9, "a burst just after counts: {burst:?}");
        assert!(burst.speech > 0.7, "{burst:?}");
        let shout = signals.strength(190.0, 220.0);
        assert!(shout.loudness > 0.5 && shout.chat == 0.0, "{shout:?}");
        let quiet = signals.strength(400.0, 450.0);
        assert_eq!(quiet, Strength::default());

        assert!(signals.bonus(280.0, 300.0, &gaming) > signals.bonus(280.0, 300.0, &software));
        assert!(
            signals.bonus(400.0, 450.0, &software) < 0.0,
            "silence costs"
        );
        assert_eq!(signals.bonus(400.0, 450.0, &gaming), 0.0);
    }

    #[test]
    fn writes_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("signals.json");
        let signals = sample();
        signals.write(&path).unwrap();
        assert_eq!(Signals::read(&path).unwrap(), signals);
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 1);
    }

    #[test]
    fn loudness_of_a_wav_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.wav");
        let rate = SAMPLE_RATE as usize;
        let mut samples: Vec<i16> = vec![0; rate];
        samples.extend((0..rate).map(|i| if i % 2 == 0 { 16384 } else { -16384 }));
        samples.extend(vec![1638; rate / 2]);
        crate::transcript::wav::write_test_wav(&path, &samples, false);

        let mut seen = Vec::new();
        let db = loudness(&path, &Cancel::default(), |p| seen.push(p)).unwrap();
        assert_eq!(db.len(), 3);
        assert_eq!(db[0], FLOOR_DB);
        assert!((db[1] - -6.02).abs() < 0.01, "{db:?}");
        assert!((db[2] - -26.02).abs() < 0.01, "{db:?}");
        assert_eq!(seen, [1.0]);
    }
}

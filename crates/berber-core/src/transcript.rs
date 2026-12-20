//! A stream's speech as text, stored as `transcript.jsonl`: one [`Segment`] per line, in
//! order, each with its words timed to the audio. `transcript.meta.json` says how it was made.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::settings::{Profile, WhisperModel};
use crate::{Error, Result};

pub(crate) mod chunks;
pub(crate) mod clean;
pub(crate) mod engine;
pub(crate) mod parts;
pub(crate) mod wav;
pub(crate) mod windows;

pub use engine::backend;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Word {
    /// Seconds from the start of the VOD.
    pub start: f64,
    pub end: f64,
    pub word: String,
    /// How sure the model was, `0.0..=1.0`.
    pub prob: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    /// Whisper's code for the language it was heard in, e.g. `tr`.
    #[serde(default)]
    pub lang: String,
    pub text: String,
    pub words: Vec<Word>,
}

impl Segment {
    /// A segment spanning `words`, its text their words joined by spaces.
    pub fn from_words(words: Vec<Word>, lang: &str) -> Option<Self> {
        let start = words.first()?.start;
        let end = words.iter().map(|w| w.end).fold(start, f64::max);
        let text = words
            .iter()
            .map(|w| w.word.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        Some(Self {
            start,
            end,
            lang: lang.to_string(),
            text,
            words,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    pub model: WhisperModel,
    pub model_file: String,
    /// The language most of the speech is in, as Whisper's code, e.g. `tr`.
    pub primary: String,
    /// Seconds of speech heard in each language.
    pub languages: BTreeMap<String, f64>,
    /// Seconds of audio transcribed.
    pub duration_s: f64,
    /// `cpu`, `cuda`, `vulkan` or `metal`.
    pub backend: String,
    pub created_at: String,
}

/// How the streamer's kind of stream sounds when written down. Whisper reads the prompt as
/// text that came before the audio and copies its spelling: English terms as they are written,
/// with Turkish suffixes after an apostrophe.
pub fn style_prompt(profile: Profile, lang: &str) -> Option<&'static str> {
    match (profile, lang) {
        (Profile::Software, "tr") => Some(
            "Selam chat, hoş geldiniz. Bugün Rust'ta borrow checker'la uğraşıp async \
             trait'leri refactor ediyoruz. Claude Code'a prompt'u yazdım, agent context'i \
             okuyor; commit'i atıp GitHub'da PR'ı merge ettim. Cursor'la Zed'i, TypeScript'le \
             React'i karşılaştırdık, frontend'i Vercel'e deploy ettik.",
        ),
        (Profile::Software, "en") => Some(
            "Hey chat. Today we're refactoring async traits in Rust with Claude Code, \
             then we'll commit, open a PR on GitHub and deploy to Vercel.",
        ),
        _ => None,
    }
}

/// Most words of a window carried into the prompt of the next one.
const CARRY_WORDS: usize = 30;

/// What Whisper is told came before a stretch of speech in `lang`: the stream's style, the
/// streamer's own words, and the end of the stretch before it when that was in `lang` too.
pub(crate) fn prompt(
    profile: Profile,
    lang: &str,
    vocabulary: &[String],
    previous: Option<&str>,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    parts.extend(style_prompt(profile, lang).map(str::to_string));
    if !vocabulary.is_empty() {
        parts.push(format!("{}.", vocabulary.join(", ")));
    }
    if let Some(previous) = previous {
        let words: Vec<&str> = previous.split_whitespace().collect();
        let tail = words[words.len().saturating_sub(CARRY_WORDS)..].join(" ");
        if !tail.is_empty() {
            parts.push(tail);
        }
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Seconds of speech in each language, and the language with the most.
pub(crate) fn languages(segments: &[Segment]) -> (String, BTreeMap<String, f64>) {
    let mut seconds: BTreeMap<String, f64> = BTreeMap::new();
    for segment in segments {
        *seconds.entry(segment.lang.clone()).or_default() += segment.end - segment.start;
    }
    for value in seconds.values_mut() {
        *value = (*value * 10.0).round() / 10.0;
    }
    let primary = seconds
        .iter()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(lang, _)| lang.clone())
        .unwrap_or_default();
    (primary, seconds)
}

/// Writes the segments to `path`, replacing it only once everything is written.
pub fn write(path: &Path, segments: &[Segment]) -> Result<()> {
    let partial = path.with_extension("jsonl.part");
    let result = write_lines(&partial, segments)
        .and_then(|()| fs::rename(&partial, path).map_err(Error::io(path)));
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result
}

fn write_lines(path: &Path, segments: &[Segment]) -> Result<()> {
    let file = File::create(path).map_err(Error::io(path))?;
    let mut out = BufWriter::new(file);
    for segment in segments {
        serde_json::to_writer(&mut out, &rounded(segment))
            .map_err(|err| Error::io(path)(err.into()))?;
        out.write_all(b"\n").map_err(Error::io(path))?;
    }
    out.flush().map_err(Error::io(path))
}

fn rounded(segment: &Segment) -> Segment {
    let round = |value: f64, places: i32| {
        let scale = 10f64.powi(places);
        (value * scale).round() / scale
    };
    Segment {
        start: round(segment.start, 2),
        end: round(segment.end, 2),
        lang: segment.lang.clone(),
        text: segment.text.clone(),
        words: segment
            .words
            .iter()
            .map(|w| Word {
                start: round(w.start, 2),
                end: round(w.end, 2),
                word: w.word.clone(),
                prob: round(w.prob, 3),
            })
            .collect(),
    }
}

pub fn read(path: &Path) -> Result<Vec<Segment>> {
    let file = File::open(path).map_err(Error::io(path))?;
    let mut segments = Vec::new();
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(Error::io(path))?;
        if line.trim().is_empty() {
            continue;
        }
        let segment = serde_json::from_str(&line).map_err(|source| Error::TranscriptFile {
            path: path.to_path_buf(),
            line: index + 1,
            source,
        })?;
        segments.push(segment);
    }
    Ok(segments)
}

pub fn write_meta(path: &Path, meta: &Meta) -> Result<()> {
    write_json(path, meta)
}

pub fn read_meta(path: &Path) -> Result<Meta> {
    read_json(path)
}

pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(Error::io(dir))?;
    serde_json::to_writer_pretty(&mut file, value).map_err(|err| Error::io(path)(err.into()))?;
    file.persist(path)
        .map_err(|err| Error::io(path)(err.error))?;
    Ok(())
}

pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let text = fs::read_to_string(path).map_err(Error::io(path))?;
    serde_json::from_str(&text).map_err(|source| Error::TranscriptFile {
        path: path.to_path_buf(),
        line: source.line(),
        source,
    })
}

#[cfg(test)]
pub(crate) fn word(start: f64, end: f64, text: &str) -> Word {
    Word {
        start,
        end,
        word: text.to_string(),
        prob: 0.9,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonl_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        let segments = vec![
            Segment::from_words(
                vec![
                    word(1.0049, 1.5, "Claude"),
                    word(1.5, 2.0, "Code'u"),
                    word(2.0, 2.4, "açtım."),
                ],
                "tr",
            )
            .unwrap(),
            Segment::from_words(vec![word(7.25, 7.9, "Yes")], "en").unwrap(),
        ];
        assert_eq!(segments[0].text, "Claude Code'u açtım.");
        assert_eq!((segments[0].start, segments[0].end), (1.0049, 2.4));
        write(&path, &segments).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert_eq!(
            lines[1],
            r#"{"start":7.25,"end":7.9,"lang":"en","text":"Yes","words":[{"start":7.25,"end":7.9,"word":"Yes","prob":0.9}]}"#
        );
        let read_back = read(&path).unwrap();
        assert_eq!(read_back[0].start, 1.0);
        assert_eq!(read_back[1], segments[1]);
        assert_eq!(read_back[0].lang, "tr");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

        fs::write(&path, format!("{}\n\n{{\"start\":1}}\n", lines[0])).unwrap();
        match read(&path) {
            Err(Error::TranscriptFile { line, .. }) => assert_eq!(line, 3),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn meta_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.meta.json");
        let meta = Meta {
            model: WhisperModel::Balanced,
            model_file: "ggml-large-v3-turbo-q8_0.bin".into(),
            primary: "tr".into(),
            languages: BTreeMap::from([("en".into(), 312.5), ("tr".into(), 9000.0)]),
            duration_s: 18288.5,
            backend: "vulkan".into(),
            created_at: "2026-12-20T14:00:00Z".into(),
        };
        write_meta(&path, &meta).unwrap();
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("\"model\": \"balanced\"")
        );
        assert_eq!(read_meta(&path).unwrap(), meta);
    }

    #[test]
    fn seconds_per_language() {
        let segments = [
            Segment::from_words(vec![word(0.0, 10.0, "selam")], "tr").unwrap(),
            Segment::from_words(vec![word(10.0, 14.04, "love")], "en").unwrap(),
            Segment::from_words(vec![word(20.0, 22.0, "evet")], "tr").unwrap(),
        ];
        let (primary, seconds) = languages(&segments);
        assert_eq!(primary, "tr");
        assert_eq!(
            seconds,
            BTreeMap::from([("en".into(), 4.0), ("tr".into(), 12.0)])
        );
        assert_eq!(languages(&[]).0, "");
    }

    #[test]
    fn prompts() {
        let style = style_prompt(Profile::Software, "tr").unwrap();
        assert!(style.contains("PR'ı merge"));
        assert!(style_prompt(Profile::Software, "en").is_some());
        assert_eq!(style_prompt(Profile::Software, "de"), None);
        assert_eq!(style_prompt(Profile::Gaming, "tr"), None);

        let vocabulary = ["somestreamer".to_string(), "botadi".to_string()];
        let previous = (1..=40)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        let full = prompt(Profile::Software, "tr", &vocabulary, Some(&previous)).unwrap();
        assert!(full.starts_with(style));
        assert!(full.contains(" somestreamer, botadi. 11 12 "), "{full}");
        assert!(full.ends_with(" 40"));
        assert!(!full.contains(" 10 "));

        assert_eq!(prompt(Profile::Gaming, "tr", &[], None), None);
        assert_eq!(
            prompt(Profile::Gaming, "de", &vocabulary, Some("ja")).unwrap(),
            "somestreamer, botadi. ja"
        );
    }
}

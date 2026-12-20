//! A stream's chat replay, stored as `chat.jsonl`: one [`ChatMessage`] per line, in VOD order.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// Seconds from the start of the VOD.
    pub offset_s: f64,
    pub user: String,
    /// `#RRGGBB`, when the user picked a name color.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    pub text: String,
    /// `set/version`, e.g. `subscriber/3`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub badges: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emotes: Vec<Emote>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Emote {
    pub id: String,
    /// The emote's text as it appears in the message.
    pub name: String,
}

/// Writes all messages to `path`, replacing it only once everything is written.
pub fn write(path: &Path, messages: &[ChatMessage]) -> Result<()> {
    let partial = path.with_extension("jsonl.part");
    let result = write_lines(&partial, messages)
        .and_then(|()| fs::rename(&partial, path).map_err(Error::io(path)));
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result
}

fn write_lines(path: &Path, messages: &[ChatMessage]) -> Result<()> {
    let file = File::create(path).map_err(Error::io(path))?;
    let mut out = BufWriter::new(file);
    for message in messages {
        serde_json::to_writer(&mut out, message).map_err(|err| Error::io(path)(err.into()))?;
        out.write_all(b"\n").map_err(Error::io(path))?;
    }
    out.flush().map_err(Error::io(path))
}

/// Reads up to `limit` messages from the start of `path`, or all of them.
pub fn read(path: &Path, limit: Option<usize>) -> Result<Vec<ChatMessage>> {
    let file = File::open(path).map_err(Error::io(path))?;
    let mut messages = Vec::new();
    for (index, line) in BufReader::new(file).lines().enumerate() {
        if limit.is_some_and(|limit| messages.len() >= limit) {
            break;
        }
        let line = line.map_err(Error::io(path))?;
        if line.trim().is_empty() {
            continue;
        }
        let message = serde_json::from_str(&line).map_err(|source| Error::ChatFile {
            path: path.to_path_buf(),
            line: index + 1,
            source,
        })?;
        messages.push(message);
    }
    Ok(messages)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(offset_s: f64, user: &str, text: &str) -> ChatMessage {
        ChatMessage {
            offset_s,
            user: user.into(),
            color: None,
            text: text.into(),
            badges: Vec::new(),
            emotes: Vec::new(),
        }
    }

    #[test]
    fn jsonl_roundtrip_and_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.jsonl");
        let mut first = message(155.0, "viewer_one", "YAYIN BAŞLADI");
        first.color = Some("#DAA520".into());
        first.badges = vec!["subscriber/3".into()];
        first.emotes = vec![Emote {
            id: "emotesv2_00000000000000000000000000000001".into(),
            name: "streamerDance".into(),
        }];
        let messages = vec![first, message(171.5, "b", "line\nbreak \"quoted\"")];
        write(&path, &messages).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert_eq!(
            lines[1],
            r#"{"offset_s":171.5,"user":"b","text":"line\nbreak \"quoted\""}"#
        );
        assert!(lines[0].contains(r#""badges":["subscriber/3"]"#), "{text}");

        assert_eq!(read(&path, None).unwrap(), messages);
        assert_eq!(read(&path, Some(1)).unwrap(), messages[..1]);
        assert!(read(&path, Some(0)).unwrap().is_empty());

        write(&path, &[]).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"");
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no temp files left behind"
        );
    }

    #[test]
    fn bad_line_names_the_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.jsonl");
        std::fs::write(
            &path,
            "{\"offset_s\":1,\"user\":\"a\",\"text\":\"x\"}\n\nnope\n",
        )
        .unwrap();
        match read(&path, None) {
            Err(Error::ChatFile { line, .. }) => assert_eq!(line, 3),
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            read(&dir.path().join("missing"), None),
            Err(Error::Io { .. })
        ));
    }
}

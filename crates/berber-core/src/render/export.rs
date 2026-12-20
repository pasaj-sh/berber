//! Copying finished shorts out of berber's data, named for people.

use std::fs;
use std::path::{Path, PathBuf};

use super::{Edit, Rendered, key};
use crate::censor;
use crate::paths::Paths;
use crate::store::{Short, ShortStatus, Stream};
use crate::{Error, Result};

/// Longest file name stem, in characters, leaving room for " (2).mp4".
const MAX_STEM: usize = 150;
const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Exported {
    pub position: i64,
    pub video: PathBuf,
    pub text: PathBuf,
    /// The edit changed after the video was made, so it is not what the edit shows.
    pub stale: bool,
}

/// A name every system accepts as a file name.
pub fn file_name(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| match c {
            // A censored word keeps its shape.
            '*' => '_',
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let mut name = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.chars().count() > MAX_STEM {
        name = name.chars().take(MAX_STEM).collect();
    }
    let name = name
        .trim_matches(|c: char| c == '.' || c == ' ')
        .to_string();
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    if name.is_empty() {
        "short".into()
    } else if RESERVED.contains(&stem.as_str()) {
        format!("_{name}")
    } else {
        name
    }
}

/// `dir/stem.mp4`, or `dir/stem (2).mp4` and so on when taken.
fn free_name(dir: &Path, stem: &str) -> (PathBuf, PathBuf) {
    let mut n = 1;
    loop {
        let stem = if n == 1 {
            stem.to_string()
        } else {
            format!("{stem} ({n})")
        };
        let video = dir.join(format!("{stem}.mp4"));
        let text = dir.join(format!("{stem}.txt"));
        if !video.exists() && !text.exists() {
            return (video, text);
        }
        n += 1;
    }
}

/// The text posted with the short: its title, then its description.
pub fn caption(short: &Short, censored: bool) -> String {
    let title = short.title.as_deref().unwrap_or("");
    let description = short.description.as_deref().unwrap_or("");
    let text = format!("{title}\n\n{description}");
    format!("{}\n", censor::shown(text.trim(), censored))
}

/// The shorts to export: the given positions, or every approved one.
pub fn chosen(shorts: Vec<Short>, positions: &[i64], stream_id: i64) -> Result<Vec<Short>> {
    if positions.is_empty() {
        return Ok(shorts
            .into_iter()
            .filter(|short| short.status == ShortStatus::Approved)
            .collect());
    }
    positions
        .iter()
        .map(|&position| {
            shorts
                .iter()
                .find(|short| short.position == position)
                .cloned()
                .ok_or(Error::ShortNotFound {
                    stream_id,
                    position,
                })
        })
        .collect()
}

/// Copies each short's video to `dir` as `<stream title> - <short title>.mp4`, with the text
/// to post next to it.
pub fn export(
    paths: &Paths,
    stream: &Stream,
    stream_title: &str,
    shorts: &[Short],
    dir: &Path,
    censored: bool,
) -> Result<Vec<Exported>> {
    crate::paths::create(dir.to_path_buf())?;
    let mut exported = Vec::new();
    for short in shorts {
        let source = paths.short_video_path(stream.id, short.position);
        if !source.is_file() {
            return Err(Error::NotRendered {
                stream_id: stream.id,
                position: short.position,
            });
        }
        let title = short
            .title
            .clone()
            .unwrap_or_else(|| format!("short {}", short.position));
        let stem = file_name(&format!(
            "{} - {}",
            censor::shown(stream_title, censored),
            censor::shown(&title, censored)
        ));
        let (video, text) = free_name(dir, &stem);
        fs::copy(&source, &video).map_err(Error::io(&video))?;
        fs::write(&text, caption(short, censored)).map_err(Error::io(&text))?;
        exported.push(Exported {
            position: short.position,
            video,
            text,
            stale: is_stale(paths, stream.id, short.position),
        });
    }
    Ok(exported)
}

fn is_stale(paths: &Paths, stream_id: i64, position: i64) -> bool {
    let edit_path = paths.edit_path(stream_id, position);
    let Ok(json) = fs::read(&edit_path) else {
        return false;
    };
    let Ok(edit) = Edit::read(&edit_path) else {
        return true;
    };
    let rendered = Rendered::read(&paths.rendered_path(stream_id, position));
    rendered.is_none_or(|r| r.key != key(&json, &edit))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Source;
    use crate::render::edit::tests::short;
    use crate::store::StreamStatus;

    #[test]
    fn file_names_for_every_system() {
        assert_eq!(file_name("Akşam yayını: Rust?"), "Akşam yayını Rust");
        assert_eq!(file_name("a/b\\c*d|e\"f<g>h"), "a b c_d e f g h");
        assert_eq!(file_name("  ..gizli..  "), "gizli");
        assert_eq!(file_name("tab\there\nnew"), "tab here new");
        assert_eq!(file_name("CON"), "_CON");
        assert_eq!(file_name("com1.txt"), "_com1.txt");
        assert_eq!(file_name("???"), "short");
        assert_eq!(file_name(&"ş".repeat(400)).chars().count(), MAX_STEM);
    }

    #[test]
    fn approved_or_named() {
        let mut a = short(vec![(1.0, 2.0)]);
        a.position = 1;
        a.status = ShortStatus::Approved;
        let mut b = short(vec![(3.0, 4.0)]);
        b.position = 2;
        let all = vec![a, b];
        let positions = |list: Vec<Short>| list.iter().map(|s| s.position).collect::<Vec<_>>();
        assert_eq!(positions(chosen(all.clone(), &[], 1).unwrap()), [1]);
        assert_eq!(positions(chosen(all.clone(), &[2, 1], 1).unwrap()), [2, 1]);
        assert!(matches!(
            chosen(all, &[9], 1),
            Err(Error::ShortNotFound { position: 9, .. })
        ));
    }

    #[test]
    fn copies_with_names_and_text() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::portable(home.path());
        let stream = Stream {
            id: 1,
            source: Source::Twitch { vod_id: "1".into() },
            title: Some("Gece yayını".into()),
            channel: None,
            duration_s: None,
            status: StreamStatus::Done,
            error: None,
            error_kind: None,
            created_at: String::new(),
            profile: None,
        };
        let mut one = short(vec![(1.0, 2.0)]);
        one.title = Some("Siktir: olmadı".into());
        one.description = Some("Bir açıklama".into());
        let video = paths.short_video_path(1, one.position);
        fs::create_dir_all(video.parent().unwrap()).unwrap();
        fs::write(&video, b"mp4").unwrap();
        let out = home.path().join("out");
        let done = export(
            &paths,
            &stream,
            "Gece yayını",
            &[one.clone(), one.clone()],
            &out,
            true,
        )
        .unwrap();
        assert_eq!(done[0].video, out.join("Gece yayını - S_ktir olmadı.mp4"));
        assert_eq!(
            done[1].video,
            out.join("Gece yayını - S_ktir olmadı (2).mp4")
        );
        assert_eq!(
            fs::read_to_string(&done[0].text).unwrap(),
            "S*ktir: olmadı\n\nBir açıklama\n"
        );
        assert_eq!(fs::read(&done[0].video).unwrap(), b"mp4");
        assert!(!done[0].stale, "no edit, nothing to compare");

        let mut missing = one;
        missing.position = 7;
        assert!(export(&paths, &stream, "x", &[missing], &out, false).is_err());
    }
}

//! Copying finished shorts out of berber's data, named for people.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use super::RenderState;
use crate::censor;
use crate::paths::Paths;
use crate::source::Source;
use crate::store::{Short, ShortStatus, Stream};
use crate::{Error, Result};

/// Longest file name stem, in characters, leaving room for " (2).mp4".
const MAX_STEM: usize = 80;
/// Punctuation kept in names; other symbols and emoji are left out, as phones and file
/// managers choke on them.
const KEPT: &[char] = &['-', '_', '.', ',', '\'', '(', ')', '&', '+', '!'];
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
    /// The same video and text were already there under this name, so nothing was copied.
    pub reused: bool,
}

/// A short, clean name every system accepts: letters in any language, digits and a little
/// punctuation; chat commands like `!socials` are dropped.
pub fn file_name(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .filter_map(|c| match c {
            // A censored word keeps its shape.
            '*' => Some('_'),
            '\u{2018}' | '\u{2019}' => Some('\''),
            c if c.is_alphanumeric() || KEPT.contains(&c) => Some(c),
            c if c.is_whitespace() || c.is_control() || c.is_ascii_punctuation() => Some(' '),
            _ => None,
        })
        .collect();
    let mut name = String::new();
    for word in cleaned
        .split_whitespace()
        .filter(|word| !(word.len() > 1 && word.starts_with('!')))
    {
        let longer = name.chars().count() + 1 + word.chars().count();
        if !name.is_empty() && longer > MAX_STEM {
            break;
        }
        if !name.is_empty() {
            name.push(' ');
        }
        name.push_str(word);
    }
    let name: String = name.chars().take(MAX_STEM).collect();
    let name = name
        .trim_matches(|c: char| matches!(c, '.' | ' ' | ',' | '-' | '_'))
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

/// The folder a stream's shorts go in: its channel, or its title, and the day it was added.
pub fn stream_folder(stream: &Stream, censored: bool) -> String {
    let name = stream
        .channel
        .clone()
        .unwrap_or_else(|| stream_title(stream));
    let name = file_name(&censor::shown(&name, censored));
    let day = stream.created_at.get(..10).filter(|day| {
        day.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
    });
    match day {
        Some(day) => format!("{name} {day}"),
        None => name,
    }
}

/// `dir/stem.mp4`, or `dir/stem (2).mp4` and so on when taken by other files; a name that
/// already holds this video and text is used again, so exporting twice makes no copies.
fn place(dir: &Path, stem: &str, source: &Path, caption: &str) -> Result<(PathBuf, PathBuf, bool)> {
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
            return Ok((video, text, false));
        }
        if fs::read_to_string(&text).is_ok_and(|t| t == caption) && same_bytes(source, &video)? {
            return Ok((video, text, true));
        }
        n += 1;
    }
}

fn same_bytes(a: &Path, b: &Path) -> Result<bool> {
    let len = |path: &Path| fs::metadata(path).map(|m| m.len()).ok();
    if len(a).is_none() || len(a) != len(b) {
        return Ok(false);
    }
    let open = |path: &Path| fs::File::open(path).map_err(Error::io(path));
    let (mut x, mut y) = (open(a)?, open(b)?);
    let (mut bx, mut by) = (vec![0; 1 << 16], vec![0; 1 << 16]);
    loop {
        let n = x.read(&mut bx).map_err(Error::io(a))?;
        if n == 0 {
            return Ok(true);
        }
        y.read_exact(&mut by[..n]).map_err(Error::io(b))?;
        if bx[..n] != by[..n] {
            return Ok(false);
        }
    }
}

/// The stream's title, or for one without: its VOD id or video file name.
pub fn stream_title(stream: &Stream) -> String {
    if let Some(title) = &stream.title {
        return title.clone();
    }
    match &stream.source {
        Source::File(path) => path
            .file_stem()
            .map_or_else(|| path.to_string_lossy(), |stem| stem.to_string_lossy())
            .into_owned(),
        source => source.reference().into_owned(),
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

/// Copies each short's video to `dir/<stream folder>/<short title>.mp4`, with the text to post
/// next to it.
pub fn export(
    paths: &Paths,
    stream: &Stream,
    shorts: &[Short],
    dir: &Path,
    censored: bool,
) -> Result<Vec<Exported>> {
    let dir = crate::paths::create(dir.join(stream_folder(stream, censored)))?;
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
        let stem = file_name(&censor::shown(&title, censored));
        let caption = caption(short, censored);
        let (video, text, reused) = place(&dir, &stem, &source, &caption)?;
        if !reused {
            fs::copy(&source, &video).map_err(Error::io(&video))?;
            fs::write(&text, &caption).map_err(Error::io(&text))?;
        }
        exported.push(Exported {
            position: short.position,
            video,
            text,
            stale: super::state(paths, stream.id, short.position) == RenderState::Stale,
            reused,
        });
    }
    Ok(exported)
}

#[cfg(test)]
mod tests {
    use super::*;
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
        assert_eq!(
            file_name("✨ Gece kodlama! <3 ilk kez 🔥 !discord !socials"),
            "Gece kodlama! 3 ilk kez"
        );
        assert_eq!(file_name("Çağrı’nın İşi — #1 ★"), "Çağrı'nın İşi 1");
        let long = file_name(&"kelime ".repeat(30));
        assert!(long.chars().count() <= MAX_STEM && long.ends_with("kelime"));
    }

    #[test]
    fn stream_folders() {
        let mut stream = Stream {
            id: 1,
            source: Source::Twitch {
                vod_id: "1234567890".into(),
            },
            title: Some("✨ Pazar yayını !youtube".into()),
            channel: Some("some_streamer".into()),
            duration_s: None,
            status: StreamStatus::Done,
            error: None,
            error_kind: None,
            created_at: "2026-12-06T18:30:00Z".into(),
            profile: None,
        };
        assert_eq!(stream_folder(&stream, true), "some_streamer 2026-12-06");
        stream.channel = None;
        assert_eq!(stream_folder(&stream, true), "Pazar yayını 2026-12-06");
        stream.created_at = "garbage".into();
        assert_eq!(stream_folder(&stream, true), "Pazar yayını");
    }

    #[test]
    fn stream_titles() {
        let mut stream = Stream {
            id: 1,
            source: Source::Twitch {
                vod_id: "1234567890".into(),
            },
            title: None,
            channel: None,
            duration_s: None,
            status: StreamStatus::Done,
            error: None,
            error_kind: None,
            created_at: String::new(),
            profile: None,
        };
        assert_eq!(stream_title(&stream), "1234567890");
        stream.source = Source::File("/videos/night stream.mkv".into());
        assert_eq!(stream_title(&stream), "night stream");
        stream.title = Some("Gece yayını".into());
        assert_eq!(stream_title(&stream), "Gece yayını");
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
            title: Some("🔥 Gece yayını !discord".into()),
            channel: Some("somestreamer".into()),
            duration_s: None,
            status: StreamStatus::Done,
            error: None,
            error_kind: None,
            created_at: "2026-12-20T21:00:00Z".into(),
            profile: None,
        };
        let mut one = short(vec![(1.0, 2.0)]);
        one.title = Some("Siktir: olmadı".into());
        one.description = Some("Bir açıklama".into());
        let video = paths.short_video_path(1, one.position);
        fs::create_dir_all(video.parent().unwrap()).unwrap();
        fs::write(&video, b"mp4").unwrap();
        let out = home.path().join("out");
        let folder = out.join("somestreamer 2026-12-20");
        let mut retold = one.clone();
        retold.description = Some("Başka bir açıklama".into());
        let done = export(&paths, &stream, &[one.clone(), retold], &out, true).unwrap();
        assert_eq!(done[0].video, folder.join("S_ktir olmadı.mp4"));
        assert_eq!(done[0].text, folder.join("S_ktir olmadı.txt"));
        assert_eq!(done[1].video, folder.join("S_ktir olmadı (2).mp4"));
        assert_eq!(
            fs::read_to_string(&done[0].text).unwrap(),
            "S*ktir: olmadı\n\nBir açıklama\n"
        );
        assert!(!done[0].stale, "no edit, nothing to compare");
        assert!(!done[0].reused && !done[1].reused);

        let again = export(&paths, &stream, &[one.clone()], &out, true).unwrap();
        assert_eq!(
            again[0].video, done[0].video,
            "the same copy is there already"
        );
        assert!(again[0].reused);

        fs::write(&done[0].video, b"something else").unwrap();
        fs::write(&done[1].video, b"something else").unwrap();
        let other = export(&paths, &stream, &[one.clone()], &out, true).unwrap();
        assert_eq!(
            other[0].video,
            folder.join("S_ktir olmadı (3).mp4"),
            "a different file under the name is never overwritten"
        );
        assert_eq!(fs::read(&done[0].video).unwrap(), b"something else");

        let mut missing = one;
        missing.position = 7;
        assert!(export(&paths, &stream, &[missing], &out, false).is_err());
    }
}

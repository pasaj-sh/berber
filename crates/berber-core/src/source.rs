use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::{Error, Result};

text_enum! {
    pub enum SourceKind {
        Twitch => "twitch",
        File => "file",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Twitch { vod_id: String },
    File(PathBuf),
}

impl Source {
    pub fn parse(input: &str) -> Result<Self> {
        let input = input.trim();
        if let Some(rest) = input
            .strip_prefix("https://")
            .or_else(|| input.strip_prefix("http://"))
        {
            return parse_url(input, rest);
        }
        parse_file(input)
    }

    pub fn kind(&self) -> SourceKind {
        match self {
            Self::Twitch { .. } => SourceKind::Twitch,
            Self::File(_) => SourceKind::File,
        }
    }

    pub fn reference(&self) -> Cow<'_, str> {
        match self {
            Self::Twitch { vod_id } => Cow::Borrowed(vod_id),
            Self::File(path) => path.to_string_lossy(),
        }
    }

    pub(crate) fn from_parts(kind: SourceKind, reference: String) -> Self {
        match kind {
            SourceKind::Twitch => Self::Twitch { vod_id: reference },
            SourceKind::File => Self::File(reference.into()),
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Twitch { vod_id } => write!(f, "https://www.twitch.tv/videos/{vod_id}"),
            Self::File(path) => write!(f, "{}", path.display()),
        }
    }
}

fn parse_url(input: &str, rest: &str) -> Result<Source> {
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let path = path.trim_end_matches('/');

    match host {
        "twitch.tv" => match path.strip_prefix("videos/") {
            Some(id) if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) => {
                Ok(Source::Twitch {
                    vod_id: id.to_string(),
                })
            }
            _ => Err(Error::UnrecognizedSource(input.to_string())),
        },
        "kick.com" => Err(Error::UnsupportedSource("Kick")),
        "youtube.com" | "m.youtube.com" | "youtu.be" => Err(Error::UnsupportedSource("YouTube")),
        _ => Err(Error::UnrecognizedSource(input.to_string())),
    }
}

fn parse_file(input: &str) -> Result<Source> {
    let path = Path::new(input);
    let metadata = match path.metadata() {
        Ok(metadata) => metadata,
        Err(_) if input.is_empty() || !input.contains(['/', '\\', '.']) => {
            return Err(Error::UnrecognizedSource(input.to_string()));
        }
        Err(_) => return Err(Error::MissingFile(path.to_path_buf())),
    };
    if metadata.is_dir() {
        return Err(Error::NotAFile(path.to_path_buf()));
    }
    let path = path.canonicalize().map_err(Error::io(path))?;
    if path.to_str().is_none() {
        return Err(Error::NonUtf8Path(path));
    }
    Ok(Source::File(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn twitch(id: &str) -> Source {
        Source::Twitch {
            vod_id: id.to_string(),
        }
    }

    #[test]
    fn twitch_urls() {
        for url in [
            "https://www.twitch.tv/videos/1234567890",
            "https://twitch.tv/videos/1234567890",
            "http://www.twitch.tv/videos/1234567890",
            "http://twitch.tv/videos/1234567890/",
            "https://www.twitch.tv/videos/1234567890?t=1h2m3s",
            "https://www.twitch.tv/videos/1234567890?filter=archives&sort=time",
            "  https://WWW.Twitch.TV/videos/1234567890#chat  ",
        ] {
            assert_eq!(Source::parse(url).unwrap(), twitch("1234567890"), "{url}");
        }
        let source = twitch("1234567890");
        assert_eq!(source.kind(), SourceKind::Twitch);
        assert_eq!(source.reference(), "1234567890");
    }

    #[test]
    fn rejects_non_vod_twitch_urls_and_bare_ids() {
        for input in [
            "1234567890",
            "https://www.twitch.tv/somechannel",
            "https://www.twitch.tv/videos/",
            "https://www.twitch.tv/videos/abc",
            "https://example.com/videos/123",
            "",
        ] {
            assert!(
                matches!(Source::parse(input), Err(Error::UnrecognizedSource(_))),
                "{input}"
            );
        }
    }

    #[test]
    fn kick_and_youtube_are_not_supported_yet() {
        for (url, name) in [
            ("https://kick.com/video/abc", "Kick"),
            ("https://www.kick.com/somechannel/videos/abc", "Kick"),
            ("https://www.youtube.com/watch?v=abc", "YouTube"),
            ("https://youtu.be/abc", "YouTube"),
        ] {
            match Source::parse(url) {
                Err(Error::UnsupportedSource(got)) => assert_eq!(got, name, "{url}"),
                other => panic!("{url}: {other:?}"),
            }
        }
    }

    #[test]
    fn local_file_is_canonicalized() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let file = dir.path().join("vod.mp4");
        std::fs::write(&file, b"").unwrap();

        let roundabout = dir.path().join("sub/../vod.mp4");
        let source = Source::parse(roundabout.to_str().unwrap()).unwrap();
        assert_eq!(source, Source::File(file.canonicalize().unwrap()));
        assert_eq!(source.kind(), SourceKind::File);
    }

    #[test]
    fn missing_file_and_directory() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope.mp4");
        assert!(matches!(
            Source::parse(missing.to_str().unwrap()),
            Err(Error::MissingFile(_))
        ));
        assert!(matches!(
            Source::parse(dir.path().to_str().unwrap()),
            Err(Error::NotAFile(_))
        ));
    }
}

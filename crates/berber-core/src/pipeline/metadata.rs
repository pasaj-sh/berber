use std::path::Path;
use std::process::Command;

use serde::Deserialize;

use super::{Stage, StageContext};
use crate::store::StreamInfo;
use crate::{Error, Result, Source, Tool};

/// Reads the stream's title, channel and length without downloading the video.
pub struct Metadata;

impl Stage for Metadata {
    fn name(&self) -> &'static str {
        "metadata"
    }

    fn run(&self, ctx: &mut StageContext) -> Result<()> {
        let info = match ctx.stream().source.clone() {
            Source::Twitch { .. } => {
                let url = ctx.stream().source.to_string();
                let ytdlp = ctx.tool(Tool::YtDlp)?;
                let json = ctx.run_tool(
                    Tool::YtDlp,
                    Command::new(ytdlp).args(["--dump-json", "--skip-download", &url]),
                )?;
                parse_ytdlp(&json)?
            }
            Source::File(path) => {
                let ffprobe = ctx.tool(Tool::Ffprobe)?;
                let json = ctx.run_tool(
                    Tool::Ffprobe,
                    Command::new(ffprobe)
                        .args([
                            "-v",
                            "error",
                            "-show_entries",
                            "format=duration:format_tags=title",
                            "-of",
                            "json",
                        ])
                        .arg(&path),
                )?;
                parse_ffprobe(&json, &path)?
            }
        };
        ctx.set_stream_info(info)
    }
}

#[derive(Deserialize)]
struct YtDlpInfo {
    title: Option<String>,
    uploader: Option<String>,
    channel: Option<String>,
    uploader_id: Option<String>,
    duration: Option<f64>,
}

fn parse_ytdlp(json: &[u8]) -> Result<StreamInfo> {
    let info: YtDlpInfo = parse_json(Tool::YtDlp, json)?;
    Ok(StreamInfo {
        title: non_empty(info.title),
        channel: non_empty(info.uploader)
            .or_else(|| non_empty(info.channel))
            .or_else(|| non_empty(info.uploader_id)),
        duration_s: info.duration,
    })
}

#[derive(Deserialize)]
struct FfprobeOutput {
    format: FfprobeFormat,
}

#[derive(Deserialize)]
struct FfprobeFormat {
    duration: Option<String>,
    #[serde(default)]
    tags: serde_json::Map<String, serde_json::Value>,
}

fn parse_ffprobe(json: &[u8], path: &Path) -> Result<StreamInfo> {
    let output: FfprobeOutput = parse_json(Tool::Ffprobe, json)?;
    let format = output.format;
    let title = format
        .tags
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("title"))
        .and_then(|(_, value)| value.as_str())
        .map(str::to_string);
    let title = non_empty(title).or_else(|| {
        path.file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
    });
    let duration_s = match format.duration.filter(|text| text != "N/A") {
        Some(text) => Some(text.parse().map_err(|_| Error::ToolOutput {
            tool: Tool::Ffprobe,
            message: format!("duration `{text}` is not a number"),
        })?),
        None => None,
    };
    Ok(StreamInfo {
        title,
        channel: None,
        duration_s,
    })
}

fn parse_json<T: serde::de::DeserializeOwned>(tool: Tool, json: &[u8]) -> Result<T> {
    serde_json::from_slice(json).map_err(|err| Error::ToolOutput {
        tool,
        message: err.to_string(),
    })
}

fn non_empty(text: Option<String>) -> Option<String> {
    text.map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    const YTDLP_TWITCH_VOD: &str = r#"{
        "id": "v1234567890",
        "title": "rust ile video editor yaziyoruz",
        "description": null,
        "duration": 13512,
        "uploader": "somestreamer",
        "uploader_id": "somestreamer",
        "timestamp": 1765000000,
        "formats": [{"format_id": "1080p60", "url": "https://example.invalid/index.m3u8"}],
        "extractor": "twitch:vod",
        "webpage_url": "https://www.twitch.tv/videos/1234567890"
    }"#;

    #[test]
    fn ytdlp_twitch_vod() {
        assert_eq!(
            parse_ytdlp(YTDLP_TWITCH_VOD.as_bytes()).unwrap(),
            StreamInfo {
                title: Some("rust ile video editor yaziyoruz".into()),
                channel: Some("somestreamer".into()),
                duration_s: Some(13512.0),
            }
        );
    }

    #[test]
    fn ytdlp_channel_fallbacks_and_missing_fields() {
        let info =
            parse_ytdlp(br#"{"title": "  ", "uploader": "", "uploader_id": "someone"}"#).unwrap();
        assert_eq!(
            info,
            StreamInfo {
                title: None,
                channel: Some("someone".into()),
                duration_s: None,
            }
        );
        let info = parse_ytdlp(br#"{"channel": "Chan", "duration": 61.5}"#).unwrap();
        assert_eq!(info.channel.as_deref(), Some("Chan"));
        assert_eq!(info.duration_s, Some(61.5));
    }

    #[test]
    fn ytdlp_garbage() {
        let err = parse_ytdlp(b"ERROR: nope").unwrap_err();
        assert!(
            matches!(
                err,
                Error::ToolOutput {
                    tool: Tool::YtDlp,
                    ..
                }
            ),
            "{err:?}"
        );
    }

    #[test]
    fn ffprobe_with_title_tag() {
        let json = br#"{
            "programs": [],
            "stream_groups": [],
            "format": {"duration": "59.981000", "tags": {"title": "Best of stream"}}
        }"#;
        let info = parse_ffprobe(json, Path::new("/videos/short_01.mp4")).unwrap();
        assert_eq!(
            info,
            StreamInfo {
                title: Some("Best of stream".into()),
                channel: None,
                duration_s: Some(59.981),
            }
        );
    }

    #[test]
    fn ffprobe_title_falls_back_to_file_stem() {
        let path = Path::new("/videos/short_01.mp4");
        let without_tags = br#"{"format": {"duration": "12.5"}}"#;
        let info = parse_ffprobe(without_tags, path).unwrap();
        assert_eq!(info.title.as_deref(), Some("short_01"));
        assert_eq!(info.duration_s, Some(12.5));

        let blank_upper = br#"{"format": {"tags": {"TITLE": " "}}}"#;
        let info = parse_ffprobe(blank_upper, path).unwrap();
        assert_eq!(info.title.as_deref(), Some("short_01"));
        assert_eq!(info.duration_s, None);

        let upper = br#"{"format": {"tags": {"TITLE": "From MKV"}}}"#;
        let info = parse_ffprobe(upper, path).unwrap();
        assert_eq!(info.title.as_deref(), Some("From MKV"));
    }

    #[test]
    fn ffprobe_bad_output() {
        let path = Path::new("/videos/a.mp4");
        assert!(matches!(
            parse_ffprobe(b"{}", path),
            Err(Error::ToolOutput {
                tool: Tool::Ffprobe,
                ..
            })
        ));
        assert!(matches!(
            parse_ffprobe(br#"{"format": {"duration": "soon"}}"#, path),
            Err(Error::ToolOutput {
                tool: Tool::Ffprobe,
                ..
            })
        ));
        let unknown = parse_ffprobe(br#"{"format": {"duration": "N/A"}}"#, path).unwrap();
        assert_eq!(unknown.duration_s, None);
    }
}

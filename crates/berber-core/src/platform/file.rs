use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use super::{Platform, non_empty, parse_json, require_file};
use crate::pipeline::StageContext;
use crate::store::StreamInfo;
use crate::{Error, Result, Tool};

/// A video file on the user's disk. It is used where it is, never copied.
pub struct LocalFile {
    path: PathBuf,
}

impl LocalFile {
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
        }
    }
}

impl Platform for LocalFile {
    fn metadata(&self, ctx: &mut StageContext) -> Result<StreamInfo> {
        require_file(&self.path)?;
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
                .arg(&self.path),
        )?;
        parse_ffprobe(&json, &self.path)
    }

    fn fetch_video(&self, _ctx: &mut StageContext) -> Result<()> {
        require_file(&self.path)
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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

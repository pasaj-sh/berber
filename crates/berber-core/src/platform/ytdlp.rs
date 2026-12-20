//! Downloads through yt-dlp, shared by every site it supports.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use serde::Deserialize;

use super::{non_empty, parse_json};
use crate::paths::available_space;
use crate::pipeline::{AUDIO_BYTES_PER_SECOND, REPORT_EVERY, StageContext};
use crate::store::StreamInfo;
use crate::{Error, Message, Result, Tool};

const MAX_HEIGHT: u32 = 1080;
const DOWNLOAD_STEM: &str = "source.download";
const PROGRESS_PREFIX: &str = "berber-progress ";
const FILE_PREFIX: &str = "berber-file ";
const PROGRESS_TEMPLATE: &str = "download:berber-progress %(progress.status)s \
    %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s \
    %(progress.fragment_index)s %(progress.fragment_count)s %(progress.speed)s %(progress.eta)s";

pub(super) fn metadata(ctx: &mut StageContext, url: &str) -> Result<StreamInfo> {
    let ytdlp = ctx.tool(Tool::YtDlp)?;
    let json = ctx.run_tool(
        Tool::YtDlp,
        Command::new(ytdlp).args(["--ignore-config", "--dump-json", "--skip-download", url]),
    )?;
    parse_ytdlp(&json)
}

/// Downloads `url` to the stream's video path. yt-dlp writes under a temporary name in the
/// stream folder and keeps its partial files there, so a cancelled download resumes.
pub(super) fn download(ctx: &mut StageContext, url: &str) -> Result<()> {
    let target = ctx.paths().video_path(ctx.stream());
    if target.is_file() {
        return Ok(());
    }
    let dir = ctx.stream_dir().to_path_buf();
    let ytdlp = ctx.tool(Tool::YtDlp)?;
    let ffmpeg = ctx.tool(Tool::Ffmpeg)?;
    let format = format_selector(MAX_HEIGHT);

    ctx.progress(0.0, Some(Message::ChoosingFormat))?;
    let height = probe_height(ctx, &ytdlp, &format, url)?;
    if let Some(duration) = ctx.stream().duration_s {
        let needed = estimate_bytes(duration, height).saturating_sub(partial_bytes(&dir));
        let available = available_space(&dir)?;
        if available < needed {
            return Err(Error::NotEnoughSpace {
                dir,
                needed,
                available,
            });
        }
    }

    let template = dir.join(format!("{DOWNLOAD_STEM}.%(ext)s"));
    let mut saved = None;
    let mut reported: Option<Instant> = None;
    ctx.run_tool_lines(
        Tool::YtDlp,
        Command::new(&ytdlp).args(download_args(&format, &ffmpeg, &template, url)),
        |ctx, line| {
            if let Some(path) = line.strip_prefix(FILE_PREFIX) {
                saved = Some(PathBuf::from(path));
            } else if let Some(progress) = parse_progress(line)
                && let Some(fraction) = progress.fraction()
                && (progress.finished || reported.is_none_or(|at| at.elapsed() >= REPORT_EVERY))
            {
                reported = Some(Instant::now());
                ctx.progress(fraction, Some(progress.message()))?;
            }
            Ok(())
        },
    )?;
    let saved = saved
        .filter(|path| path.parent() == Some(dir.as_path()) && path.is_file())
        .ok_or_else(|| Error::ToolOutput {
            tool: Tool::YtDlp,
            message: format!("the download did not end up in {}", dir.display()),
        })?;
    fs::rename(&saved, &target).map_err(Error::io(&target))?;
    remove_leftovers(&dir);
    Ok(())
}

/// yt-dlp can leave fragments of a finished download behind; once the video is in place they
/// are only taking space. Failing to remove one is not worth failing the download for.
fn remove_leftovers(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(DOWNLOAD_STEM)
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// At most `max_height`, preferring H.264 + AAC, which ffmpeg can cut without re-encoding.
fn format_selector(max_height: u32) -> String {
    let h = format!("[height<=?{max_height}]");
    [
        format!("b{h}[vcodec^=avc1][acodec^=mp4a]"),
        format!("bv{h}[vcodec^=avc1]+ba[acodec^=mp4a]"),
        format!("b{h}"),
        format!("bv{h}+ba"),
    ]
    .join("/")
}

fn download_args(format: &str, ffmpeg: &Path, template: &Path, url: &str) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "--ignore-config",
        "--no-playlist",
        "--continue",
        "--concurrent-fragments",
        "8",
        "--format",
        format,
        "--merge-output-format",
        "mp4",
        "--remux-video",
        "mp4",
        "--newline",
        "--progress",
        "--progress-template",
        PROGRESS_TEMPLATE,
        "--no-simulate",
        "--print",
        "after_move:berber-file %(filepath)s",
        "--ffmpeg-location",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    args.push(ffmpeg.into());
    args.push("--output".into());
    args.push(template.into());
    args.push(url.into());
    args
}

fn probe_height(ctx: &StageContext, ytdlp: &Path, format: &str, url: &str) -> Result<Option<u32>> {
    let out = ctx.run_tool(
        Tool::YtDlp,
        Command::new(ytdlp).args([
            "--ignore-config",
            "--no-playlist",
            "--format",
            format,
            "--skip-download",
            "--print",
            "height",
            url,
        ]),
    )?;
    Ok(String::from_utf8_lossy(&out)
        .lines()
        .next()
        .and_then(|line| line.trim().parse().ok()))
}

/// Bits per second, on the high side of what streaming sites use at each height.
fn bitrate(height: Option<u32>) -> u64 {
    match height.unwrap_or(MAX_HEIGHT) {
        0..=360 => 1_500_000,
        361..=480 => 2_500_000,
        481..=720 => 5_000_000,
        721..=1080 => 8_000_000,
        _ => 16_000_000,
    }
}

/// Room for the video plus the audio track later extracted from it.
fn estimate_bytes(duration_s: f64, height: Option<u32>) -> u64 {
    let per_second = bitrate(height) as f64 / 8.0 + AUDIO_BYTES_PER_SECOND;
    (duration_s.max(0.0) * per_second) as u64
}

fn partial_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(DOWNLOAD_STEM)
        })
        .filter_map(|entry| entry.metadata().ok())
        .map(|metadata| metadata.len())
        .sum()
}

#[derive(Debug, Default, PartialEq)]
struct DownloadProgress {
    finished: bool,
    downloaded: Option<u64>,
    total: Option<u64>,
    total_is_estimate: bool,
    fragment: Option<(u64, u64)>,
    speed: Option<f64>,
    eta: Option<f64>,
}

impl DownloadProgress {
    /// HLS downloads only estimate their size, so whole fragments are the steadier measure.
    fn fraction(&self) -> Option<f64> {
        if self.finished {
            return Some(1.0);
        }
        match (self.fragment, self.downloaded, self.total) {
            (Some((index, count)), _, _) if count > 0 => Some(index as f64 / count as f64),
            (_, Some(done), Some(total)) if total > 0 => Some(done as f64 / total as f64),
            _ => None,
        }
    }

    fn message(&self) -> Message {
        if self.finished {
            return Message::FinishingDownload;
        }
        Message::Downloading {
            done: self.downloaded,
            total: self.total,
            total_is_estimate: self.total_is_estimate,
            bytes_per_s: self.speed,
            left_s: self.eta,
        }
    }
}

fn parse_progress(line: &str) -> Option<DownloadProgress> {
    let fields: Vec<&str> = line
        .strip_prefix(PROGRESS_PREFIX)?
        .split_whitespace()
        .collect();
    let [
        status,
        downloaded,
        total,
        estimate,
        index,
        count,
        speed,
        eta,
    ] = fields[..]
    else {
        return None;
    };
    let number = |text: &str| {
        text.parse::<f64>()
            .ok()
            .filter(|value| value.is_finite() && *value >= 0.0)
    };
    let bytes = |text: &str| number(text).map(|value| value as u64);
    let exact = bytes(total);
    Some(DownloadProgress {
        finished: status == "finished",
        downloaded: bytes(downloaded),
        total: exact.or_else(|| bytes(estimate)),
        total_is_estimate: exact.is_none(),
        fragment: bytes(index).zip(bytes(count)),
        speed: number(speed),
        eta: number(eta),
    })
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
    fn progress_lines() {
        let line = "berber-progress downloading 52573324 NA 606932472.9022557 132 1524 \
                    5306685.754826686 101.82645987107854";
        let progress = parse_progress(line).unwrap();
        assert_eq!(
            progress,
            DownloadProgress {
                finished: false,
                downloaded: Some(52_573_324),
                total: Some(606_932_472),
                total_is_estimate: true,
                fragment: Some((132, 1524)),
                speed: Some(5_306_685.754826686),
                eta: Some(101.82645987107854),
            }
        );
        assert_eq!(progress.fraction(), Some(132.0 / 1524.0));
        assert_eq!(
            progress.message().to_string(),
            "52.6 MB of ~606.9 MB, 5.3 MB/s, 0:01:41 left"
        );

        let start =
            parse_progress("berber-progress downloading 1024 NA 556119792.0 0 1524 1365.9 NA")
                .unwrap();
        assert_eq!(start.fraction(), Some(0.0));
        assert_eq!(start.message().to_string(), "1.0 KB of ~556.1 MB, 1.4 KB/s");

        let plain = parse_progress("berber-progress downloading 250 1000 NA NA NA NA NA").unwrap();
        assert_eq!(plain.fraction(), Some(0.25));
        assert_eq!(plain.message().to_string(), "250 B of 1.0 KB");

        let finished =
            parse_progress("berber-progress finished 603543920 603543920 NA NA NA 12606807.4 NA")
                .unwrap();
        assert_eq!(finished.fraction(), Some(1.0));

        let unknown = parse_progress("berber-progress downloading NA NA NA NA NA NA NA").unwrap();
        assert_eq!(unknown.fraction(), None);
        assert_eq!(unknown.message().to_string(), "downloading");

        let resumed =
            parse_progress("berber-progress downloading 2802964568 NA 5.6e9 761 1524 0 NA")
                .unwrap();
        assert_eq!(resumed.message().to_string(), "2.8 GB of ~5.6 GB");
    }

    #[test]
    fn other_lines_are_not_progress() {
        for line in [
            "",
            "berber-file /data/streams/1/source.download.mp4",
            "[download] Destination: x.mp4",
            "berber-progress downloading 1 2 3",
            "berber-progress downloading 1 2 3 4 5 6 7 8",
        ] {
            assert_eq!(parse_progress(line), None, "{line}");
        }
    }

    #[test]
    fn format_prefers_h264_aac_up_to_1080p() {
        assert_eq!(
            format_selector(1080),
            "b[height<=?1080][vcodec^=avc1][acodec^=mp4a]\
             /bv[height<=?1080][vcodec^=avc1]+ba[acodec^=mp4a]\
             /b[height<=?1080]\
             /bv[height<=?1080]+ba"
        );
    }

    #[test]
    fn download_arguments() {
        let args = download_args(
            "FORMAT",
            Path::new("/usr/bin/ffmpeg"),
            Path::new("/data/streams/1/source.download.%(ext)s"),
            "https://www.twitch.tv/videos/1",
        );
        let args: Vec<&str> = args.iter().map(|arg| arg.to_str().unwrap()).collect();
        let value = |flag: &str| {
            let at = args.iter().position(|arg| *arg == flag).unwrap();
            args[at + 1]
        };
        assert_eq!(value("--format"), "FORMAT");
        assert_eq!(value("--ffmpeg-location"), "/usr/bin/ffmpeg");
        assert_eq!(value("--output"), "/data/streams/1/source.download.%(ext)s");
        assert_eq!(value("--remux-video"), "mp4");
        assert_eq!(value("--print"), "after_move:berber-file %(filepath)s");
        assert!(
            value("--progress-template")
                .starts_with("download:berber-progress %(progress.status)s ")
        );
        assert_eq!(
            value("--progress-template").split_whitespace().count(),
            9,
            "the parser expects a prefix and eight fields"
        );
        for flag in [
            "--ignore-config",
            "--continue",
            "--newline",
            "--no-simulate",
        ] {
            assert!(args.contains(&flag), "{flag}");
        }
        assert_eq!(args.last(), Some(&"https://www.twitch.tv/videos/1"));
    }

    #[test]
    fn disk_estimate() {
        let five_hours = 5.0 * 3600.0;
        let at_1080 = estimate_bytes(five_hours, Some(1080));
        assert_eq!(at_1080, (five_hours * (1_000_000.0 + 32_000.0)) as u64);
        assert_eq!(estimate_bytes(five_hours, None), at_1080);
        assert!(estimate_bytes(five_hours, Some(720)) < at_1080);
        assert!(estimate_bytes(five_hours, Some(160)) < estimate_bytes(five_hours, Some(480)));
        assert!(estimate_bytes(five_hours, Some(2160)) > at_1080);
        assert_eq!(estimate_bytes(-1.0, Some(1080)), 0);
    }

    #[test]
    fn partial_download_size() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(partial_bytes(dir.path()), 0);
        fs::write(dir.path().join("source.download.mp4.part"), [0; 100]).unwrap();
        fs::write(dir.path().join("source.download.mp4.part-Frag3"), [0; 20]).unwrap();
        fs::write(dir.path().join("chat.jsonl"), [0; 7]).unwrap();
        assert_eq!(partial_bytes(dir.path()), 120);
        assert_eq!(partial_bytes(&dir.path().join("missing")), 0);
        fs::write(dir.path().join("source.mp4"), [0; 10]).unwrap();
        remove_leftovers(dir.path());
        assert_eq!(partial_bytes(dir.path()), 0);
        assert!(dir.path().join("source.mp4").is_file(), "the video stays");
    }
}

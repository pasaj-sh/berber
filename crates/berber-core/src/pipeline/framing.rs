use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

use super::{Stage, StageContext};
use crate::framing::{
    self, BURST_FPS, BURST_S, Faces, Framing as Found, Gray, Rgb, SAMPLES, Sample, Shot, Video,
    analysis_size,
};
use crate::moments::Ranges;
use crate::moments::parts::{self, Parts};
use crate::platform::require_file;
use crate::render::captions::Stitch;
use crate::render::graph::SourceInfo;
use crate::settings::Profile;
use crate::store::{Short, ShortStatus};
use crate::{Error, Message, Models, Result, Tool};

/// Moments looked at per short: one per this many seconds of it...
const SHOT_EVERY_S: f64 = 8.0;
/// ...but at least this many and at most this many.
const SHOTS: (usize, usize) = (6, 12);

/// Finds where the camera and the screen are: once across the stream, `framing.json`, then in
/// each short's own frames, kept in `framing.parts`.
pub struct Framing;

impl Stage for Framing {
    fn name(&self) -> &'static str {
        "framing"
    }

    fn run(&self, ctx: &mut StageContext) -> Result<()> {
        let stream = stream_framing(ctx)?;
        let shorts: Vec<Short> = ctx
            .store()
            .shorts(ctx.stream().id)?
            .into_iter()
            .filter(|s| matches!(s.status, ShortStatus::Pending | ShortStatus::Approved))
            .collect();
        let mut framings = ShortFramings::open(ctx, stream)?;
        for (k, short) in shorts.iter().enumerate() {
            ctx.check_cancelled()?;
            framings.get(ctx, &short.ranges)?;
            let done = (k + 1) as f64 / shorts.len() as f64;
            ctx.progress(0.5 + 0.5 * done, None)?;
        }
        ctx.progress(1.0, None)
    }
}

pub(crate) fn stream_framing(ctx: &mut StageContext) -> Result<Found> {
    let target = ctx.paths().framing_path(ctx.stream().id);
    if let Ok(found) = Found::read(&target)
        && found.version == framing::VERSION
    {
        return Ok(found);
    }
    let video = ctx.paths().video_path(ctx.stream());
    require_file(&video)?;
    let info = probe(ctx, &video)?;
    let mut faces = load_faces(ctx)?;
    let size = Video {
        width: info.width,
        height: info.height,
        fps: info.fps,
    };
    let duration = info.duration.or(ctx.stream().duration_s).unwrap_or(0.0);
    let times = framing::sample_times(duration, SAMPLES);
    let mut samples = Vec::new();
    for (i, at) in times.iter().enumerate() {
        ctx.check_cancelled()?;
        let color = color_frame(ctx, &video, *at, size)?;
        let gray = gray_burst(ctx, &video, *at, size)?;
        samples.push(Sample {
            at: *at,
            color,
            gray,
        });
        let message = Message::FramingMoment {
            done: i + 1,
            total: times.len(),
        };
        ctx.progress(0.5 * (i + 1) as f64 / times.len() as f64, Some(message))?;
    }
    let found = framing::detect(&samples, &mut faces, size, ctx.settings().profile)?;
    found.write(&target)?;
    Ok(found)
}

#[derive(Serialize)]
struct Recipe {
    version: u32,
    profile: Profile,
    stream: Option<framing::Cam>,
}

pub(crate) struct ShortFramings {
    parts: Parts,
    stream: Found,
    faces: Option<Faces>,
}

impl ShortFramings {
    pub fn open(ctx: &StageContext, stream: Found) -> Result<Self> {
        let parts = open_parts(
            &ctx.paths().framing_parts_dir(ctx.stream().id),
            ctx.settings().profile,
            &stream,
        )?;
        Ok(Self {
            parts,
            stream,
            faces: None,
        })
    }

    /// A stream where no face was seen anywhere is taken to show none in any short.
    pub fn get(&mut self, ctx: &StageContext, ranges: &Ranges) -> Result<Found> {
        let key = key(ranges);
        if let Some(found) = self.parts.get::<Found>(&key)
            && found.version == framing::VERSION
        {
            return Ok(found);
        }
        if self.stream.faces_seen == 0 {
            return Ok(self.stream.clone());
        }
        let video = ctx.paths().video_path(ctx.stream());
        require_file(&video)?;
        let size = self.stream.video;
        let mut shots = Vec::new();
        for at in shot_times(ranges) {
            ctx.check_cancelled()?;
            shots.push(Shot {
                at,
                color: color_frame(ctx, &video, at, size)?,
            });
        }
        if self.faces.is_none() {
            self.faces = Some(load_faces(ctx)?);
        }
        let faces = self.faces.as_mut().expect("just loaded");
        let found =
            framing::detect_short(&shots, faces, size, ctx.settings().profile, &self.stream)?;
        self.parts.save(&key, &found)?;
        Ok(found)
    }
}

fn open_parts(dir: &Path, profile: Profile, stream: &Found) -> Result<Parts> {
    let recipe = Recipe {
        version: framing::VERSION,
        profile,
        stream: stream.cam,
    };
    Parts::open(dir, &recipe)
}

/// What the short with `ranges` was seen to show, when its own frames were looked at.
pub fn short_framing(paths: &crate::Paths, stream_id: i64, ranges: &Ranges) -> Option<Found> {
    let path = paths
        .framing_parts_dir(stream_id)
        .join(format!("{}.json", key(ranges)));
    Found::read(&path)
        .ok()
        .filter(|found| found.version == framing::VERSION)
}

fn key(ranges: &Ranges) -> String {
    let ranges = serde_json::to_string(ranges).expect("numbers serialize");
    parts::fingerprint(&[&ranges])
}

#[cfg(test)]
pub(crate) fn keep_short_framing(
    dir: &Path,
    profile: Profile,
    stream: &Found,
    ranges: &Ranges,
    found: &Found,
) {
    open_parts(dir, profile, stream)
        .unwrap()
        .save(&key(ranges), found)
        .unwrap();
}

/// Moments spread evenly across the short, in seconds of the stream.
fn shot_times(ranges: &Ranges) -> Vec<f64> {
    let stitch = Stitch::new(ranges);
    let duration = stitch.duration();
    let count = ((duration / SHOT_EVERY_S).round() as usize).clamp(SHOTS.0, SHOTS.1);
    (0..count)
        .filter_map(|i| stitch.to_source(duration * (i as f64 + 0.5) / count as f64))
        .collect()
}

pub(crate) fn load_faces(ctx: &StageContext) -> Result<Faces> {
    let mut quiet = |_: &str, _: u64, _: Option<u64>| {};
    let model = Models::new(ctx.paths())?.faces(&mut quiet)?;
    Faces::load(&model)
}

#[derive(Deserialize)]
struct Probed {
    #[serde(default)]
    streams: Vec<ProbedStream>,
    format: Option<ProbedFormat>,
}

#[derive(Deserialize)]
struct ProbedStream {
    codec_type: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
}

#[derive(Deserialize)]
struct ProbedFormat {
    duration: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Probe {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub has_audio: bool,
    pub duration: Option<f64>,
}

impl Probe {
    pub fn source(self) -> SourceInfo {
        SourceInfo {
            width: self.width,
            height: self.height,
            fps: self.fps,
            has_audio: self.has_audio,
        }
    }
}

fn rate(text: &str) -> Option<f64> {
    let (n, d) = text.split_once('/').unwrap_or((text, "1"));
    let (n, d) = (n.parse::<f64>().ok()?, d.parse::<f64>().ok()?);
    let fps = n / d;
    (fps.is_finite() && fps > 0.0).then_some(fps)
}

fn parse_probe(json: &[u8], path: &Path) -> Result<Probe> {
    let failed = |message: String| Error::ToolOutput {
        tool: Tool::Ffprobe,
        message: format!("{}: {message}", path.display()),
    };
    let probed: Probed = serde_json::from_slice(json).map_err(|err| failed(err.to_string()))?;
    let video = probed
        .streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("video"))
        .ok_or_else(|| failed("no video".into()))?;
    let (Some(width), Some(height)) = (video.width, video.height) else {
        return Err(failed("no picture size".into()));
    };
    let fps = [&video.avg_frame_rate, &video.r_frame_rate]
        .into_iter()
        .find_map(|r| r.as_deref().and_then(rate))
        .map_or(30.0, |fps| (fps * 1000.0).round() / 1000.0);
    Ok(Probe {
        width,
        height,
        fps,
        has_audio: probed
            .streams
            .iter()
            .any(|s| s.codec_type.as_deref() == Some("audio")),
        duration: probed
            .format
            .and_then(|f| f.duration)
            .and_then(|d| d.parse().ok()),
    })
}

pub(crate) fn probe(ctx: &StageContext, path: &Path) -> Result<Probe> {
    let ffprobe = ctx.tool(Tool::Ffprobe)?;
    let json = ctx.run_tool(
        Tool::Ffprobe,
        Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-print_format",
                "json",
                "-show_format",
                "-show_streams",
            ])
            .arg(path),
    )?;
    parse_probe(&json, path)
}

fn frames(
    ctx: &StageContext,
    video: &Path,
    at: f64,
    seconds: Option<f64>,
    filter: &str,
    pix_fmt: &str,
) -> Result<Vec<u8>> {
    let ffmpeg = ctx.tool(Tool::Ffmpeg)?;
    let mut command = Command::new(ffmpeg);
    command
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-ss"])
        .arg(format!("{at:.3}"));
    if let Some(seconds) = seconds {
        command.arg("-t").arg(format!("{seconds:.3}"));
    }
    command
        .arg("-i")
        .arg(video)
        .args(["-an", "-sn", "-vf", filter]);
    if seconds.is_none() {
        command.args(["-frames:v", "1"]);
    }
    command.args(["-f", "rawvideo", "-pix_fmt", pix_fmt, "pipe:1"]);
    ctx.run_tool(Tool::Ffmpeg, &mut command)
}

/// One frame at `at`, `width` wide, as a JPEG.
pub(crate) fn jpeg_frame(ctx: &StageContext, video: &Path, at: f64, width: u32) -> Result<Vec<u8>> {
    let ffmpeg = ctx.tool(Tool::Ffmpeg)?;
    ctx.run_tool(
        Tool::Ffmpeg,
        Command::new(ffmpeg)
            .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-ss"])
            .arg(format!("{at:.3}"))
            .arg("-i")
            .arg(video)
            .args(["-an", "-sn", "-frames:v", "1", "-vf"])
            .arg(format!("scale={width}:-2"))
            .args(["-q:v", "5", "-f", "image2pipe", "-c:v", "mjpeg", "pipe:1"]),
    )
}

/// One color frame at `at`, analysis size.
pub(crate) fn color_frame(ctx: &StageContext, video: &Path, at: f64, size: Video) -> Result<Rgb> {
    let (width, height) = analysis_size(size.width, size.height);
    let data = frames(
        ctx,
        video,
        at,
        None,
        &format!("scale={width}:{height}"),
        "rgb24",
    )?;
    if data.len() < width * height * 3 {
        return Err(Error::ToolOutput {
            tool: Tool::Ffmpeg,
            message: format!("no frame at {at:.1} s of {}", video.display()),
        });
    }
    Ok(Rgb {
        width,
        height,
        data: data[..width * height * 3].to_vec(),
    })
}

fn gray_burst(ctx: &StageContext, video: &Path, at: f64, size: Video) -> Result<Vec<Gray>> {
    let (width, height) = analysis_size(size.width, size.height);
    gray_frames(ctx, video, at, (BURST_S, BURST_FPS), (width, height))
}

/// Gray frames `width x height` for `seconds` from `at`, `fps` a second.
pub(crate) fn gray_frames(
    ctx: &StageContext,
    video: &Path,
    at: f64,
    (seconds, fps): (f64, u32),
    (width, height): (usize, usize),
) -> Result<Vec<Gray>> {
    let filter = format!("fps={fps},scale={width}:{height}");
    let data = frames(ctx, video, at, Some(seconds), &filter, "gray")?;
    Ok(data
        .chunks_exact(width * height)
        .map(|frame| Gray {
            width,
            height,
            data: frame.to_vec(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shots_spread_across_the_short() {
        let times = shot_times(&vec![(100.0, 124.0), (200.0, 224.0)]);
        assert_eq!(times.len(), 6);
        assert_eq!(times[0], 104.0);
        assert!(times[2] < 124.0 && times[3] > 200.0, "{times:?}");
        assert_eq!(shot_times(&vec![(0.0, 600.0)]).len(), 12);
    }

    #[test]
    fn reads_ffprobe() {
        let json = br#"{"streams": [
            {"codec_type": "video", "width": 1920, "height": 1080, "avg_frame_rate": "60000/1001", "r_frame_rate": "60/1"},
            {"codec_type": "audio"}
        ], "format": {"duration": "18288.5"}}"#;
        let probe = parse_probe(json, Path::new("v.mp4")).unwrap();
        assert_eq!((probe.width, probe.height), (1920, 1080));
        assert_eq!(probe.fps, 59.94);
        assert!(probe.has_audio);
        assert_eq!(probe.duration, Some(18288.5));

        let silent = br#"{"streams": [{"codec_type": "video", "width": 640, "height": 360, "avg_frame_rate": "0/0"}]}"#;
        let probe = parse_probe(silent, Path::new("v.mp4")).unwrap();
        assert_eq!(
            (probe.fps, probe.has_audio, probe.duration),
            (30.0, false, None)
        );

        assert!(parse_probe(br#"{"streams": [{"codec_type": "audio"}]}"#, Path::new("a")).is_err());
        assert!(parse_probe(b"nope", Path::new("a")).is_err());
    }
}

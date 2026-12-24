//! Decodes one stretch of a video with ffmpeg: BGRA pictures at the size they are shown, and
//! sound played through cpal, whose position is the clock the pictures follow.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use berber_core::tools::no_window;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use gpui::RenderImage;

const VIDEO_QUEUE: usize = 6;

#[derive(Debug, Clone)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: f64,
    pub has_audio: bool,
}

pub fn probe(ffprobe: &Path, path: &Path) -> Result<VideoInfo> {
    let out = no_window(&mut Command::new(ffprobe))
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries"])
        .arg("stream=width,height,r_frame_rate:format=duration")
        .args(["-of", "default=nw=1"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .context("running ffprobe")?;
    if !out.status.success() {
        bail!("ffprobe failed: {}", String::from_utf8_lossy(&out.stderr));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let field = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(&format!("{key}=")))
            .map(str::to_owned)
            .with_context(|| format!("ffprobe gave no {key}"))
    };
    let fps = {
        let r = field("r_frame_rate")?;
        let (n, d) = r.split_once('/').unwrap_or((&r, "1"));
        n.parse::<f64>()? / d.parse::<f64>()?
    };
    let audio = no_window(&mut Command::new(ffprobe))
        .args(["-v", "error", "-select_streams", "a"])
        .args(["-show_entries", "stream=index", "-of", "csv=p=0"])
        .arg(path)
        .stdin(Stdio::null())
        .output()?;
    Ok(VideoInfo {
        width: field("width")?.parse()?,
        height: field("height")?.parse()?,
        fps,
        duration: field("duration")?.parse().unwrap_or(0.0),
        has_audio: !audio.stdout.trim_ascii().is_empty(),
    })
}

pub struct DecodedFrame {
    pub pts: f64,
    pub image: Arc<RenderImage>,
    pub small: Option<Arc<RenderImage>>,
}

pub struct Clock {
    state: Mutex<ClockState>,
}

struct ClockState {
    base: f64,
    // (media time of the latest callback's first sample, when it ran, output latency)
    last: Option<(f64, Instant, f64)>,
    paused_at: Option<f64>,
    wall_start: Instant,
    audio: bool,
}

impl Clock {
    fn new(base: f64, audio: bool, paused: bool) -> Self {
        Self {
            state: Mutex::new(ClockState {
                base,
                last: None,
                paused_at: paused.then_some(base),
                wall_start: Instant::now(),
                audio,
            }),
        }
    }

    pub fn now(&self) -> f64 {
        let s = self.state.lock().unwrap();
        if let Some(t) = s.paused_at {
            return t;
        }
        if !s.audio {
            return s.base + s.wall_start.elapsed().as_secs_f64();
        }
        match s.last {
            // Interpolate between callbacks, but never run more than 100 ms ahead of
            // what the device has actually been given.
            Some((pos, at, latency)) => {
                (pos - latency + at.elapsed().as_secs_f64().min(0.1)).max(s.base)
            }
            None => s.base,
        }
    }

    fn on_callback(&self, pos: f64, latency: f64) {
        let mut s = self.state.lock().unwrap();
        s.last = Some((pos, Instant::now(), latency));
    }

    fn pause(&self) {
        let t = self.now();
        self.state.lock().unwrap().paused_at = Some(t);
    }

    fn resume(&self) {
        let mut s = self.state.lock().unwrap();
        if let Some(t) = s.paused_at.take() {
            s.base = t;
            s.wall_start = Instant::now();
            s.last = None;
        }
    }
}

#[derive(Default)]
pub struct Counters {
    pub audio_underruns: AtomicU64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Picture {
    Fill,
    Letterbox,
}

impl Picture {
    fn filter(self, (w, h): (u32, u32)) -> String {
        match self {
            Self::Fill => format!("scale={w}:{h}:flags=bilinear"),
            Self::Letterbox => format!(
                "scale={w}:{h}:force_original_aspect_ratio=decrease:flags=bilinear,\
                 pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=0x111114"
            ),
        }
    }
}

/// What to decode and how to show it.
pub struct Request<'a> {
    pub path: &'a Path,
    pub info: &'a VideoInfo,
    pub start: f64,
    pub end: f64,
    /// The picture's size on screen, in device pixels.
    pub size: (u32, u32),
    pub picture: Picture,
    pub paused: bool,
    /// Also hand over a small copy of a picture now and then, to draw blurred.
    pub small: bool,
    /// The gain, as `f32` bits, read on every sound callback so it can change while playing.
    pub volume: Arc<AtomicU32>,
}

pub struct Decoder {
    pub clock: Arc<Clock>,
    pub counters: Arc<Counters>,
    fps: f64,
    end: f64,
    pending: Option<DecodedFrame>,
    video: Video,
    audio_drained: Option<Arc<AtomicBool>>,
    /// Whether the sound may play; the device may start calling before it is paused.
    sounding: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    children: Arc<Mutex<Vec<Child>>>,
    stream: Option<cpal::Stream>,
}

/// One ffmpeg turning the stretch into pictures, which can be replaced without the sound.
struct Video {
    frames: Receiver<DecodedFrame>,
    done: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Video {
    fn halt(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut child) = self.child.lock().unwrap().take() {
            child.kill().ok();
            child.wait().ok();
        }
    }
}

impl Decoder {
    pub fn open(ffmpeg: &Path, request: Request<'_>) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let children = Arc::new(Mutex::new(Vec::new()));
        let counters = Arc::new(Counters::default());
        let sounding = Arc::new(AtomicBool::new(!request.paused));
        let video = spawn_video(ffmpeg, &request, request.start)?;

        let audio = if request.info.has_audio {
            match open_audio(
                ffmpeg,
                &request,
                stop.clone(),
                children.clone(),
                counters.clone(),
                sounding.clone(),
            ) {
                Ok(audio) => Some(audio),
                Err(e) => {
                    eprintln!("no sound, falling back to the wall clock: {e:#}");
                    None
                }
            }
        } else {
            None
        };
        let (stream, clock, audio_drained) = match audio {
            Some(a) => (Some(a.stream), a.clock, Some(a.drained)),
            None => (
                None,
                Arc::new(Clock::new(request.start, false, request.paused)),
                None,
            ),
        };
        Ok(Self {
            clock,
            counters,
            fps: request.info.fps,
            end: request.end,
            pending: None,
            video,
            audio_drained,
            sounding,
            stop,
            children,
            stream,
        })
    }

    pub fn take_due_frame(&mut self) -> (Option<DecodedFrame>, u32) {
        let now = self.clock.now();
        let half_frame = 0.5 / self.fps;
        let mut due = None;
        let mut skipped = 0;
        loop {
            let next = match self.pending.take() {
                Some(f) => f,
                None => match self.video.frames.try_recv() {
                    Ok(f) => f,
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                },
            };
            if next.pts <= now + half_frame {
                if due.replace(next).is_some() {
                    skipped += 1;
                }
            } else {
                self.pending = Some(next);
                break;
            }
        }
        (due, skipped)
    }

    pub fn next_due_in(&mut self) -> Duration {
        let frame = 1.0 / self.fps;
        if self.pending.is_none() {
            self.pending = self.video.frames.try_recv().ok();
        }
        let wait = match &self.pending {
            Some(f) => f.pts - 0.5 * frame - self.clock.now(),
            None => frame / 5.0,
        };
        Duration::from_secs_f64(wait.clamp(0.0, 1.0))
    }

    pub fn finished(&mut self) -> bool {
        if self.pending.is_none() {
            self.pending = self.video.frames.try_recv().ok();
        }
        // Once the sound has run out its clock stops, so pictures stamped after it would
        // never come due.
        if let Some(drained) = &self.audio_drained {
            return drained.load(Ordering::Relaxed);
        }
        let pictures_done = self.video.done.load(Ordering::Relaxed) && self.pending.is_none();
        pictures_done && self.clock.now() >= self.end - 0.05
    }

    /// Decodes the pictures again for another size from where the clock is, leaving the sound
    /// as it is.
    pub fn resize(&mut self, ffmpeg: &Path, mut request: Request<'_>) -> Result<()> {
        request.start = self.clock.now().min(self.end);
        let video = spawn_video(ffmpeg, &request, request.start)?;
        self.video.halt();
        self.video = video;
        self.pending = None;
        Ok(())
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.sounding.store(!paused, Ordering::Relaxed);
        if paused {
            self.clock.pause();
            if let Some(s) = &self.stream {
                s.pause().ok();
            }
        } else {
            self.clock.resume();
            if let Some(s) = &self.stream {
                s.play().ok();
            }
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.video.halt();
        self.stop.store(true, Ordering::Relaxed);
        for mut child in self.children.lock().unwrap().drain(..) {
            child.kill().ok();
            child.wait().ok();
        }
    }
}

/// A picture this many times smaller each way is what gets blurred.
const SMALL: u32 = 20;
/// How many pictures go by between small copies.
const SMALL_EVERY: u64 = 12;

fn spawn_video(ffmpeg: &Path, request: &Request<'_>, start: f64) -> Result<Video> {
    let (w, h) = request.size;
    let fps = request.info.fps;
    let filter = request.picture.filter((w, h));
    let mut child = no_window(&mut Command::new(ffmpeg))
        .args(["-nostdin", "-loglevel", "error"])
        .args(["-ss", &format!("{start:.3}")])
        .args(["-t", &format!("{:.3}", (request.end - start).max(0.0))])
        .arg("-i")
        .arg(request.path)
        .args([
            "-an", "-vf", &filter, "-pix_fmt", "bgra", "-f", "rawvideo", "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(ffmpeg_errors())
        .spawn()
        .context("starting ffmpeg for the picture")?;
    let mut out = child.stdout.take().unwrap();
    let (tx, frames) = sync_channel(VIDEO_QUEUE);
    let video = Video {
        frames,
        done: Arc::new(AtomicBool::new(false)),
        stop: Arc::new(AtomicBool::new(false)),
        child: Arc::new(Mutex::new(Some(child))),
    };
    let (done, stop) = (video.done.clone(), video.stop.clone());
    let small = request.small;
    std::thread::Builder::new()
        .name("video-decode".into())
        .spawn(move || {
            let frame_len = (w * h * 4) as usize;
            let mut index: u64 = 0;
            while !stop.load(Ordering::Relaxed) {
                let mut buf = vec![0u8; frame_len];
                if out.read_exact(&mut buf).is_err() {
                    break;
                }
                let small =
                    (small && index.is_multiple_of(SMALL_EVERY)).then(|| shrink(&buf, w, h));
                // GPUI wants BGRA bytes; ffmpeg already wrote BGRA, the buffer type is only a carrier.
                let Some(img) = image::RgbaImage::from_raw(w, h, buf) else {
                    break;
                };
                let image = Arc::new(RenderImage::new([image::Frame::new(img)]));
                let pts = start + index as f64 / fps;
                index += 1;
                if tx.send(DecodedFrame { pts, image, small }).is_err() {
                    break;
                }
            }
            done.store(true, Ordering::Relaxed);
        })?;
    Ok(video)
}

fn shrink(bgra: &[u8], w: u32, h: u32) -> Arc<RenderImage> {
    let (sw, sh) = ((w / SMALL).max(1), (h / SMALL).max(1));
    let mut out = vec![0u8; (sw * sh * 4) as usize];
    let step = (SMALL / 4).max(1);
    for y in 0..sh {
        for x in 0..sw {
            let mut sum = [0u32; 4];
            let mut n = 0;
            for dy in (0..SMALL).step_by(step as usize) {
                for dx in (0..SMALL).step_by(step as usize) {
                    let (px, py) = ((x * SMALL + dx).min(w - 1), (y * SMALL + dy).min(h - 1));
                    let at = ((py * w + px) * 4) as usize;
                    for (s, v) in sum.iter_mut().zip(&bgra[at..at + 4]) {
                        *s += u32::from(*v);
                    }
                    n += 1;
                }
            }
            let at = ((y * sw + x) * 4) as usize;
            for (o, s) in out[at..at + 4].iter_mut().zip(sum) {
                *o = (s / n) as u8;
            }
        }
    }
    let img = image::RgbaImage::from_raw(sw, sh, out).expect("sized to fit");
    Arc::new(RenderImage::new([image::Frame::new(img)]))
}

struct Audio {
    stream: cpal::Stream,
    clock: Arc<Clock>,
    drained: Arc<AtomicBool>,
}

fn open_audio(
    ffmpeg: &Path,
    request: &Request<'_>,
    stop: Arc<AtomicBool>,
    children: Arc<Mutex<Vec<Child>>>,
    counters: Arc<Counters>,
    sounding: Arc<AtomicBool>,
) -> Result<Audio> {
    let device = cpal::default_host()
        .default_output_device()
        .context("no audio output device")?;
    let supported = device.default_output_config()?;
    if supported.sample_format() != cpal::SampleFormat::F32 {
        bail!(
            "the device wants {:?} samples; only f32 is supported",
            supported.sample_format()
        );
    }
    let config = supported.config();
    let (rate, channels) = (config.sample_rate, config.channels as usize);
    let start = request.start;

    let mut child = no_window(&mut Command::new(ffmpeg))
        .args(["-nostdin", "-loglevel", "error"])
        .args(["-ss", &format!("{start:.3}")])
        .args(["-t", &format!("{:.3}", (request.end - start).max(0.0))])
        .arg("-i")
        .arg(request.path)
        .args([
            "-vn",
            "-ac",
            &channels.to_string(),
            "-ar",
            &rate.to_string(),
        ])
        .args(["-f", "f32le", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(ffmpeg_errors())
        .spawn()
        .context("starting ffmpeg for the sound")?;
    let mut out = child.stdout.take().unwrap();
    children.lock().unwrap().push(child);

    let (mut producer, mut consumer) = rtrb::RingBuffer::<f32>::new(rate as usize * channels * 2);
    let fed_all = Arc::new(AtomicBool::new(false));
    let feed_done = fed_all.clone();
    std::thread::Builder::new()
        .name("audio-decode".into())
        .spawn(move || {
            let mut bytes = [0u8; 4096 * 4];
            'outer: while !stop.load(Ordering::Relaxed) {
                let n = match out.read(&mut bytes) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n - n % 4,
                };
                for chunk in bytes[..n].as_chunks::<4>().0 {
                    let sample = f32::from_le_bytes(*chunk);
                    while producer.push(sample).is_err() {
                        if stop.load(Ordering::Relaxed) {
                            break 'outer;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
            }
            feed_done.store(true, Ordering::Relaxed);
        })?;

    let clock = Arc::new(Clock::new(start, true, request.paused));
    let cb_clock = clock.clone();
    let drained = Arc::new(AtomicBool::new(false));
    let cb_drained = drained.clone();
    let volume = request.volume.clone();
    let mut played_frames: u64 = 0;
    let stream = device.build_output_stream(
        config,
        move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
            let ts = info.timestamp();
            let latency = ts
                .playback
                .saturating_duration_since(ts.callback)
                .as_secs_f64();
            if !sounding.load(Ordering::Relaxed) {
                data.fill(0.0);
                return;
            }
            cb_clock.on_callback(start + played_frames as f64 / rate as f64, latency);
            let gain = f32::from_bits(volume.load(Ordering::Relaxed));
            let mut real = 0;
            for s in data.iter_mut() {
                match consumer.pop() {
                    Ok(v) => {
                        *s = v * gain;
                        real += 1;
                    }
                    Err(_) => *s = 0.0,
                }
            }
            if real < data.len() {
                if fed_all.load(Ordering::Relaxed) {
                    cb_drained.store(true, Ordering::Relaxed);
                } else if played_frames > 0 {
                    counters.audio_underruns.fetch_add(1, Ordering::Relaxed);
                }
            }
            played_frames += (real / channels) as u64;
        },
        |e| eprintln!("audio stream error: {e}"),
        None,
    )?;
    if request.paused {
        stream.pause().ok();
    } else {
        stream.play()?;
    }
    Ok(Audio {
        stream,
        clock,
        drained,
    })
}

/// ffmpeg complains about the pipe it writes to whenever playback stops early, so its
/// errors are only shown while debugging the player.
fn ffmpeg_errors() -> Stdio {
    if super::debugging() {
        Stdio::inherit()
    } else {
        Stdio::null()
    }
}

pub fn locate(paths: &berber_core::Paths) -> (PathBuf, PathBuf) {
    use berber_core::{Tool, Tools};
    let tools = Tools::new(paths).ok();
    let find = |tool: Tool| {
        tools
            .as_ref()
            .and_then(|t| t.locate(tool))
            .map(|l| l.path)
            .unwrap_or_else(|| PathBuf::from(tool.as_str()))
    };
    (find(Tool::Ffmpeg), find(Tool::Ffprobe))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_an_ffmpeg_downloaded_later() {
        use berber_core::{Paths, Tool, Tools};
        let home = std::env::temp_dir().join(format!("berber-locate-{}", std::process::id()));
        let paths = Paths::portable(&home);
        let dir = Tools::new(&paths).unwrap().dir().to_path_buf();
        assert!(!locate(&paths).1.starts_with(&dir));
        let ffprobe = dir.join(format!(
            "{}{}",
            Tool::Ffprobe.as_str(),
            std::env::consts::EXE_SUFFIX
        ));
        std::fs::write(&ffprobe, "").unwrap();
        assert_eq!(locate(&paths).1, ffprobe);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn small_copies_average_blocks() {
        let (w, h) = (40, 20);
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 20..w {
                let at = ((y * w + x) * 4) as usize;
                bgra[at..at + 4].copy_from_slice(&[200, 100, 50, 255]);
            }
        }
        let small = shrink(&bgra, w, h);
        assert_eq!(small.as_bytes(0).unwrap(), &[0, 0, 0, 0, 200, 100, 50, 255]);
    }
}

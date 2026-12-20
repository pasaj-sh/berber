//! Play a video file in GPUI.
//!
//! ffmpeg decodes the picture and the sound in two child processes. The sound goes to
//! the audio device through cpal and is the master clock; the UI shows, on every frame
//! it draws, the newest decoded picture whose time has come.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use gpui::RenderImage;

/// How many decoded pictures may wait ahead of the clock.
const VIDEO_QUEUE: usize = 6;

pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: f64,
    pub has_audio: bool,
}

pub fn probe(path: &Path) -> Result<VideoInfo> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries"])
        .arg("stream=width,height,r_frame_rate:format=duration")
        .args(["-of", "default=nw=1"])
        .arg(path)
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
    let audio = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "a", "-show_entries", "stream=index"])
        .args(["-of", "csv=p=0"])
        .arg(path)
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
}

/// Media time, driven by the audio device when there is one, else by the wall clock.
pub struct Clock {
    state: Mutex<ClockState>,
}

struct ClockState {
    /// Media time the player started at.
    base: f64,
    /// Media time of the first sample handed to the device in the latest callback,
    /// when that callback happened, and how long until those samples are heard.
    last: Option<(f64, Instant, f64)>,
    paused_at: Option<f64>,
    wall_start: Instant,
    audio: bool,
}

impl Clock {
    fn new(base: f64, audio: bool) -> Self {
        Self {
            state: Mutex::new(ClockState {
                base,
                last: None,
                paused_at: None,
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
            Some((pos, at, latency)) => (pos - latency + at.elapsed().as_secs_f64().min(0.1)).max(s.base),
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
            // Restart the wall clock (or wait for the next audio callback) from here.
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

pub struct Player {
    pub info: VideoInfo,
    pub clock: Arc<Clock>,
    pub counters: Arc<Counters>,
    frames: Receiver<DecodedFrame>,
    pending: Option<DecodedFrame>,
    decoder_done: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    children: Arc<Mutex<Vec<Child>>>,
    stream: Option<cpal::Stream>,
    paused: bool,
}

impl Player {
    /// `scale`: decode at this size instead of the file's own (for a smaller texture).
    pub fn open(path: &Path, start: f64, scale: Option<(u32, u32)>) -> Result<Self> {
        let mut info = probe(path)?;
        if let Some((w, h)) = scale {
            info.width = w;
            info.height = h;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let children = Arc::new(Mutex::new(Vec::new()));
        let counters = Arc::new(Counters::default());
        let decoder_done = Arc::new(AtomicBool::new(false));

        let (tx, frames) = sync_channel(VIDEO_QUEUE);
        spawn_video(
            path.to_owned(), start, &info, tx, stop.clone(), children.clone(), decoder_done.clone(),
        )?;

        let audio = if info.has_audio {
            match open_audio(path, start, stop.clone(), children.clone(), counters.clone()) {
                Ok(a) => Some(a),
                Err(e) => {
                    eprintln!("no sound, falling back to the wall clock: {e:#}");
                    None
                }
            }
        } else {
            None
        };
        let clock = match &audio {
            Some((_, clock)) => clock.clone(),
            None => Arc::new(Clock::new(start, false)),
        };
        Ok(Self {
            info,
            clock,
            counters,
            frames,
            pending: None,
            decoder_done,
            stop,
            children,
            stream: audio.map(|(s, _)| s),
            paused: false,
        })
    }

    /// The newest picture whose time has come, and how many older ones were skipped.
    pub fn take_due_frame(&mut self) -> (Option<DecodedFrame>, u32) {
        let now = self.clock.now();
        let half_frame = 0.5 / self.info.fps;
        let mut due = None;
        let mut skipped = 0;
        loop {
            let next = match self.pending.take() {
                Some(f) => f,
                None => match self.frames.try_recv() {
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

    /// How long until the next picture is due. With none decoded yet, a short wait to
    /// check again (a fifth of a frame, so a late picture still shows promptly).
    pub fn next_due_in(&mut self) -> Duration {
        let frame = 1.0 / self.info.fps;
        if self.pending.is_none() {
            self.pending = self.frames.try_recv().ok();
        }
        let wait = match &self.pending {
            Some(f) => f.pts - 0.5 * frame - self.clock.now(),
            None => frame / 5.0,
        };
        Duration::from_secs_f64(wait.clamp(0.0, 1.0))
    }

    pub fn finished(&self) -> bool {
        self.decoder_done.load(Ordering::Relaxed)
            && self.pending.is_none()
            && self.clock.now() >= self.info.duration - 0.05
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        if self.paused {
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

impl Drop for Player {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for mut child in self.children.lock().unwrap().drain(..) {
            child.kill().ok();
            child.wait().ok();
        }
    }
}

fn spawn_video(
    path: PathBuf,
    start: f64,
    info: &VideoInfo,
    tx: SyncSender<DecodedFrame>,
    stop: Arc<AtomicBool>,
    children: Arc<Mutex<Vec<Child>>>,
    done: Arc<AtomicBool>,
) -> Result<()> {
    let (w, h, fps) = (info.width, info.height, info.fps);
    let mut child = Command::new("ffmpeg")
        .args(["-nostdin", "-loglevel", "error", "-ss", &format!("{start:.3}"), "-i"])
        .arg(&path)
        .args(["-an", "-vf", &format!("scale={w}:{h}"), "-pix_fmt", "bgra", "-f", "rawvideo", "-"])
        .stdout(Stdio::piped())
        .spawn()
        .context("starting ffmpeg for the picture")?;
    let mut out = child.stdout.take().unwrap();
    children.lock().unwrap().push(child);

    std::thread::Builder::new().name("video-decode".into()).spawn(move || {
        let frame_len = (w * h * 4) as usize;
        let mut index: u64 = 0;
        while !stop.load(Ordering::Relaxed) {
            let mut buf = vec![0u8; frame_len];
            if out.read_exact(&mut buf).is_err() {
                break;
            }
            // GPUI wants BGRA bytes; ffmpeg already wrote BGRA, the buffer type is only a carrier.
            let Some(img) = image::RgbaImage::from_raw(w, h, buf) else { break };
            let image = Arc::new(RenderImage::new([image::Frame::new(img)]));
            let pts = start + index as f64 / fps;
            index += 1;
            if tx.send(DecodedFrame { pts, image }).is_err() {
                break;
            }
        }
        done.store(true, Ordering::Relaxed);
    })?;
    Ok(())
}

fn open_audio(
    path: &Path,
    start: f64,
    stop: Arc<AtomicBool>,
    children: Arc<Mutex<Vec<Child>>>,
    counters: Arc<Counters>,
) -> Result<(cpal::Stream, Arc<Clock>)> {
    let device = cpal::default_host()
        .default_output_device()
        .context("no audio output device")?;
    let supported = device.default_output_config()?;
    if supported.sample_format() != cpal::SampleFormat::F32 {
        bail!("device wants {:?} samples; the spike only does f32", supported.sample_format());
    }
    let config = supported.config();
    let (rate, channels) = (config.sample_rate, config.channels as usize);

    let mut child = Command::new("ffmpeg")
        .args(["-nostdin", "-loglevel", "error", "-ss", &format!("{start:.3}"), "-i"])
        .arg(path)
        .args(["-vn", "-ac", &channels.to_string(), "-ar", &rate.to_string(), "-f", "f32le", "-"])
        .stdout(Stdio::piped())
        .spawn()
        .context("starting ffmpeg for the sound")?;
    let mut out = child.stdout.take().unwrap();
    children.lock().unwrap().push(child);

    // Two seconds of sound between the decoder and the device.
    let (mut producer, mut consumer) = rtrb::RingBuffer::<f32>::new(rate as usize * channels * 2);
    let feed_stop = stop.clone();
    std::thread::Builder::new().name("audio-decode".into()).spawn(move || {
        let mut bytes = [0u8; 4096 * 4];
        'outer: while !feed_stop.load(Ordering::Relaxed) {
            let n = match out.read(&mut bytes) {
                Ok(0) | Err(_) => break,
                Ok(n) => n - n % 4,
            };
            for chunk in bytes[..n].chunks_exact(4) {
                let sample = f32::from_le_bytes(chunk.try_into().unwrap());
                while producer.push(sample).is_err() {
                    if feed_stop.load(Ordering::Relaxed) {
                        break 'outer;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    })?;

    let clock = Arc::new(Clock::new(start, true));
    let cb_clock = clock.clone();
    let mut played_frames: u64 = 0;
    let stream = device.build_output_stream(
        config,
        move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
            let ts = info.timestamp();
            let latency = ts.playback.saturating_duration_since(ts.callback).as_secs_f64();
            cb_clock.on_callback(start + played_frames as f64 / rate as f64, latency);
            let mut real = 0;
            for s in data.iter_mut() {
                match consumer.pop() {
                    Ok(v) => {
                        *s = v;
                        real += 1;
                    }
                    Err(_) => *s = 0.0,
                }
            }
            if real < data.len() && played_frames > 0 {
                counters.audio_underruns.fetch_add(1, Ordering::Relaxed);
            }
            played_frames += (real / channels) as u64;
        },
        |e| eprintln!("audio stream error: {e}"),
        None,
    )?;
    stream.play()?;
    Ok((stream, clock))
}

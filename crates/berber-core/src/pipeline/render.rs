use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use super::audio::parse_out_time;
use super::framing::{Probe, color_frame, gray_frames, load_faces, probe};
use super::{REPORT_EVERY, Stage, StageContext};
use crate::framing::{self, Activity, Faces, Framing, Layout, Video};
use crate::platform::require_file;
use crate::render::captions::Stitch;
use crate::render::edit::Seen;
use crate::render::encoder::{self, Encoder};
use crate::render::{self, Edit, Rendered, compose, edit, fonts, graph};
use crate::store::{Short, ShortStatus};
use crate::transcript::{self, Segment};
use crate::{Error, Message, Result, Tool};

/// Where on the short the screen is looked at for activity...
const ACTIVITY_AT: [f64; 5] = [0.1, 0.3, 0.5, 0.7, 0.9];
/// ...each time this long, at this rate...
const ACTIVITY_BURST: (f64, u32) = (1.0, 4);
/// ...this wide.
const ACTIVITY_WIDTH: usize = 320;

/// Makes each short's video from its edit, writing the edit first when there is none.
/// Shorts whose edit, video and renderer are unchanged since their last render are skipped.
#[derive(Debug, Clone, Default)]
pub struct Render {
    /// Only these shorts, whatever their status; empty means every pending or approved one.
    pub positions: Vec<i64>,
    /// Render even when nothing changed.
    pub force: bool,
    /// Write missing edits, render nothing.
    pub edits_only: bool,
    /// Write the edits again from the short and the settings, keeping only their ranges.
    pub reset: bool,
}

/// What a render run keeps between shorts.
#[derive(Default)]
struct Kit {
    faces: Option<Faces>,
    segments: Option<Vec<Segment>>,
    encoder: Option<&'static Encoder>,
    fonts: Option<PathBuf>,
    probes: Vec<(PathBuf, Probe)>,
}

impl Stage for Render {
    fn name(&self) -> &'static str {
        "render"
    }

    fn run(&self, ctx: &mut StageContext) -> Result<()> {
        let id = ctx.stream().id;
        let shorts = ctx.store().shorts(id)?;
        let shorts: Vec<Short> = if self.positions.is_empty() {
            shorts
                .into_iter()
                .filter(|s| matches!(s.status, ShortStatus::Pending | ShortStatus::Approved))
                .collect()
        } else {
            render::export::chosen(shorts, &self.positions, id)?
        };
        if shorts.is_empty() {
            return ctx.progress(1.0, None);
        }
        let framing = Framing::read(&ctx.paths().framing_path(id))?;
        let mut kit = Kit::default();
        let n = shorts.len() as f64;
        for (k, short) in shorts.iter().enumerate() {
            ctx.check_cancelled()?;
            let edit_path = ctx.paths().edit_path(id, short.position);
            if self.reset || !edit_path.is_file() {
                let mut short = short.clone();
                if let Ok(old) = Edit::read(&edit_path)
                    && !old.ranges.is_empty()
                {
                    short.ranges = old.ranges;
                }
                let edit = generate(ctx, &mut kit, &short, &framing)?;
                edit.write(&edit_path)?;
            }
            if self.edits_only {
                continue;
            }
            let json = fs::read(&edit_path).map_err(Error::io(&edit_path))?;
            let edit = Edit::read(&edit_path)?;
            let key = render::key(&json, &edit);
            let video = ctx.paths().short_video_path(id, short.position);
            let rendered = ctx.paths().rendered_path(id, short.position);
            if !self.force && !render::needs_render(&video, &rendered, &key) {
                ctx.render_progress(short.id, 1.0);
                ctx.progress((k + 1) as f64 / n, None)?;
                continue;
            }
            let label = Message::RenderingShort {
                number: k + 1,
                total: shorts.len(),
            };
            let started = Instant::now();
            ctx.render_progress(short.id, 0.0);
            let encoder = make(ctx, &mut kit, &edit, short.position, |ctx, done| {
                ctx.render_progress(short.id, done.min(0.99));
                ctx.progress((k as f64 + done) / n, Some(label.clone()))
            })?;
            let size = fs::metadata(&video).map_err(Error::io(&video))?.len();
            Rendered {
                key,
                encoder: encoder.name.to_string(),
                seconds: started.elapsed().as_secs_f64(),
                size,
                rendered_at: format!("{:.0}", jiff::Timestamp::now()),
            }
            .write(&rendered)?;
            ctx.render_progress(short.id, 1.0);
        }
        ctx.progress(1.0, None)
    }
}

fn segments<'k>(ctx: &StageContext, kit: &'k mut Kit) -> &'k [Segment] {
    kit.segments.get_or_insert_with(|| {
        transcript::read(&ctx.paths().transcript_path(ctx.stream().id)).unwrap_or_default()
    })
}

fn generate(ctx: &StageContext, kit: &mut Kit, short: &Short, found: &Framing) -> Result<Edit> {
    let source = std::path::absolute(ctx.paths().video_path(ctx.stream()))
        .map_err(Error::io(ctx.stream_dir()))?;
    let full_cam = match found.cam {
        Some(_) => full_cam(ctx, kit, short, &source, found.video)?,
        None => None,
    };
    let layout = edit::layout(short, found, full_cam.is_some(), ctx.settings().profile);
    let activity = match layout {
        Layout::Face => None,
        _ => activity(ctx, short, &source, found.video)?,
    };
    let segments = segments(ctx, kit).to_vec();
    Ok(edit::generate(
        short,
        &source,
        found,
        &Seen { full_cam, activity },
        &segments,
        ctx.settings(),
    ))
}

/// What happens on the screen across the short, from a few bursts of small gray frames.
fn activity(
    ctx: &StageContext,
    short: &Short,
    source: &Path,
    video: Video,
) -> Result<Option<Activity>> {
    let stitch = Stitch::new(&short.ranges);
    let height = framing::analysis_size(video.width, video.height).1 * ACTIVITY_WIDTH
        / framing::ANALYSIS_WIDTH;
    let size = (ACTIVITY_WIDTH, (height & !1).max(2));
    let mut bursts = Vec::new();
    for share in ACTIVITY_AT {
        ctx.check_cancelled()?;
        let Some(at) = stitch.to_source(stitch.duration() * share) else {
            continue;
        };
        bursts.push(gray_frames(ctx, source, at, ACTIVITY_BURST, size)?);
    }
    Ok(Activity::measure(&bursts, video.width))
}

/// Whether this short's own moments show the camera filling the picture, which streams
/// switch to now and then.
fn full_cam(
    ctx: &StageContext,
    kit: &mut Kit,
    short: &Short,
    source: &Path,
    video: Video,
) -> Result<Option<framing::Cam>> {
    let stitch = Stitch::new(&short.ranges);
    let mut frames = Vec::new();
    for share in [0.2, 0.5, 0.8] {
        let Some(at) = stitch.to_source(stitch.duration() * share) else {
            continue;
        };
        frames.push(color_frame(ctx, source, at, video)?);
    }
    if kit.faces.is_none() {
        kit.faces = Some(load_faces(ctx)?);
    }
    let faces = kit.faces.as_mut().expect("just loaded");
    framing::full_cam_in(&frames, faces, video)
}

/// Renders the edit to the short's `short.mp4`, reporting how far it is, `0.0..=1.0`.
fn make(
    ctx: &mut StageContext,
    kit: &mut Kit,
    edit: &Edit,
    position: i64,
    mut progress: impl FnMut(&mut StageContext, f64) -> Result<()>,
) -> Result<&'static Encoder> {
    let id = ctx.stream().id;
    require_file(&edit.source)?;
    let info = match kit.probes.iter().find(|(path, _)| *path == edit.source) {
        Some((_, info)) => *info,
        None => {
            let info = probe(ctx, &edit.source)?;
            kit.probes.push((edit.source.clone(), info));
            info
        }
    };
    let ffmpeg = ctx.tool(Tool::Ffmpeg)?;
    let encoder = match kit.encoder {
        Some(encoder) => encoder,
        None => {
            let chosen = encoder::choose(&ffmpeg, &mut |command| ctx.output(command))?;
            kit.encoder = Some(chosen);
            chosen
        }
    };
    let fonts_dir = match &kit.fonts {
        Some(dir) => dir.clone(),
        None => {
            let dir = std::path::absolute(ctx.paths().fonts_dir()?)
                .map_err(Error::io(ctx.paths().data_dir()))?;
            fonts::install(&dir)?;
            kit.fonts = Some(dir.clone());
            dir
        }
    };

    let dir = std::path::absolute(ctx.paths().short_dir(id, position))
        .map_err(Error::io(ctx.stream_dir()))?;
    crate::paths::create(dir.clone())?;
    let composition = compose::compose(edit, info.width, info.height);
    let overlays = render::write_overlays(edit, &composition, &dir)?;
    let fonts_arg = render::relative(&dir, &fonts_dir).unwrap_or(fonts_dir);
    let partial = Path::new("short.mp4.part");
    let args = graph::args(
        edit,
        &info.source(),
        &composition,
        &overlays,
        encoder,
        &render::filter_path(&fonts_arg),
        partial,
    );
    let mut command = Command::new(&ffmpeg);
    command.current_dir(&dir).args(&args);
    let total = edit.duration() + edit.end_card.as_ref().map_or(0.0, |card| card.seconds);
    let mut reported: Option<Instant> = None;
    let result = ctx.run_tool_lines(Tool::Ffmpeg, &mut command, |ctx, line| {
        let Some(done) = parse_out_time(line) else {
            return Ok(());
        };
        if reported.is_some_and(|at| at.elapsed() < REPORT_EVERY) {
            return Ok(());
        }
        reported = Some(Instant::now());
        progress(ctx, (done / total.max(0.1)).min(1.0))
    });
    let partial = dir.join(partial);
    if let Err(err) = result {
        let _ = fs::remove_file(&partial);
        return Err(err);
    }
    let video = ctx.paths().short_video_path(id, position);
    fs::rename(&partial, &video).map_err(Error::io(&video))?;
    Ok(encoder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::ChatMessage;
    use crate::pipeline::{Cancel, Env, Pipeline};
    use crate::store::NewShort;
    use crate::tools::Platform;
    use crate::transcript::word;
    use crate::{Paths, Settings, Source, Store, Tools};

    fn ffmpeg_works() -> bool {
        ["ffmpeg", "ffprobe"].iter().all(|tool| {
            Command::new(tool)
                .arg("-version")
                .output()
                .is_ok_and(|o| o.status.success())
        })
    }

    /// A 120 px square logo in magenta.
    fn logo_png() -> Vec<u8> {
        let mut pixmap = tiny_skia::Pixmap::new(120, 120).unwrap();
        pixmap.fill(tiny_skia::Color::from_rgba8(255, 0, 255, 255));
        pixmap.encode_png().unwrap()
    }

    /// The color at `(x, y)` of the frame at `at` seconds of `video`.
    fn pixel(video: &Path, at: f64, (x, y): (u32, u32)) -> [u8; 3] {
        let out = Command::new("ffmpeg")
            .args(["-v", "error", "-ss", &format!("{at}"), "-i"])
            .arg(video)
            .args(["-frames:v", "1", "-vf"])
            .arg(format!("crop=2:2:{x}:{y}"))
            .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"])
            .output()
            .unwrap();
        assert!(
            out.stdout.len() >= 3,
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        [out.stdout[0], out.stdout[1], out.stdout[2]]
    }

    /// Renders a 6 s made-up stream: a test pattern with a moving "camera" box and a tone, with
    /// a logo and an end card.
    #[test]
    #[ignore = "runs ffmpeg for a few seconds"]
    fn renders_a_short_end_to_end() {
        if !ffmpeg_works() {
            eprintln!("skipped: ffmpeg or ffprobe is not on PATH");
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::portable(home.path());
        let store = Store::open_in_memory().unwrap();
        let tools = Tools::with(
            home.path().join("tools"),
            std::env::var_os("PATH"),
            Platform::current(),
        );
        let video = home.path().join("stream.mp4");
        let made = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1280x720:rate=30:duration=8",
            ])
            .args([
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=330:sample_rate=48000:duration=8",
            ])
            .args([
                "-vf",
                "drawbox=x=960:y=20:w=300:h=170:color=white:t=4,\
                 drawbox=x=1000+40*sin(t*3):y=50:w=120:h=110:color=orange:t=fill",
            ])
            .args([
                "-c:v",
                "mpeg4",
                "-q:v",
                "3",
                "-c:a",
                "aac",
                "-shortest",
                "-y",
            ])
            .arg(&video)
            .status()
            .unwrap();
        if !made.success() {
            eprintln!("skipped: this ffmpeg cannot make the test video");
            return;
        }
        let id = store
            .add_stream(&Source::File(video.clone()))
            .unwrap()
            .stream
            .id;
        store
            .sync_shorts(
                id,
                &[NewShort {
                    ranges: vec![(0.5, 3.5), (4.5, 7.5)],
                    score: 8.0,
                    title: "Deneme".into(),
                    description: "Bir deneme.".into(),
                    why: String::new(),
                    chat_message: Some(ChatMessage {
                        offset_s: 1.0,
                        user: "viewer_one".into(),
                        color: Some("#00FF7F".into()),
                        text: "bu çalışıyor mu?".into(),
                        badges: Vec::new(),
                        emotes: Vec::new(),
                    }),
                    model: String::new(),
                    input_tokens: 0,
                    output_tokens: 0,
                    cost_usd: None,
                }],
            )
            .unwrap();
        let segments = vec![
            Segment::from_words(
                vec![word(0.6, 1.0, "evet"), word(1.1, 1.6, "çalışıyor")],
                "tr",
            )
            .unwrap(),
        ];
        let transcript = paths.transcript_path(id);
        fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        transcript::write(&transcript, &segments).unwrap();
        Framing {
            version: framing::VERSION,
            video: Video {
                width: 1280,
                height: 720,
                fps: 30.0,
            },
            layout: framing::Layout::FaceScreen,
            cam: Some(framing::Cam {
                kind: framing::CamKind::Overlay,
                crop: framing::CropBox {
                    x: 960,
                    y: 20,
                    w: 300,
                    h: 170,
                },
                face: framing::CropBox {
                    x: 1040,
                    y: 50,
                    w: 120,
                    h: 110,
                },
            }),
            screen: framing::CropBox {
                x: 160,
                y: 60,
                w: 800,
                h: 600,
            },
            confidence: 1.0,
            samples: 12,
            faces_seen: 12,
        }
        .write(&paths.framing_path(id))
        .unwrap();
        let logo = home.path().join("logo.png");
        fs::write(&logo, logo_png()).unwrap();
        let settings = Settings {
            logo: Some(logo),
            logo_corner: edit::Corner::TopRight,
            end_card: "Takip et".into(),
            end_card_seconds: 1.5,
            ..Settings::default()
        };
        // No face model in this test: the per-short camera check is skipped by giving the
        // edit up front.
        let short = store.shorts(id).unwrap().remove(0);
        let edit = edit::generate(
            &short,
            &video,
            &Framing::read(&paths.framing_path(id)).unwrap(),
            &Seen::default(),
            &segments,
            &settings,
        );
        edit.write(&paths.edit_path(id, short.position)).unwrap();

        let env = Env {
            store: &store,
            paths: &paths,
            tools: &tools,
            settings: &settings,
        };
        let pipeline = Pipeline::new(vec![Box::new(Render::default())]);
        pipeline
            .run_stages(env, id, &Cancel::default(), &mut |_| {})
            .unwrap();
        let out = paths.short_video_path(id, short.position);
        let probe = Command::new("ffprobe")
            .args(["-v", "error", "-show_entries"])
            .args(["stream=codec_name,width,height,r_frame_rate:format=duration"])
            .args(["-of", "default=noprint_wrappers=1"])
            .arg(&out)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&probe.stdout);
        for expected in [
            "codec_name=h264",
            "width=1080",
            "height=1920",
            "r_frame_rate=30/1",
            "codec_name=aac",
        ] {
            assert!(text.contains(expected), "{expected} in {text}");
        }
        let duration: f64 = text
            .lines()
            .find_map(|l| l.strip_prefix("duration="))
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            (duration - 7.5).abs() < 0.2,
            "the end card adds 1.5 s: {duration}"
        );
        let rendered = Rendered::read(&paths.rendered_path(id, short.position)).unwrap();
        assert!(rendered.size > 10_000);

        let logo_at = (1080 - 40 - 60, 40 + 60);
        let [r, g, b] = pixel(&out, 1.0, logo_at);
        assert!(r > 200 && g < 60 && b > 200, "the logo: {r} {g} {b}");
        let [r, g, b] = pixel(&out, 7.0, logo_at);
        assert!(
            r > 200 && g < 60 && b > 200,
            "over the end card too: {r} {g} {b}"
        );
        let [r, g, b] = pixel(&out, 7.0, (60, 1700));
        assert!(
            r < 40 && g < 40 && b < 40,
            "the end card is dark: {r} {g} {b}"
        );

        let before = fs::metadata(&out).unwrap().modified().unwrap();
        pipeline
            .run_stages(env, id, &Cancel::default(), &mut |_| {})
            .unwrap();
        assert_eq!(
            fs::metadata(&out).unwrap().modified().unwrap(),
            before,
            "nothing changed, nothing rendered"
        );
    }

    #[test]
    fn a_reset_writes_the_edit_again_keeping_its_ranges() {
        if !ffmpeg_works() {
            eprintln!("skipped: ffmpeg or ffprobe is not on PATH");
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::portable(home.path());
        let store = Store::open_in_memory().unwrap();
        let tools = Tools::with(
            home.path().join("tools"),
            std::env::var_os("PATH"),
            Platform::current(),
        );
        let video = home.path().join("stream.mp4");
        let made = Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .args(["testsrc=size=320x180:rate=10:duration=8", "-y"])
            .arg(&video)
            .status()
            .unwrap();
        assert!(made.success());
        let id = store
            .add_stream(&Source::File(video.clone()))
            .unwrap()
            .stream
            .id;
        store
            .sync_shorts(
                id,
                &[NewShort {
                    ranges: vec![(1.0, 6.0)],
                    score: 8.0,
                    title: "Deneme".into(),
                    description: String::new(),
                    why: String::new(),
                    chat_message: None,
                    model: String::new(),
                    input_tokens: 0,
                    output_tokens: 0,
                    cost_usd: None,
                }],
            )
            .unwrap();
        paths.stream_dir(id).unwrap();
        let size = Video {
            width: 320,
            height: 180,
            fps: 10.0,
        };
        Framing {
            version: framing::VERSION,
            video: size,
            layout: framing::Layout::Screen,
            cam: None,
            screen: framing::screen_box(size, None),
            confidence: 1.0,
            samples: 12,
            faces_seen: 0,
        }
        .write(&paths.framing_path(id))
        .unwrap();

        let run = |settings: &Settings, reset: bool| {
            let env = Env {
                store: &store,
                paths: &paths,
                tools: &tools,
                settings,
            };
            let stage = Render {
                positions: vec![1],
                edits_only: true,
                reset,
                ..Render::default()
            };
            Pipeline::new(vec![Box::new(stage)])
                .run_stages(env, id, &Cancel::default(), &mut |_| {})
                .unwrap();
        };
        let path = paths.edit_path(id, 1);
        run(&Settings::default(), false);
        let mut edit = Edit::read(&path).unwrap();
        assert_eq!(edit.ranges, [(1.0, 6.0)]);
        assert_eq!(edit.screen.map(|s| (s.w, s.h)), Some((200, 150)));
        edit.ranges = vec![(1.5, 3.0), (4.0, 5.5)];
        edit.hook = Some(edit::Hook {
            text: "bir kanca".into(),
            seconds: 2.0,
        });
        edit.write(&path).unwrap();

        let settings = Settings {
            caption_accent: "#00FF7F".into(),
            end_card: "Takip et".into(),
            ..Settings::default()
        };
        run(&settings, false);
        assert_eq!(Edit::read(&path).unwrap(), edit, "an edit is the user's");

        run(&settings, true);
        let again = Edit::read(&path).unwrap();
        assert_eq!(again.ranges, [(1.5, 3.0), (4.0, 5.5)], "the ranges stay");
        assert_eq!(again.hook, None);
        assert_eq!(again.captions.style.accent, "#00FF7F");
        assert_eq!(again.end_card.map(|c| c.text), Some("Takip et".into()));

        fs::write(&path, "not json").unwrap();
        run(&settings, true);
        assert_eq!(
            Edit::read(&path).unwrap().ranges,
            [(1.0, 6.0)],
            "from the short"
        );
    }
}

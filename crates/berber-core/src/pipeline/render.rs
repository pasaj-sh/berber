use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use super::audio::parse_out_time;
use super::framing::{Probe, color_frame, load_faces, probe};
use super::{REPORT_EVERY, Stage, StageContext};
use crate::framing::{self, Faces, Framing, Video};
use crate::platform::require_file;
use crate::render::captions::Stitch;
use crate::render::encoder::{self, Encoder};
use crate::render::{self, Edit, Rendered, compose, edit, fonts, graph};
use crate::store::{Short, ShortStatus};
use crate::transcript::{self, Segment};
use crate::{Error, Result, Tool};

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
            if !edit_path.is_file() {
                let edit = generate(ctx, &mut kit, short, &framing)?;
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
                ctx.progress((k + 1) as f64 / n, None)?;
                continue;
            }
            let label = format!("short {} of {}", k + 1, shorts.len());
            let started = Instant::now();
            let encoder = make(ctx, &mut kit, &edit, short.position, |ctx, done| {
                ctx.progress((k as f64 + done) / n, Some(&label))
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
    let segments = segments(ctx, kit).to_vec();
    Ok(edit::generate(
        short,
        &source,
        found,
        full_cam,
        &segments,
        ctx.settings(),
    ))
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

    /// Renders a 6 s made-up stream: a test pattern with a moving "camera" box and a tone.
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
        // No face model in this test: the per-short camera check is skipped by giving the
        // edit up front.
        let short = store.shorts(id).unwrap().remove(0);
        let edit = edit::generate(
            &short,
            &video,
            &Framing::read(&paths.framing_path(id)).unwrap(),
            None,
            &segments,
            &Settings::default(),
        );
        edit.write(&paths.edit_path(id, short.position)).unwrap();

        let settings = Settings::default();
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
        assert!((duration - 6.0).abs() < 0.2, "{duration}");
        let rendered = Rendered::read(&paths.rendered_path(id, short.position)).unwrap();
        assert!(rendered.size > 10_000);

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
}

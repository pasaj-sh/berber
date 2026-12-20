use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::ask::{self, Connect, Spend};
use super::framing::jpeg_frame;
use super::{Stage, StageContext};
use crate::framing::{Cam, Framing, Layout, Video};
use crate::llm::{Effort, Image, Llm, Request, Structured, schema_for};
use crate::moments::cut::{self, Ranges};
use crate::moments::parts::{self, Parts};
use crate::moments::{self, Word};
use crate::profile::LAYOUT_INSTRUCTION;
use crate::render::captions::Stitch;
use crate::settings::{LlmModel, Profile};
use crate::store::{Short, ShortStatus};
use crate::{Error, Result, transcript};

/// Where in the short the frames shown are taken.
const FRAMES_AT: [f64; 3] = [0.15, 0.5, 0.85];
const FRAME_WIDTH: u32 = 768;
/// How much of what is said is shown.
const SAID_WORDS: usize = 250;

/// Chooses each short's layout with a quick look at three of its frames, among the layouts
/// the stream's framing allows. Asked apart from cutting, with the cheaper model, so neither
/// answer is paid for again when only the other changes. Kept in `layout.parts`.
pub struct Layouts {
    connect: Connect,
}

impl Default for Layouts {
    fn default() -> Self {
        Self::new(ask::connect_from_settings())
    }
}

impl Layouts {
    pub fn new(connect: Connect) -> Self {
        Self { connect }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
pub struct LayoutPick {
    pub layout: Layout,
    /// One sentence
    pub reason: String,
}

impl Structured for LayoutPick {}

/// What came of one short, as kept in `layout.parts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct LayoutPart {
    ranges: Ranges,
    /// `None` when Claude gave no usable answer; the stream's own layout is used.
    layout: Option<Layout>,
    reason: Option<String>,
    spend: Spend,
}

#[derive(Serialize)]
struct Recipe<'a> {
    profile: Profile,
    model: LlmModel,
    prompts: String,
    language: &'a str,
    layouts: &'a [Layout],
    cam: Option<Cam>,
    transcript: &'a str,
}

struct Question {
    short: usize,
    context: String,
    frames: Vec<Image>,
}

impl Stage for Layouts {
    fn name(&self) -> &'static str {
        "layout"
    }

    fn run(&self, ctx: &mut StageContext) -> Result<()> {
        let id = ctx.stream().id;
        let settings = ctx.settings().clone();
        let paths = ctx.paths().clone();
        let framing_path = paths.framing_path(id);
        if !framing_path.is_file() {
            return Err(Error::MissingFile(framing_path));
        }
        let framing = Framing::read(&framing_path)?;
        let shorts: Vec<Short> = ctx
            .store()
            .shorts(id)?
            .into_iter()
            .filter(|s| matches!(s.status, ShortStatus::Pending | ShortStatus::Approved))
            .collect();
        let layouts = framing.layouts(settings.profile);
        if let [only] = layouts[..] {
            for short in &shorts {
                ctx.store().set_short_layout(short.id, only, None)?;
            }
            let summary = format!("{only} is the only layout this stream allows");
            return ctx.progress(1.0, Some(&summary));
        }
        if shorts.is_empty() {
            return ctx.progress(1.0, None);
        }

        let segments = transcript::read(&paths.transcript_path(id)).unwrap_or_default();
        let meta = transcript::read_meta(&paths.transcript_meta_path(id)).ok();
        let language = moments::stream_language(meta.as_ref(), &settings);
        let words = moments::words(&segments);
        let spec = settings.profile.spec();
        let system = spec.layout_system(&language, &layouts);
        let model = settings.llm_find_model;
        let recipe = Recipe {
            profile: settings.profile,
            model,
            prompts: parts::fingerprint(&[
                &system,
                LAYOUT_INSTRUCTION,
                &schema_for::<LayoutPick>().to_string(),
            ]),
            language: &language,
            layouts: &layouts,
            cam: framing.cam,
            transcript: meta.as_ref().map_or("", |m| m.created_at.as_str()),
        };
        let parts = Parts::open(&paths.layout_parts_dir(id), &recipe)?;
        let key = |ranges: &Ranges| {
            let ranges = serde_json::to_string(ranges).expect("numbers serialize");
            parts::fingerprint(&[&ranges])
        };

        let mut found: Vec<Option<LayoutPart>> =
            shorts.iter().map(|s| parts.get(&key(&s.ranges))).collect();
        let todo: Vec<usize> = (0..shorts.len()).filter(|&i| found[i].is_none()).collect();
        if !todo.is_empty() {
            let video = paths.video_path(ctx.stream());
            let mut questions = Vec::with_capacity(todo.len());
            for (k, &index) in todo.iter().enumerate() {
                ctx.check_cancelled()?;
                let short = &shorts[index];
                let stitch = Stitch::new(&short.ranges);
                let mut frames = Vec::new();
                for share in FRAMES_AT {
                    if let Some(at) = stitch.to_source(stitch.duration() * share)
                        && let Some(image) =
                            Image::from_bytes(jpeg_frame(ctx, &video, at, FRAME_WIDTH)?)
                    {
                        frames.push(image);
                    }
                }
                questions.push(Question {
                    short: index,
                    context: context(short, &words, &framing),
                    frames,
                });
                let message = format!("{} of {} shorts looked at", k + 1, todo.len());
                ctx.progress(0.3 * (k + 1) as f64 / todo.len() as f64, Some(&message))?;
            }
            let llm = (self.connect)(&settings, model)?.with_cancel(ctx.cancel_flag());
            let fallback = framing.default_layout(settings.profile);
            let mut asked = 0;
            ask::in_parallel(
                ctx,
                &questions,
                |question| {
                    let short = &shorts[question.short];
                    choose(&llm, &system, question, &short.ranges, &layouts, fallback)
                },
                |ctx, at, part| {
                    let index = questions[at].short;
                    parts.save(&key(&part.ranges), &part)?;
                    found[index] = Some(part);
                    asked += 1;
                    let message = format!("{asked} of {} shorts chosen", questions.len());
                    ctx.progress(
                        0.3 + 0.7 * asked as f64 / questions.len() as f64,
                        Some(&message),
                    )
                },
            )?;
        }

        let mut spend = Spend::default();
        let mut counts: Vec<(Layout, usize)> = Vec::new();
        for (short, part) in shorts.iter().zip(&found) {
            let Some(part) = part else { continue };
            spend.add(part.spend);
            let Some(layout) = part.layout else { continue };
            ctx.store()
                .set_short_layout(short.id, layout, part.reason.as_deref())?;
            match counts.iter_mut().find(|(l, _)| *l == layout) {
                Some((_, n)) => *n += 1,
                None => counts.push((layout, 1)),
            }
        }
        ask::record_usage(&paths.usage_path(id), self.name(), spend)?;
        let counts: Vec<String> = counts.iter().map(|(l, n)| format!("{n} {l}")).collect();
        let summary = format!("{}; {}", counts.join(", "), spend.summary());
        ctx.progress(1.0, Some(&summary))
    }
}

/// The answer when the stream allows it, otherwise `fallback`.
fn constrained(answer: Layout, layouts: &[Layout], fallback: Layout) -> Layout {
    if layouts.contains(&answer) {
        answer
    } else {
        fallback
    }
}

fn choose(
    llm: &Llm,
    system: &str,
    question: &Question,
    ranges: &Ranges,
    layouts: &[Layout],
    fallback: Layout,
) -> Result<LayoutPart> {
    let mut part = LayoutPart {
        ranges: ranges.clone(),
        layout: None,
        reason: None,
        spend: Spend::default(),
    };
    let mut request = Request::<LayoutPick>::new(system, LAYOUT_INSTRUCTION)
        .context(question.context.clone())
        .effort(Effort::Low)
        .max_tokens(2_000);
    for frame in &question.frames {
        request = request.image(frame.clone());
    }
    let Some(answer) = ask::soft(llm.ask(&request))? else {
        return Ok(part);
    };
    part.spend = Spend::of(&answer);
    part.layout = Some(constrained(answer.value.layout, layouts, fallback));
    part.reason = Some(answer.value.reason.trim().to_string());
    Ok(part)
}

/// The short's title, where the camera is, and what is said.
fn context(short: &Short, words: &[Word], framing: &Framing) -> String {
    let said: Vec<&str> = words
        .iter()
        .filter(|w| {
            short
                .ranges
                .iter()
                .any(|&(x, y)| w.start >= x && w.end <= y)
        })
        .take(SAID_WORDS)
        .map(|w| w.text.as_str())
        .collect();
    let camera = match framing.cam {
        Some(cam) => describe_cam(&cam, framing.video),
        None => "none found".into(),
    };
    format!(
        "SHORT: {}\nLENGTH: {:.0} s\nCAMERA: {camera}\n\nWHAT THE STREAMER SAYS:\n{}",
        short.title.as_deref().unwrap_or(""),
        cut::duration(&short.ranges),
        said.join(" ")
    )
}

fn describe_cam(cam: &Cam, video: Video) -> String {
    let (cx, cy) = cam.crop.center();
    let across = match cx / f64::from(video.width) {
        x if x < 1.0 / 3.0 => "left",
        x if x > 2.0 / 3.0 => "right",
        _ => "center",
    };
    let down = match cy / f64::from(video.height) {
        y if y < 1.0 / 3.0 => "top",
        y if y > 2.0 / 3.0 => "bottom",
        _ => "middle",
    };
    let c = cam.crop;
    format!(
        "the box from ({}, {}) to ({}, {}) of the {}x{} picture, {down} {across}",
        c.x,
        c.y,
        c.x + c.w,
        c.y + c.h,
        video.width,
        video.height
    )
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::sync::{Arc, Mutex};

    use serde_json::json;

    use super::*;
    use crate::framing::{CamKind, CropBox, VERSION};
    use crate::llm::{Prompt, Provider, Reply, Usage};
    use crate::pipeline::{Cancel, Env, Pipeline};
    use crate::settings::{Llm as LlmKind, Settings};
    use crate::store::NewShort;
    use crate::tools::Platform;
    use crate::{Paths, Source, Store, Tools};

    #[test]
    fn answers_are_read_and_kept_to_what_the_stream_allows() {
        let pick: LayoutPick = crate::llm::parse(json!({
            "layout": "face", "reason": "Ekranda konuyla ilgili bir şey yok."
        }))
        .unwrap();
        assert_eq!(pick.layout, Layout::Face);
        assert!(crate::llm::parse::<LayoutPick>(json!({"layout": "split", "reason": ""})).is_err());
        assert!(crate::llm::parse::<LayoutPick>(json!({"reason": "x"})).is_err());

        let schema = schema_for::<LayoutPick>().to_string();
        for name in Layout::NAMES {
            assert!(schema.contains(&format!("\"{name}\"")), "{schema}");
        }

        let allowed = [Layout::FaceScreen, Layout::Face, Layout::Screen];
        assert_eq!(
            constrained(Layout::Face, &allowed, Layout::FaceScreen),
            Layout::Face
        );
        assert_eq!(
            constrained(Layout::Game, &allowed, Layout::FaceScreen),
            Layout::FaceScreen
        );
        assert_eq!(
            constrained(Layout::Face, &[Layout::Screen], Layout::Screen),
            Layout::Screen
        );
    }

    fn cam() -> Cam {
        Cam {
            kind: CamKind::Overlay,
            crop: CropBox {
                x: 240,
                y: 10,
                w: 64,
                h: 36,
            },
            face: CropBox {
                x: 260,
                y: 16,
                w: 20,
                h: 24,
            },
        }
    }

    fn framing(cam: Option<Cam>) -> Framing {
        let video = Video {
            width: 320,
            height: 180,
            fps: 10.0,
        };
        Framing {
            version: VERSION,
            video,
            layout: if cam.is_some() {
                Layout::FaceScreen
            } else {
                Layout::Screen
            },
            screen: crate::framing::screen_box(video, cam.as_ref()),
            cam,
            confidence: 1.0,
            samples: 12,
            faces_seen: 12,
        }
    }

    #[test]
    fn the_context_says_where_the_camera_is_and_what_is_said() {
        let short = crate::render::edit::tests::short(vec![(100.0, 101.0), (130.0, 131.0)]);
        let words = moments::words(&crate::render::edit::tests::segments());
        let text = context(&short, &words, &framing(Some(cam())));
        assert!(
            text.starts_with("SHORT: Bir başlık\nLENGTH: 2 s\n"),
            "{text}"
        );
        assert!(
            text.contains(
                "CAMERA: the box from (240, 10) to (304, 46) of the 320x180 picture, top right"
            ),
            "{text}"
        );
        assert!(text.ends_with("Şimdi bakalım Tamam"), "{text}");
        assert!(context(&short, &words, &framing(None)).contains("CAMERA: none found"));
    }

    type Calls = Arc<Mutex<Vec<(LlmModel, String, usize)>>>;

    struct Scripted {
        model: LlmModel,
        calls: Calls,
    }

    impl Provider for Scripted {
        fn kind(&self) -> LlmKind {
            LlmKind::ApiKey
        }

        fn model(&self) -> LlmModel {
            self.model
        }

        fn send(&self, prompt: Prompt<'_>, _: &Cancel) -> Result<Reply> {
            let context = prompt.context.join("\n");
            self.calls.lock().unwrap().push((
                self.model,
                prompt.system.to_string(),
                prompt.images.len(),
            ));
            let json = if context.contains("SHORT: talk") {
                json!({"layout": "face", "reason": "Ekran konuyla ilgisiz."})
            } else {
                json!({"layout": "game", "reason": "Oyun var."})
            };
            Ok(Reply {
                json,
                usage: Usage {
                    input_tokens: 500,
                    output_tokens: 20,
                    ..Usage::default()
                },
                model: self.model.to_string(),
                stop_reason: "end_turn".into(),
                cost_usd: None,
            })
        }
    }

    #[test]
    fn each_short_gets_a_layout_asked_once() {
        let have = |tool: &str| {
            Command::new(tool)
                .arg("-version")
                .output()
                .is_ok_and(|o| o.status.success())
        };
        if !have("ffmpeg") {
            eprintln!("skipped: ffmpeg is not on PATH");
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
            .args(["testsrc=size=320x180:rate=10:duration=6", "-y"])
            .arg(&video)
            .status()
            .unwrap();
        assert!(made.success());
        let id = store
            .add_stream(&Source::File(video.clone()))
            .unwrap()
            .stream
            .id;
        let new = |ranges: Ranges, title: &str| NewShort {
            ranges,
            score: 8.0,
            title: title.into(),
            description: String::new(),
            why: String::new(),
            chat_message: None,
            model: String::new(),
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: None,
        };
        store
            .sync_shorts(
                id,
                &[new(vec![(0.5, 2.5)], "talk"), new(vec![(3.0, 5.5)], "code")],
            )
            .unwrap();
        paths.stream_dir(id).unwrap();
        framing(Some(cam())).write(&paths.framing_path(id)).unwrap();

        let calls: Calls = Arc::default();
        let connect: Connect = {
            let calls = calls.clone();
            Arc::new(move |_, model| {
                Ok(Llm::new(Box::new(Scripted {
                    model,
                    calls: calls.clone(),
                })))
            })
        };
        let mut settings = Settings::default();
        let run = |settings: &Settings| {
            let env = Env {
                store: &store,
                paths: &paths,
                tools: &tools,
                settings,
            };
            Pipeline::new(vec![Box::new(Layouts::new(connect.clone()))])
                .run_stages(env, id, &Cancel::default(), &mut |_| {})
                .unwrap();
        };
        run(&settings);
        let layouts = |store: &Store| -> Vec<Option<Layout>> {
            store.shorts(id).unwrap().iter().map(|s| s.layout).collect()
        };
        assert_eq!(
            layouts(&store),
            [Some(Layout::Face), Some(Layout::FaceScreen)],
            "a game layout is not offered outside gaming"
        );
        let shorts = store.shorts(id).unwrap();
        assert_eq!(
            shorts[0].layout_why.as_deref(),
            Some("Ekran konuyla ilgisiz.")
        );
        {
            let calls = calls.lock().unwrap();
            assert_eq!(calls.len(), 2);
            let (model, system, images) = &calls[0];
            assert_eq!(*model, LlmModel::Haiku5_5, "the cheaper model");
            assert_eq!(*images, 3);
            assert!(system.contains("- face_screen:") && !system.contains("- game:"));
        }
        let usage = ask::read_usage(&paths.usage_path(id));
        assert_eq!(usage["layout"].calls, 2);

        calls.lock().unwrap().clear();
        run(&settings);
        assert!(calls.lock().unwrap().is_empty(), "answers are kept");

        settings.profile = Profile::Gaming;
        run(&settings);
        assert_eq!(calls.lock().unwrap().len(), 2, "another profile asks again");
        assert_eq!(layouts(&store), [Some(Layout::Face), Some(Layout::Game)]);

        calls.lock().unwrap().clear();
        framing(None).write(&paths.framing_path(id)).unwrap();
        run(&settings);
        assert!(calls.lock().unwrap().is_empty(), "nothing to choose from");
        assert_eq!(layouts(&store), [Some(Layout::Screen); 2]);
    }
}

//! The one ffmpeg run that makes a short: the ranges cut and joined, the picture laid out,
//! overlays and text burned in, the sound evened out, then encoded.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::compose::{self, Composition, HEIGHT, Placed, ROUND_CAM, ROUND_RING, WIDTH};
use super::edit::{Corner, Edit};
use super::encoder::Encoder;
use crate::framing::CropBox;

pub const ASS_FILE: &str = "captions.ass";
pub const BUBBLE_FILE: &str = "bubble.png";
pub const MASK_FILE: &str = "round-mask.png";
pub const RIM_FILE: &str = "round-rim.png";

/// Each part fades its sound in and out this fast, so a cut does not click.
const AUDIO_FADE_S: f64 = 0.02;
/// loudnorm gets the timestamps of its first three seconds wrong after a concat, whose time base
/// is not the sample rate, so they are counted again from the samples.
const LOUDNESS: &str = "loudnorm=I=-14:TP=-1.5:LRA=11,asetpts=N/SR/TB";
pub const LOGO_W: u32 = 200;
pub const LOGO_MARGIN: u32 = 40;
const END_CARD_COLOR: &str = "0x111114";

/// What the render needs to know about the video beyond the edit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SourceInfo {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub has_audio: bool,
}

/// The files laid over the video, next to the edit in the short's folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Overlays {
    /// The chat bubble's size, when there is one.
    pub bubble: Option<(u32, u32)>,
    pub logo: Option<PathBuf>,
}

/// Frames per second of the short: the source's own up to 60, else 30.
pub fn output_fps(fps: f64) -> u32 {
    if fps.is_finite() && fps > 1.0 && fps <= 60.5 {
        fps.round() as u32
    } else {
        30
    }
}

fn crop(c: CropBox) -> String {
    format!("crop={}:{}:{}:{}", c.w, c.h, c.x, c.y)
}

struct Graph {
    chains: Vec<String>,
    next: usize,
}

impl Graph {
    fn label(&mut self) -> String {
        self.next += 1;
        format!("[t{}]", self.next)
    }

    fn add(&mut self, chain: String) {
        self.chains.push(chain);
    }
}

fn placed(input: &str, part: &Placed) -> String {
    let sharpen = if part.camera { ",unsharp=5:5:0.7" } else { "" };
    format!(
        "{input}{},scale={}:{}:flags=lanczos{sharpen}",
        crop(part.crop),
        part.w,
        part.h
    )
}

/// Where the round camera's mask and rim come from: the inputs themselves, or copies of them.
enum Round {
    Inputs(usize, usize),
    Labels(String, String),
}

/// One composition drawn from the stream `head` ends in; returns the picture's label.
fn picture(
    graph: &mut Graph,
    head: String,
    copy: &str,
    composition: &Composition,
    sources: Round,
) -> String {
    let uses = usize::from(composition.background.is_some())
        + composition.parts.len()
        + usize::from(composition.round.is_some());
    let copies: Vec<String> = (0..uses).map(|i| format!("[{copy}{i}]")).collect();
    graph.add(format!("{head},split={uses}{}", copies.join("")));
    let mut copies = copies.into_iter();
    let mut take = || copies.next().expect("one copy per use");

    // `hue` rather than `eq`, which only GPL builds of ffmpeg have; b=-4.2 is eq's
    // brightness=-0.42.
    let mut base = graph.label();
    let mut parts = composition.parts.iter();
    match composition.background {
        Some(background) => graph.add(format!(
            "{}{},scale={}:{}:force_original_aspect_ratio=increase,crop={}:{},\
             gblur=sigma=40:steps=3,hue=s=0.8:b=-4.2,scale={WIDTH}:{HEIGHT}{base}",
            take(),
            crop(background),
            WIDTH / 4,
            HEIGHT / 4,
            WIDTH / 4,
            HEIGHT / 4,
        )),
        None => {
            let first = parts.next().expect("a composition has parts");
            graph.add(format!("{}{base}", placed(&take(), first)));
        }
    }
    for part in parts {
        let label = graph.label();
        graph.add(format!("{}{label}", placed(&take(), part)));
        overlay(graph, &mut base, label, format!("{}:{}", part.x, part.y));
    }

    if let Some(round) = &composition.round {
        let cam = graph.label();
        graph.add(format!("{}{cam}", placed(&take(), round)));
        let cut = graph.label();
        let ring = (round.w + 2 * ROUND_RING, round.h + 2 * ROUND_RING);
        let rim = match sources {
            Round::Inputs(mask, rim) => {
                graph.add(format!(
                    "[{mask}:v]format=gray,scale={}:{}[m{mask}];{cam}[m{mask}]alphamerge{cut}",
                    round.w, round.h
                ));
                format!("[{rim}:v]")
            }
            Round::Labels(mask, rim) => {
                let scaled = graph.label();
                graph.add(format!(
                    "{mask}scale={}:{}{scaled};{cam}{scaled}alphamerge{cut}",
                    round.w, round.h
                ));
                rim
            }
        };
        let rim = if round.w == ROUND_CAM {
            rim
        } else {
            let scaled = graph.label();
            graph.add(format!("{rim}scale={}:{}{scaled}", ring.0, ring.1));
            scaled
        };
        overlay(
            graph,
            &mut base,
            rim,
            format!("{}:{}", round.x - ROUND_RING, round.y - ROUND_RING),
        );
        overlay(graph, &mut base, cut, format!("{}:{}", round.x, round.y));
    }
    base
}

fn overlay(graph: &mut Graph, base: &mut String, top: String, at: String) {
    let out = graph.label();
    graph.add(format!("{base}{top}overlay={at}{out}"));
    *base = out;
}

/// The filter graph. Inputs are numbered as [`inputs`] lays them out.
pub fn filter(
    edit: &Edit,
    source: &SourceInfo,
    composition: &Composition,
    overlays: &Overlays,
    encoder: &Encoder,
    fonts_dir: &str,
) -> String {
    let fps = output_fps(source.fps);
    let n = edit.ranges.len();
    let mut graph = Graph {
        chains: Vec::new(),
        next: 0,
    };

    let mut joined = String::new();
    for (i, (start, end)) in edit.ranges.iter().enumerate() {
        joined.push_str(&format!("[{i}:v]"));
        if source.has_audio {
            let fade_out = (end - start - AUDIO_FADE_S).max(0.0);
            graph.add(format!(
                "[{i}:a]afade=t=in:d={AUDIO_FADE_S},afade=t=out:st={fade_out:.3}:d={AUDIO_FADE_S}[a{i}]"
            ));
            joined.push_str(&format!("[a{i}]"));
        }
    }
    let audio = usize::from(source.has_audio);
    let audio_out = if source.has_audio { "[ca]" } else { "" };
    graph.add(format!("{joined}concat=n={n}:v=1:a={audio}[cv]{audio_out}"));

    let mut input = n;
    if overlays.bubble.is_some() {
        input += 1;
    }
    let looks = if edit.sections.is_empty() {
        vec![(0.0, composition.clone())]
    } else {
        compose::looks(edit, source.width, source.height)
    };
    let rounds = looks.iter().filter(|(_, c)| c.round.is_some()).count();
    let (mask, rim) = (input, input + 1);
    if rounds > 0 {
        input += 2;
    }
    let mut base = if looks.len() == 1 {
        picture(
            &mut graph,
            format!("[cv]fps={fps},setsar=1"),
            "c",
            composition,
            Round::Inputs(mask, rim),
        )
    } else {
        let k = looks.len();
        let streams: String = (0..k).map(|i| format!("[v{i}]")).collect();
        graph.add(format!("[cv]fps={fps},setsar=1,split={k}{streams}"));
        if rounds > 0 {
            let masks: String = (0..rounds).map(|i| format!("[mk{i}]")).collect();
            let rims: String = (0..rounds).map(|i| format!("[rk{i}]")).collect();
            graph.add(format!("[{mask}:v]format=gray,split={rounds}{masks}"));
            graph.add(format!("[{rim}:v]split={rounds}{rims}"));
        }
        let mut pictures = String::new();
        let mut round = 0;
        for (i, (at, look)) in looks.iter().enumerate() {
            let end = looks
                .get(i + 1)
                .map(|(next, _)| format!(":end={next:.3}"))
                .unwrap_or_default();
            let labels = Round::Labels(format!("[mk{round}]"), format!("[rk{round}]"));
            if look.round.is_some() {
                round += 1;
            }
            let drawn = picture(
                &mut graph,
                format!("[v{i}]trim=start={at:.3}{end},setpts=PTS-STARTPTS"),
                &format!("c{i}_"),
                look,
                labels,
            );
            graph.add(format!("{drawn}setsar=1[p{i}]"));
            pictures.push_str(&format!("[p{i}]"));
        }
        let out = graph.label();
        graph.add(format!("{pictures}concat=n={k}:v=1:a=0{out}"));
        out
    };
    let composition = &looks[edit.look_index(edit.chat.as_ref().map_or(0.0, |c| c.at))].1;

    if let (Some((w, h)), Some(chat)) = (overlays.bubble, &edit.chat) {
        let bubble = graph.label();
        let fade_out = (chat.seconds - 0.4).max(0.0);
        graph.add(format!(
            "[{n}:v]format=rgba,fade=t=in:st=0:d=0.25:alpha=1,fade=t=out:st={fade_out:.2}:d=0.4:alpha=1,\
             setpts=PTS-STARTPTS+{:.3}/TB{bubble}",
            chat.at.max(0.0)
        ));
        overlay(
            &mut graph,
            &mut base,
            bubble,
            format!(
                "x={}:y={}:eof_action=pass",
                (WIDTH - w.min(WIDTH)) / 2,
                composition.bubble.y(h)
            ),
        );
    }

    if let Some(card) = &edit.end_card {
        let out = graph.label();
        graph.add(format!(
            "{base}tpad=stop_mode=add:stop_duration={:.3}:color={END_CARD_COLOR}{out}",
            card.seconds
        ));
        base = out;
    }

    let out = graph.label();
    graph.add(format!(
        "{base}ass=filename={ASS_FILE}:fontsdir={fonts_dir}{out}"
    ));
    base = out;

    if overlays.logo.is_some() {
        let corner = edit.logo.as_ref().map_or(Corner::TopRight, |l| l.corner);
        let (x, y) = match corner {
            Corner::TopLeft => (format!("{LOGO_MARGIN}"), format!("{LOGO_MARGIN}")),
            Corner::TopRight => (
                format!("main_w-overlay_w-{LOGO_MARGIN}"),
                format!("{LOGO_MARGIN}"),
            ),
            Corner::BottomLeft => (
                format!("{LOGO_MARGIN}"),
                format!("main_h-overlay_h-{LOGO_MARGIN}"),
            ),
            Corner::BottomRight => (
                format!("main_w-overlay_w-{LOGO_MARGIN}"),
                format!("main_h-overlay_h-{LOGO_MARGIN}"),
            ),
        };
        let logo = graph.label();
        graph.add(format!("[{input}:v]scale={LOGO_W}:-1{logo}"));
        overlay(&mut graph, &mut base, logo, format!("x={x}:y={y}"));
    }
    graph.add(format!("{base}{}[v]", encoder.pixel_format_filter()));

    let pad = edit
        .end_card
        .as_ref()
        .map(|card| format!(",apad=pad_dur={:.3}", card.seconds))
        .unwrap_or_default();
    if source.has_audio {
        graph.add(format!("[ca]{LOUDNESS},aresample=48000{pad}[a]"));
    } else {
        graph.add(format!(
            "anullsrc=r=48000:cl=stereo,atrim=duration={:.3}{pad}[a]",
            edit.duration()
        ));
    }
    graph.chains.join(";")
}

/// The input options: each range of the source, then the bubble, the round camera's mask and
/// rim, and the logo, those there are.
pub fn inputs(
    edit: &Edit,
    source: &SourceInfo,
    composition: &Composition,
    overlays: &Overlays,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    for (start, end) in &edit.ranges {
        for item in [
            "-ss",
            &format!("{start:.3}"),
            "-t",
            &format!("{:.3}", end - start),
            "-i",
        ] {
            args.push(item.into());
        }
        args.push(edit.source.clone().into());
    }
    let mut push = |items: &[&str]| args.extend(items.iter().map(OsString::from));
    if let (Some(_), Some(chat)) = (overlays.bubble, &edit.chat) {
        let fps = output_fps(source.fps).to_string();
        let seconds = format!("{:.3}", chat.seconds);
        push(&[
            "-loop",
            "1",
            "-framerate",
            &fps,
            "-t",
            &seconds,
            "-i",
            BUBBLE_FILE,
        ]);
    }
    let round = if edit.sections.is_empty() {
        composition.round.is_some()
    } else {
        compose::looks(edit, source.width, source.height)
            .iter()
            .any(|(_, c)| c.round.is_some())
    };
    if round {
        push(&["-i", MASK_FILE, "-i", RIM_FILE]);
    }
    if let Some(logo) = &overlays.logo {
        args.push("-i".into());
        args.push(logo.clone().into());
    }
    args
}

/// Everything after `ffmpeg`, writing the short to `output`.
pub fn args(
    edit: &Edit,
    source: &SourceInfo,
    composition: &Composition,
    overlays: &Overlays,
    encoder: &Encoder,
    fonts_dir: &str,
    output: &Path,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostats",
        "-progress",
        "pipe:1",
        "-y",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    args.extend(encoder.input_args().into_iter().map(OsString::from));
    args.extend(inputs(edit, source, composition, overlays));
    args.push("-filter_complex".into());
    args.push(filter(edit, source, composition, overlays, encoder, fonts_dir).into());
    for item in ["-map", "[v]", "-map", "[a]"] {
        args.push(item.into());
    }
    args.extend(encoder.output_args().into_iter().map(OsString::from));
    for item in [
        "-c:a",
        "aac",
        "-b:a",
        "192k",
        "-ar",
        "48000",
        "-ac",
        "2",
        "-movflags",
        "+faststart",
        "-f",
        "mp4",
    ] {
        args.push(item.into());
    }
    args.push(output.into());
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framing::Layout;
    use crate::render::compose::compose;
    use crate::render::edit::tests::{framing, overlay, segments, short};
    use crate::render::edit::{EndCard, Logo, Look, Placement, Section, Seen, Spot, generate};
    use crate::render::encoder::PREFERENCE;
    use crate::settings::Settings;

    const SOURCE: SourceInfo = SourceInfo {
        width: 1920,
        height: 1080,
        fps: 60.0,
        has_audio: true,
    };

    fn x264() -> &'static Encoder {
        PREFERENCE.iter().find(|e| e.name == "libx264").unwrap()
    }

    fn edit(layout: Layout) -> Edit {
        let mut edit = generate(
            &short(vec![(100.0, 110.0), (130.0, 140.5)]),
            Path::new("/videos/my vod.mp4"),
            &framing(Layout::FaceScreen, Some(overlay())),
            &Seen::default(),
            &segments(),
            &Settings::default(),
        );
        edit.layout = layout;
        edit
    }

    fn chains(filter: &str) -> Vec<&str> {
        filter.split(';').collect()
    }

    #[test]
    fn camera_over_screen() {
        let edit = edit(Layout::FaceScreen);
        let composition = compose(&edit, 1920, 1080);
        let overlays = Overlays {
            bubble: Some((960, 300)),
            logo: None,
        };
        let filter = filter(
            &edit,
            &SOURCE,
            &composition,
            &overlays,
            x264(),
            "../../../../fonts",
        );
        assert_eq!(
            chains(&filter),
            [
                "[0:a]afade=t=in:d=0.02,afade=t=out:st=9.980:d=0.02[a0]",
                "[1:a]afade=t=in:d=0.02,afade=t=out:st=10.480:d=0.02[a1]",
                "[0:v][a0][1:v][a1]concat=n=2:v=1:a=1[cv][ca]",
                "[cv]fps=60,setsar=1,split=3[c0][c1][c2]",
                "[c0]crop=390:220:1500:40,scale=270:480:force_original_aspect_ratio=increase,crop=270:480,\
                 gblur=sigma=40:steps=3,hue=s=0.8:b=-4.2,scale=1080:1920[t1]",
                "[c1]crop=390:220:1500:40,scale=1080:610:flags=lanczos,unsharp=5:5:0.7[t2]",
                "[t1][t2]overlay=0:148[t3]",
                "[c2]crop=1200:900:300:90,scale=1080:810:flags=lanczos[t4]",
                "[t3][t4]overlay=0:998[t5]",
                "[2:v]format=rgba,fade=t=in:st=0:d=0.25:alpha=1,fade=t=out:st=3.60:d=0.4:alpha=1,\
                 setpts=PTS-STARTPTS+0.000/TB[t6]",
                "[t5][t6]overlay=x=60:y=1022:eof_action=pass[t7]",
                "[t7]ass=filename=captions.ass:fontsdir=../../../../fonts[t8]",
                "[t8]format=yuv420p[v]",
                "[ca]loudnorm=I=-14:TP=-1.5:LRA=11,asetpts=N/SR/TB,aresample=48000[a]",
            ]
        );

        let args: Vec<String> = args(
            &edit,
            &SOURCE,
            &composition,
            &overlays,
            x264(),
            "../../../../fonts",
            Path::new("short.mp4.part"),
        )
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
        let joined = args.join(" ");
        assert!(
            joined.contains(
                "-ss 100.000 -t 10.000 -i /videos/my vod.mp4 -ss 130.000 -t 10.500 -i /videos/my vod.mp4 \
                 -loop 1 -framerate 60 -t 4.000 -i bubble.png -filter_complex"
            ),
            "{joined}"
        );
        assert!(
            joined.ends_with(
                "-map [v] -map [a] -c:v libx264 -preset medium -crf 20 -profile:v high -c:a aac -b:a 192k \
                 -ar 48000 -ac 2 -movflags +faststart -f mp4 short.mp4.part"
            ),
            "{joined}"
        );
        assert!(
            joined.starts_with(
                "-nostdin -hide_banner -loglevel error -nostats -progress pipe:1 -y -ss"
            )
        );
    }

    #[test]
    fn full_camera_with_end_card_and_logo() {
        let mut edit = edit(Layout::Face);
        edit.face = Some(CropBox {
            x: 656,
            y: 0,
            w: 608,
            h: 1080,
        });
        edit.ranges = vec![(100.0, 110.0)];
        edit.chat = None;
        edit.end_card = Some(EndCard {
            text: "Takip et".into(),
            seconds: 2.5,
        });
        edit.logo = Some(Logo {
            path: "/brand/logo.png".into(),
            corner: Corner::BottomLeft,
        });
        let composition = compose(&edit, 1920, 1080);
        let overlays = Overlays {
            bubble: None,
            logo: Some("/brand/logo.png".into()),
        };
        let source = SourceInfo {
            fps: 29.97,
            has_audio: false,
            ..SOURCE
        };
        let vaapi = PREFERENCE.iter().find(|e| e.name == "h264_vaapi").unwrap();
        let filter = filter(&edit, &source, &composition, &overlays, vaapi, "fonts");
        assert_eq!(
            chains(&filter),
            [
                "[0:v]concat=n=1:v=1:a=0[cv]",
                "[cv]fps=30,setsar=1,split=1[c0]",
                "[c0]crop=608:1080:656:0,scale=1080:1920:flags=lanczos,unsharp=5:5:0.7[t1]",
                "[t1]tpad=stop_mode=add:stop_duration=2.500:color=0x111114[t2]",
                "[t2]ass=filename=captions.ass:fontsdir=fonts[t3]",
                "[1:v]scale=200:-1[t4]",
                "[t3][t4]overlay=x=40:y=main_h-overlay_h-40[t5]",
                "[t5]format=nv12,hwupload[v]",
                "anullsrc=r=48000:cl=stereo,atrim=duration=10.000,apad=pad_dur=2.500[a]",
            ]
        );
        let args: Vec<String> = args(
            &edit,
            &source,
            &composition,
            &overlays,
            vaapi,
            "fonts",
            Path::new("o"),
        )
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
        assert_eq!(args[8..10], ["-vaapi_device", "/dev/dri/renderD128"]);
        assert!(
            args.join(" ")
                .contains("-i /videos/my vod.mp4 -i /brand/logo.png")
        );
    }

    #[test]
    fn game_layout_cuts_the_camera_round() {
        let mut edit = edit(Layout::Game);
        edit.screen = Some(CropBox {
            x: 656,
            y: 0,
            w: 608,
            h: 1080,
        });
        edit.face = Some(CropBox {
            x: 1570,
            y: 16,
            w: 220,
            h: 220,
        });
        let composition = compose(&edit, 1920, 1080);
        let overlays = Overlays {
            bubble: Some((960, 200)),
            logo: None,
        };
        let filter = filter(&edit, &SOURCE, &composition, &overlays, x264(), "fonts");
        let chains = chains(&filter);
        assert_eq!(chains[3], "[cv]fps=60,setsar=1,split=2[c0][c1]");
        assert_eq!(
            chains[4],
            "[c0]crop=608:1080:656:0,scale=1080:1920:flags=lanczos[t1]"
        );
        assert_eq!(
            chains[5..9],
            [
                "[c1]crop=220:220:1570:16,scale=340:340:flags=lanczos,unsharp=5:5:0.7[t2]",
                "[3:v]format=gray,scale=340:340[m3]",
                "[t2][m3]alphamerge[t3]",
                "[t1][4:v]overlay=40:150[t4]",
            ]
        );
        assert_eq!(chains[9], "[t4][t3]overlay=48:158[t5]");
        assert!(chains[11].contains("overlay=x=60:y=542"), "{}", chains[11]);
        let inputs: Vec<String> = inputs(&edit, &SOURCE, &composition, &overlays)
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            inputs
                .join(" ")
                .ends_with("-i bubble.png -i round-mask.png -i round-rim.png"),
            "{inputs:?}"
        );
    }

    fn two_looks() -> Edit {
        let mut edit = edit(Layout::FaceScreen);
        edit.sections.push(Section {
            at: 6.0,
            look: Look {
                layout: Layout::Game,
                screen: Some(CropBox {
                    x: 656,
                    y: 0,
                    w: 608,
                    h: 1080,
                }),
                face: Some(CropBox {
                    x: 1500,
                    y: 40,
                    w: 220,
                    h: 220,
                }),
                placement: Placement {
                    camera: Some(Spot {
                        x: 600,
                        y: 1300,
                        w: 300,
                        h: 300,
                    }),
                    screen: None,
                },
            },
        });
        edit
    }

    #[test]
    fn each_look_draws_its_own_stretch() {
        let edit = two_looks();
        let composition = compose(&edit, 1920, 1080);
        let overlays = Overlays {
            bubble: Some((960, 300)),
            logo: None,
        };
        let filter = filter(&edit, &SOURCE, &composition, &overlays, x264(), "fonts");
        let chains = chains(&filter);
        assert_eq!(
            chains[3..7],
            [
                "[cv]fps=60,setsar=1,split=2[v0][v1]",
                "[3:v]format=gray,split=1[mk0]",
                "[4:v]split=1[rk0]",
                "[v0]trim=start=0.000:end=6.000,setpts=PTS-STARTPTS,split=3[c0_0][c0_1][c0_2]",
            ]
        );
        assert_eq!(
            chains[12..23],
            [
                "[t5]setsar=1[p0]",
                "[v1]trim=start=6.000,setpts=PTS-STARTPTS,split=2[c1_0][c1_1]",
                "[c1_0]crop=608:1080:656:0,scale=1080:1920:flags=lanczos[t6]",
                "[c1_1]crop=220:220:1500:40,scale=300:300:flags=lanczos,unsharp=5:5:0.7[t7]",
                "[mk0]scale=300:300[t9]",
                "[t7][t9]alphamerge[t8]",
                "[rk0]scale=316:316[t10]",
                "[t6][t10]overlay=592:1292[t11]",
                "[t11][t8]overlay=600:1300[t12]",
                "[t12]setsar=1[p1]",
                "[p0][p1]concat=n=2:v=1:a=0[t13]",
            ]
        );
        let inputs: Vec<String> = inputs(&edit, &SOURCE, &composition, &overlays)
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            inputs
                .join(" ")
                .ends_with("-i round-mask.png -i round-rim.png")
        );
    }

    #[test]
    fn an_edit_without_looks_draws_as_before() {
        let edit = edit(Layout::FaceScreen);
        let json = serde_json::to_value(&edit).unwrap();
        assert!(json.get("sections").is_none() && json.get("placement").is_none());
        let back: Edit = serde_json::from_value(json).unwrap();
        let composition = compose(&back, 1920, 1080);
        let overlays = Overlays {
            bubble: None,
            logo: None,
        };
        let before = filter(&edit, &SOURCE, &composition, &overlays, x264(), "f");
        assert_eq!(
            filter(&back, &SOURCE, &composition, &overlays, x264(), "f"),
            before
        );
        assert!(!before.contains("trim=") && !before.contains("concat=n=1:v=1:a=0"));
    }

    /// Renders two seconds of a made-up stream, camera over screen and then the game layout,
    /// and checks the picture changes where the second look starts.
    #[test]
    fn renders_two_looks() {
        let ok = |c: &mut std::process::Command| c.output().is_ok_and(|o| o.status.success());
        if !ok(std::process::Command::new("ffmpeg").arg("-version")) {
            eprintln!("skipped: ffmpeg is not on PATH");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("stream.mp4");
        let made = ok(std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg("color=c=blue:size=1920x1080:rate=10:duration=4")
            .args(["-vf", "drawbox=x=1500:y=40:w=390:h=220:color=red:t=fill"])
            .args(["-c:v", "mpeg4", "-q:v", "4", "-y"])
            .arg(&video));
        if !made {
            eprintln!("skipped: this ffmpeg cannot make the test video");
            return;
        }
        let mut edit = two_looks();
        edit.source = video;
        edit.ranges = vec![(0.0, 2.0)];
        edit.sections[0].at = 1.0;
        edit.chat = None;
        edit.captions.cues.clear();
        let source = SourceInfo {
            width: 1920,
            height: 1080,
            fps: 10.0,
            has_audio: false,
        };
        let looks = compose::looks(&edit, 1920, 1080);
        let overlays = crate::render::write_overlays(&edit, &looks, dir.path()).unwrap();
        let encoder = Encoder {
            name: "mpeg4",
            args: &["-q:v", "4"],
            device: None,
        };
        let out = dir.path().join("short.mp4");
        let fonts = dir.path().to_string_lossy().into_owned();
        let status = std::process::Command::new("ffmpeg")
            .current_dir(dir.path())
            .args(args(
                &edit,
                &source,
                &looks[0].1,
                &overlays,
                &encoder,
                &fonts,
                &out,
            ))
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        let pixel = |at: f64, (x, y): (u32, u32)| {
            let out = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-ss", &format!("{at}"), "-i"])
                .arg(dir.path().join("short.mp4"))
                .args(["-frames:v", "1", "-vf", &format!("crop=2:2:{x}:{y}")])
                .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"])
                .output()
                .unwrap();
            [out.stdout[0], out.stdout[1], out.stdout[2]]
        };
        let red = |p: [u8; 3]| p[0] > 150 && p[2] < 100;
        let blue = |p: [u8; 3]| p[2] > 150 && p[0] < 100;
        assert!(red(pixel(0.3, (540, 400))), "the camera on top first");
        assert!(
            blue(pixel(1.6, (540, 400))),
            "then the game filling the frame"
        );
        assert!(
            red(pixel(1.6, (750, 1450))),
            "with the camera round where it was put"
        );
    }

    /// The sound plays on without a break: evening out its loudness once squeezed the first
    /// three seconds of timestamps together and left a gap after them.
    #[test]
    fn the_sound_has_even_timestamps() {
        let run = |c: &mut std::process::Command| c.output().ok().filter(|o| o.status.success());
        let ready = ["ffmpeg", "ffprobe"]
            .iter()
            .all(|tool| run(std::process::Command::new(tool).arg("-version")).is_some());
        if !ready {
            eprintln!("skipped: ffmpeg or ffprobe is not on PATH");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("stream.mp4");
        let made = run(std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg("color=c=blue:size=1920x1080:rate=10:duration=8")
            .args(["-f", "lavfi", "-i"])
            .arg("sine=frequency=330:sample_rate=48000:duration=8")
            .args(["-c:v", "mpeg4", "-c:a", "aac", "-y"])
            .arg(&video));
        if made.is_none() {
            eprintln!("skipped: this ffmpeg cannot make the test video");
            return;
        }
        let mut edit = edit(Layout::FaceScreen);
        edit.source = video;
        edit.ranges = vec![(0.5, 3.0), (4.0, 7.0)];
        edit.chat = None;
        edit.captions.cues.clear();
        let source = SourceInfo {
            fps: 10.0,
            ..SOURCE
        };
        let looks = compose::looks(&edit, 1920, 1080);
        let overlays = crate::render::write_overlays(&edit, &looks, dir.path()).unwrap();
        let encoder = Encoder {
            name: "mpeg4",
            args: &["-q:v", "4"],
            device: None,
        };
        let out = dir.path().join("short.mp4");
        let fonts = crate::render::filter_path(dir.path());
        let rendered = std::process::Command::new("ffmpeg")
            .current_dir(dir.path())
            .args(args(
                &edit,
                &source,
                &looks[0].1,
                &overlays,
                &encoder,
                &fonts,
                &out,
            ))
            .output()
            .unwrap();
        assert!(
            rendered.status.success(),
            "{}",
            String::from_utf8_lossy(&rendered.stderr)
        );
        let probe = run(std::process::Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "a:0"])
            .args(["-show_entries", "packet=pts_time", "-of", "csv=p=0"])
            .arg(&out))
        .unwrap();
        let times: Vec<f64> = String::from_utf8_lossy(&probe.stdout)
            .lines()
            .filter_map(|l| l.trim().trim_end_matches(',').parse().ok())
            .collect();
        assert!(times.len() > 200, "{} packets", times.len());
        let packet = 1024.0 / 48000.0;
        for pair in times.windows(2) {
            let step = pair[1] - pair[0];
            assert!(
                (step - packet).abs() < 0.001,
                "a packet at {} lasts {step} s",
                pair[0]
            );
        }
    }

    #[test]
    fn frame_rates() {
        assert_eq!(output_fps(60.0), 60);
        assert_eq!(output_fps(59.94), 60);
        assert_eq!(output_fps(29.97), 30);
        assert_eq!(output_fps(25.0), 25);
        assert_eq!(output_fps(120.0), 30);
        assert_eq!(output_fps(0.0), 30);
        assert_eq!(output_fps(f64::NAN), 30);
    }
}

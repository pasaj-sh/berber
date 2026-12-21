//! The short's text as ASS subtitles, burned in by libass: captions with the word being said
//! highlighted, the hook and the end card.

use std::fmt::Write;

use super::compose::{Composition, HEIGHT, WIDTH};
use super::edit::{Edit, Font, Highlight, Size};
use crate::censor;
use crate::{Error, Result};

/// Words are shown this much before Whisper says they start; its word times run a little late.
pub const LEAD_S: f64 = 0.1;
const HOOK_SIZE: u32 = 50;
pub const END_SIZE: u32 = 88;
const WHITE: &str = "&H00FFFFFF";
const BLACK: &str = "&H00000000";
/// White as an inline color override, which takes no alpha.
const WHITE_TEXT: &str = "&HFFFFFF&";

/// The family libass finds each font by, among the files in the fonts dir.
pub fn family(font: Font) -> &'static str {
    match font {
        Font::Inter => "Inter ExtraBold",
        Font::Bricolage => "Bricolage Grotesque ExtraBold",
    }
}

pub fn font_size(size: Size) -> u32 {
    match size {
        Size::Small => 60,
        Size::Medium => 74,
        Size::Large => 90,
    }
}

pub fn outline(size: Size) -> f64 {
    (f64::from(font_size(size)) / 10.5).round()
}

/// `#RRGGBB` as ASS writes colors: blue, green, red.
pub fn color(hex: &str) -> Result<String> {
    let digits = hex.strip_prefix('#').unwrap_or(hex);
    let valid = digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit());
    if !valid {
        return Err(Error::InvalidEdit(format!(
            "`{hex}` is not a #RRGGBB color"
        )));
    }
    let digits = digits.to_ascii_uppercase();
    Ok(format!(
        "&H{}{}{}&",
        &digits[4..6],
        &digits[2..4],
        &digits[0..2]
    ))
}

/// `h:mm:ss.cc`
fn time(seconds: f64) -> String {
    let cs = (seconds.max(0.0) * 100.0).round() as u64;
    format!(
        "{}:{:02}:{:02}.{:02}",
        cs / 360_000,
        cs / 6000 % 60,
        cs / 100 % 60,
        cs % 100
    )
}

/// Text as ASS shows it literally: no override blocks, no escapes, one line.
pub fn escape(text: &str) -> String {
    text.replace('\\', "")
        .replace('{', "(")
        .replace('}', ")")
        .replace(['\n', '\r'], " ")
}

/// Uppercase as the language writes it: in Turkish and Azerbaijani `i` becomes `İ`.
pub fn uppercase(text: &str, language: &str) -> String {
    if matches!(language, "tr" | "az") {
        text.chars()
            .flat_map(|c| match c {
                'i' => vec!['İ'],
                'ı' => vec!['I'],
                c => c.to_uppercase().collect(),
            })
            .collect()
    } else {
        text.to_uppercase()
    }
}

/// `looks` are the edit's compositions with where each starts, as [`super::compose::looks`]
/// gives them.
pub fn subtitles(edit: &Edit, looks: &[(f64, Composition)]) -> Result<String> {
    let composition = &looks[0].1;
    let captions = &edit.captions;
    let family = family(captions.style.font);
    let size = font_size(captions.size);
    let edge = outline(captions.size);
    let accent = color(&captions.style.accent)?;
    let mut out = String::new();
    let _ = write!(
        out,
        "[Script Info]\n\
         ScriptType: v4.00+\n\
         PlayResX: {WIDTH}\n\
         PlayResY: {HEIGHT}\n\
         WrapStyle: 0\n\
         ScaledBorderAndShadow: yes\n\
         YCbCr Matrix: TV.709\n\
         \n\
         [V4+ Styles]\n\
         Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, \
         Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, \
         Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
         Style: Cap,{family},{size},{WHITE},{WHITE},{BLACK},{BLACK},0,0,0,0,100,100,0,0,1,{edge},0,5,60,60,0,1\n\
         Style: Hook,{family},{HOOK_SIZE},{WHITE},{WHITE},{BLACK},&HB0000000,0,0,0,0,100,100,0,0,3,14,0,5,70,70,0,1\n\
         Style: End,{family},{END_SIZE},{WHITE},{WHITE},{BLACK},{BLACK},0,0,0,0,100,100,0,0,1,0,0,5,90,90,0,1\n\
         \n\
         [Events]\n\
         Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n"
    );
    let shown = |text: &str| {
        let text = censor::shown(text, edit.censor);
        let text = if captions.style.uppercase {
            uppercase(&text, &captions.language)
        } else {
            text
        };
        escape(&text)
    };

    if let Some(hook) = &edit.hook {
        let _ = writeln!(
            out,
            "Dialogue: 1,{},{},Hook,,0,0,0,,{{\\pos({},{})\\fad(150,250)}}{}",
            time(0.0),
            time(hook.seconds),
            WIDTH / 2,
            composition.captions[0],
            shown(&hook.text)
        );
    }

    for cue in &captions.cues {
        let words: Vec<String> = cue.words.iter().map(|w| shown(&w.text)).collect();
        if words.is_empty() {
            continue;
        }
        let look = looks
            .iter()
            .rposition(|(at, _)| *at <= cue.start)
            .unwrap_or(0);
        let y = looks[look].1.cue_y(captions.place_of(cue));
        let resize = match cue.size {
            Some(own) if own != captions.size => {
                format!("\\fs{}\\bord{}", font_size(own), outline(own))
            }
            _ => String::new(),
        };
        let pos = format!("{{\\pos({},{y}){resize}}}", WIDTH / 2);
        let mut line = |start: f64, end: f64, text: String| {
            let (start, end) = ((start - LEAD_S).max(0.0), (end - LEAD_S).max(0.0));
            if end - start >= 0.01 {
                let _ = writeln!(
                    out,
                    "Dialogue: 0,{},{},Cap,,0,0,0,,{pos}{text}",
                    time(start),
                    time(end)
                );
            }
        };
        let lit = |i: usize| {
            words
                .iter()
                .enumerate()
                .map(|(j, text)| {
                    if j == i {
                        format!("{{\\c{accent}}}{text}{{\\c{WHITE_TEXT}}}")
                    } else {
                        text.clone()
                    }
                })
                .collect::<Vec<String>>()
                .join(" ")
        };
        match (
            cue.emphasis.filter(|&i| i < words.len()),
            captions.highlight,
        ) {
            (Some(i), _) => line(cue.start, cue.end, lit(i)),
            (None, Highlight::Off) => line(cue.start, cue.end, words.join(" ")),
            (None, Highlight::Color) => {
                // The cue shows before its first word too, so the highlight never jumps ahead.
                for (i, word) in cue.words.iter().enumerate() {
                    let start = if i == 0 { cue.start } else { word.start };
                    let end = cue.words.get(i + 1).map_or(cue.end, |next| next.start);
                    line(start, end, lit(i));
                }
            }
        }
    }

    if let Some(card) = &edit.end_card {
        let start = edit.duration();
        let _ = writeln!(
            out,
            "Dialogue: 2,{},{},End,,0,0,0,,{{\\pos({},{})\\fad(200,0)}}{}",
            time(start),
            time(start + card.seconds),
            WIDTH / 2,
            HEIGHT / 2,
            shown(&card.text)
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framing::Layout;
    use crate::render::captions::{Cue, CueWord};
    use crate::render::compose::compose;
    use crate::render::edit::tests::{framing, overlay, segments, short};
    use crate::render::edit::{EndCard, Hook, Position, Seen, generate};
    use crate::settings::Settings;

    fn edit() -> Edit {
        let mut edit = generate(
            &short(vec![(100.0, 110.0)]),
            std::path::Path::new("/videos/vod.mp4"),
            &framing(Layout::FaceScreen, Some(overlay())),
            &Seen::default(),
            &segments(),
            &Settings::default(),
        );
        edit.captions.cues = vec![Cue {
            start: 0.2,
            end: 1.5,
            words: vec![
                CueWord {
                    start: 0.2,
                    end: 0.5,
                    text: "Siktir".into(),
                },
                CueWord {
                    start: 0.6,
                    end: 0.9,
                    text: "{bunu}".into(),
                },
                CueWord {
                    start: 1.0,
                    end: 1.3,
                    text: "istiyorum".into(),
                },
            ],
            ..Cue::default()
        }];
        edit
    }

    fn dialogues(ass: &str) -> Vec<&str> {
        ass.lines().filter(|l| l.starts_with("Dialogue:")).collect()
    }

    #[test]
    fn each_word_lights_up_in_turn() {
        let edit = edit();
        let composition = compose(&edit, 1920, 1080);
        let ass = subtitles(&edit, &[(0.0, composition.clone())]).unwrap();
        assert!(ass.contains("PlayResX: 1080\nPlayResY: 1920\n"), "{ass}");
        assert!(
            ass.contains("Style: Cap,Inter ExtraBold,74,&H00FFFFFF,&H00FFFFFF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,7,0,5,60,60,0,1\n"),
            "{ass}"
        );
        let lines = dialogues(&ass);
        assert_eq!(
            lines,
            [
                "Dialogue: 0,0:00:00.10,0:00:00.50,Cap,,0,0,0,,{\\pos(540,878)}{\\c&H00E5FF&}S*ktir{\\c&HFFFFFF&} (bunu) istiyorum",
                "Dialogue: 0,0:00:00.50,0:00:00.90,Cap,,0,0,0,,{\\pos(540,878)}S*ktir {\\c&H00E5FF&}(bunu){\\c&HFFFFFF&} istiyorum",
                "Dialogue: 0,0:00:00.90,0:00:01.40,Cap,,0,0,0,,{\\pos(540,878)}S*ktir (bunu) {\\c&H00E5FF&}istiyorum{\\c&HFFFFFF&}",
            ]
        );
    }

    #[test]
    fn styles_positions_and_extras() {
        let mut edit = edit();
        edit.censor = false;
        edit.captions.highlight = Highlight::Off;
        edit.captions.position = Position::Bottom;
        edit.captions.style.uppercase = true;
        edit.captions.style.font = Font::Bricolage;
        edit.captions.style.accent = "#ff0000".into();
        edit.captions.size = Size::Large;
        edit.hook = Some(Hook {
            text: "Neden?\nBöyle".into(),
            seconds: 3.2,
        });
        edit.end_card = Some(EndCard {
            text: "takip et".into(),
            seconds: 2.0,
        });
        let composition = compose(&edit, 1920, 1080);
        let ass = subtitles(&edit, &[(0.0, composition.clone())]).unwrap();
        assert!(
            ass.contains("Style: Cap,Bricolage Grotesque ExtraBold,90,"),
            "{ass}"
        );
        assert_eq!(
            dialogues(&ass),
            [
                "Dialogue: 1,0:00:00.00,0:00:03.20,Hook,,0,0,0,,{\\pos(540,74)\\fad(150,250)}NEDEN? BÖYLE",
                "Dialogue: 0,0:00:00.10,0:00:01.40,Cap,,0,0,0,,{\\pos(540,1638)}SİKTİR (BUNU) İSTİYORUM",
                "Dialogue: 2,0:00:10.00,0:00:12.00,End,,0,0,0,,{\\pos(540,960)\\fad(200,0)}TAKİP ET",
            ]
        );

        edit.captions.language = "en".into();
        let ass = subtitles(&edit, &[(0.0, composition.clone())]).unwrap();
        assert!(ass.contains("SIKTIR (BUNU) ISTIYORUM"), "{ass}");

        edit.captions.style.accent = "yellow".into();
        assert!(matches!(
            subtitles(&edit, &[(0.0, composition.clone())]),
            Err(Error::InvalidEdit(_))
        ));
    }

    #[test]
    fn a_cue_keeps_its_own_place_size_and_word() {
        let mut edit = edit();
        edit.censor = false;
        let cue = &mut edit.captions.cues[0];
        cue.emphasis = Some(2);
        cue.position = Some(Position::Top);
        cue.size = Some(Size::Large);
        let composition = compose(&edit, 1920, 1080);
        assert_eq!(
            dialogues(&subtitles(&edit, &[(0.0, composition.clone())]).unwrap()),
            [
                "Dialogue: 0,0:00:00.10,0:00:01.40,Cap,,0,0,0,,{\\pos(540,74)\\fs90\\bord9}Siktir (bunu) {\\c&H00E5FF&}istiyorum{\\c&HFFFFFF&}"
            ]
        );

        edit.captions.cues[0].size = Some(Size::Medium);
        edit.captions.cues[0].emphasis = Some(7);
        let ass = subtitles(&edit, &[(0.0, composition.clone())]).unwrap();
        assert_eq!(
            dialogues(&ass).len(),
            3,
            "a word that is gone lights nothing up"
        );
        assert!(dialogues(&ass)[0].contains("{\\pos(540,74)}"), "{ass}");
    }

    #[test]
    fn a_dragged_cue_goes_where_it_was_left() {
        let mut edit = edit();
        let composition = compose(&edit, 1920, 1080);
        let at = |edit: &Edit| {
            let ass = subtitles(edit, &[(0.0, composition.clone())]).unwrap();
            let line = dialogues(&ass)[0].to_string();
            let from = line.find("\\pos(540,").unwrap() + 9;
            let to = from + line[from..].find(')').unwrap();
            line[from..to].parse::<u32>().unwrap()
        };
        let preset = at(&edit);
        assert_eq!(preset, composition.caption_y(edit.captions.position));

        edit.captions.cues[0].y = Some(0.25);
        assert_eq!(at(&edit), 480);
        edit.captions.cues[0].position = Some(Position::Bottom);
        assert_eq!(at(&edit), 480, "a dragged place wins over a set one");
        edit.captions.cues[0].y = Some(1.5);
        assert_eq!(at(&edit), 1843, "kept inside the frame");

        edit.captions.cues[0].y = None;
        edit.captions.cues[0].position = None;
        edit.captions.y = Some(0.5);
        assert_eq!(at(&edit), 960);
        edit.captions.cues[0].position = Some(Position::Top);
        assert_eq!(at(&edit), composition.captions[0], "a cue's own place wins");
    }

    #[test]
    fn colors_and_times() {
        assert_eq!(color("#FFE500").unwrap(), "&H00E5FF&");
        assert_eq!(color("9146ff").unwrap(), "&HFF4691&");
        assert!(color("#FFF").is_err());
        assert_eq!(time(0.0), "0:00:00.00");
        assert_eq!(time(59.999), "0:01:00.00");
        assert_eq!(time(3723.456), "1:02:03.46");
        assert_eq!(time(-1.0), "0:00:00.00");
        assert_eq!(escape("a\\Nb {x}\r\ny"), "aNb (x)  y");
        assert_eq!(uppercase("şişli ılık", "tr"), "ŞİŞLİ ILIK");
    }
}

//! Pictures laid over the video: the chat bubble, and the masks that cut the camera round.

use ab_glyph::{Font as _, FontRef, GlyphId, PxScale, ScaleFont, point};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, PremultipliedColorU8, Transform};

use super::edit::{Bubble, BubbleStyle};
use super::fonts;
use crate::censor;
use crate::{Error, Result};

const BUBBLE_W: u32 = 960;
const PAD: f32 = 34.0;
const TEXT_SIZE: f32 = 42.0;
const LINE: f32 = 1.32;
const MAX_LINES: usize = 7;
const RADIUS: f32 = 22.0;
const EDGE_W: f32 = 9.0;
const SHADOW: (f32, f32) = (4.0, 6.0);

pub struct Png {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

type Rgb8 = (u8, u8, u8);

struct Look {
    background: (u8, u8, u8, u8),
    text: Rgb8,
    edge: Option<Rgb8>,
    /// For users who never picked a name color.
    name: Rgb8,
    dark: bool,
}

fn look(style: BubbleStyle) -> Look {
    match style {
        BubbleStyle::Twitch => Look {
            background: (24, 24, 27, 238),
            text: (239, 239, 241),
            edge: Some((145, 70, 255)),
            name: (145, 70, 255),
            dark: true,
        },
        BubbleStyle::Kick => Look {
            background: (20, 21, 23, 238),
            text: (240, 240, 240),
            edge: Some((83, 252, 24)),
            name: (83, 252, 24),
            dark: true,
        },
        BubbleStyle::Plain => Look {
            background: (255, 255, 255, 245),
            text: (24, 24, 27),
            edge: None,
            name: (100, 65, 165),
            dark: false,
        },
    }
}

fn parse_hex(hex: &str) -> Option<Rgb8> {
    let digits = hex.strip_prefix('#').unwrap_or(hex);
    if digits.len() != 6 {
        return None;
    }
    let channel = |i: usize| u8::from_str_radix(digits.get(i..i + 2)?, 16).ok();
    Some((channel(0)?, channel(2)?, channel(4)?))
}

/// A chat name color that reads on the bubble: chat colors can be too dark for a dark
/// bubble, or too light for a light one; those are moved towards white or black.
pub fn readable(color: Option<&str>, on_dark: bool, fallback: Rgb8) -> Rgb8 {
    let Some((r, g, b)) = color.and_then(parse_hex) else {
        return fallback;
    };
    let lum = 0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b);
    let lift = |c: u8, k: f64| (f64::from(c) + (255.0 - f64::from(c)) * k).round() as u8;
    let sink = |c: u8, k: f64| (f64::from(c) * (1.0 - k)).round() as u8;
    if on_dark && lum < 110.0 {
        let k = (110.0 - lum) / 255.0 + 0.35;
        (lift(r, k), lift(g, k), lift(b, k))
    } else if !on_dark && lum > 150.0 {
        let k = (lum - 150.0) / 255.0 + 0.35;
        (sink(r, k), sink(g, k), sink(b, k))
    } else {
        (r, g, b)
    }
}

struct Typeface<'a> {
    font: FontRef<'a>,
    scale: PxScale,
}

impl<'a> Typeface<'a> {
    fn new(bytes: &'a [u8], size: f32) -> Result<Self> {
        let font = FontRef::try_from_slice(bytes)
            .map_err(|err| Error::Render(format!("built-in font: {err}")))?;
        let units = font.units_per_em().unwrap_or(1000.0);
        let scale = PxScale::from(size * font.height_unscaled() / units);
        Ok(Self { font, scale })
    }

    /// The glyphs of `text` the font has, with where each starts.
    fn glyphs(&self, text: &str) -> (Vec<(GlyphId, f32)>, f32) {
        let scaled = self.font.as_scaled(self.scale);
        let mut x = 0.0;
        let mut previous: Option<GlyphId> = None;
        let mut glyphs = Vec::new();
        for c in text.chars() {
            let id = self.font.glyph_id(c);
            if id.0 == 0 {
                continue;
            }
            if let Some(previous) = previous {
                x += scaled.kern(previous, id);
            }
            glyphs.push((id, x));
            x += scaled.h_advance(id);
            previous = Some(id);
        }
        (glyphs, x)
    }

    fn width(&self, text: &str) -> f32 {
        self.glyphs(text).1
    }

    fn ascent(&self) -> f32 {
        self.font.as_scaled(self.scale).ascent()
    }
}

struct Token<'a> {
    text: String,
    face: &'a Typeface<'a>,
    color: Rgb8,
}

type Lines<'a> = Vec<Vec<(String, &'a Typeface<'a>, Rgb8, f32)>>;

/// Word by word into lines `width` wide; a word longer than a line is cut where it overflows.
fn lay_out<'a>(tokens: &[Token<'a>], width: f32, space: f32) -> Lines<'a> {
    let mut lines: Lines<'a> = vec![Vec::new()];
    let mut x = 0.0;
    for token in tokens {
        let mut text = token.text.clone();
        let mut w = token.face.width(&text);
        while w > width && !text.is_empty() {
            let fits = text
                .char_indices()
                .map(|(i, _)| i)
                .chain([text.len()])
                .take_while(|&end| token.face.width(&text[..end]) <= width - x)
                .last()
                .unwrap_or(0);
            if fits == 0 && x > 0.0 {
                lines.push(Vec::new());
                x = 0.0;
                continue;
            }
            let fits = fits.max(text.chars().next().map_or(0, char::len_utf8));
            lines.last_mut().expect("never empty").push((
                text[..fits].to_string(),
                token.face,
                token.color,
                x,
            ));
            lines.push(Vec::new());
            x = 0.0;
            text = text[fits..].to_string();
            w = token.face.width(&text);
        }
        if x > 0.0 && x + w > width {
            lines.push(Vec::new());
            x = 0.0;
        }
        lines
            .last_mut()
            .expect("never empty")
            .push((text, token.face, token.color, x));
        x += w + space;
    }
    lines
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let k = r * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn fill(pixmap: &mut Pixmap, path: Option<tiny_skia::Path>, (r, g, b, a): (u8, u8, u8, u8)) {
    let Some(path) = path else { return };
    let mut paint = Paint::default();
    paint.set_color_rgba8(r, g, b, a);
    paint.anti_alias = true;
    pixmap.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
}

/// Draws `text` with its baseline at `y`, blending each glyph's coverage over the pixmap.
fn draw_text(pixmap: &mut Pixmap, face: &Typeface, text: &str, x: f32, y: f32, color: Rgb8) {
    let (glyphs, _) = face.glyphs(text);
    let (width, height) = (pixmap.width() as i32, pixmap.height() as i32);
    let pixels = pixmap.pixels_mut();
    for (id, gx) in glyphs {
        let glyph = id.with_scale_and_position(face.scale, point(x + gx, y));
        let Some(outlined) = face.font.outline_glyph(glyph) else {
            continue;
        };
        let bounds = outlined.px_bounds();
        outlined.draw(|px, py, coverage| {
            let (px, py) = (
                bounds.min.x as i32 + px as i32,
                bounds.min.y as i32 + py as i32,
            );
            if px < 0 || py < 0 || px >= width || py >= height {
                return;
            }
            let dst = &mut pixels[(py * width + px) as usize];
            let a = coverage.clamp(0.0, 1.0);
            let over =
                |src: u8, dst: u8| (f32::from(src) * a + f32::from(dst) * (1.0 - a)).round() as u8;
            let alpha = over(255, dst.alpha());
            let blended = PremultipliedColorU8::from_rgba(
                over(color.0, dst.red()).min(alpha),
                over(color.1, dst.green()).min(alpha),
                over(color.2, dst.blue()).min(alpha),
                alpha,
            );
            if let Some(blended) = blended {
                *dst = blended;
            }
        });
    }
}

/// The chat message as a bubble: the name in its chat color, then the message, which loses
/// words from the front when it is too long; in chat the question is usually at the end.
pub fn bubble(message: &Bubble, censored: bool) -> Result<Png> {
    let look = look(message.style);
    let bold = Typeface::new(fonts::INTER_EXTRA_BOLD.bytes, TEXT_SIZE)?;
    let regular = Typeface::new(fonts::INTER_REGULAR.bytes, TEXT_SIZE)?;
    let name_color = readable(message.color.as_deref(), look.dark, look.name);
    let name = Token {
        text: format!("{}:", message.user),
        face: &bold,
        color: name_color,
    };
    let text = censor::shown(&message.text, censored);
    let words: Vec<&str> = text.split_whitespace().collect();
    let width = BUBBLE_W as f32 - 2.0 * PAD;
    let space = regular.width(" ").max(TEXT_SIZE * 0.25);
    let tokens = |skip: usize| {
        let mut tokens = vec![Token {
            text: name.text.clone(),
            face: name.face,
            color: name.color,
        }];
        if skip > 0 {
            tokens.push(Token {
                text: "…".into(),
                face: &regular,
                color: look.text,
            });
        }
        tokens.extend(words[skip..].iter().map(|w| Token {
            text: (*w).to_string(),
            face: &regular,
            color: look.text,
        }));
        tokens
    };
    let mut skip = 0;
    let mut lines = lay_out(&tokens(0), width, space);
    while lines.len() > MAX_LINES && skip + 1 < words.len() {
        skip += 1;
        lines = lay_out(&tokens(skip), width, space);
    }

    let line_h = (TEXT_SIZE * LINE).round();
    let body = 2.0 * PAD + line_h * lines.len() as f32 - (TEXT_SIZE * (LINE - 1.0)).round();
    let height = body as u32 + SHADOW.1 as u32 + 2;
    let mut pixmap = Pixmap::new(BUBBLE_W, height)
        .ok_or_else(|| Error::Render("chat bubble has no size".into()))?;
    let w = BUBBLE_W as f32 - SHADOW.0 - 1.0;
    fill(
        &mut pixmap,
        rounded_rect(SHADOW.0, SHADOW.1, w, body, RADIUS),
        (0, 0, 0, 90),
    );
    fill(
        &mut pixmap,
        rounded_rect(0.0, 0.0, w, body, RADIUS),
        look.background,
    );
    if let Some((r, g, b)) = look.edge {
        fill(
            &mut pixmap,
            rounded_rect(0.0, 0.0, EDGE_W + 1.0, body, 4.0),
            (r, g, b, 255),
        );
    }
    let ascent = regular.ascent();
    let indent = if look.edge.is_some() { 6.0 } else { 0.0 };
    for (i, line) in lines.iter().enumerate() {
        let top = PAD + i as f32 * line_h - (TEXT_SIZE * 0.18).round();
        let baseline = top + ascent;
        for (text, face, color, x) in line {
            draw_text(&mut pixmap, face, text, PAD + indent + x, baseline, *color);
        }
    }
    let data = pixmap
        .encode_png()
        .map_err(|err| Error::Render(format!("could not draw the chat bubble: {err}")))?;
    Ok(Png {
        data,
        width: pixmap.width(),
        height: pixmap.height(),
    })
}

/// A white disk on black, `size` across, for cutting the camera round.
pub fn round_mask(size: u32) -> Result<Png> {
    disk(size, (0, 0, 0, 255), (255, 255, 255, 255))
}

/// A white disk on transparency, drawn behind the round camera as its rim.
pub fn rim(size: u32) -> Result<Png> {
    disk(size, (0, 0, 0, 0), (255, 255, 255, 255))
}

fn disk(size: u32, background: (u8, u8, u8, u8), color: (u8, u8, u8, u8)) -> Result<Png> {
    let mut pixmap = Pixmap::new(size, size).ok_or_else(|| Error::Render("empty mask".into()))?;
    let (r, g, b, a) = background;
    pixmap.fill(tiny_skia::Color::from_rgba8(r, g, b, a));
    let half = size as f32 / 2.0;
    fill(
        &mut pixmap,
        PathBuilder::from_circle(half, half, half),
        color,
    );
    let data = pixmap
        .encode_png()
        .map_err(|err| Error::Render(format!("could not draw a mask: {err}")))?;
    Ok(Png {
        data,
        width: size,
        height: size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(text: &str, color: Option<&str>, style: BubbleStyle) -> Bubble {
        Bubble {
            user: "viewer_one".into(),
            color: color.map(str::to_string),
            text: text.into(),
            style,
            at: 0.0,
            seconds: 5.0,
        }
    }

    fn decode(png: &Png) -> Pixmap {
        Pixmap::decode_png(&png.data).unwrap()
    }

    #[test]
    fn readable_name_colors() {
        assert_eq!(readable(Some("#FF7F50"), true, (1, 2, 3)), (255, 127, 80));
        let (r, g, b) = readable(Some("#0000FF"), true, (1, 2, 3));
        assert!(r > 100 && g > 100 && b == 255, "{r} {g} {b}");
        assert_eq!(readable(Some("#000000"), true, (1, 2, 3)), (199, 199, 199));
        assert_eq!(readable(None, true, (1, 2, 3)), (1, 2, 3));
        assert_eq!(readable(Some("blue"), true, (1, 2, 3)), (1, 2, 3));
        let (r, g, b) = readable(Some("#FFFF00"), false, (1, 2, 3));
        assert!(r < 140 && g < 140 && b == 0, "{r} {g} {b}");
    }

    #[test]
    fn a_short_message_is_one_line() {
        let png = bubble(
            &message("selam", Some("#1E90FF"), BubbleStyle::Twitch),
            true,
        )
        .unwrap();
        assert_eq!(png.width, BUBBLE_W);
        let one_line = (2.0 * PAD + 55.0 - 13.0) as u32 + 8;
        assert_eq!(png.height, one_line);
        let pixmap = decode(&png);
        let edge = pixmap.pixel(3, png.height / 2).unwrap();
        assert_eq!((edge.red(), edge.green(), edge.blue()), (145, 70, 255));
        let inside = pixmap.pixel(BUBBLE_W - 40, png.height / 2).unwrap();
        assert!(inside.alpha() > 200 && inside.red() < 40, "dark background");
        let text_pixels = (0..png.height)
            .flat_map(|y| (40..300).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let p = pixmap.pixel(x, y).unwrap();
                p.blue() > 200 && p.red() < 100
            })
            .count();
        assert!(text_pixels > 100, "the name is drawn in its color");
    }

    #[test]
    fn a_long_message_keeps_its_end() {
        let long = format!("{} sonunda soru bu mu?", "kelime ".repeat(200));
        let png = bubble(&message(&long, None, BubbleStyle::Kick), true).unwrap();
        let seven = (2.0 * PAD + 55.0 * 7.0 - 13.0) as u32 + 8;
        assert_eq!(png.height, seven);
        let pixmap = decode(&png);
        let edge = pixmap.pixel(3, 40).unwrap();
        assert_eq!((edge.red(), edge.green(), edge.blue()), (83, 252, 24));

        let url = format!("bak: https://{}.dev", "a".repeat(120));
        let png = bubble(&message(&url, None, BubbleStyle::Plain), false).unwrap();
        assert!(png.height > one_line_height(), "the long word wraps");
        let pixmap = decode(&png);
        let inside = pixmap.pixel(BUBBLE_W - 40, png.height / 2).unwrap();
        assert!(inside.red() > 240, "plain is light");
    }

    fn one_line_height() -> u32 {
        (2.0 * PAD + 55.0 - 13.0) as u32 + 8
    }

    #[test]
    fn layout_wraps_and_cuts() {
        let face = Typeface::new(fonts::INTER_REGULAR.bytes, 42.0).unwrap();
        let token = |text: &str| Token {
            text: text.into(),
            face: &face,
            color: (0, 0, 0),
        };
        let space = face.width(" ");
        let words: Vec<Token> = ["bir", "iki", "üç"].iter().map(|w| token(w)).collect();
        let lines = lay_out(&words, 10_000.0, space);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].len(), 3);
        let narrow = face.width("bir iki") + 1.0;
        assert_eq!(lay_out(&words, narrow, space).len(), 2);
        let long = [token(&"x".repeat(60))];
        let lines = lay_out(&long, 300.0, space);
        assert!(lines.len() > 2, "{}", lines.len());
        let joined: String = lines.iter().flatten().map(|(t, ..)| t.as_str()).collect();
        assert_eq!(joined, "x".repeat(60));
        assert!(face.width("ğüşiöçİ") > 0.0);
    }

    #[test]
    fn masks_are_disks() {
        let mask = round_mask(100).unwrap();
        let pixmap = decode(&mask);
        assert_eq!(pixmap.pixel(50, 50).unwrap().red(), 255);
        assert_eq!(pixmap.pixel(1, 1).unwrap().red(), 0);
        let rim = rim(20).unwrap();
        let pixmap = decode(&rim);
        assert_eq!(pixmap.pixel(0, 0).unwrap().alpha(), 0);
        assert_eq!(pixmap.pixel(10, 10).unwrap().alpha(), 255);
    }
}

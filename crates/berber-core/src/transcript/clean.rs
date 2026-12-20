//! Fixes for what Whisper gets wrong in a way rules can catch: Turkish suffixes and decimals
//! split off as words of their own, phrases looped over and over, and lines it invents from
//! the subtitles it was trained on. Long segments are also split into lines a person reads.

use super::{Segment, Word};

/// A line ends at a pause this long...
const PAUSE_S: f64 = 1.2;
/// ...or at the end of a sentence once it is this long...
const SENTENCE_S: f64 = 2.0;
/// ...and is never longer than this.
const LINE_S: f64 = 12.0;

pub(crate) fn clean(segments: Vec<Segment>) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::with_capacity(segments.len());
    let mut repeats = 0;
    for segment in segments {
        for line in lines(collapse_loops(glue(segment.words)), &segment.lang) {
            if is_credit(&line) {
                continue;
            }
            let same_as_last = out
                .last()
                .is_some_and(|last| line.words.len() >= 3 && key(&last.text) == key(&line.text));
            repeats = if same_as_last { repeats + 1 } else { 0 };
            if repeats < 2 {
                out.push(line);
            }
        }
    }
    let invented: Vec<bool> = (0..out.len())
        .map(|i| {
            let alone = (i == 0 || out[i].start - out[i - 1].end >= ALONE_S)
                && out
                    .get(i + 1)
                    .is_none_or(|next| next.start - out[i].end >= ALONE_S);
            is_outro(&out[i]) && (alone || mean_prob(&out[i]) < 0.5)
        })
        .collect();
    out.into_iter()
        .zip(invented)
        .filter_map(|(line, invented)| (!invented).then_some(line))
        .collect()
}

/// Whisper writes a video outro over a short noise with nothing said around it.
const ALONE_S: f64 = 3.0;

fn lines(words: Vec<Word>, lang: &str) -> Vec<Segment> {
    let mut lines = Vec::new();
    let mut line: Vec<Word> = Vec::new();
    for word in words {
        if let (Some(first), Some(last)) = (line.first(), line.last())
            && (word.start - last.end > PAUSE_S || word.end - first.start > LINE_S)
        {
            lines.extend(Segment::from_words(std::mem::take(&mut line), lang));
        }
        let ends_sentence = word.word.ends_with(['.', '?', '!']);
        line.push(word);
        if ends_sentence && line[line.len() - 1].end - line[0].start >= SENTENCE_S {
            lines.extend(Segment::from_words(std::mem::take(&mut line), lang));
        }
    }
    lines.extend(Segment::from_words(line, lang));
    lines
}

/// Joins `Notion` + `'un` into `Notion'un` and `99` + `.7` into `99.7`.
fn glue(words: Vec<Word>) -> Vec<Word> {
    let mut out: Vec<Word> = Vec::with_capacity(words.len());
    for word in words {
        let text = word.word.trim();
        if text.is_empty() {
            continue;
        }
        let joins = out.last().is_some_and(|prev| {
            let prev = prev.word.as_str();
            let mut chars = text.chars();
            let first = chars.next();
            let second = chars.next();
            let decimal = matches!(first, Some('.' | ','))
                && second.is_some_and(|c| c.is_ascii_digit())
                && prev.ends_with(|c: char| c.is_ascii_digit());
            matches!(first, Some('\'' | '’')) || prev.ends_with(['\'', '’']) || decimal
        });
        if joins && let Some(prev) = out.last_mut() {
            prev.word.push_str(text);
            prev.end = prev.end.max(word.end);
            prev.prob = prev.prob.min(word.prob);
            continue;
        }
        out.push(Word {
            word: text.to_string(),
            ..word
        });
    }
    out
}

/// A phrase said again and again in a row is Whisper stuck in a loop: keep it once. A single
/// word needs more repeats than a phrase, since people do say "evet evet evet".
fn collapse_loops(mut words: Vec<Word>) -> Vec<Word> {
    const MAX_PHRASE: usize = 8;
    let mut i = 0;
    while i < words.len() {
        let mut collapsed = false;
        for n in 1..=MAX_PHRASE {
            let min_repeats = if n == 1 { 6 } else { 4 };
            let mut repeats = 1;
            while i + (repeats + 1) * n <= words.len()
                && (0..n).all(|k| key(&words[i + k].word) == key(&words[i + repeats * n + k].word))
            {
                repeats += 1;
            }
            if repeats >= min_repeats {
                words.drain(i + n..i + repeats * n);
                collapsed = true;
                break;
            }
        }
        if !collapsed {
            i += 1;
        }
    }
    words
}

/// Credits Whisper learned from subtitle files and writes over silence or music.
fn is_credit(segment: &Segment) -> bool {
    const CREDITS: &[&str] = &[
        "altyazı mk",
        "altyazı m k",
        "amaraorg",
        "subtitles by",
        "altyazılar",
        "çeviri ve altyazı",
    ];
    let text = key(&segment.text);
    CREDITS.iter().any(|credit| text.contains(&key(credit)))
}

/// The ends of videos it learned from, which a streamer may also really say.
fn is_outro(segment: &Segment) -> bool {
    const OUTROS: &[&str] = &[
        "izlediğiniz için teşekkür ederim",
        "izlediğiniz için teşekkürler",
        "abone olmayı unutmayın",
        "bir sonraki videoda görüşmek üzere",
        "thanks for watching",
        "thank you for watching",
        "please subscribe",
    ];
    let text = key(&segment.text);
    OUTROS.iter().any(|outro| text == key(outro))
}

fn mean_prob(segment: &Segment) -> f64 {
    segment.words.iter().map(|w| w.prob).sum::<f64>() / segment.words.len().max(1) as f64
}

/// Lowercase letters and digits only, words split by single spaces.
fn key(text: &str) -> String {
    text.split_whitespace()
        .map(|word| {
            word.chars()
                .flat_map(char::to_lowercase)
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
        })
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::word;

    fn words(texts: &[&str]) -> Vec<Word> {
        texts
            .iter()
            .enumerate()
            .map(|(i, t)| word(i as f64, i as f64 + 1.0, t))
            .collect()
    }

    fn texts(words: &[Word]) -> Vec<&str> {
        words.iter().map(|w| w.word.as_str()).collect()
    }

    fn segment(texts: &[&str]) -> Segment {
        Segment::from_words(words(texts), "tr").unwrap()
    }

    #[test]
    fn glues_suffixes_after_apostrophes() {
        let glued = glue(words(&[
            " Notion",
            "'un",
            " agent",
            "’lar",
            " Claude",
            " Code'",
            "a",
            " geçtim.",
        ]));
        assert_eq!(
            texts(&glued),
            ["Notion'un", "agent’lar", "Claude", "Code'a", "geçtim."]
        );
        assert_eq!((glued[0].start, glued[0].end), (0.0, 2.0));
    }

    #[test]
    fn glues_decimals() {
        let glued = glue(words(&[
            "yüzde", "99", ".7", "ve", "3", ",5", "saat.", ".", "Peki",
        ]));
        assert_eq!(
            texts(&glued),
            ["yüzde", "99.7", "ve", "3,5", "saat.", ".", "Peki"]
        );
        assert_eq!(texts(&glue(words(&["sürüm", ".5"]))), ["sürüm", ".5"]);
    }

    #[test]
    fn collapses_loops_but_keeps_natural_repeats() {
        let looped = collapse_loops(words(&[
            "bunu",
            "yapalım",
            "bunu",
            "yapalım",
            "bunu",
            "yapalım",
            "bunu",
            "yapalım.",
            "Tamam",
        ]));
        assert_eq!(texts(&looped), ["bunu", "yapalım", "Tamam"]);
        let natural = words(&["evet", "evet", "evet", "bunu", "yapalım", "bunu", "yapalım"]);
        assert_eq!(collapse_loops(natural.clone()), natural);
        let stuck = collapse_loops(words(&["ya"; 9]));
        assert_eq!(texts(&stuck), ["ya"]);
    }

    #[test]
    fn drops_invented_lines() {
        let at = |start: f64, texts: &[&str], prob: f64| {
            let words = texts
                .iter()
                .enumerate()
                .map(|(i, text)| Word {
                    prob,
                    ..word(start + i as f64 * 0.4, start + i as f64 * 0.4 + 0.4, text)
                })
                .collect();
            Segment::from_words(words, "tr").unwrap()
        };
        let outro = ["İzlediğiniz", "için", "teşekkürler."];
        let cleaned = clean(vec![
            at(0.0, &["Altyazı", "M.K."], 0.9),
            at(0.5, &["Çeviri", "ve", "Altyazı"], 0.9),
            at(1.0, &["Bugün", "Rust", "yazıyoruz."], 0.9),
            at(3.0, &outro, 0.3),
            at(
                4.5,
                &["Subtitles", "by", "the", "Amara.org", "community"],
                0.9,
            ),
            at(6.0, &outro, 0.95),
            at(7.5, &["Evet."], 0.9),
            at(20.0, &outro, 0.95),
        ]);
        let texts: Vec<&str> = cleaned.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Bugün Rust yazıyoruz.",
                "İzlediğiniz için teşekkürler.",
                "Evet."
            ],
            "an outro is kept only when sure and said among other speech"
        );
    }

    #[test]
    fn drops_a_line_looped_across_segments() {
        let line = || segment(&["Bir", "sonraki", "konuya", "geçelim."]);
        let cleaned = clean(vec![
            line(),
            line(),
            line(),
            line(),
            segment(&["Evet."]),
            line(),
        ]);
        let texts: Vec<&str> = cleaned.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Bir sonraki konuya geçelim.",
                "Bir sonraki konuya geçelim.",
                "Evet.",
                "Bir sonraki konuya geçelim."
            ]
        );
    }

    #[test]
    fn splits_at_pauses_sentences_and_length() {
        let timed = |list: &[(f64, f64, &str)]| {
            Segment::from_words(list.iter().map(|&(s, e, t)| word(s, e, t)).collect(), "en")
                .unwrap()
        };
        let segment = timed(&[
            (0.0, 0.5, "Tamam."),
            (0.5, 1.0, "Şimdi"),
            (1.0, 2.0, "commit"),
            (2.0, 2.6, "atıyorum."),
            (2.6, 3.0, "Sonra"),
            (5.0, 5.5, "bakarız."),
            (6.0, 10.0, "bir"),
            (10.0, 14.0, "uzun"),
            (14.0, 18.0, "cümle"),
            (18.0, 19.0, "gelsin"),
        ]);
        let cleaned = clean(vec![segment]);
        let texts: Vec<&str> = cleaned.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Tamam. Şimdi commit atıyorum.",
                "Sonra",
                "bakarız. bir uzun",
                "cümle gelsin"
            ]
        );
        assert_eq!((cleaned[2].start, cleaned[2].end), (5.0, 14.0));
        assert!(cleaned.iter().all(|line| line.lang == "en"));
    }

    #[test]
    fn empty_words_and_segments_go() {
        let cleaned = clean(vec![segment(&[" ", ""]), segment(&[" Selam "])]);
        assert_eq!(cleaned.len(), 1);
        assert_eq!(cleaned[0].text, "Selam");
    }
}

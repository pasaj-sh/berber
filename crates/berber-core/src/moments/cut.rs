//! Where a short starts and ends: its ranges moved onto word and sentence boundaries, and how
//! much two shorts share.

use super::Word;

/// The parts of the stream a short is made of, as `(start, end)` seconds, in order.
pub type Ranges = Vec<(f64, f64)>;

/// A jump over less than this is a jarring cut; the part in between is kept instead.
pub const MIN_GAP_S: f64 = 8.0;
/// The most a short may jump over, e.g. a chat tangent before the streamer comes back.
pub const MAX_SKIP_S: f64 = 90.0;
pub const MAX_PARTS: usize = 2;

/// A pause this long counts as a sentence boundary.
const SENTENCE_PAUSE_S: f64 = 1.2;

pub fn duration(ranges: &[(f64, f64)]) -> f64 {
    ranges.iter().map(|(start, end)| end - start).sum()
}

/// From the start of the first range to the end of the last.
pub fn span(ranges: &[(f64, f64)]) -> (f64, f64) {
    match (ranges.first(), ranges.last()) {
        (Some(first), Some(last)) => (first.0, last.1),
        _ => (0.0, 0.0),
    }
}

/// The share of the shorter of two shorts that the other one also shows.
pub fn overlap(a: &[(f64, f64)], b: &[(f64, f64)]) -> f64 {
    let shared: f64 = a
        .iter()
        .flat_map(|x| {
            b.iter()
                .map(move |y| (x.1.min(y.1) - x.0.max(y.0)).max(0.0))
        })
        .sum();
    shared / duration(a).min(duration(b)).max(1e-6)
}

/// Whether two cuts are the same to the hundredth of a second.
pub fn same_ranges(a: &[(f64, f64)], b: &[(f64, f64)]) -> bool {
    let close = |x: f64, y: f64| (x - y).abs() < 0.005;
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| close(x.0, y.0) && close(x.1, y.1))
}

/// Whether the parts break the rules every short follows: at most two, and no jump over more
/// than [`MAX_SKIP_S`].
pub fn too_stitched(ranges: &[(f64, f64)]) -> bool {
    ranges.len() > MAX_PARTS
        || ranges
            .windows(2)
            .any(|pair| pair[1].0 - pair[0].1 > MAX_SKIP_S)
}

/// Moves range edges onto word edges, so no word is cut in half, with a little air around them.
/// A range with no words in it is dropped.
pub fn snap(ranges: &[(f64, f64)], words: &[Word]) -> Ranges {
    ranges
        .iter()
        .filter_map(|&(start, end)| {
            let mut inside = words
                .iter()
                .filter(|w| w.end > start - 0.3 && w.start < end + 0.3);
            let first = inside.next()?;
            let last = inside.next_back().unwrap_or(first);
            Some(((first.start - 0.15).max(0.0), last.end + 0.25))
        })
        .collect()
}

/// Whether `word` ends a sentence: a full stop, question or exclamation mark, but not an
/// ellipsis, which trails off.
pub fn ends_sentence(word: &Word) -> bool {
    let text = word.text.trim_end_matches(['"', '\'', '»', ')', '”']);
    text.ends_with(['.', '?', '!']) && !text.ends_with("...") && !text.ends_with('…')
}

/// Makes cuts land on sentence boundaries and drops tiny jump cuts.
///
/// A range's start moves back up to 5 s to where its sentence starts, or else forward up to 6 s
/// to the next sentence; its end moves forward up to 8 s to where its sentence ends, or else
/// back up to 12 s. A pause counts as a boundary too. A range the move would shrink to less
/// than 60% stays as it was. Then parts less than [`MIN_GAP_S`] apart are joined, and times
/// are rounded to hundredths.
pub fn tidy(ranges: &[(f64, f64)], words: &[Word]) -> Ranges {
    if words.is_empty() || ranges.is_empty() {
        return ranges.to_vec();
    }
    let last = words.len() - 1;
    let starts_sentence = |k: usize| {
        k == 0
            || ends_sentence(&words[k - 1])
            || words[k].start - words[k - 1].end >= SENTENCE_PAUSE_S
    };
    let mut tidied: Ranges = Vec::with_capacity(ranges.len());
    for &(a, b) in ranges {
        let mut i = words.partition_point(|w| w.start < a - 0.2).min(last);
        let mut j = words
            .partition_point(|w| w.start <= b - 0.05)
            .saturating_sub(1)
            .max(i);

        let mut k = i;
        while !starts_sentence(k) && k > 0 && a - words[k - 1].start <= 5.0 {
            k -= 1;
        }
        if !starts_sentence(k) {
            k = i;
            while !starts_sentence(k) && k < last && words[k + 1].start - a <= 6.0 {
                k += 1;
            }
        }
        if starts_sentence(k) {
            i = k;
        }

        let mut k = j;
        while !ends_sentence(&words[k]) && k < last && words[k + 1].end - b <= 8.0 {
            k += 1;
        }
        if !ends_sentence(&words[k]) {
            k = j;
            while !ends_sentence(&words[k]) && k > i + 1 && b - words[k - 1].end <= 12.0 {
                k -= 1;
            }
        }
        if ends_sentence(&words[k]) {
            j = k;
        }

        let moved = ((words[i].start - 0.15).max(0.0), words[j].end + 0.3);
        tidied.push(if moved.1 - moved.0 >= 0.6 * (b - a) {
            moved
        } else {
            (a, b)
        });
    }

    let mut merged: Ranges = vec![tidied[0]];
    for &(start, end) in &tidied[1..] {
        let previous = merged.last_mut().expect("starts with one");
        if start - previous.1 < MIN_GAP_S {
            previous.1 = previous.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    let hundredths = |value: f64| (value * 100.0).round() / 100.0;
    merged
        .into_iter()
        .map(|(start, end)| (hundredths(start), hundredths(end)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::moments::word;

    fn sentence(start: f64, text: &str) -> Vec<Word> {
        text.split(' ')
            .enumerate()
            .map(|(i, w)| {
                let at = start + i as f64 * 0.5;
                word(at, at + 0.4, w)
            })
            .collect()
    }

    /// Three Turkish and two English sentences, back to back.
    fn talk() -> Vec<Word> {
        [
            (100.0, "Bence bu framework gereksiz karmaşık."),
            (
                103.0,
                "Çünkü her şeyi soyutlamaya çalışıyor ve sonunda kimse anlamıyor.",
            ),
            (108.0, "So the real question is why."),
            (111.5, "Nobody asked for this, right?"),
            (114.0, "Neyse devam edelim..."),
        ]
        .iter()
        .flat_map(|(start, text)| sentence(*start, text))
        .collect()
    }

    #[test]
    fn sentence_ends() {
        for done in [
            "bitti.",
            "neden?",
            "aynen!",
            "dedi.\"",
            "(evet.)",
            "çıktı.»",
        ] {
            assert!(ends_sentence(&word(0.0, 1.0, done)), "{done}");
        }
        for open in ["hani...", "yani…", "çünkü", "Rust'ı", "v1.2"] {
            assert!(!ends_sentence(&word(0.0, 1.0, open)), "{open}");
        }
    }

    #[test]
    fn snap_lands_on_word_edges() {
        let words = talk();
        let snapped = snap(&[(100.7, 102.1), (500.0, 510.0)], &words);
        assert_eq!(snapped.len(), 1, "a range with no words is dropped");
        let (start, end) = snapped[0];
        assert!((start - 100.35).abs() < 1e-9, "{start}");
        assert!((end - 102.65).abs() < 1e-9, "{end}");
    }

    #[test]
    fn tidy_moves_edges_to_sentence_boundaries() {
        let words = talk();
        // Starts mid-sentence in the first Turkish sentence, ends mid-way through the second.
        let tidied = tidy(&[(101.0, 106.0)], &words);
        assert_eq!(tidied.len(), 1);
        let (start, end) = tidied[0];
        assert!((start - 99.85).abs() < 1e-9, "back to `Bence`: {start}");
        assert!((end - 107.7).abs() < 1e-9, "on to `anlamıyor.`: {end}");

        // Ends inside the English question: forward to `right?`.
        let (start, end) = tidy(&[(108.0, 112.2)], &words)[0];
        assert!((start - 107.85).abs() < 1e-9, "{start}");
        assert!((end - 114.2).abs() < 1e-9, "{end}");
    }

    #[test]
    fn tidy_does_not_end_on_a_trailing_ellipsis() {
        let words = talk();
        let (_, end) = tidy(&[(111.5, 115.0)], &words)[0];
        assert!(
            (end - 114.2).abs() < 1e-9,
            "back to `right?`, not `edelim...`: {end}"
        );
    }

    #[test]
    fn tidy_keeps_a_range_the_move_would_swallow() {
        let run_on = |from: f64, count: u32| {
            (0..count).map(move |i| {
                let at = from + f64::from(i) * 0.5;
                word(at, at + 0.4, "kelime")
            })
        };
        let words: Vec<Word> = run_on(100.0, 30).collect();
        let (start, end) = tidy(&[(110.0, 114.0)], &words)[0];
        assert!(
            (start - 109.85).abs() < 1e-9,
            "no boundary near: word edges, {start}"
        );
        assert!((end - 114.2).abs() < 1e-9, "{end}");

        let words: Vec<Word> = run_on(100.0, 30)
            .chain([word(115.0, 115.4, "son.")])
            .chain(run_on(115.5, 30))
            .collect();
        assert_eq!(
            tidy(&[(110.0, 118.0)], &words),
            [(110.0, 118.0)],
            "moving the start to `son.` would leave under 60%"
        );
    }

    #[test]
    fn tidy_joins_parts_closer_than_the_min_gap() {
        let words = talk();
        let joined = tidy(&[(100.0, 102.9), (108.0, 110.9)], &words);
        assert_eq!(joined.len(), 1, "{joined:?}");
        let words: Vec<Word> = sentence(0.0, "Birinci cümle burada bitiyor.")
            .into_iter()
            .chain(sentence(60.0, "İkinci cümle de burada bitiyor."))
            .collect();
        let apart = tidy(&[(0.0, 2.0), (60.0, 62.5)], &words);
        assert_eq!(apart.len(), 2, "{apart:?}");
    }

    #[test]
    fn overlap_and_rules() {
        let a = vec![(0.0, 60.0)];
        let b = vec![(30.0, 120.0)];
        assert!((overlap(&a, &b) - 0.5).abs() < 1e-9);
        assert_eq!(overlap(&a, &[(60.0, 90.0)]), 0.0);
        let parts = vec![(0.0, 20.0), (50.0, 70.0)];
        assert!((overlap(&parts, &[(10.0, 60.0)]) - 0.5).abs() < 1e-9);
        assert_eq!(duration(&parts), 40.0);
        assert_eq!(span(&parts), (0.0, 70.0));
        assert!(same_ranges(&parts, &[(0.001, 20.0), (50.0, 69.999)]));
        assert!(!same_ranges(&parts, &[(0.0, 20.0)]));
        assert!(!too_stitched(&parts));
        assert!(too_stitched(&[(0.0, 10.0), (20.0, 30.0), (40.0, 50.0)]));
        assert!(too_stitched(&[(0.0, 10.0), (101.0, 130.0)]));
    }
}

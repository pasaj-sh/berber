//! Long audio is transcribed in windows that overlap a little, so a word cut by one window's
//! edge is whole in the next; the results are stitched back together at a pause.

use super::{Segment, Word};

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Chunk {
    pub index: usize,
    /// Seconds from the start of the audio.
    pub start: f64,
    pub end: f64,
}

/// Windows of `len` seconds, each running `overlap` seconds into the next. A remainder shorter
/// than a tenth of a window is not worth its own and goes to the last one.
pub(crate) fn split(duration: f64, len: f64, overlap: f64) -> Vec<Chunk> {
    if duration <= 0.0 {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    let mut start = 0.0;
    loop {
        let index = chunks.len();
        let end = start + len + overlap;
        if end + len / 10.0 >= duration {
            chunks.push(Chunk {
                index,
                start,
                end: duration,
            });
            return chunks;
        }
        chunks.push(Chunk { index, start, end });
        start += len;
    }
}

/// Joins each chunk's segments into one timeline. Where two chunks overlap, the earlier one
/// keeps the words before a cut and the later one the words after it; the cut is the pause
/// nearest the middle of the overlap, so no word is split.
pub(crate) fn merge(parts: Vec<(Chunk, Vec<Segment>)>) -> Vec<Segment> {
    let cuts: Vec<f64> = parts
        .windows(2)
        .map(|pair| {
            let (earlier, later) = (&pair[0], &pair[1]);
            let words = earlier
                .1
                .iter()
                .chain(&later.1)
                .flat_map(|segment| &segment.words);
            cut(words, later.0.start, earlier.0.end)
        })
        .collect();

    let mut merged: Vec<Segment> = Vec::new();
    for (i, (_, segments)) in parts.into_iter().enumerate() {
        let from = if i == 0 { f64::MIN } else { cuts[i - 1] };
        let to = cuts.get(i).copied().unwrap_or(f64::MAX);
        for segment in segments {
            let words: Vec<Word> = segment
                .words
                .into_iter()
                .filter(|w| (from..to).contains(&middle(w)))
                .collect();
            if let Some(segment) = Segment::from_words(words, &segment.lang) {
                merged.push(segment);
            }
        }
    }
    drop_echoes(merged)
}

fn middle(word: &Word) -> f64 {
    (word.start + word.end) / 2.0
}

/// The point in `from..to` that no word covers and that is nearest the middle, or the middle
/// itself when speech runs through the whole overlap.
fn cut<'a>(words: impl Iterator<Item = &'a Word>, from: f64, to: f64) -> f64 {
    let mid = (from + to) / 2.0;
    let mut spans: Vec<(f64, f64)> = words
        .filter(|w| w.end > from && w.start < to)
        .map(|w| (w.start, w.end))
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut best: Option<f64> = None;
    let mut consider = |gap_start: f64, gap_end: f64| {
        if gap_end <= gap_start {
            return;
        }
        let point = mid.clamp(gap_start, gap_end);
        let point = if point == gap_start || point == gap_end {
            (gap_start + gap_end) / 2.0
        } else {
            point
        };
        if best.is_none_or(|b| (point - mid).abs() < (b - mid).abs()) {
            best = Some(point);
        }
    };
    let mut covered_to = from;
    for (start, end) in spans {
        consider(covered_to, start.min(to));
        covered_to = covered_to.max(end);
    }
    consider(covered_to, to);
    best.unwrap_or(mid)
}

/// Both chunks can hear the same word right at the cut. A word that repeats the one before
/// it while starting before that one ends is such an echo.
fn drop_echoes(segments: Vec<Segment>) -> Vec<Segment> {
    let mut last: Option<Word> = None;
    let mut out = Vec::with_capacity(segments.len());
    for segment in segments {
        let mut words = Vec::with_capacity(segment.words.len());
        for word in segment.words {
            let echo = last.as_ref().is_some_and(|prev| {
                word.start < prev.end - 0.05 && same_word(&prev.word, &word.word)
            });
            if !echo {
                last = Some(word.clone());
                words.push(word);
            }
        }
        if let Some(segment) = Segment::from_words(words, &segment.lang) {
            out.push(segment);
        }
    }
    out
}

fn same_word(a: &str, b: &str) -> bool {
    let key = |s: &str| {
        s.chars()
            .flat_map(char::to_lowercase)
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
    };
    key(a) == key(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::word;

    fn bounds(chunks: &[Chunk]) -> Vec<(f64, f64)> {
        chunks.iter().map(|c| (c.start, c.end)).collect()
    }

    #[test]
    fn splits_into_overlapping_windows() {
        let chunks = split(2000.0, 600.0, 10.0);
        assert_eq!(
            bounds(&chunks),
            [
                (0.0, 610.0),
                (600.0, 1210.0),
                (1200.0, 1810.0),
                (1800.0, 2000.0)
            ]
        );
        assert_eq!(
            chunks.iter().map(|c| c.index).collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
    }

    #[test]
    fn short_audio_is_one_chunk_and_none_is_none() {
        assert_eq!(bounds(&split(135.0, 600.0, 10.0)), [(0.0, 135.0)]);
        assert_eq!(bounds(&split(615.0, 600.0, 10.0)), [(0.0, 615.0)]);
        assert!(split(0.0, 600.0, 10.0).is_empty());
    }

    #[test]
    fn a_tiny_remainder_joins_the_last_chunk() {
        assert_eq!(
            bounds(&split(1225.0, 600.0, 10.0)),
            [(0.0, 610.0), (600.0, 1225.0)]
        );
        assert_eq!(
            bounds(&split(1300.0, 600.0, 10.0)),
            [(0.0, 610.0), (600.0, 1210.0), (1200.0, 1300.0)]
        );
        let long = split(18288.4, 600.0, 10.0);
        assert_eq!(long.len(), 31);
        assert_eq!(long.last().unwrap().end, 18288.4);
        assert!(long.windows(2).all(|w| w[0].end - w[1].start == 10.0));
    }

    fn segment(words: &[(f64, f64, &str)]) -> Segment {
        Segment::from_words(words.iter().map(|&(s, e, t)| word(s, e, t)).collect(), "tr").unwrap()
    }

    fn texts(segments: &[Segment]) -> Vec<&str> {
        segments.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn merge_cuts_at_the_pause_nearest_the_middle() {
        let first = Chunk {
            index: 0,
            start: 0.0,
            end: 110.0,
        };
        let second = Chunk {
            index: 1,
            start: 100.0,
            end: 200.0,
        };
        // Both hear "bugün yayın var" around the overlap; the earlier one garbles the word
        // at its very end, the later one the word at its very start.
        let a = vec![
            segment(&[(90.0, 91.0, "Merhaba"), (91.0, 92.0, "arkadaşlar.")]),
            segment(&[
                (101.0, 102.0, "bugün"),
                (102.2, 104.0, "yayın"),
                (106.2, 107.0, "var."),
                (109.5, 110.0, "Hadi"),
            ]),
        ];
        let b = vec![
            segment(&[
                (100.0, 100.4, "gün"),
                (102.3, 104.1, "yayın"),
                (106.3, 107.1, "var."),
                (108.0, 108.5, "Hadi"),
                (108.6, 109.0, "başlayalım."),
            ]),
            segment(&[(150.0, 151.0, "Tamam.")]),
        ];
        let merged = merge(vec![(first, a), (second, b)]);
        assert_eq!(
            texts(&merged),
            [
                "Merhaba arkadaşlar.",
                "bugün yayın",
                "var. Hadi başlayalım.",
                "Tamam."
            ]
        );
        assert_eq!((merged[1].start, merged[1].end), (101.0, 104.0));
        assert_eq!(merged[2].words[0].start, 106.3);
    }

    #[test]
    fn merge_drops_a_word_both_chunks_heard() {
        let first = Chunk {
            index: 0,
            start: 0.0,
            end: 20.0,
        };
        let second = Chunk {
            index: 1,
            start: 10.0,
            end: 30.0,
        };
        // Continuous speech through the overlap: the cut falls at 15.0, and "commit" sits on
        // it in both chunks with slightly different times.
        let a = vec![segment(&[
            (12.0, 14.0, "bir"),
            (14.0, 15.1, "commit"),
            (15.1, 20.0, "attım"),
        ])];
        let b = vec![segment(&[
            (10.0, 12.0, "dün"),
            (12.0, 14.0, "bir"),
            (14.6, 15.4, "Commit"),
            (15.4, 18.0, "attım"),
            (18.0, 25.0, "sonra"),
        ])];
        let merged = merge(vec![(first, a), (second, b)]);
        assert_eq!(texts(&merged), ["bir commit", "attım sonra"]);
    }

    #[test]
    fn repeated_words_that_follow_each_other_stay() {
        let segments = vec![segment(&[
            (1.0, 1.3, "evet"),
            (1.3, 1.6, "evet"),
            (1.6, 2.0, "evet."),
        ])];
        let chunk = Chunk {
            index: 0,
            start: 0.0,
            end: 5.0,
        };
        assert_eq!(texts(&merge(vec![(chunk, segments)])), ["evet evet evet."]);
    }

    #[test]
    fn cut_points() {
        let w = |s, e| word(s, e, "x");
        assert_eq!(cut([].iter(), 100.0, 110.0), 105.0);
        assert_eq!(cut([w(99.0, 111.0)].iter(), 100.0, 110.0), 105.0);
        assert_eq!(
            cut([w(100.0, 104.0), w(104.5, 110.0)].iter(), 100.0, 110.0),
            104.25
        );
        assert_eq!(cut([w(103.0, 107.5)].iter(), 100.0, 110.0), 101.5);
    }
}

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

    join(&tidied)
}

/// Joins parts less than [`MIN_GAP_S`] apart and rounds times to hundredths.
fn join(ranges: &[(f64, f64)]) -> Ranges {
    let mut merged: Ranges = Vec::with_capacity(ranges.len());
    for &(start, end) in ranges {
        match merged.last_mut() {
            Some(previous) if start - previous.1 < MIN_GAP_S => {
                previous.1 = previous.1.max(end);
            }
            _ => merged.push((start, end)),
        }
    }
    let hundredths = |value: f64| (value * 100.0).round() / 100.0;
    merged
        .into_iter()
        .map(|(start, end)| (hundredths(start), hundredths(end)))
        .collect()
}

/// A loud stretch starting this soon after a cut is the reaction to it.
const REACTION_WITHIN_S: f64 = 2.0;
/// A reaction is followed at most this long past where the cut was asked to end.
const REACTION_MAX_S: f64 = 6.0;
/// Air left after a reaction, so a laugh is not cut off dead.
const BREATH_S: f64 = 0.5;
/// Room left between a reaction and the word next to it.
const WORD_GAP_S: f64 = 0.05;

/// What besides words decides where a cut lands.
#[derive(Debug, Clone, Copy)]
pub struct Sound<'a> {
    /// Loud stretches: laughs, screams, big reactions.
    pub loud: &'a [(f64, f64)],
    /// How much of the wordless build-up asked for before the first word is kept.
    pub lead_s: f64,
    /// Sound is only added while the short stays within this.
    pub max_s: f64,
}

/// Moves asked ranges onto sentence boundaries, as [`snap`] and [`tidy`] do, without losing
/// what happens around the words: the laugh after a punchline and the build-up before a play.
/// Both only grow into wordless time, so a cut still never lands inside a sentence. A range
/// with no words in it is kept if something loud happens there, and dropped otherwise.
pub fn land(asked: &[(f64, f64)], words: &[Word], sound: Sound<'_>) -> Ranges {
    let mut spoken = Vec::with_capacity(asked.len());
    let mut landed = Vec::with_capacity(asked.len());
    for &(start, end) in asked {
        let base = tidy(&snap(&[(start, end)], words), words).first().copied();
        let Some((from, to)) = base else {
            if sound.loud.iter().any(|&(a, b)| a < end && b > start) {
                let range = (start, reaction_end(start, end, end, words, sound.loud));
                spoken.push(range);
                landed.push(range);
            }
            continue;
        };
        spoken.push((from, to));
        landed.push((
            build_up_start(from, start, words, sound),
            reaction_end(from, to, end, words, sound.loud),
        ));
    }
    let mut landed = join(&landed);
    if let (Some(&(from, _)), Some(&(_, to))) = (spoken.first(), spoken.last()) {
        let over = (duration(&landed) - sound.max_s).max(0.0);
        if let Some(last) = landed.last_mut() {
            last.1 = (last.1 - over).max(to.min(last.1));
        }
        let over = (duration(&landed) - sound.max_s).max(0.0);
        if let Some(first) = landed.first_mut() {
            first.0 = (first.0 + over).min(from.max(first.0));
        }
    }
    join(&landed)
}

/// Where a cut of `from..to` that was asked to end at `asked` ends once the reaction after it
/// has landed: before the next word at the latest.
fn reaction_end(from: f64, to: f64, asked: f64, words: &[Word], loud: &[(f64, f64)]) -> f64 {
    let next = words
        .iter()
        .map(|w| w.start)
        .find(|&start| start >= to - 0.3)
        .unwrap_or(f64::INFINITY);
    loud.iter()
        .filter(|&&(a, b)| a < next && a <= asked.max(to) + REACTION_WITHIN_S && b > from)
        .map(|&(a, b)| b.min(asked.max(to).max(a) + REACTION_MAX_S) + BREATH_S)
        .fold(to, f64::max)
        .min((next - WORD_GAP_S).max(to))
}

/// Where a cut whose words start at `from` starts when it was asked to start at `asked`: some
/// of the build-up is kept, and anything loud in it, but no word of the sentence before.
fn build_up_start(from: f64, asked: f64, words: &[Word], sound: Sound<'_>) -> f64 {
    let previous = words
        .iter()
        .map(|w| w.end)
        .take_while(|&end| end <= from + 0.15)
        .last()
        .unwrap_or(0.0);
    let start = sound
        .loud
        .iter()
        .filter(|&&(a, b)| b > asked && a < from)
        .map(|&(a, _)| a - BREATH_S)
        .fold(from - sound.lead_s, f64::min);
    start.max(asked).max(previous + WORD_GAP_S).min(from)
}

/// A cut running over `max_s` ends earlier instead: at the last sentence end that fits, if
/// that keeps at least 80% of it. `None` when nothing fitting is left.
pub fn fit(ranges: &[(f64, f64)], words: &[Word], max_s: f64) -> Option<Ranges> {
    let total = duration(ranges);
    if total <= max_s {
        return Some(ranges.to_vec());
    }
    let (&(start, end), earlier) = ranges.split_last()?;
    let limit = start + max_s - duration(earlier) - 0.3;
    let last = words
        .iter()
        .filter(|w| w.start >= start && w.end <= limit.min(end))
        .rfind(|w| ends_sentence(w))?;
    let mut fitted = earlier.to_vec();
    fitted.push((start, ((last.end + 0.3) * 100.0).round() / 100.0));
    (duration(&fitted) >= 0.8 * total).then_some(fitted)
}

/// Silence inside a short this long, with nothing loud in it, is dead air; a shorter one is
/// not worth a jump cut (see [`MIN_GAP_S`])...
pub const DEAD_AIR_S: f64 = MIN_GAP_S;
/// ...and is cut out, leaving this much of it on each side.
const DEAD_AIR_KEEP_S: f64 = 0.6;

/// The ranges with their dead air cut out: every stretch of at least [`DEAD_AIR_S`] without a
/// word and without a `loud` stretch in it. Each cut is a jump cut, so these do not count
/// against the parts a short may have.
pub fn without_dead_air(ranges: &[(f64, f64)], words: &[Word], loud: &[(f64, f64)]) -> Ranges {
    let mut kept = Vec::with_capacity(ranges.len());
    for &(start, end) in ranges {
        let mut from = start;
        let mut last_end = start;
        for word in words.iter().filter(|w| w.start >= start && w.end <= end) {
            if silent(last_end, word.start, loud) {
                kept.push((from, last_end + DEAD_AIR_KEEP_S));
                from = word.start - DEAD_AIR_KEEP_S;
            }
            last_end = last_end.max(word.end);
        }
        if silent(last_end, end, loud) {
            kept.push((from, last_end + DEAD_AIR_KEEP_S));
        } else {
            kept.push((from, end));
        }
    }
    let hundredths = |value: f64| (value * 100.0).round() / 100.0;
    kept.into_iter()
        .filter(|(a, b)| b - a > 2.0 * DEAD_AIR_KEEP_S)
        .map(|(a, b)| (hundredths(a), hundredths(b)))
        .collect()
}

fn silent(from: f64, to: f64, loud: &[(f64, f64)]) -> bool {
    to - from >= DEAD_AIR_S && !loud.iter().any(|&(a, b)| a < to && b > from)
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
    fn a_cut_a_little_too_long_ends_at_an_earlier_sentence() {
        let words = talk();
        let ranges = [(99.85, 116.0)];
        assert_eq!(fit(&ranges, &words, 20.0), Some(ranges.to_vec()));
        assert_eq!(fit(&ranges, &words, 15.0), Some(vec![(99.85, 114.2)]));
        assert_eq!(
            fit(&ranges, &words, 13.0),
            None,
            "only 11 s of 16 would fit"
        );
        assert_eq!(fit(&ranges, &words, 8.0), None, "too much would go");
    }

    #[test]
    fn dead_air_is_cut_out_unless_something_loud_happens() {
        let mut words = sentence(100.0, "Watch this jump.");
        words.extend(sentence(112.0, "I made it!"));
        words.extend(sentence(122.0, "Okay next."));
        let ranges = [(99.5, 125.0)];
        assert_eq!(
            without_dead_air(&ranges, &words, &[]),
            [(99.5, 102.0), (111.4, 114.0), (121.4, 125.0)]
        );
        assert_eq!(
            without_dead_air(&ranges, &words, &[(105.0, 108.0)]),
            [(99.5, 114.0), (121.4, 125.0)],
            "a loud stretch keeps its silence"
        );
        let talk = sentence(10.0, "one two three four five six");
        assert_eq!(without_dead_air(&[(9.8, 13.2)], &talk, &[]), [(9.8, 13.2)]);
        assert_eq!(
            without_dead_air(&[(0.0, 22.0)], &talk, &[]),
            [(9.4, 13.5)],
            "silence at both ends goes too"
        );
        assert_eq!(
            without_dead_air(&[(9.8, 18.0)], &talk, &[]),
            [(9.8, 18.0)],
            "a pause shorter than a jump cut is worth stays"
        );
    }

    const QUIET: Sound<'static> = Sound {
        loud: &[],
        lead_s: 0.0,
        max_s: 90.0,
    };

    /// A line, 2.6 s of silence, room for a laugh, and a new topic at 125 s.
    fn punchline() -> Vec<Word> {
        let mut words = sentence(100.0, "Dur dur dur şimdi bak.");
        words.extend(sentence(103.0, "Bunu kesin geçiyorum izle beni."));
        words.extend(sentence(125.0, "Neyse devam edelim."));
        words
    }

    #[test]
    fn the_laugh_after_a_punchline_stays_in() {
        let words = punchline();
        let sound = Sound {
            loud: &[(108.0, 114.0)],
            ..QUIET
        };
        assert_eq!(land(&[(100.0, 114.0)], &words, QUIET), [(99.85, 105.7)]);
        assert_eq!(land(&[(100.0, 114.0)], &words, sound), [(99.85, 114.5)]);
        assert_eq!(
            land(&[(100.0, 105.4)], &words, sound),
            [(99.85, 105.7)],
            "2.6 s later is not a reaction to a cut that ended before it"
        );
        let soon = Sound {
            loud: &[(106.5, 110.0)],
            ..QUIET
        };
        assert_eq!(
            land(&[(100.0, 105.4)], &words, soon),
            [(99.85, 110.5)],
            "a laugh right after the asked end is"
        );
        let endless = Sound {
            loud: &[(108.0, 124.0)],
            ..QUIET
        };
        assert_eq!(land(&[(100.0, 110.0)], &words, endless), [(99.85, 116.5)]);
    }

    #[test]
    fn a_reaction_never_runs_into_the_next_sentence() {
        let mut words = sentence(100.0, "Bunu kesin geçiyorum izle.");
        words.extend(sentence(104.0, "Sonra başka bir konu"));
        let sound = Sound {
            loud: &[(102.5, 106.0)],
            ..QUIET
        };
        assert_eq!(land(&[(100.0, 102.0)], &words, sound), [(99.85, 103.95)]);
        let later = Sound {
            loud: &[(104.0, 106.0)],
            ..QUIET
        };
        assert_eq!(
            land(&[(100.0, 102.0)], &words, later),
            [(99.85, 102.2)],
            "loud talk is not a reaction"
        );
    }

    #[test]
    fn the_build_up_is_kept_where_asked_for() {
        let words = punchline();
        let lead = Sound {
            lead_s: 5.0,
            ..QUIET
        };
        assert_eq!(land(&[(90.0, 105.5)], &words, QUIET), [(99.85, 105.7)]);
        assert_eq!(land(&[(90.0, 105.5)], &words, lead), [(94.85, 105.7)]);
        assert_eq!(land(&[(98.0, 105.5)], &words, lead), [(98.0, 105.7)]);
        let scream = Sound {
            loud: &[(93.0, 96.0)],
            ..QUIET
        };
        assert_eq!(land(&[(90.0, 105.5)], &words, scream), [(92.5, 105.7)]);
        assert_eq!(
            land(&[(120.0, 126.5)], &words, lead)[0].0,
            120.0,
            "not before the asked start"
        );
    }

    #[test]
    fn a_wordless_range_needs_something_loud() {
        let words = punchline();
        assert!(land(&[(107.0, 120.0)], &words, QUIET).is_empty());
        let sound = Sound {
            loud: &[(108.0, 114.0)],
            ..QUIET
        };
        assert_eq!(land(&[(107.0, 113.0)], &words, sound), [(107.0, 114.5)]);
        assert_eq!(land(&[(107.0, 113.0)], &[], sound), [(107.0, 114.5)]);
    }

    #[test]
    fn sound_never_pushes_a_short_over_the_limit() {
        let words = punchline();
        let sound = |max_s| Sound {
            loud: &[(108.0, 114.0)],
            lead_s: 5.0,
            max_s,
        };
        let asked = [(95.0, 114.0)];
        assert_eq!(land(&asked, &words, sound(90.0)), [(95.0, 114.5)]);
        assert_eq!(land(&asked, &words, sound(15.0)), [(95.0, 110.0)]);
        assert_eq!(land(&asked, &words, sound(8.0)), [(97.7, 105.7)]);
        assert_eq!(
            land(&asked, &words, sound(3.0)),
            [(99.85, 105.7)],
            "the words themselves are left to `fit`"
        );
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

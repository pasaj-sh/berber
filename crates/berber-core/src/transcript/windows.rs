//! Speech is transcribed a window at a time, each window up to Whisper's 30 seconds and in one
//! language, so a song or a clip in another language is written in that language.

use super::engine::GAP_S;

/// Whisper hears 30 seconds at once.
pub(crate) const WINDOW_S: f64 = 30.0;

/// A pause this long starts a new window: what comes after it is likely something else, a
/// clip or a song, and is better heard on its own.
pub(crate) const PAUSE_S: f64 = 5.0;

/// A window leaves the stream's main language only when another one is this likely...
const SWITCH_P: f32 = 0.7;
/// ...and this much likelier than the main one. Turkish full of English terms often comes out
/// as a near tie, and it has to stay Turkish.
const SWITCH_MARGIN: f32 = 0.3;
/// A hum or a laugh of a second or two passes for any language, so a window with less speech
/// than this switches only when the detection is all but certain.
const SHORT_S: f64 = 4.0;
const SHORT_SWITCH_P: f32 = 0.95;

/// Packs stretches of speech, in order, into windows that fit in `max` seconds once laid end to
/// end with short gaps, starting a new one after a pause of `pause` seconds or more. A stretch
/// longer than `max` is cut into pieces of `max`.
pub(crate) fn group(spans: &[(f64, f64)], max: f64, pause: f64) -> Vec<Vec<(f64, f64)>> {
    let mut windows: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut len = 0.0;
    let pieces = spans.iter().flat_map(|&(start, end)| {
        let count = ((end - start) / max).ceil().max(1.0) as usize;
        let step = (end - start) / count as f64;
        (0..count).map(move |i| {
            let from = start + i as f64 * step;
            (from, if i + 1 == count { end } else { from + step })
        })
    });
    for (start, end) in pieces {
        if end <= start {
            continue;
        }
        let piece = end - start;
        match windows.last_mut() {
            Some(window)
                if len + GAP_S + piece <= max
                    && window.last().is_some_and(|last| start - last.1 < pause) =>
            {
                window.push((start, end));
                len += GAP_S + piece;
            }
            _ => {
                windows.push(vec![(start, end)]);
                len = piece;
            }
        }
    }
    windows
}

/// The language id a window with `speech` seconds of speech is transcribed in, from Whisper's
/// probability for each language: the main language unless another one clearly wins.
pub(crate) fn choose(probabilities: &[f32], main: Option<usize>, speech: f64) -> usize {
    let Some((top, &top_p)) = probabilities
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
    else {
        return main.unwrap_or(0);
    };
    let Some(main) = main else {
        return top;
    };
    let main_p = probabilities.get(main).copied().unwrap_or(0.0);
    let needed = if speech < SHORT_S {
        SHORT_SWITCH_P
    } else {
        SWITCH_P
    };
    if top_p >= needed && top_p - main_p >= SWITCH_MARGIN {
        top
    } else {
        main
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_speech_into_windows() {
        let spans = [(0.0, 10.0), (12.0, 20.0), (25.0, 36.0), (40.0, 41.0)];
        assert_eq!(
            group(&spans, 30.0, 10.0),
            [
                vec![(0.0, 10.0), (12.0, 20.0), (25.0, 36.0)],
                vec![(40.0, 41.0)]
            ]
        );
        assert_eq!(
            group(&spans, 30.0, 5.0),
            [
                vec![(0.0, 10.0), (12.0, 20.0)],
                vec![(25.0, 36.0), (40.0, 41.0)]
            ],
            "a pause of 5 s starts a window"
        );
        assert_eq!(group(&[(0.0, 10.0), (11.0, 30.6)], 30.0, 5.0).len(), 1);
        assert_eq!(group(&[(0.0, 10.0), (11.0, 30.8)], 30.0, 5.0).len(), 2);
        assert!(group(&[], 30.0, 5.0).is_empty());
        assert!(group(&[(5.0, 5.0)], 30.0, 5.0).is_empty());
    }

    #[test]
    fn cuts_long_speech() {
        assert_eq!(
            group(&[(100.0, 190.0), (191.0, 192.0)], 30.0, 5.0),
            [
                vec![(100.0, 130.0)],
                vec![(130.0, 160.0)],
                vec![(160.0, 190.0)],
                vec![(191.0, 192.0)],
            ]
        );
    }

    #[test]
    fn leaves_the_main_language_only_for_a_clear_winner() {
        let (tr, en, de) = (0, 1, 2);
        let probabilities = |tr_p: f32, en_p: f32, de_p: f32| vec![tr_p, en_p, de_p];
        assert_eq!(choose(&probabilities(0.1, 0.85, 0.05), Some(tr), 10.0), en);
        assert_eq!(
            choose(&probabilities(0.3, 0.68, 0.02), Some(tr), 10.0),
            tr,
            "not sure"
        );
        assert_eq!(
            choose(&probabilities(0.45, 0.72, 0.0), Some(tr), 10.0),
            tr,
            "mixed"
        );
        assert_eq!(choose(&probabilities(0.9, 0.1, 0.0), Some(tr), 10.0), tr);
        assert_eq!(choose(&probabilities(0.2, 0.3, 0.5), Some(tr), 10.0), tr);
        assert_eq!(choose(&probabilities(0.2, 0.3, 0.5), None, 10.0), de);
        assert_eq!(choose(&[], Some(en), 10.0), en);

        assert_eq!(
            choose(&probabilities(0.01, 0.9, 0.0), Some(tr), 1.5),
            tr,
            "a hum"
        );
        assert_eq!(choose(&probabilities(0.0, 0.99, 0.0), Some(tr), 1.5), en);
    }
}

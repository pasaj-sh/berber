//! whisper.cpp, through whisper-rs. Everything that touches the library is in this file.

use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use whisper_rs::{
    DtwMode, DtwModelPreset, DtwParameters, FullParams, SamplingStrategy, WhisperContext,
    WhisperContextParameters, WhisperState, WhisperVadContext, WhisperVadContextParams,
    WhisperVadParams,
};

use super::Word;
use super::wav::SAMPLE_RATE;
use crate::models::Alignment;
use crate::pipeline::Cancel;
use crate::{Error, Result};

/// Silence put between stretches of speech when the pauses between them are cut out.
pub(crate) const GAP_S: f64 = 0.3;

/// The GPU backend this build of berber runs whisper.cpp on, or `cpu`.
pub fn backend() -> &'static str {
    if cfg!(feature = "cuda") {
        "cuda"
    } else if cfg!(feature = "vulkan") {
        "vulkan"
    } else if cfg!(any(feature = "metal", target_os = "macos")) {
        "metal"
    } else {
        "cpu"
    }
}

pub(crate) struct Engine {
    ctx: WhisperContext,
    state: WhisperState,
    vad: WhisperVadContext,
    threads: usize,
    dtw: bool,
}

pub(crate) struct Load<'a> {
    pub model: &'a Path,
    pub vad_model: &'a Path,
    /// Cross-attention alignment heads for word times, if the model has known ones.
    pub alignment: Option<Alignment>,
}

impl Engine {
    pub fn load(load: Load<'_>) -> Result<Self> {
        whisper_rs::install_logging_hooks();
        let threads = threads();
        let mut params = WhisperContextParameters::default();
        if let Some(alignment) = load.alignment {
            let model_preset = match alignment {
                Alignment::Small => DtwModelPreset::Small,
                Alignment::LargeV3 => DtwModelPreset::LargeV3,
                Alignment::LargeV3Turbo => DtwModelPreset::LargeV3Turbo,
            };
            params.dtw_parameters(DtwParameters {
                mode: DtwMode::ModelPreset { model_preset },
                ..DtwParameters::default()
            });
        } else {
            // whisper.cpp turns word alignment off when flash attention is on.
            params.flash_attn(true);
        }
        let ctx = WhisperContext::new_with_params(load.model, params)
            .map_err(whisper_error("could not load the speech model"))?;
        let state = ctx
            .create_state()
            .map_err(whisper_error("could not set up the speech model"))?;

        let mut vad_params = WhisperVadContextParams::default();
        vad_params.set_n_threads(threads as i32);
        let vad_path = load
            .vad_model
            .to_str()
            .ok_or_else(|| Error::NonUtf8Path(load.vad_model.to_path_buf()))?;
        let vad = WhisperVadContext::new(vad_path, vad_params)
            .map_err(whisper_error("could not load the voice activity model"))?;
        Ok(Self {
            ctx,
            state,
            vad,
            threads,
            dtw: load.alignment.is_some(),
        })
    }

    /// Where people speak in `samples`, as `(start, end)` seconds.
    pub fn speech(&mut self, samples: &[f32]) -> Result<Vec<(f64, f64)>> {
        if samples.is_empty() {
            return Ok(Vec::new());
        }
        let mut params = WhisperVadParams::default();
        params.set_min_silence_duration(1000);
        params.set_max_speech_duration((super::windows::WINDOW_S - 2.0) as f32);
        params.set_speech_pad(300);
        let segments = self
            .vad
            .segments_from_samples(params, samples)
            .map_err(whisper_error("voice activity detection failed"))?;
        let duration = samples.len() as f64 / f64::from(SAMPLE_RATE);
        let mut spans: Vec<(f64, f64)> = Vec::new();
        for segment in segments {
            let start = (f64::from(segment.start) / 100.0).clamp(0.0, duration);
            let end = (f64::from(segment.end) / 100.0).clamp(start, duration);
            match spans.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ if end > start => spans.push((start, end)),
                _ => {}
            }
        }
        Ok(spans)
    }

    /// The probability of each of Whisper's languages, indexed by its language id, for the
    /// first 30 seconds of `speech`.
    pub fn language_probabilities(&mut self, speech: &[f32]) -> Result<Vec<f32>> {
        self.state
            .pcm_to_mel(speech, self.threads)
            .map_err(whisper_error("language detection failed"))?;
        let (_, probabilities) = self
            .state
            .lang_detect(0, self.threads)
            .map_err(whisper_error("language detection failed"))?;
        Ok(probabilities)
    }

    /// Transcribes `speech` in `language`, as the words of each segment Whisper found, timed in
    /// seconds of `speech`. `progress` gets the percentage done, and `cancel` stops the run
    /// between steps of the model.
    pub fn transcribe(
        &mut self,
        speech: &[f32],
        language: &str,
        prompt: Option<&str>,
        progress: impl FnMut(i32) + 'static,
        cancel: &Cancel,
    ) -> Result<Vec<Vec<Word>>> {
        let mut params = FullParams::new(SamplingStrategy::BeamSearch {
            beam_size: 5,
            patience: -1.0,
        });
        params.set_n_threads(self.threads as i32);
        params.set_language(Some(language));
        params.set_no_context(true);
        params.set_token_timestamps(true);
        params.set_suppress_nst(true);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params.set_print_special(false);
        if let Some(prompt) = prompt {
            params.set_initial_prompt(prompt);
        }
        params.set_progress_callback_safe(progress);
        // whisper-rs 0.16's `set_abort_callback_safe` calls the closure through the wrong
        // pointer type, so the flag is handed to whisper.cpp directly.
        let stop: *const AtomicBool = cancel.flag();
        // SAFETY: `stop` points into `cancel`, which outlives the `full` call below.
        unsafe {
            params.set_abort_callback(Some(should_abort));
            params.set_abort_callback_user_data(stop.cast_mut().cast());
        }

        let result = self.state.full(params, speech);
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        result.map_err(whisper_error("transcription failed"))?;

        let eot = self.ctx.token_eot();
        let mut segments = Vec::new();
        for segment in self.state.as_iter() {
            let end = segment.end_timestamp();
            let tokens: Vec<Token> = (0..segment.n_tokens())
                .filter_map(|i| segment.get_token(i))
                .filter(|token| token.token_id() < eot)
                .map(|token| {
                    let data = token.token_data();
                    Token {
                        text: token.to_bytes().unwrap_or_default().to_vec(),
                        t0: data.t0,
                        t1: data.t1,
                        t_dtw: data.t_dtw,
                        p: data.p,
                    }
                })
                .collect();
            segments.push(words_from_tokens(&tokens, end, self.dtw));
        }
        Ok(segments)
    }
}

unsafe extern "C" fn should_abort(flag: *mut c_void) -> bool {
    // SAFETY: whisper.cpp passes back the `AtomicBool` pointer `transcribe` gave it.
    unsafe { (*flag.cast::<AtomicBool>()).load(Ordering::Relaxed) }
}

/// Whisper's code for the language with this id, e.g. `tr`.
pub(crate) fn language_code(id: usize) -> &'static str {
    i32::try_from(id)
        .ok()
        .and_then(whisper_rs::get_lang_str)
        .unwrap_or("en")
}

pub(crate) fn language_id(code: &str) -> Option<usize> {
    whisper_rs::get_lang_id(code).and_then(|id| usize::try_from(id).ok())
}

fn threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get().min(8))
}

fn whisper_error(what: &'static str) -> impl FnOnce(whisper_rs::WhisperError) -> Error {
    move |err| Error::Whisper(format!("{what}: {err}"))
}

/// One token of Whisper's output; times are in centiseconds of the audio it was given.
#[derive(Debug, Clone)]
pub(crate) struct Token {
    pub text: Vec<u8>,
    pub t0: i64,
    pub t1: i64,
    /// From cross-attention alignment, or -1 without it.
    pub t_dtw: i64,
    pub p: f32,
}

/// Whole words from tokens: a token starting with a space starts a word, any other token
/// continues it. Turkish letters can be split across tokens, so text is joined as bytes.
/// Times are seconds of the audio Whisper was given.
pub(crate) fn words_from_tokens(tokens: &[Token], segment_end: i64, dtw: bool) -> Vec<Word> {
    let mut groups: Vec<Vec<&Token>> = Vec::new();
    for token in tokens {
        match groups.last_mut() {
            Some(group) if !token.text.starts_with(b" ") => group.push(token),
            _ => groups.push(vec![token]),
        }
    }
    let cs = |t: i64| t as f64 / 100.0;
    let starts: Vec<i64> = groups
        .iter()
        .map(|group| {
            if dtw && group[0].t_dtw >= 0 {
                group[0].t_dtw
            } else {
                group[0].t0
            }
        })
        .collect();
    groups
        .iter()
        .enumerate()
        .filter_map(|(i, group)| {
            let bytes: Vec<u8> = group.iter().flat_map(|t| t.text.iter().copied()).collect();
            let text = String::from_utf8_lossy(&bytes).trim().to_string();
            if text.is_empty() {
                return None;
            }
            let start = starts[i];
            let end = if dtw && group[0].t_dtw >= 0 {
                let next = starts.get(i + 1).copied().unwrap_or(segment_end);
                next.min(start + MAX_WORD_CS).max(start + 2)
            } else {
                group.last().map_or(start, |t| t.t1).max(start)
            };
            let prob = group.iter().map(|t| f64::from(t.p)).sum::<f64>() / group.len() as f64;
            Some(Word {
                start: cs(start),
                end: cs(end),
                word: text,
                prob,
            })
        })
        .collect()
}

/// Alignment gives where each word starts; a word running into a long pause would otherwise
/// end where the next one starts.
const MAX_WORD_CS: i64 = 150;

/// Speech cut out of a stretch of audio and laid end to end with short gaps, with the way
/// back from a time in the cut-down audio to the original.
#[derive(Debug)]
pub(crate) struct Splice {
    /// `(start in the cut-down audio, start in the original, length)`, seconds.
    pieces: Vec<(f64, f64, f64)>,
}

impl Splice {
    pub fn new(spans: &[(f64, f64)]) -> Self {
        let mut at = 0.0;
        let mut pieces = Vec::with_capacity(spans.len());
        for &(start, end) in spans {
            let len = end - start;
            if len <= 0.0 {
                continue;
            }
            pieces.push((at, start, len));
            at += len + GAP_S;
        }
        Self { pieces }
    }

    pub fn gather(&self, samples: &[f32]) -> Vec<f32> {
        let index = |seconds: f64| ((seconds * f64::from(SAMPLE_RATE)) as usize).min(samples.len());
        let mut out = Vec::new();
        for (i, &(_, from, len)) in self.pieces.iter().enumerate() {
            if i > 0 {
                out.resize(out.len() + index(GAP_S), 0.0);
            }
            out.extend_from_slice(&samples[index(from)..index(from + len)]);
        }
        out
    }

    /// A time inside a gap maps to the end of the speech before it.
    pub fn to_original(&self, t: f64) -> f64 {
        match self.piece(t) {
            Some((at, from, len)) => from + (t - at).clamp(0.0, len),
            None => t,
        }
    }

    /// A word ends in the stretch of speech it starts in, not after the pause that was cut.
    pub fn span_to_original(&self, start: f64, end: f64) -> (f64, f64) {
        let original_start = self.to_original(start);
        let piece_end = self
            .piece(start)
            .map_or(f64::MAX, |(_, from, len)| from + len);
        let original_end = self.to_original(end).min(piece_end).max(original_start);
        (original_start, original_end)
    }

    fn piece(&self, t: f64) -> Option<(f64, f64, f64)> {
        let i = self.pieces.partition_point(|&(at, _, _)| at <= t);
        self.pieces.get(i.saturating_sub(1)).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(text: &str, t0: i64, t1: i64, t_dtw: i64) -> Token {
        Token {
            text: text.as_bytes().to_vec(),
            t0,
            t1,
            t_dtw,
            p: 0.5,
        }
    }

    #[test]
    fn tokens_become_words() {
        let mut split = token(" ağ", 120, 140, 118);
        split.text.truncate(2);
        split.text.push("ğ".as_bytes()[0]);
        let mut rest = token("", 140, 150, 139);
        rest.text = vec!["ğ".as_bytes()[1]];
        rest.p = 1.0;
        let tokens = vec![
            token(" Notion", 0, 40, 2),
            token("'un", 40, 60, 38),
            token(" sayfası", 70, 110, 72),
            token(".", 110, 112, 109),
            split,
            rest,
        ];
        let words = words_from_tokens(&tokens, 160, false);
        let texts: Vec<&str> = words.iter().map(|w| w.word.as_str()).collect();
        assert_eq!(texts, ["Notion'un", "sayfası.", "ağ"]);
        assert_eq!((words[0].start, words[0].end), (0.0, 0.6));
        assert_eq!((words[2].start, words[2].end), (1.2, 1.5));
        assert_eq!(words[2].prob, 0.75);

        let aligned = words_from_tokens(&tokens, 160, true);
        assert_eq!((aligned[0].start, aligned[0].end), (0.02, 0.72));
        assert_eq!((aligned[1].start, aligned[1].end), (0.72, 1.18));
        assert_eq!((aligned[2].start, aligned[2].end), (1.18, 1.6));
    }

    #[test]
    fn long_pauses_do_not_stretch_aligned_words() {
        let tokens = vec![token(" Evet", 0, 50, 10), token(" tamam", 800, 900, 820)];
        let words = words_from_tokens(&tokens, 1000, true);
        assert_eq!((words[0].start, words[0].end), (0.1, 1.6));
        assert_eq!((words[1].start, words[1].end), (8.2, 9.7));
    }

    #[test]
    fn splice_maps_back_to_original_times() {
        let splice = Splice::new(&[(2.0, 4.0), (10.0, 10.5), (20.0, 20.0)]);
        assert_eq!(splice.to_original(0.0), 2.0);
        assert_eq!(splice.to_original(1.5), 3.5);
        assert_eq!(splice.to_original(2.1), 4.0, "inside the gap");
        assert_eq!(splice.to_original(2.3), 10.0);
        assert_eq!(splice.to_original(2.55), 10.25);
        assert_eq!(splice.to_original(99.0), 10.5);
        assert_eq!(
            splice.span_to_original(1.5, 2.4),
            (3.5, 4.0),
            "cut at its speech"
        );
        assert_eq!(splice.span_to_original(2.4, 2.5), (10.1, 10.2));

        let samples: Vec<f32> = (0..16_000 * 12).map(|i| i as f32).collect();
        let speech = splice.gather(&samples);
        assert_eq!(speech.len(), 32_000 + 4_800 + 8_000);
        assert_eq!(speech[0], 32_000.0);
        assert_eq!(speech[32_000], 0.0);
        assert_eq!(speech[36_800], 160_000.0);
        assert!(Splice::new(&[]).gather(&samples).is_empty());
        assert_eq!(Splice::new(&[]).to_original(3.0), 3.0);
    }
}

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::thread;
use std::time::Duration;

use super::{Cancel, Stage, StageContext, clock};
use crate::models::{self, Models};
use crate::settings::Profile;
use crate::transcript::chunks::{self, Chunk};
use crate::transcript::engine::{self, Engine, Load, Splice};
use crate::transcript::parts::{Parts, Recipe};
use crate::transcript::wav::{SAMPLE_RATE, Wav};
use crate::transcript::windows::{self, WINDOW_S};
use crate::transcript::{self, Meta, Segment, clean};
use crate::{Error, Result};

const CHUNK_S: f64 = 600.0;
const OVERLAP_S: f64 = 10.0;

/// How much speech the language is detected from, at each place it is looked for.
const LANGUAGE_SPEECH_S: f64 = 30.0;
/// How far from each place to look for that much speech.
const LANGUAGE_SEARCH_S: f64 = 180.0;

/// Transcribes `audio.wav` into `transcript.jsonl`, ten minutes at a time. Finished chunks are
/// kept in `transcript.parts`, so a cancelled run picks up at the chunk it stopped in. Within a
/// chunk, speech goes through the model in windows of up to 30 seconds, each in the language it
/// is heard in.
pub struct Transcript;

impl Stage for Transcript {
    fn name(&self) -> &'static str {
        "transcript"
    }

    fn run(&self, ctx: &mut StageContext) -> Result<()> {
        let id = ctx.stream().id;
        let audio = ctx.paths().audio_path(id);
        if !audio.is_file() {
            return Err(Error::MissingFile(audio));
        }
        let model = ctx.settings().whisper_model;
        let (model_path, vad_path) = Models::new(ctx.paths())?.require(model)?;
        let file = models::file(model);
        let profile = ctx.settings().profile;
        let vocabulary = ctx.settings().vocabulary.clone();

        let mut wav = Wav::open(&audio)?;
        let total = wav.duration();
        let chunks = chunks::split(total, CHUNK_S, OVERLAP_S);
        let recipe = Recipe {
            model_file: file.name.to_string(),
            chunk_s: CHUNK_S,
            overlap_s: OVERLAP_S,
            window_s: WINDOW_S,
            pause_s: windows::PAUSE_S,
            prompts: ["tr", "en"]
                .iter()
                .filter_map(|lang| transcript::prompt(profile, lang, &vocabulary, None))
                .collect(),
            language: None,
        };
        let mut parts = Parts::open(&ctx.paths().transcript_parts_dir(id), recipe)?;

        let mut engine: Option<Engine> = None;
        let mut language = parts.language().map(str::to_string);
        let mut results = Vec::with_capacity(chunks.len());
        for (i, chunk) in chunks.iter().enumerate() {
            if let Some(segments) = parts.get(chunk) {
                results.push((*chunk, segments));
                continue;
            }
            ctx.check_cancelled()?;
            let until = chunks.get(i + 1).map_or(total, |next| next.start);
            if engine.is_none() {
                let at = format!("{} of {}", clock(chunk.start), clock(total));
                ctx.progress(chunk.start / total, Some(&at))?;
                engine = Some(Engine::load(Load {
                    model: &model_path,
                    vad_model: &vad_path,
                    alignment: file.alignment,
                })?);
            }
            let engine = engine.as_mut().expect("loaded above");
            let language = match &language {
                Some(language) => language.clone(),
                None => {
                    let detected = detect_language(engine, &mut wav, total)?;
                    parts.set_language(&detected)?;
                    language.insert(detected).clone()
                }
            };
            let samples = wav.read(chunk.start, chunk.end)?;
            let job = Job {
                chunk,
                until,
                total,
                main_language: &language,
                profile,
                vocabulary: &vocabulary,
            };
            let segments = transcribe_chunk(ctx, engine, &samples, job)?;
            parts.save(chunk, &segments)?;
            results.push((*chunk, segments));
        }

        let segments = clean::clean(chunks::merge(results));
        let (primary, languages) = transcript::languages(&segments);
        transcript::write(&ctx.paths().transcript_path(id), &segments)?;
        transcript::write_meta(
            &ctx.paths().transcript_meta_path(id),
            &Meta {
                model,
                model_file: file.name.to_string(),
                primary,
                languages: languages.clone(),
                duration_s: total,
                backend: engine::backend().to_string(),
                created_at: format!("{:.0}", jiff::Timestamp::now()),
            },
        )?;
        parts.remove()?;
        let words: usize = segments.iter().map(|s| s.words.len()).sum();
        ctx.progress(1.0, Some(&summary(words, &languages)))
    }
}

/// `11071 words: tr 97%, en 3%`, leaving out languages under 1%.
fn summary(words: usize, languages: &std::collections::BTreeMap<String, f64>) -> String {
    let total: f64 = languages.values().sum();
    let mut shares: Vec<(&String, f64)> = languages
        .iter()
        .map(|(lang, seconds)| (lang, seconds / total * 100.0))
        .filter(|(_, share)| *share >= 1.0)
        .collect();
    shares.sort_by(|a, b| b.1.total_cmp(&a.1));
    let shares: Vec<String> = shares
        .iter()
        .map(|(lang, share)| format!("{lang} {share:.0}%"))
        .collect();
    if shares.is_empty() {
        format!("{words} words")
    } else {
        format!("{words} words: {}", shares.join(", "))
    }
}

struct Job<'a> {
    chunk: &'a Chunk,
    /// Where the next chunk starts: progress runs up to here, not into the overlap.
    until: f64,
    total: f64,
    /// What a window is transcribed in unless another language clearly wins.
    main_language: &'a str,
    profile: Profile,
    vocabulary: &'a [String],
}

/// Runs the model on its own thread so progress keeps coming while it works.
fn transcribe_chunk(
    ctx: &mut StageContext,
    engine: &mut Engine,
    samples: &[f32],
    job: Job<'_>,
) -> Result<Vec<Segment>> {
    let permille = Arc::new(AtomicI32::new(0));
    let cancel = ctx.cancel_flag();
    thread::scope(|scope| {
        let worker = scope.spawn({
            let permille = permille.clone();
            let job = &job;
            move || transcribe_windows(engine, samples, job, &permille, &cancel)
        });
        let mut reported = Ok(());
        while !worker.is_finished() {
            if reported.is_ok() {
                let done = f64::from(permille.load(Ordering::Relaxed).clamp(0, 1000)) / 1000.0;
                let at = job.chunk.start + done * (job.until - job.chunk.start);
                let message = format!("{} of {}", clock(at), clock(job.total));
                reported = ctx.progress(at / job.total, Some(&message));
            }
            thread::sleep(Duration::from_millis(200));
        }
        let segments = worker
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
        reported.map(|()| segments)
    })
}

/// Each window is heard in its own language, with the end of the window before it as context
/// when that one was in the same language.
fn transcribe_windows(
    engine: &mut Engine,
    samples: &[f32],
    job: &Job<'_>,
    permille: &Arc<AtomicI32>,
    cancel: &Cancel,
) -> Result<Vec<Segment>> {
    let windows = windows::group(&engine.speech(samples)?, WINDOW_S, windows::PAUSE_S);
    let main = engine::language_id(job.main_language);
    let lengths: Vec<f64> = windows
        .iter()
        .map(|w| w.iter().map(|s| s.1 - s.0).sum())
        .collect();
    let speech_total: f64 = lengths.iter().sum::<f64>().max(f64::EPSILON);
    let mut done = 0.0;
    let mut previous: Option<(&'static str, String)> = None;
    let mut segments = Vec::new();
    for (window, length) in windows.iter().zip(&lengths) {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let splice = Splice::new(window);
        let speech = splice.gather(samples);
        let probabilities = engine.language_probabilities(&speech)?;
        let lang = engine::language_code(windows::choose(&probabilities, main, *length));
        let carried = previous
            .as_ref()
            .filter(|(previous_lang, _)| *previous_lang == lang)
            .map(|(_, text)| text.as_str());
        let prompt = transcript::prompt(job.profile, lang, job.vocabulary, carried);

        let base = done / speech_total;
        let share = length / speech_total;
        let progress = permille.clone();
        let on_progress = move |percent: i32| {
            let value = (base + share * f64::from(percent) / 100.0) * 1000.0;
            progress.store(value as i32, Ordering::Relaxed);
        };
        let found = engine.transcribe(&speech, lang, prompt.as_deref(), on_progress, cancel)?;
        let offset = job.chunk.start;
        let mut text = Vec::new();
        for words in found {
            let words: Vec<_> = words
                .into_iter()
                .map(|w| {
                    let (start, end) = splice.span_to_original(w.start, w.end);
                    transcript::Word {
                        start: offset + start,
                        end: offset + end,
                        ..w
                    }
                })
                .collect();
            if let Some(segment) = Segment::from_words(words, lang) {
                text.push(segment.text.clone());
                segments.push(segment);
            }
        }
        previous = Some((lang, text.join(" ")));
        done += length;
        permille.store((done / speech_total * 1000.0) as i32, Ordering::Relaxed);
    }
    Ok(segments)
}

/// Streams often open with music, so the language is detected from speech in three places,
/// at the start, a third and two thirds of the way in, and the most likely one overall wins.
fn detect_language(engine: &mut Engine, wav: &mut Wav, total: f64) -> Result<String> {
    let starts: &[f64] = if total > 3.0 * LANGUAGE_SEARCH_S {
        &[0.0, total / 3.0, total * 2.0 / 3.0]
    } else {
        &[0.0]
    };
    let mut sums: Vec<f32> = Vec::new();
    for &start in starts {
        let window = wav.read(start, start + LANGUAGE_SEARCH_S)?;
        let mut speech = Splice::new(&engine.speech(&window)?).gather(&window);
        speech.truncate((LANGUAGE_SPEECH_S * f64::from(SAMPLE_RATE)) as usize);
        if speech.len() < 3 * SAMPLE_RATE as usize {
            continue;
        }
        let probabilities = engine.language_probabilities(&speech)?;
        sums.resize(probabilities.len(), 0.0);
        for (sum, p) in sums.iter_mut().zip(probabilities) {
            *sum += p;
        }
    }
    if sums.is_empty() {
        let window = wav.read(0.0, LANGUAGE_SPEECH_S)?;
        if window.is_empty() {
            return Ok(String::new());
        }
        sums = engine.language_probabilities(&window)?;
    }
    let best = sums
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map_or(0, |(id, _)| id);
    Ok(engine::language_code(best).to_string())
}

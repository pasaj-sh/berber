use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::ask::{self, Connect, Spend};
use super::{Stage, StageContext};
use crate::llm::{Effort, Request, Structured, schema_for};
use crate::moments::parts::{self, Parts};
use crate::moments::{self, Candidate, Candidates, Timeline, clock, parse_clock};
use crate::profile::{FIND_INSTRUCTION, Kind};
use crate::settings::{LlmEffort, LlmModel, Profile};
use crate::signals::{self, Signals};
use crate::{Error, Message, Result, chat, transcript};

/// Seconds of stream per question...
const WINDOW_S: f64 = 20.0 * 60.0;
/// ...each starting this long before the previous one ends, so no moment is cut in two.
const OVERLAP_S: f64 = 3.0 * 60.0;
/// The longest line the find pass reads.
const LINE_S: f64 = 12.0;
/// A window with this many words has something to say; when the find model still reports
/// nothing in it, it is asked once more.
const TALKATIVE_WORDS: usize = 300;
const ASKS: usize = 2;

/// Reads the whole stream in overlapping windows and asks the find model for candidate moments
/// in each, with chat and signals inline. The answer for each window is kept in
/// `moments.parts`; the candidates, without the duplicates the overlaps make, go to
/// `moments.json`.
pub struct Moments {
    connect: Connect,
}

impl Default for Moments {
    fn default() -> Self {
        Self::new(ask::connect_from_settings())
    }
}

impl Moments {
    pub fn new(connect: Connect) -> Self {
        Self { connect }
    }
}

/// What the find model answers for one window.
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
pub struct Found {
    pub segments: Vec<FoundSegment>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
pub struct FoundSegment {
    /// H:MM:SS
    pub start: String,
    /// H:MM:SS
    pub end: String,
    pub topic: String,
    pub kind: Kind,
    /// 1-10
    pub score: u8,
    pub why: String,
}

impl Structured for Found {}

/// The candidates of one window, as kept in `moments.parts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Part {
    start: f64,
    end: f64,
    candidates: Vec<Candidate>,
    spend: Spend,
}

/// What the parts were asked with; with another recipe they are asked again.
#[derive(Serialize)]
struct Recipe<'a> {
    profile: Profile,
    model: LlmModel,
    effort: LlmEffort,
    prompts: String,
    language: &'a str,
    window_s: f64,
    overlap_s: f64,
    signals: u32,
    transcript: &'a str,
}

impl Stage for Moments {
    fn name(&self) -> &'static str {
        "moments"
    }

    fn run(&self, ctx: &mut StageContext) -> Result<()> {
        let id = ctx.stream().id;
        let settings = ctx.settings().clone();
        let paths = ctx.paths().clone();
        let spec = settings.profile.spec();
        let transcript_path = paths.transcript_path(id);
        if !transcript_path.is_file() {
            return Err(Error::MissingFile(transcript_path));
        }
        let segments = transcript::read(&transcript_path)?;
        let meta = transcript::read_meta(&paths.transcript_meta_path(id)).ok();
        let language = moments::stream_language(meta.as_ref(), &settings);
        let signals = Signals::read(&paths.signals_path(id))?;
        let chat_path = paths.chat_path(id);
        let messages = if chat_path.is_file() {
            chat::read(&chat_path, None)?
        } else {
            Vec::new()
        };

        let words = moments::words(&segments);
        let timeline = Timeline::new(moments::lines(&words, LINE_S), &messages, Some(&signals));
        let total = words
            .last()
            .map_or(0.0, |w| w.end)
            .max(signals.last_event());
        let windows = moments::windows(total, WINDOW_S, OVERLAP_S);

        let system = spec.find_system(&language);
        let model = settings.llm_find_model;
        let created = meta.as_ref().map_or("", |meta| meta.created_at.as_str());
        let recipe = Recipe {
            profile: settings.profile,
            model,
            effort: settings.llm_effort,
            prompts: parts::fingerprint(&[
                &system,
                FIND_INSTRUCTION,
                &schema_for::<Found>().to_string(),
            ]),
            language: &language,
            window_s: WINDOW_S,
            overlap_s: OVERLAP_S,
            signals: signals::VERSION,
            transcript: created,
        };
        let parts = Parts::open(&paths.moments_parts_dir(id), &recipe)?;
        let key = |index: usize| format!("{index:04}");

        let mut found: Vec<Option<Part>> = (0..windows.len())
            .map(|i| {
                parts
                    .get::<Part>(&key(i))
                    .filter(|part| (part.start, part.end) == windows[i])
            })
            .collect();
        let todo: Vec<usize> = (0..windows.len()).filter(|&i| found[i].is_none()).collect();
        let mut finished = windows.len() - todo.len();
        let progress = |done: usize| Message::WindowsRead {
            done,
            total: windows.len(),
        };
        ctx.progress(
            0.95 * finished as f64 / windows.len().max(1) as f64,
            Some(progress(finished)),
        )?;

        if !todo.is_empty() {
            let llm = (self.connect)(&settings, model)?.with_cancel(ctx.cancel_flag());
            let ask_window = |&index: &usize| -> Result<Part> {
                let (start, end) = windows[index];
                let mut part = Part {
                    start,
                    end,
                    candidates: Vec::new(),
                    spend: Spend::default(),
                };
                let words = timeline.words(start, end);
                if words == 0 && !signals.lively(start, end) {
                    return Ok(part);
                }
                let context = format!(
                    "Stream window {} to {}:\n\n{}",
                    clock(start, false),
                    clock(end, false),
                    timeline.render(start, end, false)
                );
                let request = Request::<Found>::new(system.as_str(), FIND_INSTRUCTION)
                    .context(context)
                    .effort(Effort::Medium);
                for _ in 0..ASKS {
                    let Some(answer) = ask::soft(llm.ask(&request))? else {
                        break;
                    };
                    part.spend.add(Spend::of(&answer));
                    part.candidates = candidates(answer.value, (start, end));
                    if !part.candidates.is_empty() || words < TALKATIVE_WORDS {
                        break;
                    }
                }
                Ok(part)
            };
            ask::in_parallel(ctx, &todo, ask_window, |ctx, at, part| {
                let index = todo[at];
                parts.save(&key(index), &part)?;
                found[index] = Some(part);
                finished += 1;
                ctx.progress(
                    0.95 * finished as f64 / windows.len() as f64,
                    Some(progress(finished)),
                )
            })?;
        }

        let mut spend = Spend::default();
        let mut all = Vec::new();
        for part in found.into_iter().flatten() {
            spend.add(part.spend);
            all.extend(part.candidates);
        }
        let shortest = spec.segment_s.0 * 2.0 / 3.0;
        all.retain(|c| c.end - c.start >= shortest);
        for candidate in &mut all {
            candidate.signal = signals.bonus(candidate.start, candidate.end, &spec.weights);
        }
        let candidates = moments::dedupe(all);
        let worth = candidates
            .iter()
            .filter(|c| c.worth_cutting(spec.find_min_score))
            .count();
        Candidates {
            profile: settings.profile,
            language,
            candidates,
        }
        .write(&paths.moments_path(id))?;
        ask::record_usage(&paths.usage_path(id), self.name(), spend)?;
        let summary = Message::MomentsFound {
            worth_cutting: worth,
            windows: windows.len(),
            spend,
        };
        ctx.progress(1.0, Some(summary))
    }
}

/// The segments of an answer as candidates in seconds, leaving out ones with unreadable or
/// backwards times, and clamped to the window they were found in.
fn candidates(found: Found, (start, end): (f64, f64)) -> Vec<Candidate> {
    found
        .segments
        .into_iter()
        .filter_map(|segment| {
            let from = parse_clock(&segment.start)?.max(start);
            let to = parse_clock(&segment.end)?.min(end);
            (to > from).then(|| Candidate {
                start: from,
                end: to,
                topic: segment.topic,
                kind: segment.kind,
                score: f64::from(segment.score.clamp(1, 10)),
                why: segment.why,
                signal: 0.0,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_become_candidates_inside_their_window() {
        let found = Found {
            segments: vec![
                FoundSegment {
                    start: "0:20:30".into(),
                    end: "0:22:00".into(),
                    topic: "Rust mı Go mu".into(),
                    kind: Kind::Opinion,
                    score: 8,
                    why: "net bir görüş".into(),
                },
                FoundSegment {
                    start: "0:39:00".into(),
                    end: "0:45:00".into(),
                    topic: "taşan".into(),
                    kind: Kind::Story,
                    score: 12,
                    why: String::new(),
                },
                FoundSegment {
                    start: "yarım saat".into(),
                    end: "0:30:00".into(),
                    topic: "okunmuyor".into(),
                    kind: Kind::Other,
                    score: 5,
                    why: String::new(),
                },
                FoundSegment {
                    start: "0:30:00".into(),
                    end: "0:29:00".into(),
                    topic: "ters".into(),
                    kind: Kind::Other,
                    score: 5,
                    why: String::new(),
                },
            ],
        };
        let candidates = candidates(found, (1200.0, 2400.0));
        let spans: Vec<(f64, f64, f64)> = candidates
            .iter()
            .map(|c| (c.start, c.end, c.score))
            .collect();
        assert_eq!(spans, [(1230.0, 1320.0, 8.0), (2340.0, 2400.0, 10.0)]);
    }
}

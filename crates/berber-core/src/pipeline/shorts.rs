use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::ask::{self, Connect, Spend};
use super::framing::jpeg_frame;
use super::{Stage, StageContext};
use crate::chat::ChatMessage;
use crate::learn::Learned;
use crate::llm::{Effort, Image, Llm, Request, Structured, schema_for};
use crate::moments::cut::{self, Ranges, Sound};
use crate::moments::parts::{self, Parts};
use crate::moments::{self, Candidate, Candidates, Timeline, Word, clock, parse_clock};
use crate::profile::{CHAT_INSTRUCTION, CHECK_INSTRUCTION, PICK_INSTRUCTION, Spec};
use crate::settings::{LlmEffort, LlmModel, Profile};
use crate::signals::{self, Signals};
use crate::store::NewShort;
use crate::{Error, Message, Result, chat, transcript};

/// The longest line the cutting pass reads; shorter than for finding, so cuts can be precise.
const LINE_S: f64 = 8.0;
/// The completeness check also sees this much before the cut.
const CHECK_BEFORE_S: f64 = 20.0;
/// The check may move the start of a short only this much later.
const CHECK_START_SLACK_S: f64 = 5.0;
/// A short sharing more than this with a better one repeats it, and is left out.
const REPEATS: f64 = 0.15;
/// Chat this long before a short may hold the question it answers...
const CHAT_BEFORE_S: f64 = 180.0;
/// ...and a little after, as chat can run behind the stream.
const CHAT_AFTER_S: f64 = 10.0;
/// The most chat messages offered for one short: the latest before it.
const CHAT_MAX: usize = 100;
/// How much of the short's speech is shown when picking its chat message.
const CHAT_CLIP_WORDS: usize = 120;
/// Frames of a candidate shown when cutting it, for profiles that look...
const FRAMES: usize = 4;
/// ...this wide.
const FRAME_WIDTH: u32 = 512;

/// Cuts a short from every candidate worth it: exact ranges moved onto sentence boundaries, a
/// second look at whether the moment goes on, title, description and score; then picks the
/// viewer message each short answers. Shorts scoring at least the threshold go to the store,
/// best first, without repeats. Each cut is kept in `shorts.parts`, so a re-run pays only for
/// what changed. What was learned from the user's decisions shapes the prompts, the longest a
/// short may be, the score it needs and its padding.
pub struct Shorts {
    connect: Connect,
}

impl Default for Shorts {
    fn default() -> Self {
        Self::new(ask::connect_from_settings())
    }
}

impl Shorts {
    pub fn new(connect: Connect) -> Self {
        Self { connect }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
pub struct Clip {
    pub keep: bool,
    /// 1-10: how well the short works with zero context
    pub score: u8,
    pub ranges: Vec<RangeAnswer>,
    /// Short title, at most about 60 characters
    pub title: String,
    /// One to three sentences for the post
    pub description: String,
    /// One sentence: why this cut
    pub reason: String,
    /// True if silence inside the moment is the only thing wrong with it
    pub dead_air: bool,
}

impl Structured for Clip {}

#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
pub struct RangeAnswer {
    /// H:MM:SS.s
    pub start: String,
    /// H:MM:SS.s
    pub end: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
pub struct Check {
    pub complete: bool,
    pub ranges: Vec<RangeAnswer>,
    /// One sentence
    pub reason: String,
}

impl Structured for Check {}

#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
pub struct ChatPick {
    /// Number of the chat message being answered, or null
    pub index: Option<u32>,
    /// True only if the clip clearly responds to that message
    pub confident: bool,
    /// One short sentence
    pub reason: String,
}

impl Structured for ChatPick {}

/// What came of one candidate, as kept in `shorts.parts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Cut {
    start: f64,
    end: f64,
    short: Option<CutShort>,
    /// Why there is no short.
    dropped: Option<String>,
    spend: Spend,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct CutShort {
    ranges: Ranges,
    score: u8,
    title: String,
    description: String,
    reason: String,
    model: String,
    /// The completeness check made it longer.
    extended: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ChatPart {
    ranges: Ranges,
    message: Option<ChatMessage>,
    spend: Spend,
}

#[derive(Serialize)]
struct Recipe<'a> {
    profile: Profile,
    model: LlmModel,
    chat_model: LlmModel,
    effort: LlmEffort,
    prompts: String,
    language: &'a str,
    context_s: (f64, f64),
    signals: u32,
    transcript: &'a str,
    frames: (usize, u32),
}

/// What every cut needs to see.
struct Material<'a> {
    spec: &'a Spec,
    words: &'a [Word],
    timeline: &'a Timeline<'a>,
    chat: &'a [ChatMessage],
    /// Loud stretches, whose silence is not dead air.
    loud: Vec<(f64, f64)>,
}

impl Material<'_> {
    fn land(&self, asked: &[(f64, f64)]) -> Ranges {
        let sound = Sound {
            loud: &self.loud,
            lead_s: self.spec.lead_s,
            max_s: self.spec.short_s.1,
        };
        cut::land(asked, self.words, sound)
    }
}

#[derive(Default)]
struct Shown {
    times: Vec<f64>,
    images: Vec<Image>,
}

impl Stage for Shorts {
    fn name(&self) -> &'static str {
        "shorts"
    }

    fn run(&self, ctx: &mut StageContext) -> Result<()> {
        let id = ctx.stream().id;
        let settings = ctx.settings().clone();
        let paths = ctx.paths().clone();
        let stream_end = ctx.stream().duration_s;
        let learned = Learned::for_stream(ctx.store(), &settings, ctx.stream().channel.as_deref())?;
        let spec = &learned.spec(settings.profile.spec());
        let guidance = learned.guidance();
        let moments_path = paths.moments_path(id);
        if !moments_path.is_file() {
            return Err(Error::MissingFile(moments_path));
        }
        let found = Candidates::read(&moments_path)?;
        let segments = transcript::read(&paths.transcript_path(id))?;
        let meta = transcript::read_meta(&paths.transcript_meta_path(id)).ok();
        let signals = Signals::read(&paths.signals_path(id))?;
        let chat_path = paths.chat_path(id);
        let messages = if chat_path.is_file() {
            chat::read(&chat_path, None)?
        } else {
            Vec::new()
        };
        let viewers: Vec<ChatMessage> = messages
            .iter()
            .filter(|m| moments::is_viewer_message(m))
            .cloned()
            .collect();

        let words = moments::words(&segments);
        let timeline = Timeline::new(moments::lines(&words, LINE_S), &messages, Some(&signals));
        let material = Material {
            spec,
            words: &words,
            timeline: &timeline,
            chat: &viewers,
            loud: signals.loud().iter().map(|l| (l.start, l.end)).collect(),
        };

        let mut candidates: Vec<&Candidate> = found
            .candidates
            .iter()
            .filter(|c| c.worth_cutting(spec.find_min_score))
            .collect();
        candidates.sort_by(|a, b| b.rank().total_cmp(&a.rank()));

        let model = settings.llm_model;
        let chat_model = settings.llm_find_model;
        let pick_system = with_guidance(spec.pick_system(&found.language), &guidance);
        let check_system = with_guidance(spec.check_system(&found.language), &guidance);
        let chat_system = spec.chat_system(&found.language);
        let recipe = Recipe {
            profile: settings.profile,
            model,
            chat_model,
            effort: settings.llm_effort,
            prompts: parts::fingerprint(&[
                &pick_system,
                &check_system,
                &chat_system,
                PICK_INSTRUCTION,
                CHECK_INSTRUCTION,
                CHAT_INSTRUCTION,
                &schema_for::<Clip>().to_string(),
                &schema_for::<Check>().to_string(),
                &schema_for::<ChatPick>().to_string(),
            ]),
            language: &found.language,
            context_s: spec.context_s,
            signals: signals::VERSION,
            transcript: meta.as_ref().map_or("", |m| m.created_at.as_str()),
            frames: if spec.sees_frames {
                (FRAMES, FRAME_WIDTH)
            } else {
                (0, 0)
            },
        };
        let parts = Parts::open(&paths.shorts_parts_dir(id), &recipe)?;
        let cut_key = |c: &Candidate| format!("{:.1}-{:.1}", c.start, c.end);

        let mut cuts: Vec<Option<Cut>> =
            candidates.iter().map(|c| parts.get(&cut_key(c))).collect();
        let todo: Vec<usize> = (0..candidates.len())
            .filter(|&i| cuts[i].is_none())
            .collect();
        let steps = candidates.len().max(1) as f64;
        let mut finished = candidates.len() - todo.len();
        let progress = |done: usize| Message::CandidatesCut {
            done,
            total: candidates.len(),
        };
        ctx.progress(0.9 * finished as f64 / steps, Some(progress(finished)))?;
        if !todo.is_empty() {
            let mut shown: Vec<Shown> = Vec::with_capacity(todo.len());
            if spec.sees_frames {
                let video = paths.video_path(ctx.stream());
                for &index in &todo {
                    ctx.check_cancelled()?;
                    let times = frame_times(candidates[index], &material.loud);
                    let mut frames = Shown::default();
                    for at in times {
                        if let Some(image) =
                            Image::from_bytes(jpeg_frame(ctx, &video, at, FRAME_WIDTH)?)
                        {
                            frames.times.push(at);
                            frames.images.push(image);
                        }
                    }
                    shown.push(frames);
                }
            } else {
                shown.resize_with(todo.len(), Shown::default);
            }
            let llm = (self.connect)(&settings, model)?.with_cancel(ctx.cancel_flag());
            let systems = (pick_system.as_str(), check_system.as_str());
            let jobs: Vec<(usize, &Shown)> = todo.iter().copied().zip(&shown).collect();
            ask::in_parallel(
                ctx,
                &jobs,
                |&(index, shown)| cut_candidate(&llm, systems, &material, candidates[index], shown),
                |ctx, at, cut| {
                    let index = todo[at];
                    parts.save(&cut_key(candidates[index]), &cut)?;
                    cuts[index] = Some(cut);
                    finished += 1;
                    ctx.progress(0.9 * finished as f64 / steps, Some(progress(finished)))
                },
            )?;
        }

        let mut spend = Spend::default();
        let mut good: Vec<(f64, &CutShort, &Cut)> = Vec::new();
        for (candidate, cut) in candidates.iter().zip(&cuts) {
            let Some(cut) = cut else { continue };
            spend.add(cut.spend);
            if let Some(short) = &cut.short
                && short.score >= learned.min_score()
            {
                good.push((f64::from(short.score) + candidate.rank(), short, cut));
            }
        }
        good.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut picked: Vec<(&CutShort, &Cut)> = Vec::new();
        for (_, short, cut) in good {
            if picked
                .iter()
                .all(|(other, _)| cut::overlap(&short.ranges, &other.ranges) < REPEATS)
            {
                picked.push((short, cut));
            }
        }
        let floor = floor(stream_end, spec);
        if picked.len() < floor {
            let mut near: Vec<(f64, &CutShort, &Cut)> = Vec::new();
            for (candidate, cut) in candidates.iter().zip(&cuts) {
                if let Some(cut) = cut
                    && let Some(short) = &cut.short
                    && short.score + 1 == learned.min_score()
                {
                    near.push((f64::from(short.score) + candidate.rank(), short, cut));
                }
            }
            near.sort_by(|a, b| b.0.total_cmp(&a.0));
            for (_, short, cut) in near {
                if picked.len() >= floor {
                    break;
                }
                if picked
                    .iter()
                    .all(|(other, _)| cut::overlap(&short.ranges, &other.ranges) < REPEATS)
                {
                    picked.push((short, cut));
                }
            }
        }

        let chat_key = |ranges: &Ranges| {
            let ranges = serde_json::to_string(ranges).expect("numbers serialize");
            format!("chat-{}", parts::fingerprint(&[&ranges]))
        };
        let mut chats: Vec<Option<ChatPart>> = picked
            .iter()
            .map(|(short, _)| parts.get(&chat_key(&short.ranges)))
            .collect();
        let todo: Vec<usize> = (0..picked.len()).filter(|&i| chats[i].is_none()).collect();
        if !todo.is_empty() {
            ctx.progress(0.9, Some(Message::FindingChatMessages))?;
            let llm = (self.connect)(&settings, chat_model)?.with_cancel(ctx.cancel_flag());
            ask::in_parallel(
                ctx,
                &todo,
                |&index| {
                    let (short, _) = picked[index];
                    find_chat(&llm, &chat_system, &material, short)
                },
                |_, at, part| {
                    let index = todo[at];
                    parts.save(&chat_key(&part.ranges), &part)?;
                    chats[index] = Some(part);
                    Ok(())
                },
            )?;
        }

        let mut shorts = Vec::with_capacity(picked.len());
        for ((short, cut), chat) in picked.iter().zip(chats) {
            let mut cost = cut.spend;
            let message = chat.and_then(|chat| {
                cost.add(chat.spend);
                spend.add(chat.spend);
                chat.message
            });
            shorts.push(NewShort {
                ranges: learned.pad(&short.ranges, stream_end),
                score: f64::from(short.score),
                title: short.title.clone(),
                description: short.description.clone(),
                why: short.reason.clone(),
                chat_message: message,
                model: short.model.clone(),
                input_tokens: cost.total_input(),
                output_tokens: cost.output_tokens,
                cost_usd: (cost.cost_usd > 0.0).then_some(cost.cost_usd),
            });
        }
        ctx.store().set_stream_profile(id, settings.profile)?;
        let sync = ctx.store().sync_shorts(id, &shorts)?;
        let stored = ctx.store().shorts(id)?;
        for short_id in &sync.stored {
            if let Some(short) = stored.iter().find(|s| s.id == *short_id) {
                ctx.short_ready(short.id, short.position);
            }
        }
        for position in &sync.removed {
            let dir = paths.short_dir(id, *position);
            if dir.exists() {
                std::fs::remove_dir_all(&dir).map_err(Error::io(&dir))?;
            }
        }
        ask::record_usage(&paths.usage_path(id), self.name(), spend)?;
        let summary = Message::ShortsMade {
            shorts: shorts.len(),
            candidates: candidates.len(),
            added: sync.added,
            updated: sync.updated,
            removed: sync.removed.len(),
            decided: sync.decided,
            spend,
        };
        ctx.progress(1.0, Some(summary))
    }
}

/// How many shorts a stream `duration` long should give at least, by the profile.
fn floor(duration: Option<f64>, spec: &Spec) -> usize {
    duration.map_or(0, |d| (d / spec.floor_every_s).floor().max(0.0) as usize)
}

fn with_guidance(system: String, guidance: &str) -> String {
    if guidance.is_empty() {
        system
    } else {
        format!("{system}\n\n{guidance}")
    }
}

fn cut_candidate(
    llm: &Llm,
    (pick_system, check_system): (&str, &str),
    material: &Material<'_>,
    candidate: &Candidate,
    shown: &Shown,
) -> Result<Cut> {
    let spec = material.spec;
    let mut cut = Cut {
        start: candidate.start,
        end: candidate.end,
        short: None,
        dropped: None,
        spend: Spend::default(),
    };
    let dropped = |mut cut: Cut, why: String| {
        cut.dropped = Some(why);
        Ok(cut)
    };
    let (before, after) = spec.context_s;
    let (from, to) = ((candidate.start - before).max(0.0), candidate.end + after);
    let mut context = format!(
        "Candidate moment: {} ({}, {} to {}). {}\n\n{}",
        candidate.topic,
        candidate.kind,
        clock(candidate.start, false),
        clock(candidate.end, false),
        candidate.why,
        material.timeline.render(from, to, true)
    );
    if !shown.images.is_empty() {
        let times: Vec<String> = shown.times.iter().map(|&at| clock(at, true)).collect();
        context.push_str(&format!(
            "\n\nFRAMES: {} pictures of the stream follow, at {}.",
            times.len(),
            times.join(", ")
        ));
    }
    let ask = |extra: Option<String>| {
        let mut request = Request::<Clip>::new(pick_system, PICK_INSTRUCTION)
            .context(context.clone())
            .effort(Effort::High);
        if let Some(extra) = extra {
            request = request.context(extra);
        }
        for image in &shown.images {
            request = request.image(image.clone());
        }
        ask::soft(llm.ask(&request))
    };
    let Some(answer) = ask(None)? else {
        return dropped(cut, "Claude gave no usable answer".into());
    };
    cut.spend.add(Spend::of(&answer));
    let mut model = answer.model;
    let mut clip = answer.value;
    if !clip.keep && clip.dead_air {
        let proposed = parse_ranges(&clip.ranges)
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| vec![(candidate.start, candidate.end)]);
        let proposed = material.land(&proposed);
        let trimmed = cut::without_dead_air(&proposed, material.words, &material.loud);
        if !trimmed.is_empty() && !cut::same_ranges(&trimmed, &proposed) {
            let kept: Vec<String> = trimmed
                .iter()
                .map(|&(x, y)| format!("{}-{}", clock(x, true), clock(y, true)))
                .collect();
            let note = format!(
                "SILENCE CUT OUT: the short would keep only {}; the silent stretches between \
                 these are removed with jump cuts, so it has no dead air. Judge the moment as \
                 it will be.",
                kept.join(", ")
            );
            if let Some(again) = ask(Some(note))? {
                cut.spend.add(Spend::of(&again));
                model = again.model;
                clip = again.value;
            }
        }
    }
    if !clip.keep {
        return dropped(
            cut,
            format!("not kept ({}/10): {}", clip.score, clip.reason),
        );
    }
    let Some(ranges) = parse_ranges(&clip.ranges) else {
        return dropped(cut, "unreadable ranges".into());
    };
    let ranges = material.land(&ranges);
    if ranges.is_empty() {
        return dropped(cut, "nothing said or loud in the ranges".into());
    }
    let (ranges, extended) = complete(
        llm,
        check_system,
        material,
        &clip.title,
        ranges,
        &mut cut.spend,
    )?;
    let Some(ranges) = cut::fit(&ranges, material.words, spec.short_s.1) else {
        return dropped(cut, format!("{:.0} s long", cut::duration(&ranges)));
    };
    if cut::too_stitched(&ranges) {
        return dropped(cut, format!("too stitched ({} parts)", ranges.len()));
    }
    let ranges = cut::without_dead_air(&ranges, material.words, &material.loud);
    let duration = cut::duration(&ranges);
    if duration < spec.hard_min_s {
        return dropped(cut, format!("{duration:.0} s long"));
    }
    cut.short = Some(CutShort {
        ranges,
        score: clip.score.clamp(1, 10),
        title: clip.title.trim().to_string(),
        description: clip.description.trim().to_string(),
        reason: clip.reason.trim().to_string(),
        model,
        extended,
    });
    Ok(cut)
}

/// When to show frames of a candidate: spread across it, one of them at its loudest moment
/// if it has one.
fn frame_times(candidate: &Candidate, loud: &[(f64, f64)]) -> Vec<f64> {
    let (start, end) = (candidate.start, candidate.end.max(candidate.start));
    let mut times: Vec<f64> = (0..FRAMES)
        .map(|i| start + (end - start) * (i as f64 + 0.5) / FRAMES as f64)
        .collect();
    if let Some(&(a, b)) = loud.iter().find(|&&(a, b)| a < end && b > start) {
        let peak = ((a + b) / 2.0).clamp(start, end);
        if let Some(nearest) = times
            .iter_mut()
            .min_by(|x, y| (**x - peak).abs().total_cmp(&(**y - peak).abs()))
        {
            *nearest = peak;
        }
        times.sort_by(f64::total_cmp);
    }
    times
}

/// The ranges in seconds, in order, without empty ones; `None` if a time cannot be read.
fn parse_ranges(ranges: &[RangeAnswer]) -> Option<Ranges> {
    let mut parsed = ranges
        .iter()
        .map(|r| Some((parse_clock(&r.start)?, parse_clock(&r.end)?)))
        .collect::<Option<Ranges>>()?;
    parsed.retain(|(start, end)| end > start);
    parsed.sort_by(|a, b| a.0.total_cmp(&b.0));
    Some(parsed)
}

/// A second look: does the moment go on after the cut? If so, the cut grows once, unless the
/// fuller version breaks the rules; then the cut stays as it was.
fn complete(
    llm: &Llm,
    system: &str,
    material: &Material<'_>,
    title: &str,
    ranges: Ranges,
    spend: &mut Spend,
) -> Result<(Ranges, bool)> {
    let spec = material.spec;
    let (start, end) = cut::span(&ranges);
    let rows: Vec<String> = material
        .timeline
        .rows(
            (start - CHECK_BEFORE_S).max(0.0),
            end + spec.context_s.1,
            true,
        )
        .into_iter()
        .map(|(at, text)| {
            let kept = ranges.iter().any(|&(x, y)| x - 0.5 <= at && at <= y);
            format!("{}{text}", if kept { ">> " } else { "   " })
        })
        .collect();
    let current: Vec<String> = ranges
        .iter()
        .map(|&(x, y)| format!("{}-{}", clock(x, true), clock(y, true)))
        .collect();
    let context = format!(
        "SHORT: {title}\nCURRENT RANGES: {}\n\n{}",
        current.join(", "),
        rows.join("\n")
    );
    let request = Request::<Check>::new(system, CHECK_INSTRUCTION)
        .context(context)
        .effort(Effort::High);
    let Some(answer) = ask::soft(llm.ask(&request))? else {
        return Ok((ranges, false));
    };
    spend.add(Spend::of(&answer));
    if answer.value.complete {
        return Ok((ranges, false));
    }
    let Some(longer) = parse_ranges(&answer.value.ranges) else {
        return Ok((ranges, false));
    };
    let longer = material.land(&longer);
    let breaks_rules = longer
        .first()
        .is_none_or(|first| first.0 > start + CHECK_START_SLACK_S)
        || cut::duration(&longer) > spec.short_s.1
        || cut::too_stitched(&longer);
    if breaks_rules || cut::same_ranges(&longer, &ranges) {
        return Ok((ranges, false));
    }
    Ok((longer, true))
}

/// Asks which viewer message, if any, the short answers. The model only picks one by number;
/// the message kept is always the one written in chat.
fn find_chat(
    llm: &Llm,
    system: &str,
    material: &Material<'_>,
    short: &CutShort,
) -> Result<ChatPart> {
    let mut part = ChatPart {
        ranges: short.ranges.clone(),
        message: None,
        spend: Spend::default(),
    };
    let (start, _) = cut::span(&short.ranges);
    let near: Vec<&ChatMessage> = material
        .chat
        .iter()
        .filter(|m| (start - CHAT_BEFORE_S..=start + CHAT_AFTER_S).contains(&m.offset_s))
        .collect();
    let near = &near[near.len().saturating_sub(CHAT_MAX)..];
    if near.is_empty() {
        return Ok(part);
    }
    let said: Vec<&str> = material
        .words
        .iter()
        .filter(|w| {
            short
                .ranges
                .iter()
                .any(|&(x, y)| w.start >= x && w.end <= y)
        })
        .take(CHAT_CLIP_WORDS)
        .map(|w| w.text.as_str())
        .collect();
    let listing: Vec<String> = near
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let when = if m.offset_s <= start {
                format!("{:.0}s before", start - m.offset_s)
            } else {
                format!("{:.0}s after", m.offset_s - start)
            };
            let text: Vec<&str> = m.text.split_whitespace().collect();
            format!("{i}. [{when}] {}: {}", m.user, text.join(" "))
        })
        .collect();
    let context = format!(
        "CLIP TITLE: {}\n\nWHAT THE STREAMER SAYS AT THE START:\n{}\n\nCHAT MESSAGES:\n{}",
        short.title,
        said.join(" "),
        listing.join("\n")
    );
    let request = Request::<ChatPick>::new(system, CHAT_INSTRUCTION)
        .context(context)
        .effort(Effort::Medium)
        .max_tokens(4_000);
    let Some(answer) = ask::soft(llm.ask(&request))? else {
        return Ok(part);
    };
    part.spend = Spend::of(&answer);
    let pick = answer.value;
    if pick.confident
        && let Some(index) = pick.index
    {
        part.message = near.get(index as usize).map(|m| (*m).clone());
    }
    Ok(part)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};

    use super::*;
    use crate::llm::{Prompt, Provider, Reply, Usage};
    use crate::pipeline::{Cancel, Env, Moments, Outcome, Pipeline, Signals as SignalsStage};
    use crate::settings::{Llm as LlmKind, Profile, Settings, WhisperModel};
    use crate::store::ShortStatus;
    use crate::tools::Platform;
    use crate::transcript::{Meta, Segment, word as transcript_word};
    use crate::{Paths, Source, Store, Tools};

    type Calls = Arc<Mutex<Vec<(LlmModel, &'static str, String)>>>;

    /// Answers like Claude would, from canned replies picked by the shape asked for.
    struct Scripted {
        model: LlmModel,
        calls: Calls,
        /// How many find questions still get an empty answer.
        empty_finds: Arc<AtomicUsize>,
    }

    impl Provider for Scripted {
        fn kind(&self) -> LlmKind {
            LlmKind::ApiKey
        }

        fn model(&self) -> LlmModel {
            self.model
        }

        fn send(&self, prompt: Prompt<'_>, _: &Cancel) -> Result<Reply> {
            let context = prompt.context.join("\n");
            let fields = &prompt.schema["properties"];
            let (kind, json) = if fields.get("segments").is_some() {
                let empty = self
                    .empty_finds
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
                    .is_ok();
                (
                    "find",
                    if empty {
                        json!({"segments": []})
                    } else {
                        find_answer()
                    },
                )
            } else if fields.get("keep").is_some() {
                ("pick", pick_answer(&context))
            } else if fields.get("complete").is_some() {
                ("check", check_answer(&context))
            } else {
                ("chat", chat_answer(&context))
            };
            self.calls
                .lock()
                .unwrap()
                .push((self.model, kind, prompt.system.to_string()));
            Ok(Reply {
                json,
                usage: Usage {
                    input_tokens: 1000,
                    output_tokens: 100,
                    ..Usage::default()
                },
                model: self.model.to_string(),
                stop_reason: "end_turn".into(),
                cost_usd: Some(0.01),
            })
        }
    }

    #[test]
    fn long_streams_have_a_floor_and_frames_land_on_the_peak() {
        let gaming = Profile::Gaming.spec();
        assert_eq!(floor(Some(8.5 * 3600.0), gaming), 11);
        assert_eq!(floor(Some(1800.0), gaming), 0);
        assert_eq!(floor(None, gaming), 0);

        let candidate = Candidate {
            start: 100.0,
            end: 180.0,
            topic: String::new(),
            kind: crate::profile::Kind::Fail,
            score: 7.0,
            why: String::new(),
            signal: 0.0,
        };
        assert_eq!(frame_times(&candidate, &[]), [110.0, 130.0, 150.0, 170.0]);
        assert_eq!(
            frame_times(&candidate, &[(160.0, 166.0), (300.0, 302.0)]),
            [110.0, 130.0, 150.0, 163.0]
        );
    }

    fn find_answer() -> Value {
        json!({"segments": [
            {"start": "0:00:55", "end": "0:02:30", "topic": "Rust neden zor", "kind": "chat_answer",
             "score": 8, "why": "sohbetten gelen soruya net cevap"},
            {"start": "0:03:00", "end": "0:03:50", "topic": "kahve molası", "kind": "other",
             "score": 4, "why": "boş muhabbet"},
            {"start": "0:04:00", "end": "0:04:45", "topic": "test yazmak", "kind": "opinion",
             "score": 7, "why": "fikir var ama zayıf"},
        ]})
    }

    fn pick_answer(context: &str) -> Value {
        if context.contains("Rust neden zor") {
            json!({"keep": true, "score": 8, "dead_air": false,
                   "ranges": [{"start": "0:01:01.0", "end": "0:02:12.0"}],
                   "title": "Rust neden zor? Borrow checker'ı anlamak", "description": "Bir izleyicinin sorusuna cevap.",
                   "reason": "Soru ve cevap tek başına anlaşılıyor."})
        } else {
            json!({"keep": true, "score": 6, "dead_air": false,
                   "ranges": [{"start": "0:04:00.0", "end": "0:04:40.0"}],
                   "title": "Test yazın", "description": "Kısa bir tavsiye.",
                   "reason": "Bağlamsız zayıf."})
        }
    }

    fn check_answer(context: &str) -> Value {
        if !context.contains("SHORT: Rust") {
            return json!({"complete": true, "ranges": [], "reason": "Tamam."});
        }
        assert!(
            context.contains(">> [0:01:"),
            "kept lines are marked:\n{context}"
        );
        assert!(
            context.contains("   [0:02:4"),
            "what follows is not:\n{context}"
        );
        json!({"complete": false,
               "ranges": [{"start": "0:01:01.0", "end": "0:02:28.0"}],
               "reason": "Konu biraz daha sürüyor."})
    }

    fn chat_answer(context: &str) -> Value {
        let index = context
            .lines()
            .find(|line| line.contains("rust neden"))
            .and_then(|line| line.split('.').next())
            .and_then(|n| n.parse::<u32>().ok());
        json!({"index": index, "confident": true, "reason": "Soruyu okuyup cevaplıyor."})
    }

    struct Setup {
        _home: tempfile::TempDir,
        store: Store,
        paths: Paths,
        tools: Tools,
        settings: Settings,
        id: i64,
        calls: Calls,
        empty_finds: Arc<AtomicUsize>,
    }

    impl Setup {
        /// Five minutes of a made-up Turkish stream: talk all along with a pause, a chat
        /// question before the first topic and a burst of chat after it.
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let paths = Paths::portable(home.path());
            let store = Store::open_in_memory().unwrap();
            let id = store
                .add_stream(&Source::Twitch {
                    vod_id: "1234567890".into(),
                })
                .unwrap()
                .stream
                .id;
            paths.stream_dir(id).unwrap();

            let sentence = [
                "Bugün",
                "Rust'ta",
                "borrow",
                "checker",
                "ile",
                "uğraşıyoruz",
                "arkadaşlar.",
            ];
            let mut segments = Vec::new();
            let mut at = 10.0;
            while at < 290.0 {
                if (180.0..200.0).contains(&at) {
                    at = 200.0;
                }
                let words = sentence
                    .iter()
                    .enumerate()
                    .map(|(i, w)| {
                        let start = at + i as f64 * 0.5;
                        transcript_word(start, start + 0.4, w)
                    })
                    .collect();
                segments.push(Segment::from_words(words, "tr").unwrap());
                at += 4.0;
            }
            transcript::write(&paths.transcript_path(id), &segments).unwrap();
            transcript::write_meta(
                &paths.transcript_meta_path(id),
                &Meta {
                    model: WhisperModel::Balanced,
                    model_file: "ggml-test.bin".into(),
                    primary: "tr".into(),
                    languages: [("tr".to_string(), 250.0)].into(),
                    duration_s: 300.0,
                    backend: "cpu".into(),
                    created_at: "2026-12-20T10:00:00Z".into(),
                },
            )
            .unwrap();

            let message = |offset_s: f64, user: &str, text: &str| ChatMessage {
                offset_s,
                user: user.into(),
                color: None,
                text: text.into(),
                badges: Vec::new(),
                emotes: Vec::new(),
            };
            let mut messages = vec![
                message(30.0, "viewer_two", "selam"),
                message(50.0, "viewer_one", "hocam rust neden bu kadar zor?"),
                message(52.0, "Nightbot", "takip etmeyi unutmayın"),
            ];
            messages.extend((0..10).map(|i| message(100.0 + f64::from(i), "viewer_three", "KEKW")));
            chat::write(&paths.chat_path(id), &messages).unwrap();

            let samples: Vec<i16> = (0..300 * 16_000)
                .map(|i| if (i / 8) % 2 == 0 { 800 } else { -800 })
                .collect();
            crate::transcript::wav::write_test_wav(&paths.audio_path(id), &samples, false);

            let tools = Tools::with(home.path().join("tools"), None, Platform::current());
            Self {
                _home: home,
                store,
                paths,
                tools,
                settings: Settings::default(),
                id,
                calls: Arc::default(),
                empty_finds: Arc::default(),
            }
        }

        fn run(&self) -> Outcome {
            self.run_with_events().0
        }

        fn run_with_events(&self) -> (Outcome, Vec<crate::pipeline::Event>) {
            let calls = self.calls.clone();
            let empty_finds = self.empty_finds.clone();
            let connect: Connect = Arc::new(move |_, model| {
                Ok(Llm::new(Box::new(Scripted {
                    model,
                    calls: calls.clone(),
                    empty_finds: empty_finds.clone(),
                })))
            });
            let pipeline = Pipeline::new(vec![
                Box::new(SignalsStage),
                Box::new(Moments::new(connect.clone())),
                Box::new(Shorts::new(connect)),
            ]);
            let env = Env {
                store: &self.store,
                paths: &self.paths,
                tools: &self.tools,
                settings: &self.settings,
            };
            let mut events = Vec::new();
            let outcome = pipeline
                .run_stream(env, self.id, &Cancel::default(), &mut |event| {
                    events.push(event)
                })
                .unwrap();
            (outcome, events)
        }

        fn redo(&self, stages: &[&str]) {
            for stage in stages {
                self.store.reset_job(self.id, stage).unwrap();
            }
        }

        fn kinds(&self) -> Vec<(LlmModel, &'static str)> {
            let mut kinds: Vec<_> = self
                .calls
                .lock()
                .unwrap()
                .iter()
                .map(|(model, kind, _)| (*model, *kind))
                .collect();
            kinds.sort_by_key(|(_, kind)| *kind);
            self.calls.lock().unwrap().clear();
            kinds
        }
    }

    #[test]
    fn finds_cuts_and_stores_shorts_then_reuses_answers() {
        let setup = Setup::new();
        assert_eq!(setup.run(), Outcome::Done);

        let signals = Signals::read(&setup.paths.signals_path(setup.id)).unwrap();
        assert_eq!(signals.bursts().len(), 1);

        let found = Candidates::read(&setup.paths.moments_path(setup.id)).unwrap();
        assert_eq!(found.language, "tr");
        assert_eq!(found.candidates.len(), 3);
        assert!(found.candidates[0].signal > 0.0, "the chat burst counts");

        let (haiku, opus) = (LlmModel::Haiku5_5, LlmModel::Opus5_5);
        assert_eq!(
            setup.kinds(),
            [
                (haiku, "chat"),
                (opus, "check"),
                (opus, "check"),
                (haiku, "find"),
                (opus, "pick"),
                (opus, "pick"),
            ],
            "the low-scored candidate is not cut; the one scoring 6 gets no chat call"
        );

        let shorts = setup.store.shorts(setup.id).unwrap();
        assert_eq!(shorts.len(), 1, "{shorts:?}");
        let short = &shorts[0];
        assert_eq!(
            short.title.as_deref(),
            Some("Rust neden zor? Borrow checker'ı anlamak")
        );
        assert_eq!(short.score, Some(8.0));
        assert_eq!(short.ranges.len(), 1);
        let (start, end) = short.ranges[0];
        assert!(
            (start - 57.85).abs() < 1e-6,
            "back to the sentence start: {start}"
        );
        assert!((end - 149.7).abs() < 1e-6, "the check extended it: {end}");
        let message = short.chat_message.as_ref().unwrap();
        assert_eq!(message.user, "viewer_one");
        assert_eq!(short.model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(short.input_tokens, 3000);

        let usage = ask::read_usage(&setup.paths.usage_path(setup.id));
        assert_eq!(usage["moments"].calls, 1);
        assert_eq!(usage["shorts"].calls, 5);

        setup.store.approve(short.id).unwrap();
        setup.redo(&["moments", "shorts"]);
        assert_eq!(setup.run(), Outcome::Done);
        assert!(setup.kinds().is_empty(), "every answer is reused");
        let again = setup.store.shorts(setup.id).unwrap();
        assert_eq!(again.len(), 1);
        assert_eq!(
            (again[0].id, again[0].status),
            (short.id, ShortStatus::Approved)
        );
    }

    #[test]
    fn stored_shorts_are_announced() {
        let setup = Setup::new();
        let (outcome, events) = setup.run_with_events();
        assert_eq!(outcome, Outcome::Done);
        let short = &setup.store.shorts(setup.id).unwrap()[0];
        let ready: Vec<&crate::pipeline::Event> = events
            .iter()
            .filter(|e| matches!(e, crate::pipeline::Event::ShortReady { .. }))
            .collect();
        assert_eq!(
            ready,
            [&crate::pipeline::Event::ShortReady {
                stream_id: setup.id,
                short_id: short.id,
                position: short.position,
            }]
        );
        let at = |wanted: &crate::pipeline::Event| events.iter().position(|e| e == wanted);
        let finished = at(&crate::pipeline::Event::StageFinished {
            stream_id: setup.id,
            stage: "shorts",
        });
        assert!(at(ready[0]) < finished);
        assert_eq!(
            setup.store.stream(setup.id).unwrap().unwrap().profile,
            Some(Profile::Software)
        );
    }

    /// Two shorts of another stream of the same profile, both rejected as too long.
    fn reject_two_as_too_long(setup: &Setup) {
        let other = setup
            .store
            .add_stream(&Source::Twitch { vod_id: "2".into() })
            .unwrap()
            .stream
            .id;
        let long = |start: f64| NewShort {
            ranges: vec![(start, start + 60.0)],
            score: 8.0,
            title: "uzun bir kısa".into(),
            description: String::new(),
            why: String::new(),
            chat_message: None,
            model: String::new(),
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: None,
        };
        setup
            .store
            .sync_shorts(other, &[long(0.0), long(100.0)])
            .unwrap();
        for short in setup.store.shorts(other).unwrap() {
            setup
                .store
                .reject(short.id, crate::store::RejectReason::TooLong, None)
                .unwrap();
        }
    }

    #[test]
    fn learning_asks_again_only_when_the_lessons_change() {
        let setup = Setup::new();
        assert_eq!(setup.run(), Outcome::Done);
        setup.kinds();
        let short = setup.store.shorts(setup.id).unwrap().remove(0);

        setup.store.approve(short.id).unwrap();
        setup.store.reset_decision(short.id).unwrap();
        setup.redo(&["shorts"]);
        assert_eq!(setup.run(), Outcome::Done);
        assert!(setup.kinds().is_empty(), "nothing learned, nothing asked");

        reject_two_as_too_long(&setup);
        setup.redo(&["shorts"]);
        assert_eq!(setup.run(), Outcome::Done);
        let kinds = setup.kinds();
        assert!(kinds.contains(&(LlmModel::Opus5_5, "pick")), "{kinds:?}");

        setup.redo(&["shorts"]);
        assert_eq!(setup.run(), Outcome::Done);
        assert!(
            setup.kinds().is_empty(),
            "the same lessons reuse the answers"
        );
    }

    #[test]
    fn the_learned_block_reaches_the_cutting_prompts() {
        let mut setup = Setup::new();
        reject_two_as_too_long(&setup);
        assert_eq!(setup.run(), Outcome::Done);
        let calls = setup.calls.lock().unwrap().clone();
        let pick = calls.iter().find(|(_, kind, _)| *kind == "pick").unwrap();
        assert!(
            pick.2.contains("LEARNED FROM THE STREAMER'S DECISIONS")
                && pick.2.contains("under 45 seconds"),
            "{}",
            pick.2
        );
        let find = calls.iter().find(|(_, kind, _)| *kind == "find").unwrap();
        assert!(
            !find.2.contains("LEARNED"),
            "finding moments is not affected"
        );
        assert!(
            setup.store.shorts(setup.id).unwrap().is_empty(),
            "the 91 s cut is now too long"
        );

        setup.settings.learn = false;
        setup.redo(&["shorts"]);
        setup.kinds();
        assert_eq!(setup.run(), Outcome::Done);
        assert_eq!(setup.store.shorts(setup.id).unwrap().len(), 1);
    }

    #[test]
    fn shorts_no_longer_made_lose_their_folders() {
        let setup = Setup::new();
        let old = |start: f64, title: &str| NewShort {
            ranges: vec![(start, start + 30.0)],
            score: 8.0,
            title: title.into(),
            description: String::new(),
            why: String::new(),
            chat_message: None,
            model: String::new(),
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: None,
        };
        setup
            .store
            .sync_shorts(setup.id, &[old(200.0, "pending"), old(250.0, "approved")])
            .unwrap();
        let approved = setup.store.shorts(setup.id).unwrap()[1].id;
        setup.store.approve(approved).unwrap();
        for position in [1, 2] {
            let edit = setup.paths.edit_path(setup.id, position);
            std::fs::create_dir_all(edit.parent().unwrap()).unwrap();
            std::fs::write(&edit, "{}").unwrap();
        }

        assert_eq!(setup.run(), Outcome::Done);
        let positions: Vec<i64> = setup
            .store
            .shorts(setup.id)
            .unwrap()
            .iter()
            .map(|s| s.position)
            .collect();
        assert_eq!(positions, [2, 3]);
        assert!(
            !setup.paths.short_dir(setup.id, 1).exists(),
            "pending, gone"
        );
        assert!(
            setup.paths.edit_path(setup.id, 2).is_file(),
            "decided, kept"
        );
    }

    #[test]
    fn another_profile_or_model_asks_again() {
        let mut setup = Setup::new();
        assert_eq!(setup.run(), Outcome::Done);
        setup.kinds();

        setup.settings.profile = Profile::JustChatting;
        setup.redo(&["moments", "shorts"]);
        assert_eq!(setup.run(), Outcome::Done);
        let kinds = setup.kinds();
        assert!(kinds.contains(&(LlmModel::Haiku5_5, "find")), "{kinds:?}");
        assert!(kinds.contains(&(LlmModel::Opus5_5, "pick")), "{kinds:?}");

        setup.settings.llm_model = LlmModel::Sonnet5_5;
        setup.redo(&["moments", "shorts"]);
        assert_eq!(setup.run(), Outcome::Done);
        let kinds = setup.kinds();
        assert!(
            !kinds.iter().any(|(_, kind)| *kind == "find"),
            "the find model did not change"
        );
        assert!(kinds.contains(&(LlmModel::Sonnet5_5, "pick")), "{kinds:?}");
        assert_eq!(
            setup.store.shorts(setup.id).unwrap().len(),
            1,
            "no duplicates"
        );
    }

    #[test]
    fn find_prompt_shows_signals_inline() {
        let setup = Setup::new();
        assert_eq!(setup.run(), Outcome::Done);
        let calls = setup.calls.lock().unwrap();
        let (_, _, system) = calls.iter().find(|(_, kind, _)| *kind == "find").unwrap();
        assert!(system.contains("chat burst"), "{system}");
        assert!(system.contains("in Turkish"), "{system}");
    }

    #[test]
    fn a_stream_without_words_is_read_when_chat_reacts() {
        let setup = Setup::new();
        transcript::write(&setup.paths.transcript_path(setup.id), &[]).unwrap();
        assert_eq!(setup.run(), Outcome::Done);
        assert!(setup.kinds().contains(&(LlmModel::Haiku5_5, "find")));

        let setup = Setup::new();
        transcript::write(&setup.paths.transcript_path(setup.id), &[]).unwrap();
        chat::write(&setup.paths.chat_path(setup.id), &[]).unwrap();
        assert_eq!(setup.run(), Outcome::Done);
        assert!(setup.kinds().is_empty(), "nothing happens, nothing asked");
    }

    #[test]
    fn a_talkative_window_with_nothing_found_is_asked_once_more() {
        let setup = Setup::new();
        setup.empty_finds.store(1, Ordering::Relaxed);
        assert_eq!(setup.run(), Outcome::Done);
        let finds = setup
            .kinds()
            .iter()
            .filter(|(_, kind)| *kind == "find")
            .count();
        assert_eq!(finds, 2);
        assert_eq!(setup.store.shorts(setup.id).unwrap().len(), 1);

        let setup = Setup::new();
        setup.empty_finds.store(5, Ordering::Relaxed);
        assert_eq!(setup.run(), Outcome::Done);
        let kinds = setup.kinds();
        assert_eq!(
            kinds,
            [(LlmModel::Haiku5_5, "find"); 2],
            "only twice, then nothing to cut"
        );
        assert!(setup.store.shorts(setup.id).unwrap().is_empty());
    }
}

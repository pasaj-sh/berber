use std::path::{Path, PathBuf};

use super::ass;
use super::captions::{self, Cue, CueWord, Stitch, millis};
use super::edit::{Edit, Look, MAX_Y, MIN_Y, Place, Section, Size};
use crate::framing::{CropBox, Layout};
use crate::moments::Ranges;
use crate::settings::Settings;
use crate::transcript::{self, Segment, Word};
use crate::{Error, Paths, Result};

/// A word Whisper gave less than this is worth a second look.
pub const UNSURE_PROB: f64 = 0.4;
pub const MIN_CUE_S: f64 = 0.2;
pub const MIN_PART_S: f64 = 1.0;
/// The shortest a stretch framed its own way can get.
pub const MIN_LOOK_S: f64 = 0.5;
/// How far a moved cut edge reaches for the nearest word boundary.
pub const SNAP_S: f64 = 0.4;
/// Leeway for times that were rounded.
const SLACK: f64 = 0.005;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Start,
    End,
}

pub struct Session {
    edit: Edit,
    segments: Vec<Segment>,
    /// Every word of the transcript, by start.
    words: Vec<Word>,
    source_duration: Option<f64>,
}

fn is_own(cue: &Cue) -> bool {
    cue.position.is_some() || cue.y.is_some() || cue.size.is_some()
}

fn share(y: f64) -> f64 {
    (y.clamp(MIN_Y, MAX_Y) * 1000.0).round() / 1000.0
}

/// `(source start, source end, short time it starts at)` for each range.
fn parts(ranges: &Ranges) -> Vec<(f64, f64, f64)> {
    let mut at = 0.0;
    ranges
        .iter()
        .map(|&(start, end)| {
            let part = (start, end, at);
            at += (end - start).max(0.0);
            part
        })
        .collect()
}

/// The part a moment of the short is in; a moment where two meet is in the later one.
fn part_at(parts: &[(f64, f64, f64)], t: f64) -> usize {
    parts
        .iter()
        .rposition(|&(_, _, at)| at <= t + 1e-9)
        .unwrap_or(0)
}

fn fit_words(cue: &mut Cue) {
    for word in &mut cue.words {
        word.start = word.start.clamp(cue.start, cue.end);
        word.end = word.end.clamp(word.start, cue.end);
    }
}

/// Cues in order, each ending before the next starts and inside the short, with their words
/// inside them; cues left with no time at all are dropped, as the render would never show them.
fn tidy(cues: &mut Vec<Cue>, duration: f64) {
    cues.sort_by(|a, b| a.start.total_cmp(&b.start));
    let count = cues.len();
    for i in 0..count {
        let limit = cues
            .get(i + 1)
            .map_or(duration, |next| next.start.min(duration));
        let cue = &mut cues[i];
        if cue.end > limit {
            cue.end = millis(limit.max(cue.start));
        }
        fit_words(cue);
    }
    cues.retain(|c| c.end - c.start >= 0.01);
}

/// Words laid over `start..end`, each as long as its letters.
fn spread(start: f64, end: f64, texts: &[&str]) -> Vec<CueWord> {
    let weights: Vec<f64> = texts
        .iter()
        .map(|t| t.chars().count() as f64 + 1.0)
        .collect();
    let total: f64 = weights.iter().sum();
    let mut at = start;
    texts
        .iter()
        .zip(&weights)
        .map(|(text, weight)| {
            let length = (end - start) * weight / total;
            let word = CueWord {
                start: millis(at),
                end: millis(at + length),
                text: (*text).to_string(),
            };
            at += length;
            word
        })
        .collect()
}

impl Session {
    pub fn load(
        paths: &Paths,
        stream_id: i64,
        position: i64,
        source_duration: Option<f64>,
    ) -> Result<Self> {
        let edit = Edit::read(&paths.edit_path(stream_id, position))?;
        let segments = match transcript::read(&paths.transcript_path(stream_id)) {
            Ok(segments) => segments,
            Err(Error::Io { .. }) => Vec::new(),
            Err(err) => return Err(err),
        };
        Ok(Self::new(edit, segments, source_duration))
    }

    /// Cues are tidied as [`tidy`] does: a generated edit may have the last one run past the
    /// end, or cues on top of each other where Whisper heard nonsense.
    pub fn new(mut edit: Edit, segments: Vec<Segment>, source_duration: Option<f64>) -> Self {
        let duration = edit.duration();
        tidy(&mut edit.captions.cues, duration);
        let mut words: Vec<Word> = segments
            .iter()
            .flat_map(|s| &s.words)
            .filter(|w| !w.word.trim().is_empty())
            .cloned()
            .collect();
        words.sort_by(|a, b| a.start.total_cmp(&b.start));
        Self {
            edit,
            segments,
            words,
            source_duration: source_duration.filter(|d| *d > 0.0),
        }
    }

    pub fn edit(&self) -> &Edit {
        &self.edit
    }

    pub fn restore(&mut self, edit: Edit) {
        self.edit = edit;
    }

    pub fn cues(&self) -> &[Cue] {
        &self.edit.captions.cues
    }

    pub fn duration(&self) -> f64 {
        self.edit.duration()
    }

    pub fn source_duration(&self) -> Option<f64> {
        self.source_duration
    }

    pub fn place_of(&self, index: usize) -> Place {
        let captions = &self.edit.captions;
        match captions.cues.get(index) {
            Some(cue) => captions.place_of(cue),
            None => Place::Preset(captions.position),
        }
    }

    pub fn size_of(&self, index: usize) -> Size {
        self.cues()
            .get(index)
            .and_then(|c| c.size)
            .unwrap_or(self.edit.captions.size)
    }

    /// The moments of the source a stretch of the short shows, when it is inside one part.
    fn source_span(&self, start: f64, end: f64) -> Option<(f64, f64)> {
        let parts = parts(&self.edit.ranges);
        let &(from, _, at) = parts.get(part_at(&parts, start))?;
        Some((from + start - at, from + end - at))
    }

    /// Whether a cue says a word Whisper was unsure of and the user has not gone over it.
    pub fn unsure(&self, index: usize) -> bool {
        let Some(cue) = self.cues().get(index) else {
            return false;
        };
        if cue.checked || cue.words.is_empty() {
            return false;
        }
        let Some((from, to)) = self.source_span(cue.start, cue.end) else {
            return false;
        };
        let first = self.words.partition_point(|w| w.start < from - 2.0);
        self.words[first..]
            .iter()
            .take_while(|w| w.start <= to)
            .any(|w| {
                let middle = (w.start + w.end) / 2.0;
                w.prob < UNSURE_PROB && (from..=to).contains(&middle)
            })
    }

    /// Replaces a cue's words. Words keep their times when there are as many as before;
    /// otherwise they share the time the old ones were said in.
    pub fn set_text(&mut self, index: usize, text: &str) -> bool {
        let Some(cue) = self.edit.captions.cues.get_mut(index) else {
            return false;
        };
        let texts: Vec<&str> = text.split_whitespace().collect();
        let same = texts.len() == cue.words.len()
            && texts.iter().zip(&cue.words).all(|(t, w)| *t == w.text);
        if same {
            return false;
        }
        cue.words = if texts.len() == cue.words.len() {
            cue.words
                .iter()
                .zip(&texts)
                .map(|(word, text)| CueWord {
                    text: (*text).to_string(),
                    ..word.clone()
                })
                .collect()
        } else {
            let from = cue.words.first().map_or(cue.start, |w| w.start);
            let to = cue.words.last().map_or(cue.end, |w| w.end);
            let (from, to) = if to - from < MIN_CUE_S {
                (cue.start, cue.end)
            } else {
                (from, to)
            };
            spread(from, to, &texts)
        };
        cue.emphasis = cue.emphasis.filter(|&i| i < cue.words.len());
        cue.checked = true;
        true
    }

    /// Moves where a cue starts, between the cue before it and its own end, inside its part.
    pub fn set_start(&mut self, index: usize, t: f64) -> bool {
        let parts = parts(&self.edit.ranges);
        let cues = &self.edit.captions.cues;
        let Some(cue) = cues.get(index) else {
            return false;
        };
        let (_, _, at) = parts[part_at(&parts, cue.start)];
        let before = index.checked_sub(1).map_or(0.0, |i| cues[i].end);
        let lo = before.max(at);
        let hi = cue.end - MIN_CUE_S;
        if hi < lo {
            return false;
        }
        let t = millis(t.clamp(lo, hi));
        if (t - cue.start).abs() < 1e-9 {
            return false;
        }
        let cue = &mut self.edit.captions.cues[index];
        cue.start = t;
        fit_words(cue);
        true
    }

    /// Moves where a cue ends, between its start and the cue after it, inside its part.
    pub fn set_end(&mut self, index: usize, t: f64) -> bool {
        let parts = parts(&self.edit.ranges);
        let duration = self.duration();
        let cues = &self.edit.captions.cues;
        let Some(cue) = cues.get(index) else {
            return false;
        };
        let (from, to, at) = parts[part_at(&parts, cue.start)];
        let after = cues.get(index + 1).map_or(duration, |next| next.start);
        let lo = cue.start + MIN_CUE_S;
        let hi = after.min(at + to - from);
        if hi < lo {
            return false;
        }
        let t = millis(t.clamp(lo, hi));
        if (t - cue.end).abs() < 1e-9 {
            return false;
        }
        let cue = &mut self.edit.captions.cues[index];
        cue.end = t;
        fit_words(cue);
        true
    }

    pub fn nudge(&mut self, index: usize, edge: Edge, by: f64) -> bool {
        let Some(cue) = self.cues().get(index) else {
            return false;
        };
        match edge {
            Edge::Start => self.set_start(index, cue.start + by),
            Edge::End => self.set_end(index, cue.end + by),
        }
    }

    /// Keeps one word lit the whole cue; `None` lights each in turn.
    pub fn set_emphasis(&mut self, index: usize, word: Option<usize>) -> bool {
        let Some(cue) = self.edit.captions.cues.get_mut(index) else {
            return false;
        };
        let word = word.filter(|&i| i < cue.words.len());
        if cue.emphasis == word {
            return false;
        }
        cue.emphasis = word;
        true
    }

    pub fn is_own(&self, index: usize) -> bool {
        self.cues().get(index).is_some_and(is_own)
    }

    pub fn owns(&self) -> usize {
        self.cues().iter().filter(|c| is_own(c)).count()
    }

    pub fn set_place(&mut self, place: Place) -> bool {
        let captions = &mut self.edit.captions;
        let (position, y) = match place {
            Place::Preset(position) => (position, None),
            Place::Free(y) => (captions.position, Some(share(y))),
        };
        if (captions.position, captions.y) == (position, y) {
            return false;
        }
        captions.position = position;
        captions.y = y;
        true
    }

    pub fn set_size(&mut self, size: Size) -> bool {
        let captions = &mut self.edit.captions;
        if captions.size == size {
            return false;
        }
        captions.size = size;
        true
    }

    /// Moves one cue apart from the rest; from then on it keeps its own place and size.
    pub fn set_own_place(&mut self, index: usize, place: Place) -> bool {
        let size = self.size_of(index);
        let Some(cue) = self.edit.captions.cues.get_mut(index) else {
            return false;
        };
        let (position, y) = match place {
            Place::Preset(position) => (Some(position), None),
            Place::Free(y) => (None, Some(share(y))),
        };
        if (cue.position, cue.y, cue.size) == (position, y, Some(size)) {
            return false;
        }
        (cue.position, cue.y, cue.size) = (position, y, Some(size));
        true
    }

    /// Sizes one cue apart from the rest; from then on it keeps its own place and size.
    pub fn set_own_size(&mut self, index: usize, size: Size) -> bool {
        let place = self.place_of(index);
        if !self.set_own_place(index, place) && self.size_of(index) == size {
            return false;
        }
        if let Some(cue) = self.edit.captions.cues.get_mut(index) {
            cue.size = Some(size);
        }
        true
    }

    /// Gives a cue the captions' place and size as its own, to change apart from the rest.
    pub fn make_own(&mut self, index: usize) -> bool {
        if self.is_own(index) {
            return false;
        }
        let place = self.place_of(index);
        self.set_own_place(index, place)
    }

    pub fn follow(&mut self, index: usize) -> bool {
        let Some(cue) = self.edit.captions.cues.get_mut(index) else {
            return false;
        };
        let was = is_own(cue);
        (cue.position, cue.y, cue.size) = (None, None, None);
        was
    }

    pub fn follow_all(&mut self) -> bool {
        let mut changed = false;
        for index in 0..self.cues().len() {
            changed |= self.follow(index);
        }
        changed
    }

    /// The color of the lit word in every cue, as `#RRGGBB`.
    pub fn set_accent(&mut self, hex: &str) -> Result<bool> {
        ass::color(hex)?;
        let hex = hex.to_ascii_uppercase();
        if self.edit.captions.style.accent.eq_ignore_ascii_case(&hex) {
            return Ok(false);
        }
        self.edit.captions.style.accent = hex;
        Ok(true)
    }

    /// Cuts a cue in two at a word boundary: the first word said from `at` on, or the middle.
    pub fn split(&mut self, index: usize, at: Option<f64>) -> bool {
        let Some(cue) = self.cues().get(index).cloned() else {
            return false;
        };
        let n = cue.words.len();
        if n < 2 {
            return false;
        }
        let k = at
            .filter(|t| cue.start < *t && *t < cue.end)
            .and_then(|t| cue.words.iter().position(|w| w.start >= t))
            .unwrap_or(n.div_ceil(2))
            .clamp(1, n - 1);
        let half = MIN_CUE_S / 2.0;
        if cue.end - cue.start < 2.0 * half {
            return false;
        }
        let cut = millis(cue.words[k].start.clamp(cue.start + half, cue.end - half));
        let mut first = Cue {
            end: cut,
            words: cue.words[..k].to_vec(),
            emphasis: cue.emphasis.filter(|&i| i < k),
            ..cue.clone()
        };
        let mut second = Cue {
            start: cut,
            words: cue.words[k..].to_vec(),
            emphasis: cue.emphasis.and_then(|i| i.checked_sub(k)),
            ..cue
        };
        fit_words(&mut first);
        fit_words(&mut second);
        self.edit
            .captions
            .cues
            .splice(index..=index, [first, second]);
        true
    }

    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.cues().len() {
            return false;
        }
        self.edit.captions.cues.remove(index);
        true
    }

    /// The word boundary nearest to `at` within [`SNAP_S`]: a word's start for where a part
    /// starts, a word's end for where it ends.
    pub fn snap(&self, at: f64, edge: Edge) -> Option<f64> {
        let first = self.words.partition_point(|w| w.start < at - SNAP_S - 10.0);
        self.words[first..]
            .iter()
            .take_while(|w| w.start <= at + SNAP_S)
            .map(|w| match edge {
                Edge::Start => w.start,
                Edge::End => w.end,
            })
            .filter(|t| (t - at).abs() <= SNAP_S)
            .min_by(|a, b| (a - at).abs().total_cmp(&(b - at).abs()))
    }

    /// How far one edge of part `index` can go: not into another part, past the source or
    /// below [`MIN_PART_S`].
    pub fn trim_bounds(&self, index: usize, edge: Edge) -> Option<(f64, f64)> {
        let ranges = &self.edit.ranges;
        let &(start, end) = ranges.get(index)?;
        let others = || {
            ranges
                .iter()
                .enumerate()
                .filter(move |(j, _)| *j != index)
                .map(|(_, r)| *r)
        };
        let bounds = match edge {
            Edge::Start => (
                others()
                    .filter(|r| r.1 <= start + SLACK)
                    .map(|r| r.1)
                    .fold(0.0, f64::max),
                end - MIN_PART_S,
            ),
            Edge::End => (
                start + MIN_PART_S,
                others()
                    .filter(|r| r.0 >= end - SLACK)
                    .map(|r| r.0)
                    .fold(self.source_duration.unwrap_or(f64::INFINITY), f64::min),
            ),
        };
        (bounds.0 <= bounds.1).then_some(bounds)
    }

    /// Moves one edge of part `index` to the source moment `at`, or the word boundary next to
    /// it. Captions follow: cut words go, newly shown speech gets cues from the transcript.
    pub fn trim(&mut self, index: usize, edge: Edge, at: f64) -> bool {
        let Some((lo, hi)) = self.trim_bounds(index, edge) else {
            return false;
        };
        let at = self
            .snap(at, edge)
            .filter(|t| (lo..=hi).contains(t))
            .unwrap_or(at);
        let t = millis(at.clamp(lo, hi));
        let mut ranges = self.edit.ranges.clone();
        match edge {
            Edge::Start => ranges[index].0 = t,
            Edge::End => ranges[index].1 = t,
        }
        if ranges == self.edit.ranges {
            return false;
        }
        self.retime(ranges);
        true
    }

    /// Takes the captions over to `ranges`, which differ from the current ones only in where
    /// the parts start and end.
    fn retime(&mut self, ranges: Ranges) {
        let old = parts(&self.edit.ranges);
        let new = parts(&ranges);
        let mut cues: Vec<Cue> = Vec::new();
        for cue in std::mem::take(&mut self.edit.captions.cues) {
            let p = part_at(&old, cue.start);
            let ((from, _, at), Some(&(start, end, now))) = (old[p], new.get(p)) else {
                continue;
            };
            let shift = from - at - start + now;
            let (lo, hi) = (now, now + end - start);
            let mut kept = Vec::new();
            let mut words = Vec::new();
            for (i, word) in cue.words.iter().enumerate() {
                let (s, e) = (word.start + shift, word.end + shift);
                if (lo..=hi).contains(&((s + e) / 2.0)) {
                    kept.push(i);
                    words.push(CueWord {
                        start: millis(s.max(lo)),
                        end: millis(e.min(hi)),
                        text: word.text.clone(),
                    });
                }
            }
            if words.is_empty() && !cue.words.is_empty() {
                continue;
            }
            let (s, e) = ((cue.start + shift).max(lo), (cue.end + shift).min(hi));
            if e - s < 0.05 {
                continue;
            }
            let emphasis = cue.emphasis.and_then(|i| kept.iter().position(|&k| k == i));
            let mut cue = Cue {
                start: millis(s),
                end: millis(e),
                words,
                emphasis,
                ..cue
            };
            fit_words(&mut cue);
            cues.push(cue);
        }

        let mut shown: Vec<(f64, f64)> = Vec::new();
        for (&(was_from, was_to, _), &(start, end, at)) in old.iter().zip(&new) {
            if start < was_from {
                shown.push((at, at + was_from.min(end) - start));
            }
            if end > was_to {
                shown.push((at + was_to.max(start) - start, at + end - start));
            }
        }
        if !shown.is_empty() {
            let fresh: Vec<(CueWord, usize)> = Stitch::new(&ranges)
                .words(&self.segments)
                .into_iter()
                .filter(|(w, _)| {
                    shown
                        .iter()
                        .any(|(a, b)| w.start >= a - 1e-6 && w.start < *b)
                        && !cues.iter().any(|c| c.start <= w.start && w.start < c.end)
                })
                .collect();
            for mut cue in captions::cues(&captions::glue(fresh)) {
                let clash = cues
                    .iter()
                    .any(|c| c.start <= cue.start + 1e-9 && cue.start < c.end);
                if clash {
                    continue;
                }
                if let Some(next) = cues
                    .iter()
                    .filter(|c| c.start > cue.start)
                    .map(|c| c.start)
                    .min_by(f64::total_cmp)
                {
                    cue.end = cue.end.min(next);
                }
                if cue.end - cue.start >= 0.05 {
                    fit_words(&mut cue);
                    cues.push(cue);
                }
            }
        }
        let sections: Vec<Section> = std::mem::take(&mut self.edit.sections)
            .into_iter()
            .filter_map(|mut section| {
                let p = part_at(&old, section.at);
                let ((from, _, at), &(start, end, now)) = (old[p], new.get(p)?);
                let moved = section.at + from - at - start + now;
                section.at = millis(moved.clamp(now, now + end - start));
                Some(section)
            })
            .collect();
        self.edit.ranges = ranges;
        let duration = self.duration();
        for section in sections {
            let last = self.edit.sections.last().map_or(0.0, |s| s.at);
            if section.at - last >= MIN_LOOK_S && duration - section.at >= MIN_LOOK_S {
                self.edit.sections.push(section);
            }
        }
        tidy(&mut cues, duration);
        self.edit.captions.cues = cues;
        if let Some(chat) = &mut self.edit.chat
            && chat.at >= duration
        {
            chat.at = millis((duration - chat.seconds).max(0.0));
        }
    }

    pub fn validate(&self) -> Result<()> {
        check(&self.edit, self.source_duration)
    }

    pub fn looks(&self) -> Vec<(f64, Look)> {
        self.edit.looks()
    }

    pub fn look_end(&self, index: usize) -> f64 {
        self.edit
            .sections
            .get(index)
            .map_or(self.duration(), |s| s.at)
    }

    pub fn set_look(&mut self, index: usize, look: Look) -> bool {
        let current = match index {
            0 => self.edit.look(),
            i => match self.edit.sections.get(i - 1) {
                Some(section) => section.look,
                None => return false,
            },
        };
        if current == look {
            return false;
        }
        match index {
            0 => self.edit.set_look(look),
            i => self.edit.sections[i - 1].look = look,
        }
        true
    }

    /// Frames the short from `at` on apart from what comes before, starting as a copy of it.
    /// Neither side may get shorter than [`MIN_LOOK_S`].
    pub fn split_look(&mut self, at: f64) -> bool {
        let at = millis(at);
        let index = self.edit.look_index(at);
        let start = self.looks()[index].0;
        if at - start < MIN_LOOK_S || self.look_end(index) - at < MIN_LOOK_S {
            return false;
        }
        let look = self.looks()[index].1;
        self.edit.sections.insert(index, Section { at, look });
        true
    }

    /// Lets the look before `index` run on over its stretch.
    pub fn remove_look(&mut self, index: usize) -> bool {
        if index == 0 || index > self.edit.sections.len() {
            return false;
        }
        self.edit.sections.remove(index - 1);
        true
    }

    pub fn use_crops(
        &mut self,
        layout: Layout,
        face: Option<CropBox>,
        screen: Option<CropBox>,
    ) -> bool {
        self.edit.use_crops(layout, face, screen)
    }

    /// The edit as it is written: cues whose words were all deleted are left out.
    pub fn cleaned(&self) -> Edit {
        let mut edit = self.edit.clone();
        edit.captions.cues.retain(|c| !c.words.is_empty());
        edit
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        self.cleaned().write(path)
    }
}

/// An edit file as it was before a change made to many shorts at once.
pub struct Kept {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
}

/// Puts `face` and `screen` in every look framed as `layout` of the shorts at `positions`;
/// returns the files it changed as they were.
pub fn use_crops_in(
    paths: &Paths,
    stream_id: i64,
    positions: &[i64],
    layout: Layout,
    face: Option<CropBox>,
    screen: Option<CropBox>,
) -> Result<Vec<Kept>> {
    change_in(paths, stream_id, positions, |edit| {
        edit.use_crops(layout, face, screen)
    })
}

/// Puts the settings' brand kit on the shorts at `positions` that have an edit file, as
/// [`Edit::apply_brand`] does; returns the files it changed as they were.
pub fn apply_brand_in(
    paths: &Paths,
    stream_id: i64,
    positions: &[i64],
    settings: &Settings,
) -> Result<Vec<Kept>> {
    change_in(paths, stream_id, positions, |edit| {
        edit.apply_brand(settings)
    })
}

pub fn off_brand(
    paths: &Paths,
    stream_id: i64,
    positions: &[i64],
    settings: &Settings,
) -> Vec<i64> {
    positions
        .iter()
        .copied()
        .filter(|&position| {
            Edit::read(&paths.edit_path(stream_id, position))
                .is_ok_and(|mut edit| edit.apply_brand(settings))
        })
        .collect()
}

/// Shorts without an edit file are left alone; when one cannot be changed, those already
/// changed are put back.
fn change_in(
    paths: &Paths,
    stream_id: i64,
    positions: &[i64],
    mut change: impl FnMut(&mut Edit) -> bool,
) -> Result<Vec<Kept>> {
    let mut kept = Vec::new();
    for &position in positions {
        let path = paths.edit_path(stream_id, position);
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let changed = Edit::read(&path).and_then(|mut edit| {
            if change(&mut edit) {
                edit.write(&path)?;
                return Ok(true);
            }
            Ok(false)
        });
        match changed {
            Ok(true) => kept.push(Kept { path, bytes }),
            Ok(false) => {}
            Err(err) => {
                put_back(&kept)?;
                return Err(err);
            }
        }
    }
    Ok(kept)
}

pub fn put_back(kept: &[Kept]) -> Result<()> {
    for file in kept {
        std::fs::write(&file.path, &file.bytes).map_err(Error::io(&file.path))?;
    }
    Ok(())
}

/// Every part of the cut inside the source and apart from the others, every cue inside the
/// short and after the one before it, and the colors readable.
pub fn check(edit: &Edit, source_duration: Option<f64>) -> Result<()> {
    let invalid = |message: String| Err(Error::InvalidEdit(message));
    if edit.ranges.is_empty() {
        return invalid("the short has no parts".into());
    }
    for (i, &(start, end)) in edit.ranges.iter().enumerate() {
        if !(start.is_finite() && end.is_finite()) || start < 0.0 || end <= start {
            return invalid(format!("part {} runs from {start} to {end}", i + 1));
        }
        if let Some(total) = source_duration
            && end > total + SLACK
        {
            return invalid(format!(
                "part {} ends at {end}, after the video ({total})",
                i + 1
            ));
        }
        for (j, &(other_start, other_end)) in edit.ranges.iter().enumerate().skip(i + 1) {
            if start < other_end - SLACK && other_start < end - SLACK {
                return invalid(format!("parts {} and {} overlap", i + 1, j + 1));
            }
        }
    }
    let duration = edit.duration();
    let mut previous_end = 0.0;
    for (i, cue) in edit.captions.cues.iter().enumerate() {
        let n = i + 1;
        if !(cue.start.is_finite() && cue.end.is_finite()) || cue.start < 0.0 {
            return invalid(format!("caption {n} starts at {}", cue.start));
        }
        if cue.end <= cue.start {
            return invalid(format!("caption {n} ends before it starts"));
        }
        if cue.end > duration + SLACK {
            return invalid(format!("caption {n} ends after the short"));
        }
        if cue.start < previous_end - SLACK {
            return invalid(format!("caption {n} starts before caption {i} ends"));
        }
        previous_end = cue.end;
        let outside = cue
            .words
            .iter()
            .any(|w| w.start < cue.start - SLACK || w.end > cue.end + SLACK || w.end < w.start);
        if outside {
            return invalid(format!("a word of caption {n} is outside it"));
        }
        if cue.emphasis.is_some_and(|i| i >= cue.words.len()) {
            return invalid(format!("caption {n} lights up a word it does not have"));
        }
    }
    let mut previous = 0.0;
    for (i, section) in edit.sections.iter().enumerate() {
        if !section.at.is_finite() || section.at <= previous || section.at >= duration {
            return invalid(format!("framing {} starts at {}", i + 2, section.at));
        }
        previous = section.at;
    }
    for (i, (_, look)) in edit.looks().iter().enumerate() {
        if [look.face, look.screen]
            .iter()
            .flatten()
            .any(|c| c.w < 2 || c.h < 2)
        {
            return invalid(format!("framing {} shows an empty crop", i + 1));
        }
    }
    ass::color(&edit.captions.style.accent)?;
    if let Some(chat) = &edit.chat
        && (chat.at < 0.0 || chat.seconds <= 0.0 || chat.at >= duration)
    {
        return invalid("the chat bubble is outside the short".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::edit::tests::{framing, overlay, short};
    use crate::render::edit::{Position, Seen, generate};
    use crate::settings::Settings;
    use crate::transcript::word;

    fn sure(start: f64, end: f64, text: &str) -> Word {
        word(start, end, text)
    }

    fn unsure(start: f64, end: f64, text: &str) -> Word {
        Word {
            prob: 0.2,
            ..word(start, end, text)
        }
    }

    fn segments() -> Vec<Segment> {
        vec![
            Segment::from_words(
                vec![
                    sure(98.0, 98.4, "önce"),
                    sure(98.6, 99.1, "bunu"),
                    sure(100.2, 100.5, "Şimdi"),
                    sure(100.6, 100.9, "bakalım"),
                    sure(101.0, 101.4, "neden."),
                    unsure(102.0, 102.4, "grayson"),
                    sure(102.5, 102.9, "çalıştı"),
                    sure(108.0, 108.4, "son"),
                    sure(108.5, 109.0, "söz"),
                    sure(110.5, 111.0, "sonra"),
                ],
                "tr",
            )
            .unwrap(),
            Segment::from_words(vec![sure(130.5, 131.0, "Tamam")], "tr").unwrap(),
        ]
    }

    fn session() -> Session {
        let edit = generate(
            &short(vec![(100.0, 110.0), (130.0, 140.0)]),
            Path::new("/videos/vod.mp4"),
            &framing(crate::framing::Layout::FaceScreen, Some(overlay())),
            &Seen::default(),
            &segments(),
            &Settings::default(),
        );
        Session::new(edit, segments(), Some(3600.0))
    }

    fn texts(session: &Session) -> Vec<String> {
        session
            .cues()
            .iter()
            .map(|c| {
                c.words
                    .iter()
                    .map(|w| w.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    #[test]
    fn unsure_words_are_flagged_until_the_line_is_edited() {
        let mut session = session();
        assert_eq!(
            texts(&session),
            [
                "Şimdi bakalım neden.",
                "grayson çalıştı",
                "son söz",
                "Tamam"
            ]
        );
        let flagged: Vec<bool> = (0..4).map(|i| session.unsure(i)).collect();
        assert_eq!(flagged, [false, true, false, false]);

        assert!(!session.set_text(1, "grayson  çalıştı"), "the same words");
        assert!(session.unsure(1));
        assert!(session.set_text(1, "Jason çalıştı"));
        assert!(!session.unsure(1));
        let cue = &session.cues()[1];
        assert!(cue.checked);
        assert_eq!(
            (cue.words[0].start, cue.words[0].text.as_str()),
            (2.0, "Jason")
        );
    }

    #[test]
    fn new_wording_shares_the_time_its_words_were_said_in() {
        let mut session = session();
        session.set_emphasis(0, Some(2));
        assert!(session.set_text(0, "bir bakalım"));
        let cue = &session.cues()[0];
        assert_eq!(cue.emphasis, None, "the lit word is gone");
        assert_eq!(cue.words.len(), 2);
        assert_eq!(cue.words[0].start, 0.2);
        assert!((cue.words[1].end - 1.4).abs() < 1e-9);
        assert!(cue.words[0].end < cue.words[1].start + 1e-9);
        assert!(session.set_text(0, ""));
        assert!(session.cues()[0].words.is_empty());
        session.validate().unwrap();
        assert_eq!(session.cleaned().captions.cues.len(), 3);
    }

    #[test]
    fn times_stay_between_the_neighbours() {
        let mut session = session();
        let (end0, start1) = (session.cues()[0].end, session.cues()[1].start);
        assert!(session.nudge(1, Edge::Start, -0.1));
        assert!((session.cues()[1].start - (start1 - 0.1)).abs() < 1e-9);
        assert!(session.set_start(1, -5.0));
        assert_eq!(session.cues()[1].start, end0, "not into the cue before");
        assert!(!session.nudge(1, Edge::Start, -0.1));
        assert!(session.set_end(1, 99.0));
        assert_eq!(session.cues()[1].end, session.cues()[2].start);
        assert!(session.set_end(1, 0.0));
        let cue = &session.cues()[1];
        assert!((cue.end - cue.start - MIN_CUE_S).abs() < 1e-9);
        assert!(
            cue.words
                .iter()
                .all(|w| w.end <= cue.end && w.start >= cue.start)
        );
        assert!(session.set_end(2, 50.0));
        assert_eq!(session.cues()[2].end, 10.0, "not past its part");
        session.validate().unwrap();
    }

    #[test]
    fn split_and_remove() {
        let mut session = session();
        assert!(!session.split(3, None), "one word");
        session.set_emphasis(0, Some(2));
        assert!(session.split(0, None));
        assert_eq!(
            texts(&session)[..2],
            ["Şimdi bakalım".to_string(), "neden.".to_string()]
        );
        assert_eq!(session.cues()[0].end, session.cues()[1].start);
        assert_eq!(session.cues()[1].start, 1.0);
        assert_eq!(
            (session.cues()[0].emphasis, session.cues()[1].emphasis),
            (None, Some(0))
        );
        assert!(session.split(0, Some(0.55)));
        assert_eq!(
            texts(&session)[..2],
            ["Şimdi".to_string(), "bakalım".into()]
        );
        assert!(session.remove(1));
        assert!(!session.remove(9));
        assert_eq!(texts(&session).len(), 5);
        session.validate().unwrap();
    }

    #[test]
    fn place_and_size_are_shared_by_default() {
        let mut session = session();
        assert!(session.set_place(Place::Preset(Position::Top)));
        assert!(!session.set_place(Place::Preset(Position::Top)));
        assert!((0..3).all(|i| session.place_of(i) == Place::Preset(Position::Top)));
        assert!(session.set_place(Place::Free(0.3)));
        assert!((0..3).all(|i| session.place_of(i) == Place::Free(0.3)));
        assert!(session.set_place(Place::Free(2.0)));
        assert_eq!(
            session.place_of(2),
            Place::Free(MAX_Y),
            "kept inside the frame"
        );
        assert!(session.set_size(Size::Large));
        assert!((0..3).all(|i| session.size_of(i) == Size::Large));
        assert!(session.set_place(Place::Preset(Position::Bottom)));
        assert_eq!(
            session.edit().captions.y,
            None,
            "a set place over a dragged one"
        );
        assert_eq!(session.owns(), 0);
        session.validate().unwrap();
    }

    #[test]
    fn one_cue_can_go_its_own_way() {
        let mut session = session();
        assert!(session.make_own(1));
        assert!(!session.make_own(1));
        assert!(session.is_own(1));
        assert_eq!(session.place_of(1), session.place_of(0));

        assert!(session.set_own_place(1, Place::Free(0.25)));
        assert!(session.set_own_size(1, Size::Small));
        assert!(session.set_own_place(2, Place::Preset(Position::Top)));
        assert!(session.set_place(Place::Preset(Position::Bottom)));
        assert!(session.set_size(Size::Large));
        assert_eq!(
            (session.place_of(0), session.size_of(0)),
            (Place::Preset(Position::Bottom), Size::Large)
        );
        assert_eq!(
            (session.place_of(1), session.size_of(1)),
            (Place::Free(0.25), Size::Small),
            "the shared look leaves it be"
        );
        assert_eq!(
            session.size_of(2),
            Size::Medium,
            "its size was kept with its place"
        );
        assert_eq!(session.owns(), 2);

        let json = serde_json::to_string(session.edit()).unwrap();
        let back: Edit = serde_json::from_str(&json).unwrap();
        assert_eq!(&back, session.edit());

        assert!(session.follow(1));
        assert!(!session.follow(1));
        assert_eq!(session.place_of(1), Place::Preset(Position::Bottom));
        assert!(session.follow_all());
        assert_eq!(session.owns(), 0);
        assert!(!session.follow_all());
    }

    #[test]
    fn an_old_per_line_place_is_its_own() {
        let mut session = session();
        session.edit.captions.cues[0].position = Some(Position::Top);
        assert!(session.is_own(0));
        assert!(session.set_size(Size::Small));
        assert_eq!(
            session.size_of(0),
            Size::Small,
            "only the place was its own"
        );
    }

    fn game_look() -> Look {
        Look {
            layout: Layout::Game,
            screen: Some(CropBox {
                x: 656,
                y: 0,
                w: 608,
                h: 1080,
            }),
            face: Some(CropBox {
                x: 1500,
                y: 40,
                w: 220,
                h: 220,
            }),
            placement: Default::default(),
        }
    }

    #[test]
    fn the_short_can_be_framed_in_stretches() {
        let mut session = session();
        let duration = session.duration();
        assert!(!session.split_look(0.2), "too close to the start");
        assert!(session.split_look(4.0));
        assert_eq!(session.looks().len(), 2);
        assert_eq!(
            session.looks()[1].1,
            session.looks()[0].1,
            "starts as a copy"
        );
        assert!(session.set_look(1, game_look()));
        assert!(!session.set_look(1, game_look()));
        assert!(!session.split_look(4.2), "too close to the last one");
        assert!(session.split_look(6.0));
        assert_eq!(
            session.looks()[2].1,
            game_look(),
            "copies the one it splits"
        );
        assert_eq!(session.look_end(1), 6.0);
        assert_eq!(session.look_end(2), duration);
        session.validate().unwrap();

        assert!(session.remove_look(1));
        assert_eq!(session.looks()[1], (6.0, game_look()));
        assert!(!session.remove_look(0));
        assert!(!session.remove_look(5));

        let json = serde_json::to_string(session.edit()).unwrap();
        let back: Edit = serde_json::from_str(&json).unwrap();
        assert_eq!(&back, session.edit());
    }

    #[test]
    fn stretches_follow_a_trim() {
        let mut session = session();
        assert!(session.split_look(4.0));
        let start = session.edit().ranges[0].0;
        assert!(session.trim(0, Edge::Start, start + 2.0));
        let at = session.looks()[1].0;
        assert!(at < 4.0 && at > 1.0, "{at}");
        session.validate().unwrap();
    }

    #[test]
    fn bad_stretches_are_refused() {
        let mut session = session();
        assert!(session.split_look(4.0));
        let mut edit = session.edit().clone();
        edit.sections[0].at = edit.duration() + 1.0;
        assert!(check(&edit, None).is_err());
        let mut edit = session.edit().clone();
        edit.sections[0].look.face = Some(CropBox {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        });
        edit.sections[0].look.layout = Layout::Face;
        assert!(check(&edit, None).is_err());
    }

    #[test]
    fn crops_go_to_every_look_of_the_layout() {
        let mut session = session();
        assert!(session.split_look(4.0));
        assert!(session.set_look(1, game_look()));
        let face = CropBox {
            x: 100,
            y: 100,
            w: 300,
            h: 300,
        };
        assert!(session.use_crops(Layout::Game, Some(face), None));
        assert_eq!(session.looks()[1].1.face, Some(face));
        assert_ne!(session.looks()[0].1.face, Some(face), "another layout");
        assert!(!session.use_crops(Layout::Game, Some(face), None));
    }

    #[test]
    fn accent_and_lit_word() {
        let mut session = session();
        assert!(session.set_accent("#53fc18").unwrap());
        assert_eq!(session.edit().captions.style.accent, "#53FC18");
        assert!(session.set_accent("green").is_err());
        assert!(!session.set_emphasis(0, Some(3)), "no fourth word");
        assert!(session.set_emphasis(0, Some(1)));
    }

    #[test]
    fn trims_snap_to_words_and_take_the_captions_along() {
        let mut session = session();
        assert!(session.trim(0, Edge::Start, 101.8));
        assert_eq!(
            session.edit().ranges[0],
            (102.0, 110.0),
            "snapped to a word"
        );
        assert_eq!(texts(&session), ["grayson çalıştı", "son söz", "Tamam"]);
        assert_eq!(session.cues()[0].start, 0.0);
        assert!((session.cues()[2].start - 8.5).abs() < 1e-9);
        assert!(session.unsure(0), "still found in the transcript");

        assert!(session.trim(0, Edge::Start, 98.55));
        assert_eq!(session.edit().ranges[0], (98.6, 110.0));
        assert_eq!(
            texts(&session),
            [
                "bunu",
                "Şimdi bakalım neden.",
                "grayson çalıştı",
                "son söz",
                "Tamam"
            ],
            "speech shown again gets captions"
        );
        assert!((session.cues()[2].start - 3.4).abs() < 1e-9);

        assert!(session.trim(0, Edge::End, 108.45));
        assert_eq!(session.edit().ranges[0], (98.6, 108.4));
        assert_eq!(texts(&session)[3], "son");
        assert!(session.cues()[3].end <= 9.8 + 1e-9);
        assert!((session.cues()[4].start - 10.3).abs() < 1e-9);
        assert!((session.duration() - 19.8).abs() < 1e-9);
        session.validate().unwrap();
    }

    #[test]
    fn trims_stay_inside_the_source_and_apart() {
        let mut session = session();
        assert!(session.trim(1, Edge::Start, 50.0));
        assert_eq!(
            session.edit().ranges[1].0,
            110.0,
            "not into the part before"
        );
        assert!(session.trim(1, Edge::End, 1.0));
        assert_eq!(
            session.edit().ranges[1],
            (110.0, 111.0),
            "a second at least"
        );
        assert!(session.trim(1, Edge::End, 9999.0));
        assert_eq!(session.edit().ranges[1].1, 3600.0);
        assert!(session.trim(0, Edge::Start, -3.0));
        assert_eq!(session.edit().ranges[0].0, 0.0);
        assert!(!session.trim(5, Edge::Start, 1.0));
        session.validate().unwrap();
    }

    #[test]
    fn the_chat_bubble_stays_in_a_shorter_short() {
        let mut session = session();
        let mut edit = session.edit().clone();
        edit.chat.as_mut().unwrap().at = 15.0;
        session.restore(edit);
        assert!(session.trim(1, Edge::End, 132.0));
        let chat = session.edit().chat.as_ref().unwrap();
        assert!(chat.at < session.duration(), "{}", chat.at);
        session.validate().unwrap();
    }

    #[test]
    fn cues_past_the_end_are_cut_at_it() {
        let mut edit = session().edit().clone();
        edit.captions.cues[3].end = 20.15;
        edit.captions.cues.push(Cue {
            start: 20.5,
            end: 21.0,
            ..Cue::default()
        });
        let mut overlapping = edit.captions.cues[1].clone();
        overlapping.start = edit.captions.cues[1].end - 0.1;
        overlapping.end = edit.captions.cues[1].end + 0.2;
        edit.captions.cues.push(overlapping.clone());
        edit.captions.cues.push(overlapping);
        let session = Session::new(edit, segments(), None);
        assert_eq!(
            session.cues().len(),
            5,
            "one of the two on top of each other"
        );
        assert_eq!(session.cues()[4].end, 20.0);
        assert!((session.cues()[1].end - session.cues()[2].start).abs() < 1e-9);
        session.validate().unwrap();
    }

    #[test]
    fn checks_catch_what_cannot_render() {
        let session = session();
        let broken = |change: &dyn Fn(&mut Edit)| {
            let mut edit = session.edit().clone();
            change(&mut edit);
            matches!(check(&edit, Some(3600.0)), Err(Error::InvalidEdit(_)))
        };
        assert!(check(session.edit(), Some(3600.0)).is_ok());
        assert!(broken(&|e| e.ranges.clear()));
        assert!(broken(&|e| e.ranges[0] = (-1.0, 10.0)));
        assert!(broken(&|e| e.ranges[0] = (10.0, 5.0)));
        assert!(broken(&|e| e.ranges[1] = (105.0, 120.0)));
        assert!(broken(&|e| e.ranges[1] = (3590.0, 3700.0)));
        assert!(broken(&|e| e.captions.cues[1].start = 0.5));
        assert!(broken(&|e| e.captions.cues[3].end = 25.0));
        assert!(broken(
            &|e| e.captions.cues[0].end = e.captions.cues[0].start
        ));
        assert!(broken(&|e| e.captions.cues[0].emphasis = Some(5)));
        assert!(broken(&|e| e.captions.cues[0].words[0].start = 5.0));
        assert!(broken(&|e| e.captions.style.accent = "yellow".into()));
        assert!(broken(&|e| e.chat.as_mut().unwrap().at = 30.0));
    }

    #[test]
    fn saves_and_reads_back_old_files_too() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::portable(dir.path());
        let mut session = session();
        session.set_text(1, "Jason çalıştı");
        session.set_own_place(1, Place::Preset(Position::Top));
        let path = paths.edit_path(1, 3);
        session.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"checked\": true"), "{text}");
        assert!(text.contains("\"position\": \"top\""), "{text}");
        assert_eq!(text.matches("\"checked\"").count(), 1, "{text}");
        assert!(!text.contains("\"emphasis\""), "{text}");

        let transcript = paths.transcript_path(1);
        std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        transcript::write(&transcript, &segments()).unwrap();
        let loaded = Session::load(&paths, 1, 3, None).unwrap();
        assert_eq!(loaded.edit(), &session.cleaned());
        assert!(!loaded.unsure(1));

        let old =
            r#"{"start": 0.2, "end": 1.4, "words": [{"start": 0.2, "end": 0.5, "text": "eski"}]}"#;
        let cue: Cue = serde_json::from_str(old).unwrap();
        assert_eq!(
            (cue.emphasis, cue.position, cue.size, cue.checked),
            (None, None, None, false)
        );
        session.edit.ranges = vec![(100.0, 99.0)];
        assert!(session.save(&path).is_err());
    }

    #[test]
    fn the_brand_kit_goes_on_every_short_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::portable(dir.path());
        let mut session = session();
        session.set_text(0, "Şimdi bakalım neden");
        session.save(&paths.edit_path(1, 1)).unwrap();
        session.save(&paths.edit_path(1, 2)).unwrap();
        let mine = std::fs::read(paths.edit_path(1, 1)).unwrap();
        let settings = Settings {
            caption_accent: "#53FC18".into(),
            end_card: "Takip et".into(),
            ..Settings::default()
        };

        assert_eq!(off_brand(&paths, 1, &[1, 2, 3], &settings), [1, 2]);
        assert!(off_brand(&paths, 1, &[1, 2], &Settings::default()).is_empty());
        let kept = apply_brand_in(&paths, 1, &[1, 3], &settings).unwrap();
        assert_eq!(kept.len(), 1, "short 3 has no edit file");
        assert!(!paths.edit_path(1, 3).exists());
        assert_eq!(off_brand(&paths, 1, &[1, 2], &settings), [2]);
        let edit = Edit::read(&paths.edit_path(1, 1)).unwrap();
        assert_eq!(edit.captions.style.accent, "#53FC18");
        assert_eq!(edit.captions.cues, session.cleaned().captions.cues);

        put_back(&kept).unwrap();
        assert_eq!(std::fs::read(paths.edit_path(1, 1)).unwrap(), mine);

        std::fs::write(paths.edit_path(1, 2), "{}").unwrap();
        assert!(apply_brand_in(&paths, 1, &[1, 2], &settings).is_err());
        assert_eq!(
            std::fs::read(paths.edit_path(1, 1)).unwrap(),
            mine,
            "put back when another short fails"
        );
    }
}

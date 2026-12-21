//! How loud the source is around a short's parts, measured once with ffmpeg and kept next to
//! the short, so an editor can draw it.

use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::moments::Ranges;
use crate::transcript::{read_json, write_json};
use crate::{Error, Result, Tool};

/// Seconds each level covers.
pub const STEP: f64 = 0.05;
/// Seconds measured on each side of a part, so a trimmed part still has levels to show.
pub const PAD: f64 = 30.0;
const RATE: u32 = 8000;
/// Quieter than this many dB below full scale draws as silence.
const FLOOR_DB: f64 = 60.0;

/// Levels `0..=255` every [`STEP`] seconds of the source, in stretches around the parts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Levels {
    /// Changes when the audio file does.
    pub key: String,
    pub spans: Vec<Span>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Span {
    /// Where the first level is, in seconds of the source.
    pub start: f64,
    pub values: Vec<u8>,
}

impl Span {
    fn end(&self) -> f64 {
        self.start + self.values.len() as f64 * STEP
    }
}

impl Levels {
    pub fn covers(&self, ranges: &Ranges) -> bool {
        ranges.iter().all(|&(start, end)| {
            self.spans
                .iter()
                .any(|s| s.start <= start + STEP && end - STEP <= s.end())
        })
    }

    /// How quiet and how loud the parts get: the levels at the 10th and 99th percentile, so
    /// a short can be drawn from its own floor to its own peaks.
    pub fn spread(&self, ranges: &Ranges) -> Option<(u8, u8)> {
        let mut counts = [0usize; 256];
        for span in &self.spans {
            for &(start, end) in ranges {
                let first = ((start - span.start) / STEP).max(0.0) as usize;
                let last = (((end - span.start) / STEP).max(0.0) as usize).min(span.values.len());
                for &value in span.values.get(first..last).unwrap_or_default() {
                    counts[usize::from(value)] += 1;
                }
            }
        }
        let total: usize = counts.iter().sum();
        if total == 0 {
            return None;
        }
        let at = |share: f64| {
            let wanted = (total as f64 * share).ceil().max(1.0) as usize;
            let mut seen = 0;
            counts
                .iter()
                .position(|&n| {
                    seen += n;
                    seen >= wanted
                })
                .map_or(255, |v| v as u8)
        };
        Some((at(0.10), at(0.99)))
    }

    /// The loudest level between two moments of the source, `0.0..=1.0`.
    pub fn peak(&self, from: f64, to: f64) -> f32 {
        let mut peak = 0u8;
        for span in &self.spans {
            if to < span.start || from > span.end() {
                continue;
            }
            let first = ((from - span.start) / STEP).floor().max(0.0) as usize;
            let last = (((to - span.start) / STEP).ceil().max(0.0) as usize).min(span.values.len());
            if let Some(max) = span
                .values
                .get(first..last.max(first + 1).min(span.values.len()))
                && let Some(&max) = max.iter().max()
            {
                peak = peak.max(max);
            }
        }
        f32::from(peak) / 255.0
    }
}

/// The stretches measured for `ranges`: each part with [`PAD`] around it, merged where they meet.
pub fn stretches(ranges: &Ranges, source_duration: Option<f64>) -> Vec<(f64, f64)> {
    let mut wanted: Vec<(f64, f64)> = ranges
        .iter()
        .map(|&(start, end)| {
            let end = end + PAD;
            (
                (start - PAD).max(0.0),
                source_duration.map_or(end, |d| end.min(d)),
            )
        })
        .filter(|(start, end)| end > start)
        .collect();
    wanted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (start, end) in wanted {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// One level per [`STEP`] of mono 16-bit samples at `rate`: the loudness in dB, from
/// [`FLOOR_DB`] below full scale (0) to full scale (255).
pub fn envelope(samples: &[i16], rate: u32) -> Vec<u8> {
    let window = ((f64::from(rate) * STEP).round() as usize).max(1);
    samples
        .chunks(window)
        .map(|chunk| {
            let power = chunk
                .iter()
                .map(|&s| {
                    let s = f64::from(s) / 32768.0;
                    s * s
                })
                .sum::<f64>()
                / chunk.len() as f64;
            let db = 10.0 * power.max(1e-12).log10();
            (((db + FLOOR_DB) / FLOOR_DB).clamp(0.0, 1.0) * 255.0).round() as u8
        })
        .collect()
}

/// The levels around `ranges` of `audio`, read from `cache` when it has them; otherwise
/// measured with `ffmpeg` and written there.
pub fn measure(
    ffmpeg: &Path,
    audio: &Path,
    ranges: &Ranges,
    source_duration: Option<f64>,
    cache: &Path,
) -> Result<Levels> {
    let key = super::stamp(audio);
    if let Ok(levels) = read_json::<Levels>(cache)
        && levels.key == key
        && levels.covers(ranges)
    {
        return Ok(levels);
    }
    let mut spans = Vec::new();
    for (start, end) in stretches(ranges, source_duration) {
        let out = crate::tools::no_window(&mut Command::new(ffmpeg))
            .args(["-v", "error", "-nostdin", "-ss", &format!("{start:.3}")])
            .args(["-t", &format!("{:.3}", end - start), "-i"])
            .arg(audio)
            .args(["-vn", "-ac", "1", "-ar", &RATE.to_string()])
            .args(["-f", "s16le", "-acodec", "pcm_s16le", "pipe:1"])
            .stdin(Stdio::null())
            .output()
            .map_err(Error::io(ffmpeg))?;
        if !out.status.success() {
            return Err(Error::ToolFailed {
                tool: Tool::Ffmpeg,
                message: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            });
        }
        let samples: Vec<i16> = out
            .stdout
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&b| i16::from_le_bytes(b))
            .collect();
        spans.push(Span {
            start,
            values: envelope(&samples, RATE),
        });
    }
    let levels = Levels { key, spans };
    if let Some(dir) = cache.parent() {
        crate::paths::create(dir.to_path_buf())?;
    }
    write_json(cache, &levels)?;
    Ok(levels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loudness_every_twentieth_of_a_second() {
        let mut samples = vec![0i16; 400];
        samples.extend(std::iter::repeat_n(i16::MAX, 400));
        samples.extend((0..400).map(|i| if i % 2 == 0 { 328 } else { -328 }));
        samples.extend([i16::MAX; 10]);
        let levels = envelope(&samples, 8000);
        assert_eq!(levels.len(), 4);
        assert_eq!(levels[0], 0);
        assert_eq!(levels[1], 255);
        assert!((80..=90).contains(&levels[2]), "-40 dB: {}", levels[2]);
        assert_eq!(levels[3], 255);
    }

    #[test]
    fn stretches_around_the_parts() {
        assert_eq!(
            stretches(&vec![(100.0, 110.0), (130.0, 140.0), (500.0, 510.0)], None),
            [(70.0, 170.0), (470.0, 540.0)]
        );
        assert_eq!(stretches(&vec![(10.0, 20.0)], Some(35.0)), [(0.0, 35.0)]);
    }

    #[test]
    fn peaks_and_cover() {
        let levels = Levels {
            key: String::new(),
            spans: vec![Span {
                start: 70.0,
                values: (0..2000).map(|i| (i % 256) as u8).collect(),
            }],
        };
        assert!(levels.covers(&vec![(100.0, 110.0), (130.0, 160.0)]));
        assert!(!levels.covers(&vec![(100.0, 180.0)]));
        assert_eq!(levels.peak(70.0, 70.05), 0.0);
        assert_eq!(levels.peak(70.0, 70.19), 3.0 / 255.0);
        assert_eq!(levels.peak(80.0, 92.0), 1.0);
        assert_eq!(levels.peak(10.0, 20.0), 0.0);
        assert_eq!(levels.spread(&vec![(70.0, 70.5)]), Some((0, 9)));
        let (low, high) = levels.spread(&vec![(70.0, 170.0)]).unwrap();
        assert!(low < 30 && high > 250, "{low} {high}");
        assert_eq!(levels.spread(&vec![(500.0, 510.0)]), None);
    }
}

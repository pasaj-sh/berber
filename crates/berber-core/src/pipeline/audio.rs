use std::fs;
use std::process::Command;
use std::time::Instant;

use super::{REPORT_EVERY, Stage, StageContext, clock};
use crate::platform::require_file;
use crate::{Error, Result, Tool};

const SAMPLE_RATE: u32 = 16_000;
pub(crate) const AUDIO_BYTES_PER_SECOND: f64 = SAMPLE_RATE as f64 * 2.0;

/// Extracts the first audio track as 16 kHz mono 16-bit PCM WAV, ready for whisper.cpp.
pub struct Audio;

impl Stage for Audio {
    fn name(&self) -> &'static str {
        "audio"
    }

    fn run(&self, ctx: &mut StageContext) -> Result<()> {
        let video = ctx.paths().video_path(ctx.stream());
        require_file(&video)?;
        let ffmpeg = ctx.tool(Tool::Ffmpeg)?;
        let target = ctx.paths().audio_path(ctx.stream().id);
        let partial = target.with_extension("wav.part");
        let duration = ctx.stream().duration_s.filter(|d| *d > 0.0);

        let mut command = Command::new(ffmpeg);
        command
            .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-nostats"])
            .args(["-progress", "pipe:1", "-y", "-i"])
            .arg(&video)
            .args(["-map", "0:a:0", "-vn", "-ac", "1", "-ar"])
            .arg(SAMPLE_RATE.to_string())
            .args(["-c:a", "pcm_s16le", "-f", "wav"])
            .arg(&partial);
        let mut reported: Option<Instant> = None;
        let result = ctx.run_tool_lines(Tool::Ffmpeg, &mut command, |ctx, line| {
            let Some(done) = parse_out_time(line) else {
                return Ok(());
            };
            if reported.is_some_and(|at| at.elapsed() < REPORT_EVERY) {
                return Ok(());
            }
            reported = Some(Instant::now());
            let (fraction, message) = match duration {
                Some(total) => (done / total, format!("{} of {}", clock(done), clock(total))),
                None => (0.0, clock(done)),
            };
            ctx.progress(fraction, Some(&message))
        });
        if let Err(err) = result {
            let _ = fs::remove_file(&partial);
            return Err(err);
        }
        fs::rename(&partial, &target).map_err(Error::io(&target))?;
        ctx.progress(1.0, None)
    }
}

/// Seconds written so far, from one line of ffmpeg's `-progress` output.
pub(super) fn parse_out_time(line: &str) -> Option<f64> {
    let (key, value) = line.trim().split_once('=')?;
    let seconds = match key {
        "out_time_us" => value.parse::<f64>().ok()? / 1_000_000.0,
        _ => return None,
    };
    (seconds.is_finite() && seconds >= 0.0).then_some(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_progress_lines() {
        let output = "frame=0\nbitrate= 256.3kbits/s\ntotal_size=64078\nout_time_us=2000000\n\
                      out_time_ms=2000000\nout_time=00:00:02.000000\nspeed= 963x\nprogress=end\n\
                      out_time_us=N/A\nout_time_us=-9223372036854775807\n";
        let times: Vec<f64> = output.lines().filter_map(parse_out_time).collect();
        assert_eq!(times, [2.0]);
        assert_eq!(parse_out_time("out_time_us=1234567890"), Some(1234.56789));
        assert_eq!(parse_out_time("out_time_us=0\r"), Some(0.0));
    }
}

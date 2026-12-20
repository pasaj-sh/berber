use super::{Stage, StageContext};
use crate::moments::{self, is_viewer_message};
use crate::signals::{self, Signals as Measured};
use crate::{Error, Result, chat, transcript};

/// Measures chat speed, loudness and speech density into `signals.json`. Local and quick.
pub struct Signals;

impl Stage for Signals {
    fn name(&self) -> &'static str {
        "signals"
    }

    fn run(&self, ctx: &mut StageContext) -> Result<()> {
        let id = ctx.stream().id;
        let transcript_path = ctx.paths().transcript_path(id);
        let audio = ctx.paths().audio_path(id);
        for path in [&transcript_path, &audio] {
            if !path.is_file() {
                return Err(Error::MissingFile(path.clone()));
            }
        }
        let words = moments::words(&transcript::read(&transcript_path)?);
        let chat_path = ctx.paths().chat_path(id);
        let messages = if chat_path.is_file() {
            chat::read(&chat_path, None)?
        } else {
            Vec::new()
        };
        let viewers: Vec<&chat::ChatMessage> =
            messages.iter().filter(|m| is_viewer_message(m)).collect();

        let cancel = ctx.cancel_flag();
        let loudness = signals::loudness(&audio, &cancel, |done| {
            let _ = ctx.progress(done * 0.95, Some("measuring loudness"));
        })?;
        let duration = (loudness.len() as f64).max(ctx.stream().duration_s.unwrap_or(0.0));
        let measured = Measured::compute(duration, &viewers, loudness, &words);
        measured.write(&ctx.paths().signals_path(id))?;

        let silent: f64 = measured.silences.iter().map(|(a, b)| b - a).sum();
        let summary = format!(
            "{} chat bursts, {} loud stretches, {:.0} min without speech",
            measured.bursts().len(),
            measured.loud().len(),
            silent / 60.0
        );
        ctx.progress(1.0, Some(&summary))
    }
}

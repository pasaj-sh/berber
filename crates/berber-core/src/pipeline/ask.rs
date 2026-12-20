//! What the stages that ask Claude share: getting a client for a model, asking many questions
//! at once, and adding up what they cost.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;

use serde::{Deserialize, Serialize};

use super::{POLL, StageContext};
use crate::llm::{Answer, LlmError};
use crate::settings::LlmModel;
use crate::{Error, Llm, Result, Settings};

/// Makes the client a stage asks `model` through. Tests pass one with a scripted provider.
pub type Connect = Arc<dyn Fn(&Settings, LlmModel) -> Result<Llm> + Send + Sync>;

/// The provider the settings name, asking `model`.
pub fn connect_from_settings() -> Connect {
    Arc::new(|settings: &Settings, model: LlmModel| {
        let settings = Settings {
            llm_model: model,
            ..settings.clone()
        };
        Llm::from_settings(&settings)
    })
}

/// Questions asked at once. Each Claude Code call is its own process.
const WORKERS: usize = 4;

/// Tokens, money and time spent on Claude.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Spend {
    pub calls: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// Only Claude Code reports it.
    pub cost_usd: f64,
    /// Time spent waiting for answers, added up over calls made at the same time.
    pub seconds: f64,
}

impl Spend {
    pub fn of<T>(answer: &Answer<T>) -> Self {
        Self {
            calls: 1,
            input_tokens: answer.usage.input_tokens,
            output_tokens: answer.usage.output_tokens,
            cache_read_tokens: answer.usage.cache_read_tokens,
            cache_write_tokens: answer.usage.cache_write_tokens,
            cost_usd: answer.cost_usd.unwrap_or(0.0),
            seconds: answer.duration.as_secs_f64(),
        }
    }

    pub fn add(&mut self, other: Spend) {
        self.calls += other.calls;
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
        self.cost_usd += other.cost_usd;
        self.seconds += other.seconds;
    }

    /// Everything that went into the model, cached or not.
    pub fn total_input(&self) -> u64 {
        self.input_tokens + self.cache_read_tokens + self.cache_write_tokens
    }

    /// `14 calls, 182.4k tokens in, 9.1k out, $0.42`
    pub fn summary(&self) -> String {
        let mut text = format!(
            "{} calls, {} tokens in, {} out",
            self.calls,
            thousands(self.total_input()),
            thousands(self.output_tokens)
        );
        if self.cost_usd > 0.0 {
            text.push_str(&format!(", ${:.2}", self.cost_usd));
        }
        text
    }
}

fn thousands(tokens: u64) -> String {
    if tokens < 1000 {
        tokens.to_string()
    } else {
        format!("{:.1}k", tokens as f64 / 1000.0)
    }
}

/// `usage.json`: what each stage of a stream spent on Claude, including answers paid for in
/// earlier runs and reused.
pub fn read_usage(path: &Path) -> BTreeMap<String, Spend> {
    crate::transcript::read_json(path).unwrap_or_default()
}

pub(crate) fn record_usage(path: &Path, stage: &str, spend: Spend) -> Result<()> {
    let mut usage = read_usage(path);
    usage.insert(stage.to_string(), spend);
    crate::transcript::write_json(path, &usage)
}

/// An answer Claude would not or could not give in the requested shape becomes `None`, so one
/// bad moment does not stop the others; anything else is still an error.
pub(crate) fn soft<T>(result: Result<Answer<T>>) -> Result<Option<Answer<T>>> {
    match result {
        Ok(answer) => Ok(Some(answer)),
        Err(Error::Llm(
            LlmError::Refused { .. } | LlmError::CutOff(_) | LlmError::SchemaMismatch(_),
        )) => Ok(None),
        Err(err) => Err(err),
    }
}

/// Runs `work` on every item, a few at a time, and hands each result to `done` on the stage's
/// own thread as it arrives, so it can save it and report progress. The first error stops
/// what has not started yet and is returned once the running ones are finished.
pub(crate) fn in_parallel<I, O>(
    ctx: &mut StageContext,
    items: &[I],
    work: impl Fn(&I) -> Result<O> + Sync,
    mut done: impl FnMut(&mut StageContext, usize, O) -> Result<()>,
) -> Result<()>
where
    I: Sync,
    O: Send,
{
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let (results_tx, results) = mpsc::channel();
    thread::scope(|scope| {
        for _ in 0..WORKERS.min(items.len()) {
            let results_tx = results_tx.clone();
            let (next, stop, work) = (&next, &stop, &work);
            scope.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(index) else { break };
                    let result = work(item);
                    let failed = result.is_err();
                    if results_tx.send((index, result)).is_err() || failed {
                        break;
                    }
                }
            });
        }
        drop(results_tx);
        let mut outcome = Ok(());
        loop {
            match results.recv_timeout(POLL) {
                Ok((index, result)) => {
                    if outcome.is_err() {
                        continue;
                    }
                    if let Err(err) = result.and_then(|value| done(ctx, index, value)) {
                        outcome = Err(err);
                        stop.store(true, Ordering::Relaxed);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if ctx.cancelled() {
                        stop.store(true, Ordering::Relaxed);
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        if outcome.is_ok() && ctx.cancelled() {
            outcome = Err(Error::Cancelled);
        }
        outcome
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::llm::Usage;

    fn answer(input: u64, cost: Option<f64>) -> Answer<()> {
        Answer {
            value: (),
            usage: Usage {
                input_tokens: input,
                output_tokens: 10,
                cache_read_tokens: 1000,
                cache_write_tokens: 0,
            },
            requested_model: "claude-haiku-5-5".into(),
            model: "claude-haiku-5-5".into(),
            stop_reason: "end_turn".into(),
            cost_usd: cost,
            attempts: 1,
            duration: Duration::from_millis(1500),
        }
    }

    #[test]
    fn spend_adds_up() {
        let mut spend = Spend::default();
        spend.add(Spend::of(&answer(500, None)));
        assert_eq!(spend.summary(), "1 calls, 1.5k tokens in, 10 out");
        spend.add(Spend::of(&answer(200, Some(0.25))));
        assert_eq!(spend.calls, 2);
        assert_eq!(spend.total_input(), 2700);
        assert_eq!(spend.seconds, 3.0);
        assert_eq!(spend.summary(), "2 calls, 2.7k tokens in, 20 out, $0.25");
    }

    #[test]
    fn usage_file_keeps_each_stage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.json");
        assert!(read_usage(&path).is_empty());
        let spend = Spend::of(&answer(1, None));
        record_usage(&path, "moments", spend).unwrap();
        record_usage(&path, "shorts", Spend::default()).unwrap();
        record_usage(&path, "moments", spend).unwrap();
        let usage = read_usage(&path);
        assert_eq!(usage.len(), 2);
        assert_eq!(usage["moments"], spend);
    }

    #[test]
    fn soft_failures_become_none() {
        assert!(soft(Ok(answer(1, None))).unwrap().is_some());
        for error in [
            LlmError::Refused { category: None },
            LlmError::CutOff(100),
            LlmError::SchemaMismatch("x".into()),
        ] {
            assert!(soft::<()>(Err(error.into())).unwrap().is_none());
        }
        assert!(soft::<()>(Err(LlmError::Overloaded.into())).is_err());
        assert!(soft::<()>(Err(Error::Cancelled)).is_err());
    }
}

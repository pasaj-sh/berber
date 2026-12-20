//! Asking Claude for structured answers, through the Claude API or the user's Claude Code.
//!
//! Callers stay synchronous: each provider blocks until the answer is in, and stops early when
//! its [`Cancel`] fires.

use std::marker::PhantomData;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::pipeline::Cancel;
use crate::settings::{Llm as LlmKind, LlmEffort, LlmModel, Settings};
use crate::{Error, Result};

mod api;
mod claude_code;
mod error;
pub mod keys;

pub use api::ApiProvider;
pub use claude_code::ClaudeCodeProvider;
pub use error::LlmError;

text_enum! {
    pub enum Effort {
        Low => "low",
        Medium => "medium",
        High => "high",
        XHigh => "xhigh",
        Max => "max",
    }
}

text_enum! {
    pub enum ImageKind {
        Jpeg => "image/jpeg",
        Png => "image/png",
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    pub kind: ImageKind,
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({}, {} bytes)", self.kind, self.bytes.len())
    }
}

impl Image {
    /// Tells JPEG from PNG by the first bytes, whatever the file is called.
    pub fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        let kind = if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            ImageKind::Jpeg
        } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            ImageKind::Png
        } else {
            return None;
        };
        Some(Self { kind, bytes })
    }

    pub fn from_path(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).map_err(Error::io(path))?;
        Self::from_bytes(bytes).ok_or_else(|| Error::Io {
            path: path.to_path_buf(),
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, "not a JPEG or PNG image"),
        })
    }
}

/// An answer type: its JSON Schema goes to Claude, and the reply is parsed into it.
pub trait Structured: DeserializeOwned + JsonSchema {
    /// Checks what the schema cannot make Claude follow, such as number ranges.
    fn validate(&self) -> std::result::Result<(), String> {
        Ok(())
    }
}

/// One question for Claude. The order the parts reach the model is: system prompt, context
/// blocks, images, instruction. Everything up to the last context block is cached, so calls that
/// share a system prompt and transcript but ask different things reuse it.
#[derive(Debug, Clone)]
pub struct Request<T> {
    pub system: String,
    pub context: Vec<String>,
    pub images: Vec<Image>,
    pub instruction: String,
    pub schema: Value,
    pub effort: Effort,
    pub max_tokens: u32,
    answer: PhantomData<fn() -> T>,
}

impl<T: Structured> Request<T> {
    pub fn new(system: impl Into<String>, instruction: impl Into<String>) -> Self {
        Self {
            system: system.into(),
            context: Vec::new(),
            images: Vec::new(),
            instruction: instruction.into(),
            schema: schema_for::<T>(),
            effort: Effort::Medium,
            max_tokens: 16_000,
            answer: PhantomData,
        }
    }

    pub fn context(mut self, block: impl Into<String>) -> Self {
        self.context.push(block.into());
        self
    }

    pub fn image(mut self, image: Image) -> Self {
        self.images.push(image);
        self
    }

    pub fn effort(mut self, effort: Effort) -> Self {
        self.effort = effort;
        self
    }

    pub fn max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = max_tokens;
        self
    }

    fn prompt(&self) -> Prompt<'_> {
        Prompt {
            system: &self.system,
            context: &self.context,
            images: &self.images,
            instruction: &self.instruction,
            schema: &self.schema,
            effort: self.effort,
            max_tokens: self.max_tokens,
        }
    }
}

/// The schema of `T` in the form the Claude API accepts for structured outputs: every object
/// closed with `additionalProperties: false`, and limits it cannot enforce moved into
/// descriptions.
pub fn schema_for<T: JsonSchema>() -> Value {
    anthropic::types::beta::messages::BetaJsonOutputFormat::for_type::<T>().schema
}

/// A [`Request`] without its answer type, as providers see it.
#[derive(Debug, Clone, Copy)]
pub struct Prompt<'a> {
    pub system: &'a str,
    pub context: &'a [String],
    pub images: &'a [Image],
    pub instruction: &'a str,
    pub schema: &'a Value,
    pub effort: Effort,
    pub max_tokens: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

impl Usage {
    fn add(&mut self, other: Usage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
    }
}

/// What a provider returns: the JSON that matched the schema, not yet parsed.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub json: Value,
    pub usage: Usage,
    /// The model that wrote the answer; differs from the requested one after a fallback.
    pub model: String,
    pub stop_reason: String,
    /// Claude Code reports it; the API does not.
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Answer<T> {
    pub value: T,
    pub usage: Usage,
    pub requested_model: String,
    pub model: String,
    pub stop_reason: String,
    pub cost_usd: Option<f64>,
    pub attempts: u32,
    pub duration: Duration,
}

impl<T> Answer<T> {
    pub fn fell_back(&self) -> bool {
        self.model != self.requested_model
    }
}

pub trait Provider: Send + Sync {
    fn kind(&self) -> LlmKind;
    fn model(&self) -> LlmModel;
    fn send(&self, prompt: Prompt<'_>, cancel: &Cancel) -> Result<Reply>;
    fn retry_policy(&self) -> RetryPolicy {
        RetryPolicy::default()
    }
}

/// Backoff for transient failures. The server's `retry-after` wins when it is within `max_wait`;
/// a longer wait is left to the user rather than sleeping through it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    pub attempts: u32,
    pub first_delay: Duration,
    pub max_delay: Duration,
    pub max_wait: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            attempts: 4,
            first_delay: Duration::from_secs(2),
            max_delay: Duration::from_secs(30),
            max_wait: Duration::from_secs(120),
        }
    }
}

impl RetryPolicy {
    /// How long to wait before the next try after `error` on try number `attempt` (from 1), or
    /// `None` to give up.
    pub fn delay(&self, attempt: u32, error: &Error) -> Option<Duration> {
        let Error::Llm(error) = error else {
            return None;
        };
        if !error.is_transient() || attempt >= self.attempts {
            return None;
        }
        if let Some(wait) = error.retry_after() {
            return (wait <= self.max_wait).then_some(wait);
        }
        let doubled = self.first_delay.saturating_mul(1 << (attempt - 1).min(16));
        Some(doubled.min(self.max_delay))
    }
}

pub struct Llm {
    provider: Box<dyn Provider>,
    cancel: Cancel,
}

impl Llm {
    pub fn new(provider: Box<dyn Provider>) -> Self {
        Self {
            provider,
            cancel: Cancel::default(),
        }
    }

    /// The provider the settings name. For `api_key`, the key comes from the OS keyring or
    /// `ANTHROPIC_API_KEY`.
    pub fn from_settings(settings: &Settings) -> Result<Self> {
        let provider: Box<dyn Provider> = match settings.llm {
            LlmKind::ClaudeCode => Box::new(ClaudeCodeProvider::locate(settings.llm_model)?),
            LlmKind::ApiKey => {
                // An unreachable keyring holds no key as far as the user can tell;
                // `berber auth status` says why.
                let key = keys::resolve(&keys::OsKeyring, keys::env_key())
                    .ok()
                    .flatten()
                    .ok_or(LlmError::NoApiKey)?;
                Box::new(ApiProvider::new(key.key, settings.llm_model)?)
            }
        };
        Ok(Self::new(provider).effort_override(settings.llm_effort))
    }

    /// Stops a running call, and the retries after it, when `cancel` fires.
    pub fn with_cancel(mut self, cancel: Cancel) -> Self {
        self.cancel = cancel;
        self
    }

    fn effort_override(self, effort: LlmEffort) -> Self {
        match effort.effort() {
            Some(effort) => Self {
                provider: Box::new(FixedEffort {
                    inner: self.provider,
                    effort,
                }),
                cancel: self.cancel,
            },
            None => self,
        }
    }

    pub fn kind(&self) -> LlmKind {
        self.provider.kind()
    }

    pub fn model(&self) -> LlmModel {
        self.provider.model()
    }

    pub fn ask<T: Structured>(&self, request: &Request<T>) -> Result<Answer<T>> {
        let started = Instant::now();
        let policy = self.provider.retry_policy();
        let mut attempt = 1;
        let reply = loop {
            if self.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            match self.provider.send(request.prompt(), &self.cancel) {
                Ok(reply) => break reply,
                Err(error) => match policy.delay(attempt, &error) {
                    Some(delay) => {
                        sleep(delay, &self.cancel)?;
                        attempt += 1;
                    }
                    None => return Err(error),
                },
            }
        };
        let value = parse::<T>(reply.json)?;
        Ok(Answer {
            value,
            usage: reply.usage,
            requested_model: self.provider.model().to_string(),
            model: reply.model,
            stop_reason: reply.stop_reason,
            cost_usd: reply.cost_usd,
            attempts: attempt,
            duration: started.elapsed(),
        })
    }
}

struct FixedEffort {
    inner: Box<dyn Provider>,
    effort: Effort,
}

impl Provider for FixedEffort {
    fn kind(&self) -> LlmKind {
        self.inner.kind()
    }

    fn model(&self) -> LlmModel {
        self.inner.model()
    }

    fn send(&self, prompt: Prompt<'_>, cancel: &Cancel) -> Result<Reply> {
        let prompt = Prompt {
            effort: self.effort,
            ..prompt
        };
        self.inner.send(prompt, cancel)
    }

    fn retry_policy(&self) -> RetryPolicy {
        self.inner.retry_policy()
    }
}

pub fn parse<T: Structured>(json: Value) -> Result<T> {
    let value: T =
        serde_json::from_value(json).map_err(|err| LlmError::SchemaMismatch(err.to_string()))?;
    value.validate().map_err(LlmError::SchemaMismatch)?;
    Ok(value)
}

fn sleep(delay: Duration, cancel: &Cancel) -> Result<()> {
    let until = Instant::now() + delay;
    while Instant::now() < until {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        thread::sleep(crate::pipeline::POLL.min(until - Instant::now()));
    }
    Ok(())
}

/// Whether a short transcript could be read, and what it is about.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, JsonSchema)]
pub struct Check {
    /// True if the transcript could be read.
    pub ok: bool,
    /// What the stream is about, in at most five words.
    pub topic: String,
}

impl Structured for Check {
    fn validate(&self) -> std::result::Result<(), String> {
        if self.topic.trim().is_empty() {
            return Err("`topic` is empty".into());
        }
        Ok(())
    }
}

/// One small, cheap question, to see that the configured provider answers.
pub fn check(llm: &Llm) -> Result<Answer<Check>> {
    let request = Request::<Check>::new(
        "You read livestream transcripts and answer in the requested JSON shape.",
        "Is the transcript above readable? Set `ok` and say in `topic` what the stream is about.",
    )
    .context(
        "Transcript of a stream by somestreamer:\n\
         [0:00:03] okay chat, today we finally fix the login bug\n\
         [0:00:09] and if the tests pass we ship it tonight",
    )
    .effort(Effort::Low)
    .max_tokens(2_000);
    llm.ask(&request)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Debug, PartialEq, serde::Deserialize, JsonSchema)]
    struct Clip {
        /// Seconds from the start of the stream.
        start: f64,
        end: f64,
        title: String,
        kind: ClipKind,
    }

    #[derive(Debug, PartialEq, serde::Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    enum ClipKind {
        Story,
        Answer,
    }

    impl Structured for Clip {
        fn validate(&self) -> std::result::Result<(), String> {
            if self.end <= self.start {
                return Err(format!("clip ends at {} before it starts", self.end));
            }
            Ok(())
        }
    }

    #[test]
    fn schema_is_closed_and_complete() {
        let schema = schema_for::<Clip>();
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        let required: Vec<&str> = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(required, ["start", "end", "title", "kind"]);
        assert_eq!(
            schema["properties"]["start"]["description"],
            "Seconds from the start of the stream."
        );
        let text = schema.to_string();
        assert!(
            text.contains("\"story\"") && text.contains("\"answer\""),
            "{text}"
        );
        assert!(!text.contains("\"format\":\"double\""), "{text}");
    }

    #[test]
    fn parse_checks_shape_and_rules() {
        let good = serde_json::json!({"start": 1.0, "end": 9.5, "title": "t", "kind": "story"});
        let clip = parse::<Clip>(good).unwrap();
        assert_eq!(clip.kind, ClipKind::Story);

        let missing = serde_json::json!({"start": 1.0, "end": 9.5, "kind": "story"});
        let err = parse::<Clip>(missing).unwrap_err();
        assert!(
            matches!(&err, Error::Llm(LlmError::SchemaMismatch(m)) if m.contains("title")),
            "{err}"
        );

        let backwards =
            serde_json::json!({"start": 9.0, "end": 1.0, "title": "t", "kind": "answer"});
        let err = parse::<Clip>(backwards).unwrap_err();
        assert!(
            matches!(&err, Error::Llm(LlmError::SchemaMismatch(m)) if m.contains("before it starts")),
            "{err}"
        );
    }

    #[test]
    fn images_are_sniffed() {
        assert_eq!(
            Image::from_bytes(vec![0xFF, 0xD8, 0xFF, 0xE0])
                .unwrap()
                .kind,
            ImageKind::Jpeg
        );
        assert_eq!(
            Image::from_bytes(b"\x89PNG\r\n\x1a\nrest".to_vec())
                .unwrap()
                .kind,
            ImageKind::Png
        );
        assert!(Image::from_bytes(b"GIF89a".to_vec()).is_none());
    }

    fn llm_error(error: LlmError) -> Error {
        Error::Llm(error)
    }

    #[test]
    fn retry_policy() {
        let policy = RetryPolicy::default();
        let overloaded = llm_error(LlmError::Overloaded);
        assert_eq!(policy.delay(1, &overloaded), Some(Duration::from_secs(2)));
        assert_eq!(policy.delay(2, &overloaded), Some(Duration::from_secs(4)));
        assert_eq!(policy.delay(3, &overloaded), Some(Duration::from_secs(8)));
        assert_eq!(policy.delay(4, &overloaded), None);

        let long = RetryPolicy {
            attempts: 10,
            ..policy
        };
        assert_eq!(long.delay(9, &overloaded), Some(Duration::from_secs(30)));

        let limited = |secs| {
            llm_error(LlmError::RateLimited {
                retry_after: Some(Duration::from_secs(secs)),
            })
        };
        assert_eq!(policy.delay(1, &limited(7)), Some(Duration::from_secs(7)));
        assert_eq!(policy.delay(1, &limited(3600)), None);

        for permanent in [
            LlmError::InvalidApiKey,
            LlmError::NoApiKey,
            LlmError::Refused { category: None },
            LlmError::CutOff(100),
            LlmError::UsageLimit("resets 5pm".into()),
            LlmError::SchemaMismatch("x".into()),
        ] {
            assert_eq!(policy.delay(1, &llm_error(permanent)), None);
        }
        assert_eq!(policy.delay(1, &Error::Cancelled), None);
    }

    struct Scripted {
        replies: Mutex<Vec<Result<Reply>>>,
        efforts: Mutex<Vec<Effort>>,
    }

    impl Provider for Scripted {
        fn kind(&self) -> LlmKind {
            LlmKind::ApiKey
        }

        fn model(&self) -> LlmModel {
            LlmModel::Opus5_5
        }

        fn send(&self, prompt: Prompt<'_>, _: &Cancel) -> Result<Reply> {
            self.efforts.lock().unwrap().push(prompt.effort);
            self.replies.lock().unwrap().remove(0)
        }

        fn retry_policy(&self) -> RetryPolicy {
            RetryPolicy {
                first_delay: Duration::from_millis(1),
                ..RetryPolicy::default()
            }
        }
    }

    fn reply(json: Value, model: &str) -> Reply {
        Reply {
            json,
            usage: Usage {
                input_tokens: 10,
                output_tokens: 5,
                ..Usage::default()
            },
            model: model.into(),
            stop_reason: "end_turn".into(),
            cost_usd: None,
        }
    }

    #[test]
    fn ask_retries_transient_errors_then_parses() {
        let provider = Scripted {
            replies: Mutex::new(vec![
                Err(LlmError::Overloaded.into()),
                Err(LlmError::Network("reset".into()).into()),
                Ok(reply(
                    serde_json::json!({"ok": true, "topic": "fixing a login bug"}),
                    "claude-opus-4-8",
                )),
            ]),
            efforts: Mutex::default(),
        };
        let llm = Llm::new(Box::new(provider));
        let answer = check(&llm).unwrap();
        assert!(answer.value.ok);
        assert_eq!(answer.attempts, 3);
        assert_eq!(answer.requested_model, "claude-opus-5-5");
        assert!(answer.fell_back());
    }

    #[test]
    fn ask_does_not_retry_refusals() {
        let provider = Scripted {
            replies: Mutex::new(vec![Err(LlmError::Refused {
                category: Some("cyber".into()),
            }
            .into())]),
            efforts: Mutex::default(),
        };
        let llm = Llm::new(Box::new(provider));
        let err = check(&llm).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Claude declined to answer (category: cyber)"
        );
    }

    #[test]
    fn effort_setting_overrides_the_request() {
        let provider = std::sync::Arc::new(Scripted {
            replies: Mutex::new(vec![Ok(reply(
                serde_json::json!({"ok": true, "topic": "t"}),
                "claude-opus-5-5",
            ))]),
            efforts: Mutex::default(),
        });
        struct Shared(std::sync::Arc<Scripted>);
        impl Provider for Shared {
            fn kind(&self) -> LlmKind {
                self.0.kind()
            }
            fn model(&self) -> LlmModel {
                self.0.model()
            }
            fn send(&self, prompt: Prompt<'_>, cancel: &Cancel) -> Result<Reply> {
                self.0.send(prompt, cancel)
            }
        }
        let llm = Llm::new(Box::new(Shared(provider.clone()))).effort_override(LlmEffort::Max);
        check(&llm).unwrap();
        assert_eq!(*provider.efforts.lock().unwrap(), [Effort::Max]);
    }

    #[test]
    fn cancel_stops_before_sending() {
        let provider = Scripted {
            replies: Mutex::new(Vec::new()),
            efforts: Mutex::default(),
        };
        let cancel = Cancel::default();
        cancel.cancel();
        let llm = Llm::new(Box::new(provider)).with_cancel(cancel);
        assert!(matches!(check(&llm), Err(Error::Cancelled)));
    }
}

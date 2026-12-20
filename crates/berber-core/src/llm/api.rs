//! The Claude API through Anthropic's Rust SDK. The SDK is async; a small runtime owned by the
//! provider runs each call to completion, so callers stay synchronous.

use std::future::Future;
use std::time::Duration;

use anthropic::types::beta::messages::{
    BetaBase64ImageSourceMediaType, BetaCacheControl, BetaContentBlock, BetaContentBlockParam,
    BetaEffortLevel, BetaFallbacksParam, BetaImageBlockParam, BetaIterationsUsageItem,
    BetaJsonOutputFormat, BetaMessage, BetaMessageParam, BetaOutputConfig, BetaStopDetails,
    BetaStopReason, BetaTextBlockParam, BetaThinkingConfigAdaptive, BetaUsage, MessageCreateParams,
};
use anthropic::types::models::ModelListParams;
use anthropic::{CallError, Client, StreamError};

use super::keys::ApiKey;
use super::{Effort, ImageKind, LlmError, Prompt, Provider, Reply, Usage};
use crate::pipeline::{Cancel, POLL};
use crate::settings::{Llm as LlmKind, LlmModel};
use crate::{Error, Result};

const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(15 * 60);

pub struct ApiProvider {
    client: Client,
    model: LlmModel,
    runtime: tokio::runtime::Runtime,
}

impl ApiProvider {
    pub fn new(key: ApiKey, model: LlmModel) -> Result<Self> {
        let client = Client::builder()
            .api_key(key.expose())
            .timeout(ATTEMPT_TIMEOUT)
            .build()
            .map_err(|err| LlmError::BadRequest(err.to_string()))?;
        Self::with_client(client, model)
    }

    pub fn with_client(client: Client, model: LlmModel) -> Result<Self> {
        // Retries happen in `Llm::ask`, under one policy for both providers that also covers
        // streams that fail after they started, which the SDK does not retry.
        let client = client
            .to_builder()
            .max_retries(0)
            .build()
            .map_err(|err| LlmError::BadRequest(err.to_string()))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| LlmError::Network(err.to_string()))?;
        Ok(Self {
            client,
            model,
            runtime,
        })
    }

    /// Checks the key with a call that costs nothing: listing one model.
    pub fn verify_key(&self) -> Result<()> {
        let call = self.client.models().list(ModelListParams::new().limit(1));
        self.block_on(async { call.await.map(|_| ()) }, &Cancel::default())?
            .map_err(call_error)
            .map_err(Error::from)
    }

    fn params(&self, prompt: Prompt<'_>) -> MessageCreateParams {
        let mut system = BetaTextBlockParam::new(prompt.system);
        let mut content: Vec<BetaContentBlockParam> = Vec::new();
        let last = prompt.context.len().checked_sub(1);
        for (i, block) in prompt.context.iter().enumerate() {
            let mut text = BetaTextBlockParam::new(block.as_str());
            if Some(i) == last {
                text = text.cache_control(BetaCacheControl::ephemeral());
            }
            content.push(text.into());
        }
        if last.is_none() {
            system = system.cache_control(BetaCacheControl::ephemeral());
        }
        for image in prompt.images {
            let kind = match image.kind {
                ImageKind::Jpeg => BetaBase64ImageSourceMediaType::Jpeg,
                ImageKind::Png => BetaBase64ImageSourceMediaType::Png,
            };
            content.push(BetaImageBlockParam::from_bytes(&image.bytes, kind).into());
        }
        content.push(BetaContentBlockParam::text(prompt.instruction));

        let output = BetaOutputConfig::new()
            .effort(effort_level(prompt.effort))
            .format(BetaJsonOutputFormat::new(prompt.schema.clone()));
        let params = MessageCreateParams::new(
            self.model.as_str(),
            [BetaMessageParam::user(content)],
            i64::from(prompt.max_tokens),
        )
        .system(vec![system])
        .thinking(BetaThinkingConfigAdaptive::new())
        .output_config(output);
        if self.model.has_fallbacks() {
            // Stream talk can trip a safety classifier; the API then answers with another model
            // in the same call instead of returning the refusal.
            params
                .add_beta(FALLBACK_BETA)
                .fallbacks(BetaFallbacksParam::Default)
        } else {
            params
        }
    }

    fn block_on<F: Future>(&self, future: F, cancel: &Cancel) -> Result<F::Output> {
        self.runtime.block_on(async {
            tokio::select! {
                output = future => Ok(output),
                () = cancelled(cancel) => Err(Error::Cancelled),
            }
        })
    }
}

async fn cancelled(cancel: &Cancel) {
    while !cancel.is_cancelled() {
        tokio::time::sleep(POLL).await;
    }
}

impl Provider for ApiProvider {
    fn kind(&self) -> LlmKind {
        LlmKind::ApiKey
    }

    fn model(&self) -> LlmModel {
        self.model
    }

    fn send(&self, prompt: Prompt<'_>, cancel: &Cancel) -> Result<Reply> {
        let params = self.params(prompt);
        let messages = self.client.beta().messages();
        let message = self.block_on(
            async move {
                let stream = messages
                    .create_stream(params)
                    .accumulate()
                    .await
                    .map_err(call_error)?;
                stream.final_message().await.map_err(stream_error)
            },
            cancel,
        )??;
        reply(message, prompt.max_tokens).map_err(Error::from)
    }
}

fn effort_level(effort: Effort) -> BetaEffortLevel {
    match effort {
        Effort::Low => BetaEffortLevel::Low,
        Effort::Medium => BetaEffortLevel::Medium,
        Effort::High => BetaEffortLevel::High,
        Effort::XHigh => BetaEffortLevel::XHigh,
        Effort::Max => BetaEffortLevel::Max,
    }
}

/// Reads a finished message, checking why it stopped before touching its content.
fn reply(message: BetaMessage, max_tokens: u32) -> std::result::Result<Reply, LlmError> {
    match &message.stop_reason {
        Some(BetaStopReason::EndTurn) => {}
        Some(BetaStopReason::Refusal) => {
            let category = match &message.stop_details {
                Some(BetaStopDetails::Refusal(details)) => {
                    details.category.as_ref().map(|c| c.as_str().to_string())
                }
                _ => None,
            };
            return Err(LlmError::Refused { category });
        }
        Some(BetaStopReason::MaxTokens) => return Err(LlmError::CutOff(max_tokens)),
        Some(BetaStopReason::ModelContextWindowExceeded) => return Err(LlmError::TooLong),
        other => {
            let reason = other.as_ref().map_or("none", |r| r.as_str());
            return Err(LlmError::SchemaMismatch(format!(
                "the reply stopped with `{reason}` instead of an answer"
            )));
        }
    }
    // After a fallback mid-answer, text before the last `fallback` block is the declined
    // model's partial answer.
    let start = message
        .content
        .iter()
        .rposition(|block| matches!(block, BetaContentBlock::Fallback(_)))
        .map_or(0, |i| i + 1);
    let text: String = message.content[start..]
        .iter()
        .filter_map(|block| match block {
            BetaContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect();
    let json = serde_json::from_str(&text)
        .map_err(|err| LlmError::SchemaMismatch(format!("the reply is not JSON: {err}")))?;
    Ok(Reply {
        json,
        usage: usage(&message.usage),
        model: message.model.as_str().to_string(),
        stop_reason: "end_turn".into(),
        cost_usd: None,
    })
}

/// With fallbacks, `iterations` has one entry per model that ran; the top-level numbers cover
/// only the last.
fn usage(usage: &BetaUsage) -> Usage {
    let count = |n: i64| u64::try_from(n).unwrap_or(0);
    let mut total = Usage::default();
    for item in usage.iterations.iter().flatten() {
        let (input, output, read, write) = match item {
            BetaIterationsUsageItem::Message(it) => (
                it.input_tokens,
                it.output_tokens,
                it.cache_read_input_tokens,
                it.cache_creation_input_tokens,
            ),
            BetaIterationsUsageItem::FallbackMessage(it) => (
                it.input_tokens,
                it.output_tokens,
                it.cache_read_input_tokens,
                it.cache_creation_input_tokens,
            ),
            _ => continue,
        };
        total.add(Usage {
            input_tokens: count(input),
            output_tokens: count(output),
            cache_read_tokens: count(read),
            cache_write_tokens: count(write),
        });
    }
    if total == Usage::default() {
        total = Usage {
            input_tokens: count(usage.input_tokens),
            output_tokens: count(usage.output_tokens),
            cache_read_tokens: count(usage.cache_read_input_tokens.unwrap_or(0)),
            cache_write_tokens: count(usage.cache_creation_input_tokens.unwrap_or(0)),
        };
    }
    total
}

fn call_error(err: CallError) -> LlmError {
    match err {
        CallError::Api(err) => {
            let spend_limit = err.error_code().is_some_and(|code| {
                *code == anthropic::error::ErrorCode::EnforcedSpendLimitReached
            });
            LlmError::from_api(
                err.status().as_u16(),
                err.error_type().map(|t| t.as_str()),
                err.message().unwrap_or_default(),
                err.retry_after(),
                spend_limit,
            )
        }
        CallError::Timeout(err) => LlmError::Network(err.to_string()),
        CallError::Connection(err) => LlmError::Network(err.to_string()),
        other => LlmError::BadRequest(other.to_string()),
    }
}

fn stream_error(err: StreamError) -> LlmError {
    match err {
        StreamError::Event(event) => {
            // An error event has no HTTP status of its own; take it from the error type.
            let status = match event.kind() {
                anthropic::ApiErrorKind::Overloaded => 529,
                anthropic::ApiErrorKind::RateLimit => 429,
                anthropic::ApiErrorKind::Authentication => 401,
                anthropic::ApiErrorKind::PermissionDenied => 403,
                anthropic::ApiErrorKind::InternalServerError => 500,
                _ => 400,
            };
            LlmError::from_api(
                status,
                event.error_type().map(|t| t.as_str()),
                event.message().unwrap_or_default(),
                event.retry_after(),
                false,
            )
        }
        StreamError::Timeout(err) => LlmError::Network(err.to_string()),
        StreamError::Connection(err) => LlmError::Network(err.to_string()),
        other => LlmError::BadRequest(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use anthropic::ErrorType;
    use anthropic::transport::mock::MockHttpClient;
    use serde_json::json;

    use super::*;
    use crate::llm::{Check, Image, Llm, Request, check};

    fn provider(mock: &MockHttpClient, model: LlmModel) -> ApiProvider {
        ApiProvider::with_client(mock.client(), model).unwrap()
    }

    fn message(value: serde_json::Value) -> BetaMessage {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn answers_through_the_sdk_with_fallbacks_caching_and_schema() {
        let mock = MockHttpClient::new();
        let mut reply = BetaMessage::mock(r#"{"ok": true, "topic": "fixing a login bug"}"#);
        reply.usage.input_tokens = 40;
        reply.usage.output_tokens = 12;
        reply.usage.cache_read_input_tokens = Some(900);
        mock.push_message_stream(&reply);

        let llm = Llm::new(Box::new(provider(&mock, LlmModel::Opus5_5)));
        let answer = check(&llm).unwrap();
        assert_eq!(
            answer.value,
            Check {
                ok: true,
                topic: "fixing a login bug".into()
            }
        );
        assert_eq!(answer.model, "claude-opus-5-5");
        assert!(!answer.fell_back());
        assert_eq!(answer.usage.input_tokens, 40);
        assert_eq!(answer.usage.output_tokens, 12);
        assert_eq!(answer.usage.cache_read_tokens, 900);

        let sent = mock.last_request();
        let beta = sent.header("anthropic-beta").unwrap_or_default();
        assert!(beta.contains(FALLBACK_BETA), "{beta}");
        let body = sent.json();
        assert_eq!(body["model"], "claude-opus-5-5");
        assert_eq!(body["stream"], true);
        assert_eq!(body["fallbacks"], "default");
        assert_eq!(body["thinking"]["type"], "adaptive");
        assert_eq!(body["output_config"]["effort"], "low");
        assert_eq!(body["output_config"]["format"]["type"], "json_schema");
        assert_eq!(
            body["output_config"]["format"]["schema"]["additionalProperties"],
            false
        );
        let content = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["cache_control"]["type"], "ephemeral");
        assert!(content[1].get("cache_control").is_none());
        assert!(body["system"][0].get("cache_control").is_none());
    }

    #[test]
    fn haiku_has_no_fallbacks_and_images_go_before_the_instruction() {
        let mock = MockHttpClient::new();
        mock.push_message_stream(BetaMessage::mock(r#"{"ok": true, "topic": "a cat"}"#));
        let provider = provider(&mock, LlmModel::Haiku5_5);
        let png = Image::from_bytes(b"\x89PNG\r\n\x1a\n....".to_vec()).unwrap();
        let request = Request::<Check>::new("system", "what is it?").image(png);
        Llm::new(Box::new(provider)).ask(&request).unwrap();

        let body = mock.last_request().json();
        assert!(body.get("fallbacks").is_none());
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        let content = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "image");
        assert_eq!(content[0]["source"]["media_type"], "image/png");
        assert_eq!(content[1]["text"], "what is it?");
    }

    #[test]
    fn refusal_and_cut_off_are_errors_not_answers() {
        let refused = message(json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
            "content": [], "stop_reason": "refusal", "stop_sequence": null,
            "stop_details": {"type": "refusal", "category": "cyber", "explanation": null},
            "usage": {"input_tokens": 5, "output_tokens": 0}
        }));
        assert_eq!(
            reply(refused, 100).unwrap_err(),
            LlmError::Refused {
                category: Some("cyber".into())
            }
        );

        let mut cut = BetaMessage::mock(r#"{"ok": tr"#);
        cut.stop_reason = Some(BetaStopReason::MaxTokens);
        assert_eq!(reply(cut, 100).unwrap_err(), LlmError::CutOff(100));
    }

    #[test]
    fn after_a_fallback_only_the_new_models_text_counts() {
        let fell_back = message(json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-opus-4-8",
            "content": [
                {"type": "text", "text": "{\"ok\": tr"},
                {"type": "fallback", "from": {"model": "claude-opus-5-5"}, "to": {"model": "claude-opus-4-8"},
                 "trigger": {"type": "refusal", "category": "cyber"}},
                {"type": "text", "text": "{\"ok\": true, \"topic\": \"t\"}"}
            ],
            "stop_reason": "end_turn", "stop_sequence": null,
            "usage": {"input_tokens": 50, "output_tokens": 9, "iterations": [
                {"type": "message", "input_tokens": 50, "output_tokens": 4,
                 "cache_read_input_tokens": 0, "cache_creation_input_tokens": 600},
                {"type": "fallback_message", "model": "claude-opus-4-8", "input_tokens": 50,
                 "output_tokens": 9, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}
            ]}
        }));
        let reply = reply(fell_back, 100).unwrap();
        assert_eq!(reply.json, json!({"ok": true, "topic": "t"}));
        assert_eq!(reply.model, "claude-opus-4-8");
        assert_eq!(reply.usage.input_tokens, 100);
        assert_eq!(reply.usage.output_tokens, 13);
        assert_eq!(reply.usage.cache_write_tokens, 600);
    }

    #[test]
    fn api_errors_through_the_sdk() {
        let mock = MockHttpClient::new();
        mock.push_api_error(401, ErrorType::Authentication, "invalid x-api-key");
        let llm = Llm::new(Box::new(provider(&mock, LlmModel::Opus5_5)));
        let err = check(&llm).unwrap_err();
        assert!(matches!(err, Error::Llm(LlmError::InvalidApiKey)), "{err}");
        assert_eq!(mock.requests().len(), 1, "auth errors are not retried");

        mock.push_api_error(529, ErrorType::Overloaded, "Overloaded");
        mock.push_message_stream(BetaMessage::mock(r#"{"ok": true, "topic": "t"}"#));
        let llm = Llm::new(Box::new(Fast(provider(&mock, LlmModel::Opus5_5))));
        let answer = check(&llm).unwrap();
        assert_eq!(answer.attempts, 2);
        assert_eq!(mock.requests().len(), 3);

        let mock = MockHttpClient::new();
        mock.push_api_error(400, ErrorType::Billing, "credit balance is too low");
        let err = provider(&mock, LlmModel::Opus5_5).verify_key().unwrap_err();
        assert!(matches!(err, Error::Llm(LlmError::OutOfCredit(_))), "{err}");

        mock.push_json(
            200,
            json!({"data": [], "has_more": false, "first_id": null, "last_id": null}),
        );
        provider(&mock, LlmModel::Opus5_5).verify_key().unwrap();
        assert_eq!(mock.last_request().uri.path(), "/v1/models");
    }

    struct Fast(ApiProvider);

    impl Provider for Fast {
        fn kind(&self) -> LlmKind {
            self.0.kind()
        }
        fn model(&self) -> LlmModel {
            self.0.model()
        }
        fn send(&self, prompt: Prompt<'_>, cancel: &Cancel) -> Result<Reply> {
            self.0.send(prompt, cancel)
        }
        fn retry_policy(&self) -> super::super::RetryPolicy {
            super::super::RetryPolicy {
                first_delay: Duration::from_millis(1),
                ..Default::default()
            }
        }
    }
}

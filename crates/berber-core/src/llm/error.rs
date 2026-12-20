use std::time::Duration;

/// Why a call to Claude failed, worded for the person using berber.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum LlmError {
    #[error(
        "no Anthropic API key; run `berber auth set-key`, set ANTHROPIC_API_KEY, \
         or switch to Claude Code with `berber config set llm claude_code`"
    )]
    NoApiKey,
    #[error("the Anthropic API key was rejected; check it and run `berber auth set-key` again")]
    InvalidApiKey,
    #[error("this API key is not allowed to do that: {0}")]
    PermissionDenied(String),
    #[error("the Anthropic account cannot pay for this call: {0}")]
    OutOfCredit(String),
    #[error("the Claude API is rate limiting this key{}", wait_hint(*.retry_after))]
    RateLimited { retry_after: Option<Duration> },
    #[error("Claude is overloaded right now; try again in a few minutes")]
    Overloaded,
    #[error("the Claude API had a server error (HTTP {status}); try again later")]
    Server { status: u16 },
    #[error("Claude declined to answer{}", category_hint(.category.as_deref()))]
    Refused { category: Option<String> },
    #[error("Claude's answer was cut off at the {0}-token limit")]
    CutOff(u32),
    #[error("the request is too long for the model's context window")]
    TooLong,
    #[error("could not reach Claude: {0}")]
    Network(String),
    #[error("Claude did not answer within {} minutes", .0.as_secs() / 60)]
    Timeout(Duration),
    #[error("the Claude API rejected the request: {0}")]
    BadRequest(String),
    #[error(
        "Claude Code is not installed; install it from https://claude.com/claude-code, \
         or use an API key with `berber config set llm api_key`"
    )]
    ClaudeCodeMissing,
    #[error("Claude Code is not logged in; run `claude` once and log in, then try again")]
    ClaudeCodeLoggedOut,
    #[error("Claude Code usage limit reached: {0}")]
    UsageLimit(String),
    #[error(
        "Claude Code started with tools or MCP servers enabled ({0}), \
         so berber stopped it before it could touch anything"
    )]
    ClaudeCodeTools(String),
    #[error("Claude Code failed: {0}")]
    ClaudeCode(String),
    #[error("Claude's answer did not match the expected shape: {0}")]
    SchemaMismatch(String),
    #[error("the system keyring is not available: {0}")]
    Keyring(String),
}

impl LlmError {
    /// Worth trying again after a pause.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. } | Self::Overloaded | Self::Server { .. } | Self::Network(_)
        )
    }

    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::RateLimited { retry_after } => *retry_after,
            _ => None,
        }
    }

    /// Maps an error response of the Claude API. `error_type` is the `error.type` of the body.
    pub fn from_api(
        status: u16,
        error_type: Option<&str>,
        message: &str,
        retry_after: Option<Duration>,
        spend_limit: bool,
    ) -> Self {
        let message = if message.is_empty() {
            format!("HTTP {status}")
        } else {
            message.to_string()
        };
        match (status, error_type) {
            (_, Some("billing_error")) | (402, _) => Self::OutOfCredit(message),
            (429, _) if spend_limit => Self::OutOfCredit(message),
            (_, Some("authentication_error")) | (401, _) => Self::InvalidApiKey,
            (_, Some("permission_error")) | (403, _) => Self::PermissionDenied(message),
            (_, Some("rate_limit_error")) | (429, _) => Self::RateLimited { retry_after },
            (_, Some("overloaded_error")) | (529, _) => Self::Overloaded,
            (408 | 504, _) | (_, Some("timeout_error")) => Self::Network(message),
            (413, _) => Self::TooLong,
            (500..=599, _) | (_, Some("api_error")) => Self::Server { status },
            _ => Self::BadRequest(message),
        }
    }
}

fn wait_hint(retry_after: Option<Duration>) -> String {
    match retry_after {
        Some(wait) => format!("; try again in {} seconds", wait.as_secs().max(1)),
        None => "; try again in a minute".into(),
    }
}

fn category_hint(category: Option<&str>) -> String {
    match category {
        Some(category) => format!(" (category: {category})"),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_errors_map_to_kinds() {
        let map = |status, kind: Option<&str>| LlmError::from_api(status, kind, "msg", None, false);
        assert_eq!(
            map(401, Some("authentication_error")),
            LlmError::InvalidApiKey
        );
        assert_eq!(
            map(403, Some("permission_error")),
            LlmError::PermissionDenied("msg".into())
        );
        assert_eq!(
            map(400, Some("billing_error")),
            LlmError::OutOfCredit("msg".into())
        );
        assert_eq!(map(402, None), LlmError::OutOfCredit("msg".into()));
        assert_eq!(map(529, Some("overloaded_error")), LlmError::Overloaded);
        assert_eq!(
            map(500, Some("api_error")),
            LlmError::Server { status: 500 }
        );
        assert_eq!(map(503, None), LlmError::Server { status: 503 });
        assert_eq!(map(504, None), LlmError::Network("msg".into()));
        assert_eq!(map(413, None), LlmError::TooLong);
        assert_eq!(
            map(400, Some("invalid_request_error")),
            LlmError::BadRequest("msg".into())
        );
        assert_eq!(
            map(404, Some("not_found_error")),
            LlmError::BadRequest("msg".into())
        );

        let wait = Some(Duration::from_secs(12));
        let limited = LlmError::from_api(429, Some("rate_limit_error"), "", wait, false);
        assert_eq!(limited, LlmError::RateLimited { retry_after: wait });
        assert_eq!(
            limited.to_string(),
            "the Claude API is rate limiting this key; try again in 12 seconds"
        );
        assert!(limited.is_transient());
        assert_eq!(
            LlmError::from_api(429, Some("rate_limit_error"), "spend cap", None, true),
            LlmError::OutOfCredit("spend cap".into())
        );
        assert_eq!(
            LlmError::from_api(400, None, "", None, false),
            LlmError::BadRequest("HTTP 400".into())
        );
    }
}

//! The user's own Claude Code, run headless (`claude -p`). Experimental.
//!
//! It runs in an empty temporary folder with no built-in tools, no MCP servers, no plugins,
//! hooks or skills, and a permission mode that refuses anything it would have to ask about.
//! Berber also reads the tool list Claude Code reports at start-up and stops it if that list
//! holds anything but its structured-output tool.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use super::{ImageKind, LlmError, Prompt, Provider, Reply, RetryPolicy, Usage};
use crate::pipeline::{self, Cancel, POLL};
use crate::settings::{Llm as LlmKind, LlmModel};
use crate::{Error, Result};

/// The tool Claude Code answers `--json-schema` requests with; the only one it may have.
const STRUCTURED_OUTPUT_TOOL: &str = "StructuredOutput";
const TIMEOUT: Duration = Duration::from_secs(20 * 60);

pub struct ClaudeCodeProvider {
    program: PathBuf,
    model: LlmModel,
    timeout: Duration,
}

impl ClaudeCodeProvider {
    /// Finds `claude` on PATH or where its installer puts it.
    pub fn locate(model: LlmModel) -> Result<Self> {
        let program = find_program().ok_or(LlmError::ClaudeCodeMissing)?;
        Ok(Self::new(program, model))
    }

    pub fn new(program: PathBuf, model: LlmModel) -> Self {
        Self {
            program,
            model,
            timeout: TIMEOUT,
        }
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    fn args(&self, prompt: &Prompt<'_>, system_file: &Path) -> Vec<OsString> {
        let mut args: Vec<OsString> = [
            "--print",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--model",
            self.model.as_str(),
            "--effort",
            prompt.effort.as_str(),
            "--json-schema",
            &prompt.schema.to_string(),
            "--tools",
            "",
            "--strict-mcp-config",
            "--safe-mode",
            "--disable-slash-commands",
            "--permission-mode",
            "dontAsk",
            "--permission-prompts",
            "none",
            "--no-session-persistence",
            "--system-prompt-file",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        args.push(system_file.into());
        args
    }
}

fn find_program() -> Option<PathBuf> {
    if let Ok(path) = which::which("claude") {
        return Some(path);
    }
    let home = directories::BaseDirs::new()?.home_dir().to_path_buf();
    let name = if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    };
    let mut places = vec![home.join(".local/bin"), home.join(".claude/local")];
    if cfg!(target_os = "macos") {
        // An app opened from Finder does not get the shell's PATH.
        places.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    }
    places
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

/// PATH with the folder `program` is in added at the end: one installed with npm runs `node`
/// from there, which an app opened from Finder would not find.
fn path_with(program: &Path) -> Option<std::ffi::OsString> {
    let dir = program.parent().filter(|dir| dir.is_absolute())?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(std::env::split_paths(&path).chain([dir.to_path_buf()])).ok()
}

/// The one user message, as a line of Claude Code's stream-json input. Passing it on stdin keeps
/// a long transcript clear of command-line length limits.
fn input_line(prompt: &Prompt<'_>) -> String {
    let mut content: Vec<Value> = prompt
        .context
        .iter()
        .map(|text| json!({ "type": "text", "text": text }))
        .collect();
    for image in prompt.images {
        let media_type = match image.kind {
            ImageKind::Jpeg => "image/jpeg",
            ImageKind::Png => "image/png",
        };
        let data = base64::engine::general_purpose::STANDARD.encode(&image.bytes);
        content.push(json!({
            "type": "image",
            "source": { "type": "base64", "media_type": media_type, "data": data },
        }));
    }
    content.push(json!({ "type": "text", "text": prompt.instruction }));
    let message = json!({
        "type": "user",
        "message": { "role": "user", "content": content },
    });
    let mut line = message.to_string();
    line.push('\n');
    line
}

impl Provider for ClaudeCodeProvider {
    fn kind(&self) -> LlmKind {
        LlmKind::ClaudeCode
    }

    fn model(&self) -> LlmModel {
        self.model
    }

    /// Claude Code already retries API errors itself, so one more try is enough.
    fn retry_policy(&self) -> RetryPolicy {
        RetryPolicy {
            attempts: 2,
            ..RetryPolicy::default()
        }
    }

    fn send(&self, prompt: Prompt<'_>, cancel: &Cancel) -> Result<Reply> {
        let dir = tempfile::Builder::new()
            .prefix("berber-claude-")
            .tempdir()
            .map_err(Error::io(std::env::temp_dir()))?;
        let system_file = dir.path().join("system.md");
        std::fs::write(&system_file, prompt.system).map_err(Error::io(&system_file))?;

        let mut command = Command::new(&self.program);
        command
            .args(self.args(&prompt, &system_file))
            .current_dir(dir.path())
            // Claude Code bills an API key from the environment instead of the subscription.
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ANTHROPIC_AUTH_TOKEN")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(path) = path_with(&self.program) {
            command.env("PATH", path);
        }
        pipeline::own_process_group(&mut command);
        let mut child = command.spawn().map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => LlmError::ClaudeCodeMissing.into(),
            _ => Error::io(&self.program)(err),
        })?;

        let input = input_line(&prompt);
        let stdin = child.stdin.take();
        let writer = thread::spawn(move || {
            if let Some(mut stdin) = stdin {
                let _ = stdin.write_all(input.as_bytes());
            }
        });
        let stderr = child.stderr.take().map(pipeline::drain);
        let (lines_tx, lines) = mpsc::channel();
        if let Some(stdout) = child.stdout.take() {
            thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if lines_tx.send(line).is_err() {
                        break;
                    }
                }
            });
        }

        let started = Instant::now();
        let mut session = Session::default();
        loop {
            if cancel.is_cancelled() {
                pipeline::kill(&mut child);
                return Err(Error::Cancelled);
            }
            if started.elapsed() > self.timeout {
                pipeline::kill(&mut child);
                return Err(LlmError::Timeout(self.timeout).into());
            }
            match lines.recv_timeout(POLL) {
                Ok(line) => {
                    if let Err(err) = session.feed(&line) {
                        pipeline::kill(&mut child);
                        return Err(err.into());
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        let _ = writer.join();
        let _ = child.wait();
        let stderr = String::from_utf8_lossy(&pipeline::collect(stderr)).into_owned();
        Ok(session.finish(&stderr)?)
    }
}

/// What Claude Code printed so far, one stream-json event per line.
#[derive(Debug, Default)]
struct Session {
    started: bool,
    model: Option<String>,
    error: Option<(String, String)>,
    refusal_category: Option<String>,
    result: Option<Value>,
}

impl Session {
    fn feed(&mut self, line: &str) -> std::result::Result<(), LlmError> {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            return Ok(());
        };
        match event["type"].as_str() {
            Some("system") if event["subtype"] == "init" => {
                self.started = true;
                check_init(&event)
            }
            Some("assistant") => self.assistant(&event["message"], &event),
            Some("result") => {
                self.result = Some(event);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn assistant(&mut self, message: &Value, event: &Value) -> std::result::Result<(), LlmError> {
        for block in message["content"].as_array().into_iter().flatten() {
            if block["type"] == "tool_use" && block["name"] != STRUCTURED_OUTPUT_TOOL {
                let name = block["name"].as_str().unwrap_or("?");
                return Err(LlmError::ClaudeCodeTools(format!("it tried to use {name}")));
            }
        }
        if let Some(error) = event["error"].as_str() {
            let text = message["content"][0]["text"].as_str().unwrap_or_default();
            self.error = Some((error.to_string(), text.to_string()));
        }
        if message["stop_reason"] == "refusal" {
            self.refusal_category = message["stop_details"]["category"]
                .as_str()
                .map(str::to_string);
        }
        if let Some(model) = message["model"].as_str()
            && !model.starts_with('<')
        {
            self.model = Some(model.to_string());
        }
        Ok(())
    }

    fn finish(self, stderr: &str) -> std::result::Result<Reply, LlmError> {
        let Some(result) = self.result else {
            let last = stderr
                .lines()
                .map(str::trim)
                .rfind(|line| !line.is_empty())
                .unwrap_or("it exited without an answer");
            return Err(classify(None, last).unwrap_or_else(|| {
                LlmError::ClaudeCode(if self.started {
                    last.to_string()
                } else {
                    format!("it did not start: {last}")
                })
            }));
        };
        let text = result["result"].as_str().unwrap_or_default();
        if result["is_error"] == true || self.error.is_some() {
            let (code, message) = match &self.error {
                Some((code, message)) => (Some(code.as_str()), message.as_str()),
                None => (result["api_error"].as_str(), text),
            };
            let code = code.or(result["api_error"].as_str());
            return Err(classify(code, message)
                .unwrap_or_else(|| LlmError::ClaudeCode(message.to_string())));
        }
        if result["stop_reason"] == "refusal" || self.refusal_category.is_some() {
            return Err(LlmError::Refused {
                category: self.refusal_category,
            });
        }
        match result["subtype"].as_str() {
            Some("success") => {}
            Some(subtype) if subtype.contains("structured_output") => {
                return Err(LlmError::SchemaMismatch(format!(
                    "Claude Code gave up on the answer's shape ({subtype})"
                )));
            }
            other => {
                return Err(LlmError::ClaudeCode(format!(
                    "it stopped with `{}`",
                    other.unwrap_or("no result")
                )));
            }
        }
        let json = match result.get("structured_output") {
            Some(value) if !value.is_null() => value.clone(),
            _ => serde_json::from_str(text)
                .map_err(|err| LlmError::SchemaMismatch(format!("the reply is not JSON: {err}")))?,
        };
        let model = self
            .model
            .or_else(|| busiest_model(&result["modelUsage"]))
            .unwrap_or_default();
        Ok(Reply {
            json,
            usage: usage(&result),
            model,
            stop_reason: "end_turn".into(),
            cost_usd: result["total_cost_usd"].as_f64(),
        })
    }
}

fn check_init(event: &Value) -> std::result::Result<(), LlmError> {
    let mut extra: Vec<String> = event["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|tool| *tool != STRUCTURED_OUTPUT_TOOL)
        .map(str::to_string)
        .collect();
    extra.extend(
        event["mcp_servers"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|server| format!("MCP {}", server["name"].as_str().unwrap_or("?"))),
    );
    if extra.is_empty() {
        Ok(())
    } else {
        Err(LlmError::ClaudeCodeTools(extra.join(", ")))
    }
}

/// Claude Code's error reports carry a short code (`authentication_failed`, `rate_limit`, ...)
/// beside text meant for its own terminal UI; neither alone is enough.
fn classify(code: Option<&str>, message: &str) -> Option<LlmError> {
    let lower = message.to_lowercase();
    let has = |needle: &str| lower.contains(needle);
    let logged_out = matches!(
        code,
        Some("authentication_failed" | "no_credential" | "oauth_token_revoked")
    ) || has("not logged in")
        || has("/login")
        || has("invalid api key")
        || has("oauth token");
    if logged_out {
        return Some(LlmError::ClaudeCodeLoggedOut);
    }
    let limit = has("hit your limit")
        || has("hit your usage limit")
        || has("usage limit reached")
        || has("credit balance")
        || has("out of extra usage")
        || code == Some("billing_error");
    if limit {
        return Some(LlmError::UsageLimit(message.trim().to_string()));
    }
    match code {
        Some("rate_limit" | "rate_limited" | "rate_limit_error") => {
            Some(LlmError::RateLimited { retry_after: None })
        }
        Some("overloaded" | "overloaded_error") => Some(LlmError::Overloaded),
        Some("server_error" | "api_error") => Some(LlmError::Server { status: 500 }),
        _ if has("overloaded") => Some(LlmError::Overloaded),
        _ => None,
    }
}

fn busiest_model(usage: &Value) -> Option<String> {
    usage
        .as_object()?
        .iter()
        .max_by_key(|(_, u)| u["outputTokens"].as_u64().unwrap_or(0))
        .map(|(model, _)| model.clone())
}

/// `modelUsage` sums every request of the session; the top-level `usage` covers only the last.
fn usage(result: &Value) -> Usage {
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    let mut total = Usage::default();
    for model in result["modelUsage"].as_object().into_iter().flatten() {
        let u = model.1;
        total.add(Usage {
            input_tokens: n(&u["inputTokens"]),
            output_tokens: n(&u["outputTokens"]),
            cache_read_tokens: n(&u["cacheReadInputTokens"]),
            cache_write_tokens: n(&u["cacheCreationInputTokens"]),
        });
    }
    if total == Usage::default() {
        let u = &result["usage"];
        total = Usage {
            input_tokens: n(&u["input_tokens"]),
            output_tokens: n(&u["output_tokens"]),
            cache_read_tokens: n(&u["cache_read_input_tokens"]),
            cache_write_tokens: n(&u["cache_creation_input_tokens"]),
        };
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{Check, Effort, Image, Request, Structured};

    const INIT: &str = r#"{"type":"system","subtype":"init","cwd":"/tmp/x","tools":["StructuredOutput"],"mcp_servers":[],"model":"claude-opus-5-5","permissionMode":"dontAsk"}"#;
    const ANSWER: &str = r#"{"type":"assistant","message":{"model":"claude-opus-5-5","role":"assistant","stop_reason":null,"content":[{"type":"tool_use","id":"toolu_1","name":"StructuredOutput","input":{"ok":true,"topic":"fixing a login bug"}}]}}"#;
    const RESULT: &str = r#"{"type":"result","subtype":"success","is_error":false,"num_turns":2,"stop_reason":"tool_use","result":"{\"ok\":true,\"topic\":\"fixing a login bug\"}","structured_output":{"ok":true,"topic":"fixing a login bug"},"total_cost_usd":0.0123,"usage":{"input_tokens":2,"output_tokens":40,"cache_read_input_tokens":0,"cache_creation_input_tokens":900},"modelUsage":{"claude-opus-5-5":{"inputTokens":4,"outputTokens":76,"cacheReadInputTokens":900,"cacheCreationInputTokens":1164}},"permission_denials":[]}"#;

    fn run(lines: &[&str], stderr: &str) -> std::result::Result<Reply, LlmError> {
        let mut session = Session::default();
        for line in lines {
            session.feed(line)?;
        }
        session.finish(stderr)
    }

    #[test]
    fn successful_run() {
        let reply = run(&["not json", INIT, ANSWER, RESULT], "").unwrap();
        assert_eq!(
            reply.json,
            json!({"ok": true, "topic": "fixing a login bug"})
        );
        assert_eq!(reply.model, "claude-opus-5-5");
        assert_eq!(reply.cost_usd, Some(0.0123));
        assert_eq!(
            reply.usage,
            Usage {
                input_tokens: 4,
                output_tokens: 76,
                cache_read_tokens: 900,
                cache_write_tokens: 1164
            }
        );
        let check: Check = crate::llm::parse(reply.json).unwrap();
        assert!(check.validate().is_ok());
    }

    #[test]
    fn result_text_is_used_without_structured_output() {
        let result = RESULT.replace(
            r#""structured_output":{"ok":true,"topic":"fixing a login bug"},"#,
            "",
        );
        let reply = run(&[INIT, &result], "").unwrap();
        assert_eq!(reply.json["topic"], "fixing a login bug");
        assert_eq!(reply.model, "claude-opus-5-5");
    }

    #[test]
    fn tools_or_mcp_at_start_stop_the_run() {
        let with_bash = INIT.replace(
            r#"["StructuredOutput"]"#,
            r#"["StructuredOutput","Bash","Read"]"#,
        );
        assert_eq!(
            run(&[&with_bash], "").unwrap_err(),
            LlmError::ClaudeCodeTools("Bash, Read".into())
        );
        let with_mcp = INIT.replace(
            r#""mcp_servers":[]"#,
            r#""mcp_servers":[{"name":"files","status":"connected"}]"#,
        );
        assert_eq!(
            run(&[&with_mcp], "").unwrap_err(),
            LlmError::ClaudeCodeTools("MCP files".into())
        );
        let tool_call = ANSWER.replace("StructuredOutput", "Write");
        assert_eq!(
            run(&[INIT, &tool_call], "").unwrap_err(),
            LlmError::ClaudeCodeTools("it tried to use Write".into())
        );
    }

    #[test]
    fn logged_out() {
        let assistant = r#"{"type":"assistant","message":{"model":"<synthetic>","role":"assistant","content":[{"type":"text","text":"Not logged in · Please run /login"}]},"error":"authentication_failed","is_api_error_message":true,"api_error":"no_credential"}"#;
        let result = r#"{"type":"result","subtype":"success","is_error":true,"api_error":"no_credential","result":"Not logged in · Please run /login","modelUsage":{}}"#;
        assert_eq!(
            run(&[INIT, assistant, result], "").unwrap_err(),
            LlmError::ClaudeCodeLoggedOut
        );
    }

    #[test]
    fn usage_limit_and_rate_limit() {
        let limit = r#"{"type":"assistant","message":{"model":"<synthetic>","content":[{"type":"text","text":"You've hit your limit · resets 5pm"}]},"error":"rate_limit"}"#;
        let result = r#"{"type":"result","subtype":"success","is_error":true,"result":"You've hit your limit · resets 5pm"}"#;
        assert_eq!(
            run(&[INIT, limit, result], "").unwrap_err(),
            LlmError::UsageLimit("You've hit your limit · resets 5pm".into())
        );

        let rate = r#"{"type":"result","subtype":"success","is_error":true,"api_error":"rate_limit","result":"API Error: Request rejected (429)"}"#;
        let err = run(&[INIT, rate], "").unwrap_err();
        assert_eq!(err, LlmError::RateLimited { retry_after: None });
        assert!(err.is_transient());

        let overloaded = r#"{"type":"result","subtype":"success","is_error":true,"result":"API Error: 529 Overloaded"}"#;
        assert_eq!(
            run(&[INIT, overloaded], "").unwrap_err(),
            LlmError::Overloaded
        );
    }

    #[test]
    fn refusal_and_other_failures() {
        let refused = r#"{"type":"assistant","message":{"model":"claude-opus-5-5","content":[],"stop_reason":"refusal","stop_details":{"type":"refusal","category":"bio"}}}"#;
        let result = r#"{"type":"result","subtype":"success","is_error":false,"stop_reason":"refusal","result":""}"#;
        assert_eq!(
            run(&[INIT, refused, result], "").unwrap_err(),
            LlmError::Refused {
                category: Some("bio".into())
            }
        );

        let gave_up =
            r#"{"type":"result","subtype":"error_max_structured_output_retries","is_error":false}"#;
        assert!(matches!(
            run(&[INIT, gave_up], "").unwrap_err(),
            LlmError::SchemaMismatch(_)
        ));

        assert_eq!(
            run(&[], "\nerror: unknown option '--safe-mode'\n").unwrap_err(),
            LlmError::ClaudeCode("it did not start: error: unknown option '--safe-mode'".into())
        );
        assert_eq!(
            run(&[INIT], "").unwrap_err(),
            LlmError::ClaudeCode("it exited without an answer".into())
        );
    }

    #[test]
    fn prompt_goes_on_stdin_and_flags_lock_it_down() {
        let png = Image::from_bytes(b"\x89PNG\r\n\x1a\nxx".to_vec()).unwrap();
        let request = Request::<Check>::new("sys", "the question")
            .context("transcript")
            .image(png)
            .effort(Effort::High);
        let prompt = request.prompt();
        let line = input_line(&prompt);
        assert!(line.ends_with('\n'));
        let message: Value = serde_json::from_str(&line).unwrap();
        let content = &message["message"]["content"];
        assert_eq!(content[0]["text"], "transcript");
        assert_eq!(content[1]["source"]["media_type"], "image/png");
        assert_eq!(content[2]["text"], "the question");

        let provider = ClaudeCodeProvider::new("claude".into(), LlmModel::Sonnet5_5);
        let args: Vec<String> = provider
            .args(&prompt, Path::new("/tmp/system.md"))
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect();
        let after = |flag: &str| {
            let i = args.iter().position(|a| a == flag).unwrap();
            args[i + 1].clone()
        };
        assert_eq!(after("--tools"), "");
        assert_eq!(after("--permission-mode"), "dontAsk");
        assert_eq!(after("--permission-prompts"), "none");
        assert_eq!(after("--model"), "claude-sonnet-5-5");
        assert_eq!(after("--effort"), "high");
        assert_eq!(after("--system-prompt-file"), "/tmp/system.md");
        assert_eq!(after("--input-format"), "stream-json");
        let schema: Value = serde_json::from_str(&after("--json-schema")).unwrap();
        assert_eq!(schema["additionalProperties"], false);
        for flag in [
            "--print",
            "--strict-mcp-config",
            "--safe-mode",
            "--disable-slash-commands",
            "--no-session-persistence",
        ] {
            assert!(args.iter().any(|a| a == flag), "{flag}");
        }
        assert!(
            !args
                .iter()
                .any(|a| a.contains("the question") || a == "sys")
        );
    }

    #[cfg(unix)]
    #[test]
    fn runs_a_fake_claude_and_cancels_a_stuck_one() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("claude");
        let script = format!(
            "#!/bin/sh\ncat > \"$PWD/stdin.txt\"\necho '{INIT}'\necho '{ANSWER}'\necho '{RESULT}'\n"
        );
        std::fs::write(&fake, script).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let llm = crate::Llm::new(Box::new(ClaudeCodeProvider::new(
            fake.clone(),
            LlmModel::Opus5_5,
        )));
        let answer = crate::llm::check(&llm).unwrap();
        assert_eq!(answer.value.topic, "fixing a login bug");
        assert_eq!(answer.cost_usd, Some(0.0123));

        std::fs::write(&fake, "#!/bin/sh\nsleep 30\n").unwrap();
        let cancel = Cancel::default();
        let trigger = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            trigger.cancel();
        });
        let llm = crate::Llm::new(Box::new(ClaudeCodeProvider::new(fake, LlmModel::Opus5_5)))
            .with_cancel(cancel);
        let started = Instant::now();
        assert!(matches!(crate::llm::check(&llm), Err(Error::Cancelled)));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn missing_program() {
        let provider = ClaudeCodeProvider::new("/nonexistent/claude".into(), LlmModel::Opus5_5);
        let llm = crate::Llm::new(Box::new(provider));
        let err = crate::llm::check(&llm).unwrap_err();
        assert!(
            matches!(err, Error::Llm(LlmError::ClaudeCodeMissing)),
            "{err}"
        );
    }
}

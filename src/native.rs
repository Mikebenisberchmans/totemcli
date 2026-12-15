//! Only explicit, built-in adapters can start a local CLI. No shell commands.
mod codex;
use crate::{continuity::Limit, provider::Output, terminal::reply};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{env, io::IsTerminal, path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

// Never infer approval from the text of a Claude result. Read only its
// structured output. Preserve duplicate fields for the strict verdict parser.
fn claude_verdict(text: &str) -> Result<String> {
    use crate::solve::ReviewError::InvalidVerdict;
    #[derive(serde::Deserialize)]
    struct Envelope<'a> {
        r#type: &'a str,
        subtype: &'a str,
        is_error: bool,
        #[serde(borrow)]
        structured_output: &'a serde_json::value::RawValue,
    }
    ensure!(text.trim_start().starts_with('{'), InvalidVerdict);
    let event: Envelope<'_> = serde_json::from_str(text).map_err(|_| InvalidVerdict)?;
    let data = event.structured_output.get();
    ensure!(
        event.r#type == "result"
            && event.subtype == "success"
            && !event.is_error
            && data.starts_with('{'),
        InvalidVerdict
    );
    Ok(data.to_owned())
}

pub fn describe(model: &str) -> String {
    let suffix = match Adapter::from_model(model) {
        Some(Adapter::Codex) if model == "codex" => " (CLI default, low effort)",
        Some(Adapter::Codex) => " (low effort)",
        Some(Adapter::Claude) if model == "cli:claude" => " (CLI default)",
        _ => "",
    };
    format!("{}{suffix}", crate::provider::clean(model))
}

// Classify bounded diagnostics locally. Stderr can contain prompts, keys
// and project data, so only predefined guidance may reach the terminal.
pub fn diagnostic(data: &[u8]) -> Option<&'static str> {
    let text = String::from_utf8_lossy(data).to_lowercase();
    let has = |terms: &[&str]| terms.iter().any(|s| text.contains(s));
    if has(&["model_not_found", "unsupported_model", "unknown model"])
        || text.contains("model")
            && has(&[
                "not supported",
                "not available",
                "unsupported",
                "does not exist",
                "no access",
                "not found",
            ])
    {
        Some(
            "Model unavailable for this account. Choose a supported ID with /model or --model, or use the CLI default. Check pinned profiles in /agents.",
        )
    } else if has(&[
        "unauthorized",
        "authentication",
        "invalid_api_key",
        "invalid api key",
        "not logged in",
        "sign in",
        "please log in",
        "token expired",
    ]) {
        Some("Authentication failed. Sign in to the selected CLI or check the provider credential.")
    } else if has(&[
        "quota",
        "usage limit",
        "rate limit",
        "rate_limit",
        "too many requests",
    ]) {
        Some("Usage or rate limit reached. Check the provider limit before retrying.")
    } else if has(&[
        "connection refused",
        "connection failed",
        "timed out",
        "network error",
        "dns error",
    ]) {
        Some("Connection failed. Check the provider address and network access.")
    } else if has(&[
        "unexpected argument",
        "unknown option",
        "unrecognized option",
    ]) {
        Some("Unsupported CLI option. Check the installed CLI version.")
    } else {
        None
    }
}

async fn diagnostic_tail(mut pipe: tokio::process::ChildStderr) -> std::io::Result<Vec<u8>> {
    let mut tail = Vec::new();
    let mut buf = [0; 8192];
    loop {
        let n = pipe.read(&mut buf).await?;
        if n == 0 {
            return Ok(tail);
        }
        tail.extend_from_slice(&buf[..n]);
        if tail.len() > 32768 {
            tail.drain(..tail.len() - 16384);
        }
    }
}

#[derive(serde::Deserialize)]
struct ClaudeResult {
    r#type: String,
    is_error: bool,
    api_error_status: Option<u16>,
    result: Option<String>,
}

// Only stream-json can have events before the final error. Never discard a
// partial answer, an earlier result, or unrecognized output to find a limit.
fn claude_error(stdout: &str, stream_json: bool) -> Option<ClaudeResult> {
    let result = if stream_json {
        let mut lines = stdout.lines().rev();
        let last = lines.next()?;
        for line in lines {
            let event: Value = serde_json::from_str(line).ok()?;
            match event["type"].as_str()? {
                "system" | "rate_limit_event" => {}
                "assistant" if event["error"] == "rate_limit" => {}
                _ => return None,
            }
        }
        last
    } else {
        stdout
    };
    let event: ClaudeResult = serde_json::from_str(result).ok()?;
    (event.r#type == "result" && event.is_error).then_some(event)
}

// Some adapters put a terminal quota notice on stdout. A partial answer or
// successful response is never evidence of a limit, even if it quotes one.
fn failed_limit(adapter: Adapter, stdout: &str, stderr: &[u8], stream_json: bool) -> Option<Limit> {
    fn notice(line: &str) -> bool {
        [
            "ERROR:",
            "Error:",
            "API Error:",
            "You've hit",
            "You’ve hit",
            "You have reached your usage limit",
            "Claude usage limit reached",
            "You're out of extra usage",
            "You’re out of extra usage",
        ]
        .iter()
        .any(|p| line.starts_with(p))
    }
    let stderr = String::from_utf8_lossy(stderr);
    let stdout = stdout.trim();
    let claude = matches!(adapter, Adapter::Claude);
    let event;
    let line = if stdout.is_empty() {
        // Earlier retries can contain a different error than the terminal one.
        stderr
            .lines()
            .rev()
            .take(6)
            .map(str::trim)
            .find(|line| notice(line))?
    } else if claude && stdout.starts_with('{') {
        event = claude_error(stdout, stream_json)?;
        let message = event.result.as_deref().unwrap_or_default().trim();
        match event.api_error_status {
            Some(401 | 403) => return None,
            // Claude also uses 429 for temporary server capacity limits.
            Some(429) => {
                return (!message.contains("not your usage limit")).then_some(Limit::Usage);
            }
            _ => message,
        }
    } else {
        stdout
    };
    if line.lines().count() != 1 || !notice(line) {
        return None;
    }
    if let Some(tail) = line.strip_prefix("API Error: ") {
        let code = match tail.strip_prefix("Request rejected (") {
            Some(rest) if claude => rest.split_once(')')?.0,
            _ => tail.split_whitespace().next()?,
        };
        match code {
            "429" => return Some(Limit::Usage),
            "401" | "403" => return None,
            _ => {}
        }
    }
    if claude
        && let Some(plan) = line
            .strip_prefix("You've hit your ")
            .or_else(|| line.strip_prefix("You’ve hit your "))
        && matches!(
            plan.split('·').next()?.trim_end().trim_end_matches('.'),
            "session limit"
                | "5-hour limit"
                | "weekly limit"
                | "7-day limit"
                | "Opus limit"
                | "Sonnet limit"
        )
    {
        return Some(Limit::Usage);
    }
    Limit::classify(line)
}

#[test]
fn claude_stream_limit_requires_a_fresh_failure() {
    let error = r#"{"type":"result","is_error":true,"api_error_status":429}"#;
    let prefix = r#"{"type":"system","subtype":"init"}
{"type":"rate_limit_event"}
{"type":"assistant","error":"rate_limit"}"#;
    let stream = format!("{prefix}\n{error}\n");
    let classify = |text: &str| failed_limit(Adapter::Claude, text, b"", true);
    assert_eq!(classify(&stream), Some(Limit::Usage));
    let partial = r#"{"type":"assistant","message":{"content":"draft"}}"#;
    assert_eq!(classify(&format!("{partial}\n{stream}")), None);
    assert_eq!(classify(&format!("{error}\n{stream}")), None);
    assert_eq!(classify(&error.replace("true", "false")), None);
    assert_eq!(failed_limit(Adapter::Claude, &stream, b"", false), None);
    assert_eq!(failed_limit(Adapter::Codex, error, b"", false), None);
}

// An installed CLI may be a launcher which starts another process. Stop
// the worker's group on cancellation while the leader is still ours to reap.
pub(crate) struct Worker(pub(crate) tokio::process::Child);

#[cfg(unix)]
impl Drop for Worker {
    fn drop(&mut self) {
        use rustix::process::{Pid, Signal, kill_process_group};
        if let Some(id) = self.0.id().and_then(|id| Pid::from_raw(id as i32)) {
            if kill_process_group(id, Signal::KILL).is_err() {
                let _ = self.0.start_kill();
            }
            // The current-thread runtime stops polling while readline waits.
            // Reap now, allowing Tokio to take over if the OS is slow.
            let deadline = std::time::Instant::now() + Duration::from_millis(500);
            loop {
                match self.0.try_wait() {
                    Ok(None) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    _ => break,
                }
                if std::time::Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

#[derive(Clone, Copy)]
pub enum Adapter {
    Codex,
    Claude,
}

impl Adapter {
    pub const ALL: [Self; 2] = [Self::Codex, Self::Claude];

    // Discover once without running either program. run() checks again before launch.
    pub fn installed() -> &'static [Self] {
        static LOCAL: std::sync::LazyLock<Vec<Adapter>> = std::sync::LazyLock::new(|| {
            Adapter::ALL
                .into_iter()
                .filter(|a| a.executable().is_some())
                .collect()
        });
        &LOCAL
    }

    pub fn valid_id(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 240
            && !id.starts_with(['-', '@'])
            && id.bytes().all(|b| b.is_ascii_graphic())
    }

    // Local hints only. Never run either client, fetch a catalog, or read a
    // project file while the user is browsing providers.
    pub fn variants(self, current: &str) -> Vec<String> {
        let mut models = Vec::new();
        let mut add = |id: &str| {
            if Self::valid_id(id) && id != "default" && !models.iter().any(|s| s == id) {
                models.push(id.to_owned());
            }
        };
        if let Some(id) = current
            .strip_prefix(self.id())
            .and_then(|s| s.strip_prefix(':'))
        {
            add(id);
        }
        match self {
            Self::Claude => {
                for id in ["sonnet", "opus", "haiku", "fable"] {
                    add(id);
                }
            }
            Self::Codex => {
                let dir = env::var_os("CODEX_HOME")
                    .map(PathBuf::from)
                    .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex")));
                if let Some(dir) = &dir
                    && let Ok(Some(data)) = crate::journal::personal_file(&dir.join("config.toml"))
                    && let Ok(text) = std::str::from_utf8(&data)
                    && let Ok(config) = toml::from_str::<Value>(text)
                    && let Some(id) = config["model"].as_str()
                {
                    add(id);
                }
                if let Some(dir) = dir
                    && let Ok(Some(data)) =
                        crate::journal::personal_file(&dir.join("models_cache.json"))
                    && let Ok(cache) = serde_json::from_slice::<Value>(&data)
                    && let Some(list) = cache["models"].as_array()
                {
                    for entry in list.iter().take(128) {
                        if entry["visibility"] == "list"
                            && let Some(id) = entry["slug"].as_str()
                        {
                            add(id);
                        }
                    }
                }
            }
        }
        models
    }

    pub fn selection(self, id: &str) -> Result<String> {
        ensure!(
            Self::valid_id(id),
            "Expected a valid {} model ID.",
            self.label()
        );
        Ok(if id == "default" {
            self.id().into()
        } else {
            format!("{}:{id}", self.id())
        })
    }

    pub fn display(model: &str) -> &str {
        match Self::from_model(model) {
            Some(adapter) if model == adapter.id() => adapter.label(),
            _ => model,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "cli:claude",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Codex => "Codex CLI",
            Self::Claude => "Claude Code",
        }
    }

    pub fn from_model(model: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| {
            model
                .strip_prefix(a.id())
                .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with(':'))
        })
    }

    pub fn program(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
        }
    }

    pub fn executable(self) -> Option<PathBuf> {
        let name = self.program();
        env::split_paths(&env::var_os("PATH")?)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(name))
            .find(|path| {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    path.metadata()
                        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                }
                #[cfg(not(unix))]
                path.is_file()
            })
    }

    pub async fn run(
        self,
        model: &str,
        messages: &[Value],
        images: &[crate::images::Image],
        output: Output,
        limit: usize,
    ) -> Result<String> {
        let label = self.label();
        let exe = self.executable().with_context(|| {
            format!("Install {label} and sign in before selecting {}", self.id())
        })?;
        let mut cmd = Command::new(exe);
        let mut directory = tempfile::Builder::new();
        #[cfg(unix)]
        directory.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
        let dir = directory.tempdir()?;
        let structured = matches!(self, Self::Claude) && !images.is_empty();
        let review = matches!(self, Self::Claude) && output == Output::Review;
        let events = matches!(self, Self::Codex)
            && !output.silent()
            && std::io::stdout().is_terminal()
            && std::io::stdin().is_terminal();
        match self {
            Self::Codex => {
                configure_codex(&mut cmd);
                if events {
                    cmd.arg("--json");
                    reply::stage("Starting");
                    if output == Output::Greeting {
                        codex::greeting(&mut cmd, dir.path())?;
                    }
                }
                for (i, image) in images.iter().enumerate() {
                    let file = dir.path().join(format!("image-{i}.{}", image.format));
                    std::fs::write(&file, &image.bytes)?;
                    cmd.arg("--image").arg(file);
                }
            }
            Self::Claude => {
                let format = if review {
                    ensure!(!structured, "Images stay with one worker.");
                    cmd.args([
                        "--max-turns", "2", "--json-schema",
                        r#"{"type":"object","additionalProperties":false,"required":["approved","reason","revise"],"properties":{"approved":{"type":"boolean"},"reason":{"type":"string"},"revise":{"type":"boolean","description":"True only for a rejected patch with a concrete fixable defect."}}}"#,
                    ]);
                    "json"
                } else if structured {
                    cmd.args(["--input-format", "stream-json", "--verbose"]);
                    "stream-json"
                } else {
                    "text"
                };
                cmd.args([
                    "--print",
                    "--output-format",
                    format,
                    "--restricted",
                    "--safe-mode",
                    "--tools",
                    "",
                    "--permission-mode",
                    "dontAsk",
                    "--no-chrome",
                    "--disable-slash-commands",
                    "--strict-mcp-config",
                    "--no-session-persistence",
                    "--system-prompt-snapshot",
                    "off",
                ]);
            }
        }
        if let Some(id) = model[self.id().len()..].strip_prefix(':') {
            ensure!(Self::valid_id(id), "Expected a valid {label} model ID");
            cmd.args(["--model", id]);
        }
        if matches!(self, Self::Codex) {
            cmd.arg("-");
        }
        for (key, _) in env::vars_os() {
            let name = key.to_string_lossy();
            let unrelated = match self {
                Self::Codex => name.starts_with("ANTHROPIC_"),
                Self::Claude => name.starts_with("OPENAI_") || name.starts_with("CODEX_"),
            };
            let cloud = [
                "AWS_",
                "GH_",
                "GITHUB_",
                "GITLAB_",
                "AZURE_",
                "GOOGLE_",
                "CLOUDSDK_",
                "NPM_",
                "STRIPE_",
                "VAULT_",
            ]
            .iter()
            .any(|prefix| name.starts_with(prefix));
            if unrelated
                || cloud
                || matches!(
                    name.as_ref(),
                    "SSH_AUTH_SOCK" | "DATABASE_URL" | "NODE_AUTH_TOKEN" | "GIT_ASKPASS"
                )
                || name.starts_with("TOTEMCLI_")
                || name.starts_with("TOTEMCODE_")
                || matches!(name.as_ref(), "PWD" | "OLDPWD")
            {
                cmd.env_remove(key);
            }
        }
        #[cfg(unix)]
        cmd.process_group(0);
        let mut worker = Worker(
            cmd.current_dir(dir.path())
                .kill_on_drop(true)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .with_context(|| format!("Could not start {label}"))?,
        );
        let child = &mut worker.0;
        let mut input = format!(
            "Respond to the final user turn of the following conversation. Follow the system turn. Do not execute any tools yourself. Return only the requested response.\n{}",
            serde_json::to_string(messages)?
        );
        if structured {
            use base64::{Engine, engine::general_purpose::STANDARD};
            use serde_json::json;
            let mut content = vec![json!({"type":"text","text":input})];
            content.extend(images.iter().map(|image| json!({
                "type":"image","source":{"type":"base64","media_type":format!("image/{}",image.format),"data":STANDARD.encode(&image.bytes)}
            })));
            input = json!({"type":"user","message":{"role":"user","content":content}}).to_string();
            input.push('\n');
        }
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let diagnostics = diagnostic_tail(child.stderr.take().unwrap());
        tokio::pin!(diagnostics);
        // Keep all three pipes moving even when a CLI writes before consuming stdin.
        let exchange = async move {
            tokio::try_join!(
                async move { Ok::<_, anyhow::Error>(stdin.write_all(input.as_bytes()).await) },
                async {
                    if events {
                        return codex::read(stdout, limit).await;
                    }
                    let mut text = String::new();
                    stdout
                        .take(limit as u64 + 1)
                        .read_to_string(&mut text)
                        .await?;
                    ensure!(text.len() <= limit, "{label} output exceeded limit");
                    Ok(codex::Response::Plain(text))
                }
            )
        };
        tokio::pin!(exchange);
        let ((written, response), stderr) = tokio::select! {
            result = &mut exchange => (result?, None),
            result = &mut diagnostics => (exchange.await?, Some(result?)),
        };
        // A completed text turn is definitive. Leave process teardown off the
        // prompt path. Never act on a possible tool request before a clean exit.
        if let codex::Response::Completed(text) = &response
            && written.is_ok()
            && !text.trim_start().starts_with('{')
        {
            finish_codex(worker, dir);
            return Ok(text.trim().to_owned());
        }
        let stderr = match stderr {
            Some(bytes) => bytes,
            None => diagnostics.await?,
        };
        let status = child.wait().await?;
        let text = match response {
            codex::Response::Failed { message, partial } => {
                return Err(codex::Response::failure(
                    model,
                    &message,
                    partial || written.is_err() || !matches!(status.code(), Some(1..=125)),
                ));
            }
            codex::Response::Plain(text) | codex::Response::Completed(text) => text,
        };
        if matches!(status.code(), Some(1..=125))
            && let Some(limit) = failed_limit(self, &text, &stderr, structured)
        {
            return Err(anyhow::Error::new(limit)
                .context(format!("{label} · {} · {limit}", describe(model))));
        }
        if !status.success() || text.trim().is_empty() || written.is_err() {
            let help = diagnostic(&stderr).or_else(|| diagnostic(text.as_bytes())).unwrap_or(
                "No usable reply. Check the installed CLI version, login and model availability.");
            anyhow::bail!("{label} · {} · {status} · {help}", describe(model));
        }
        if review {
            return claude_verdict(&text);
        }
        if structured {
            let reply = text
                .lines()
                .rev()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .find(|event| event["type"] == "result" && event["is_error"] == false)
                .context("Claude Code did not return an image result. Check model support.")?;
            return Ok(reply["result"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .context("Empty image reply from Claude Code")?
                .trim()
                .to_owned());
        }
        Ok(text.trim().to_owned())
    }
}

// Readline blocks the current-thread runtime between turns. Reap in the
// blocking pool so an idle prompt cannot leave a zombie or a temp directory.
fn finish_codex(mut worker: Worker, dir: tempfile::TempDir) {
    tokio::task::spawn_blocking(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let mut delay = Duration::from_millis(10);
        while !crate::terminal::stopping() && std::time::Instant::now() < deadline {
            if !matches!(worker.0.try_wait(), Ok(None)) {
                break;
            }
            std::thread::sleep(delay);
            delay = (delay * 2).min(Duration::from_millis(100));
        }
        drop(worker);
        drop(dir);
    });
}

fn configure_codex(cmd: &mut Command) {
    cmd.args([
        "exec",
        "--ephemeral",
        "--ignore-user-config",
        "--skip-git-repo-check",
        "--sandbox",
        "read-only",
        "--color",
        "never",
    ]);
    restricted_features(cmd);
    cmd.args(["-c", "model_reasoning_effort=\"low\""]);
}

pub(crate) fn restricted_features(cmd: &mut Command) {
    for key in [
        "features.shell_tool",
        "features.unified_exec",
        "features.hooks",
        "features.multi_agent",
        "features.multi_agent_v2",
        "features.apps",
        "features.plugins",
        "features.memories",
    ] {
        cmd.arg("-c").arg(format!("{key}=false"));
    }
    cmd.args([
        "-c",
        "web_search=\"disabled\"",
        "-c",
        "project_doc_max_bytes=0",
    ]);
}

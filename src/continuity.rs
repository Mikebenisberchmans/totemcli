//! Local context budgets and at most one handoff per turn.
use crate::{
    Session, State, native,
    provider::{Agent, Output, clean},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Window {
    Lean,
    #[default]
    Balanced,
    Deep,
}

impl Window {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "lean" => Ok(Self::Lean),
            "balanced" => Ok(Self::Balanced),
            "deep" => Ok(Self::Deep),
            _ => bail!("Choose lean, balanced or deep."),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Lean => "lean",
            Self::Balanced => "balanced",
            Self::Deep => "deep",
        }
    }
    pub fn budget(self) -> (usize, usize) {
        match self {
            Self::Lean => (1, 8_000),
            Self::Balanced => (6, 64_000),
            Self::Deep => (24, 160_000),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub agent: String,
    pub backup: String,
    pub auto_backup: bool,
    pub ask_edits: bool,
    pub window: Window,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub native_models: std::collections::BTreeMap<String, String>,
}

impl Settings {
    pub fn preferred(&self, cli: native::Adapter) -> &str {
        self.native_models
            .get(cli.program())
            .map(String::as_str)
            .filter(|model| {
                model
                    .strip_prefix(cli.id())
                    .and_then(|tail| tail.strip_prefix(':'))
                    .is_some_and(native::Adapter::valid_id)
            })
            .unwrap_or(cli.id())
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub turn: u64,
    pub text: String,
}

// Only short, directive user messages are eligible. Never mine a transcript,
// model output, code blocks or attached files for persistent instructions.
fn directive(task: &str) -> bool {
    if task.len() > 512 || task.contains(['\n', '?', '`']) {
        return false;
    }
    let line = format!(" {} ", task.to_ascii_lowercase());
    [
        " always ",
        " never ",
        " must ",
        " do not ",
        " don't ",
        " keep ",
        " preserve ",
        " for all subsequent ",
        " from now on ",
        " going forward ",
        " decision:",
        " convention:",
        " requirement:",
        " we use ",
        " we decided ",
        " our convention ",
        " we agreed ",
        " prefer ",
    ]
    .iter()
    .any(|phrase| line.contains(phrase))
        || line.starts_with(" use ")
}

impl State {
    pub fn remember(&mut self, task: &str, project: bool) {
        self.turn += 1;
        self.latest = task.chars().take(4096).collect();
        let rule = directive(task);
        if self.goal.is_empty() && !(project && rule) {
            self.goal.clone_from(&self.latest);
        } else if rule && self.goal != task && !self.decisions.iter().any(|d| d.text == task) {
            if self.decisions.len() == 16 {
                eprintln!("  Decision list full · /memory to review and replace a rule");
                return;
            }
            self.decisions.push(Decision {
                turn: self.turn,
                text: task.into(),
            });
            if totemcli::styled() {
                eprintln!("  \x1b[2mRemembered · /memory\x1b[0m");
            } else {
                eprintln!(
                    "  Remembered · turn {} · /memory to review · /forget {} to remove",
                    self.turn, self.turn
                );
            }
        }
    }

    pub fn revise(&mut self, action: &str, arg: &str) -> Result<()> {
        let (id, text) = if action == "/decision" {
            ("", arg)
        } else {
            crate::split(arg)
        };
        if action == "/forget" {
            ensure!(text.is_empty(), "Use /forget TURN.");
        } else {
            ensure!(
                !text.is_empty() && text.len() <= 512,
                "Supply a decision of 1 to 512 bytes."
            );
        }
        if action == "/decision" {
            if self.decisions.iter().any(|d| d.text == text) {
                return Ok(());
            }
            ensure!(
                self.decisions.len() < 16,
                "Review /memory and replace a decision first."
            );
            self.turn += 1;
            self.decisions.push(Decision {
                turn: self.turn,
                text: text.to_owned(),
            });
        } else {
            let turn = id
                .parse::<u64>()
                .ok()
                .context("Use a turn number from /memory.")?;
            let index = self
                .decisions
                .iter()
                .position(|d| d.turn == turn)
                .context("No decision at that turn. Check /memory.")?;
            let old = self.decisions.remove(index);
            // Remove the original exchange without touching an independent goal.
            let mut keep = Vec::new();
            for pair in self.history.as_chunks::<2>().0 {
                if pair[0]["content"].as_str() != Some(&old.text) {
                    keep.extend_from_slice(pair);
                }
            }
            self.history = keep;
            if self.latest == old.text {
                self.latest.clear();
            }
            if action == "/replace" {
                self.decisions.insert(
                    index,
                    Decision {
                        turn,
                        text: text.to_owned(),
                    },
                );
            }
        }
        Ok(())
    }
    pub fn history_bytes(&self) -> usize {
        self.history
            .iter()
            .filter_map(|v| v["content"].as_str())
            .map(str::len)
            .sum()
    }
    pub fn trim_history(&mut self, window: Window) {
        Self::trim_pairs(&mut self.history, window);
        if let Some(last) = self.routes.last_mut() {
            Self::trim_pairs(&mut last.history, window);
        }
    }

    pub(crate) fn trim_pairs(history: &mut Vec<Value>, window: Window) {
        let (pairs, bytes) = window.budget();
        let mut total = 0;
        let mut first = history.len();
        for exchange in history.rchunks_exact(2).take(pairs) {
            total += exchange
                .iter()
                .filter_map(|v| v["content"].as_str())
                .map(str::len)
                .sum::<usize>();
            if total > bytes {
                break;
            }
            first -= 2;
        }
        // A long last answer must not evict the question it answers.
        if first == history.len() && first >= 2 {
            first -= 2;
            let pair = &mut history[first..];
            let question = pair[0]["content"].as_str().map_or(0, str::len);
            let answer = pair[1]["content"].as_str().map_or(0, str::len);
            let left = question.min(bytes - answer.min(bytes / 2));
            for (message, limit) in pair.iter_mut().zip([left, bytes - left]) {
                if let Some(text) = message["content"].as_str()
                    && text.len() > limit
                {
                    let half = (limit - " … ".len()) / 2;
                    let head = &text[..text.floor_char_boundary(half)];
                    let tail = &text[text.ceil_char_boundary(text.len() - half)..];
                    message["content"] = format!("{head} … {tail}").into();
                }
            }
        }
        history.drain(..first);
    }
}

#[test]
fn compact_keeps_the_newest_question_and_both_ends_of_a_long_answer() {
    let mut state = State {
        history: vec![
            json!({"content":"previous"}),
            json!({"content":"old"}),
            json!({"content":"What changed?"}),
            json!({"content": format!("start {} end", "界".repeat(9000))}),
        ],
        ..Default::default()
    };
    state.trim_history(Window::Lean);
    assert_eq!(state.history.len(), 2);
    assert_eq!(state.history[0]["content"], "What changed?");
    let reply = state.history[1]["content"].as_str().unwrap();
    assert!(reply.starts_with("start ") && reply.ends_with(" end"));
    assert!(state.history_bytes() <= Window::Lean.budget().1);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    Usage,
    Context,
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Usage => "Worker is rate limited or out of quota. No switch made. Use /backup to check availability.",
            Self::Context => "Context limit reached. Try /compact or attach fewer files.",
        })
    }
}
impl std::error::Error for Limit {}

impl Limit {
    // Only classify a provider error, never a model's normal response.
    pub fn classify(message: &str) -> Option<Self> {
        let text = message.to_ascii_lowercase();
        if [
            "context_length_exceeded",
            "context_window_exceeded",
            "context window exceeded",
            "maximum context length",
            "exceeds the context window",
            "prompt is too long",
            "context limit reached",
        ]
        .iter()
        .any(|v| text.contains(v))
        {
            Some(Self::Context)
        } else if [
            "usage_limit_reached",
            "rate_limit_exceeded",
            "rate_limit_error",
            "insufficient_quota",
            "rate limit reached",
            "rate limit exceeded",
            "usage limit reached",
            "hit your usage limit",
            // Claude Code names the plan limit, such as "session limit".
            "you've hit your ",
            "you’ve hit your ",
            "reached your usage limit",
            "quota exceeded",
            "out of extra usage",
        ]
        .iter()
        .any(|v| text.contains(v))
        {
            Some(Self::Usage)
        } else {
            None
        }
    }
}

// A turn can move once. Subsequent repair attempts use the same worker.
#[derive(Default)]
pub struct Turn {
    enabled: bool,
    next: Option<String>,
    // Reuse the exact message already disclosed to the MCP recipient. Never
    // reconstruct it from the primary's richer input after a switch.
    pub mcp_handoff: Option<Value>,
    fixed: bool,
    pooled_auto: bool,
    pub pooled_context: bool,
}

impl Turn {
    async fn request(
        session: &Session,
        model: &str,
        agent: Option<&Agent>,
        messages: &mut [Value],
        output: Output,
        images: &[crate::images::Image],
    ) -> Result<String> {
        // Compute the estimate at dispatch, including on a retry. Never put a
        // provider's own budget in the transcript or the next worker's prompt.
        let member = model
            .strip_prefix('@')
            .and_then(|id| session.provider.pool.get(id));
        let available = member
            .filter(|m| m.spec.context.is_some() && images.is_empty())
            .and_then(|m| m.free_percent(crate::routing::message_estimate(messages)));
        let original_len = if let Some(worker) = member
            && let Value::String(system) = &mut messages[0]["content"]
        {
            let n = system.len();
            system.push_str(&format!(
                "\nYou are @{} ({}).",
                worker.spec.id, worker.spec.role
            ));
            if let Some(percent) = available {
                system.push_str(&format!(
                    " Estimated context free after this input: ~{percent}%."
                ));
            }
            Some(n)
        } else {
            None
        };
        let request = session.provider.chat(model, messages, output, images);
        let result = if session.interactive
            && totemcli::styled()
            && (!output.silent() || !session.jobs.running())
        {
            let id = agent
                .map(|a| a.id.as_str())
                .or_else(|| model.strip_prefix('@'));
            crate::terminal::reply::run(session, model, id.unwrap_or_default(), request).await
        } else {
            request.await
        };
        if let Some(n) = original_len
            && let Value::String(system) = &mut messages[0]["content"]
        {
            system.truncate(n);
        }
        result
    }

    pub fn new(ordinary: bool, target: &str, agent: Option<&Agent>) -> Self {
        let fixed = agent.is_some_and(|a| !a.model.is_empty());
        let pooled_auto = target == "@auto" && agent.is_some_and(|a| a.model.starts_with('@'));
        Self {
            enabled: pooled_auto || ordinary && !(target == "@auto" && fixed),
            pooled_auto,
            pooled_context: pooled_auto && ordinary,
            fixed,
            next: None,
            mcp_handoff: None,
        }
    }
    pub fn compacted(&self) -> bool {
        self.next.is_some()
    }

    pub fn model<'a>(&'a self, primary: &'a str) -> &'a str {
        self.next.as_deref().unwrap_or(primary)
    }
    pub async fn send(
        &mut self,
        session: &Session,
        primary: &str,
        agent: Option<&Agent>,
        mut messages: Vec<Value>,
        output: Output,
        validate: impl Fn() -> Result<()>,
    ) -> Result<String> {
        // Keep private profile instructions on the selected worker. A backup
        // starts as Solo, including on the second repair attempt.
        if let Some(next) = &self.next {
            session.jobs.switch_handoff(session, next);
        }
        let mut plain = None;
        if let Some(a) = agent
            && self.model(primary) == primary
        {
            let system = &mut messages[0]["content"];
            let original = system.take();
            *system = Value::String(format!(
                "{}\nSpecialty: {}. {}",
                original.as_str().unwrap(),
                a.capabilities.join(", "),
                a.instructions
            ));
            plain = Some(original);
        }
        let first = Self::request(
            session,
            self.model(primary),
            agent.filter(|_| self.model(primary) == primary),
            &mut messages,
            output,
            &session.images,
        )
        .await;
        let error = match first {
            Ok(answer) => return Ok(answer),
            Err(error) => error,
        };
        let Some(&limit) = error.downcast_ref::<Limit>() else {
            return Err(error);
        };
        if !self.enabled || self.next.is_some() || !session.images.is_empty() {
            return Err(error);
        }
        let content = messages
            .last()
            .and_then(|v| v["content"].as_str())
            .context("Missing worker request")?;
        let mut data: Value = serde_json::from_str(content)?;
        if let Some(request) = data.as_object_mut() {
            request.remove("your_prior_task");
            if request.remove("review_topics").is_some() {
                request.remove("handoff");
            }
        }
        session
            .state
            .context(&mut data, !self.pooled_auto || self.pooled_context, true);
        let pooled = session.state.settings.auto_backup && primary.starts_with('@');
        let backup = if pooled {
            let task = data["task"].as_str().unwrap_or_default();
            session.pool_backup(primary, task, data.to_string().len(), self.pooled_context)
        } else {
            session.backup_target()
        };
        let destination = if let Some(backup) = backup
            && backup != primary
            && (limit == Limit::Usage || pooled || !session.state.settings.auto_backup)
        {
            backup
        } else if limit == Limit::Context && messages.len() > 2 {
            primary
        } else {
            return Err(error);
        };
        validate()?;
        // Preserve the current task, selected files, pending diff and checks.
        // Never forward the conversation transcript or invoke a summarizer.
        if destination != primary {
            if let Some(original) = plain {
                messages[0]["content"] = original;
            }
            if let Some(request) = data.as_object_mut() {
                request.remove("discussion_file");
            }
        }
        let mut compact = [
            messages[0].clone(),
            json!({"role":"user","content":data.to_string()}),
        ];
        let reason = match limit {
            Limit::Usage => "usage limit",
            Limit::Context => "context limit",
        };
        crate::terminal::before_reply();
        session.jobs.switch_handoff(session, destination);
        eprintln!(
            "  {reason} · {} → {} · chat omitted",
            clean(native::Adapter::display(primary)),
            clean(native::Adapter::display(destination))
        );
        let answer = Self::request(
            session,
            destination,
            agent.filter(|_| destination == primary),
            &mut compact,
            output,
            &[],
        )
        .await?;
        if output == Output::WithMcp {
            let [_, user] = compact;
            self.mcp_handoff = Some(user);
        }
        self.next = Some(destination.to_owned());
        Ok(answer)
    }

    pub fn finish(self, session: &mut Session) {
        let state = &mut session.state;
        if let Some(next) = self.next {
            if self.pooled_auto {
                return;
            }
            state.history.clear();
            if next != state.model {
                session.memory = None;
                session.model_source = "backup after a worker limit";
                let previous = std::mem::replace(&mut state.model, next);
                if state.settings.auto_backup {
                    let key = native::Adapter::from_model(&previous)
                        .map_or(previous, |adapter| adapter.id().to_owned());
                    if !state.exhausted.contains(&key) {
                        state.exhausted.push(key);
                    }
                }
                state.settings.backup.clear();
                if self.fixed {
                    state.settings.agent.clear();
                }
                if !totemcli::styled() {
                    eprintln!(
                        "  Using {} for this session · saved default unchanged",
                        native::describe(&state.model)
                    );
                }
            }
        }
    }
}

impl Session {
    pub fn handoff(&mut self, model: String, agent: String) {
        self.state.routes.clear();
        if self.state.model != model {
            self.state.trim_history(Window::Lean);
            self.state.model = model;
            // A compact handoff can use earlier context, but must never
            // persist it to the destination's private notes automatically.
            self.memory = None;
            self.model_source = "chat handoff";
            self.sync_native();
            self.state.settings.backup.clear();
            self.discussion = None;
        }
        self.state.settings.agent = agent;
        self.choices.clear();
    }

    pub fn configure_backup(&mut self, choice: &str) -> Result<()> {
        let model = match choice {
            "auto" | "off" => String::new(),
            _ => self.backup_model(choice)?,
        };
        self.state.settings.backup = model;
        self.state.settings.auto_backup = choice == "auto";
        self.state.exhausted.clear();
        Ok(())
    }

    pub fn backup_target(&self) -> Option<&str> {
        let state = &self.state;
        if !state.settings.auto_backup {
            return (!state.settings.backup.is_empty()).then_some(&state.settings.backup);
        }
        let available = |name: &str| !state.exhausted.iter().any(|previous| previous == name);
        if state.model.starts_with('@') {
            return self
                .provider
                .pool
                .members
                .iter()
                .find(|m| m.agent.model != state.model && m.available())
                .map(|m| m.agent.model.as_str());
        }
        if let Some(active) = native::Adapter::from_model(&state.model) {
            return native::Adapter::installed()
                .iter()
                .find(|other| other.id() != active.id() && available(other.id()))
                .map(|other| state.settings.preferred(*other));
        }
        // Keep server workloads on their configured endpoint. Never enumerate
        // the server, guess a model ID, or copy a local server task to a CLI.
        if state.model.is_empty() {
            return None;
        }
        self.profiles
            .iter()
            .map(|p| p.model.as_str())
            .find(|model| {
                !model.is_empty()
                    && *model != state.model
                    && model.len() <= 512
                    && model
                        .chars()
                        .all(|ch| crate::provider::visible(ch) && !ch.is_whitespace())
                    && native::Adapter::from_model(model).is_none()
                    && available(model)
            })
    }

    pub fn backup_label(&self) -> String {
        match (self.state.settings.auto_backup, self.backup_target()) {
            (true, Some(model)) => format!("auto → {}", clean(native::Adapter::display(model))),
            (true, None) => "auto · no available alternative".into(),
            (false, Some(model)) => clean(native::Adapter::display(model)).into_owned(),
            (false, None) => "off".into(),
        }
    }

    pub fn choose_agent(&mut self, value: &str) -> Result<()> {
        let agent = value.trim_start_matches('@');
        ensure!(
            !agent.is_empty(),
            "Use /agent solo, auto or a name from /agents."
        );
        let mut direct = false;
        if !matches!(agent, "auto" | "solo") {
            let profile = self.profile(agent)?;
            direct = self.direct.iter().any(|a| a.id == profile.id);
            let model = profile.model(&self.state.model).to_owned();
            ensure!(!model.is_empty(), "Choose a model first with /model NAME.");
            if model != self.state.model {
                if !self.state.model.is_empty() {
                    println!(
                        "  Agent changed model · cleared earlier chat. Loading this worker's own notes."
                    );
                    self.state.forget();
                }
                self.state.model = model;
                self.model_source = "selected agent";
                if self.interactive {
                    self.load_memory();
                }
                self.state.settings.backup.clear();
            }
        }
        if agent != "auto" {
            self.state.routes.clear();
        }
        self.state.settings.agent = if agent == "solo" || direct {
            String::new()
        } else {
            format!("@{agent}")
        };
        Ok(())
    }

    pub fn backup_model(&self, value: &str) -> Result<String> {
        let model = if let Some(id) = value.strip_prefix('@') {
            self.profile(id)?.model(&self.state.model)
        } else {
            value
        };
        ensure!(
            crate::provider::valid_worker(model),
            "Use a model ID, @profile or off."
        );
        ensure!(
            model != self.state.model,
            "Choose a different backup model."
        );
        Ok(model.to_owned())
    }

    pub fn context_status(&self) {
        let state = &self.state;
        let window = state.settings.window;
        let (pairs, bytes) = window.budget();
        let current = state
            .routes
            .last()
            .map(|a| a.history.as_slice())
            .filter(|v| !v.is_empty())
            .unwrap_or(&state.history);
        println!(
            "  {} · {}/{} turns · {} / {} bytes of chat",
            window.name(),
            current.len() / 2,
            pairs,
            current
                .iter()
                .filter_map(|m| m["content"].as_str())
                .map(str::len)
                .sum::<usize>(),
            bytes
        );
        let mut details = Vec::new();
        if !state.goal.is_empty() {
            details.push("Goal retained".into());
        }
        for (count, label) in [
            (state.decisions.len(), "decision"),
            (
                state.file.iter().count() + state.added.len(),
                "editable file",
            ),
            (state.inputs.len(), "check input"),
            (state.guards.len(), "private guard"),
        ] {
            if count > 0 {
                let suffix = if count == 1 { "" } else { "s" };
                details.push(format!("{count} {label}{suffix}"));
            }
        }
        if !details.is_empty() {
            println!("  {} · /memory", details.join(" · "));
        }
        self.routing_status();
        if state.settings.auto_backup && state.model.starts_with('@') {
            println!("  Auto backup · checks capacity at handoff · no transcript");
        } else if let Some(backup) = self.backup_target() {
            println!(
                "  On a limit → {} · task, goal, decisions and inputs · no transcript",
                clean(backup)
            );
        }
    }
}

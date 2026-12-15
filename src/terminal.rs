//! Interactive-only state. Scripts never see menus, prompts or history.
mod composer;
mod connect;
pub(crate) mod highlight;
#[cfg(unix)]
mod live;
mod motion;
pub(crate) mod reply;
mod speaker;
mod update;
use crate::{HELP, Session, images, native::Adapter, provider::clean, split, summon};
use anyhow::{Result, ensure};
pub(crate) use motion::before_reply;
use rustyline::{
    ColorMode, Config, Context, Editor, EventHandler, Helper, KeyCode, KeyEvent, Modifiers,
    completion::Completer, error::ReadlineError, history::MemHistory, validate::Validator,
};
pub(crate) use speaker::Speaker;
use std::{
    env,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

// The CLI runs one terminal per process. Background cleanup must also see
// shutdown while the main thread is blocked in readline.
static STOPPING: AtomicBool = AtomicBool::new(false);

pub(crate) fn stopping() -> bool {
    STOPPING.load(Ordering::Relaxed)
}

struct Shortcuts {
    words: Vec<String>,
    agents: Vec<(String, String)>,
    root: std::path::PathBuf,
    decorated: bool,
    picker: Option<composer::Picker>,
    palette: composer::Palette,
    status: String,
    follow_up: bool,
    just_selected: bool,
    committing: std::cell::Cell<bool>,
    exit: composer::Exit,
    permissions: composer::Permissions,
    last_mode: std::cell::Cell<bool>,
    draft: images::Draft,
    logo: motion::Logo,
}
impl Helper for Shortcuts {}
impl Validator for Shortcuts {}

impl Completer for Shortcuts {
    type Candidate = String;
    fn complete(
        &self,
        line: &str,
        pos: usize,
        _: &Context<'_>,
    ) -> rustyline::Result<(usize, Vec<String>)> {
        if pos == line.len()
            && let Some(command) = self.palette.choice(line)
        {
            return Ok((0, vec![command.to_owned()]));
        }
        let prefix = &line[..pos];
        let start = match prefix.split_once(' ') {
            Some((
                "/open" | "/add" | "/test" | "/pytest" | "/with" | "/guard" | "/image",
                rest,
            )) if pos == line.len() => {
                return Ok((
                    pos - rest.len(),
                    crate::workspace::complete(&self.root, rest),
                ));
            }
            Some(("/edit" | "/solve" | "/plan" | "/fix" | "/summon" | "/swarm", rest))
                if rest.starts_with('@') =>
            {
                pos - rest.len()
            }
            _ => 0,
        };
        let word = &prefix[start..];
        let mut matches: Vec<String> = self
            .words
            .iter()
            .filter(|s| !word.is_empty() && s.starts_with(word))
            .cloned()
            .collect();
        if word.starts_with('@') {
            matches.extend(
                self.agents
                    .iter()
                    .filter(|(id, _)| id.starts_with(word))
                    .map(|(id, _)| id.clone()),
            );
        }
        Ok((start, matches))
    }
}

fn agent_hints(session: &Session) -> Vec<(String, String)> {
    let mut agents = vec![("@auto".into(), "Route to a specialist".into())];
    agents.extend(
        session
            .provider
            .pool
            .members
            .iter()
            .map(|m| (m.agent.model.clone(), m.agent.name.clone())),
    );
    agents.extend(
        session
            .direct
            .iter()
            .chain(&session.profiles)
            .filter(|p| session.provider.pool.get(&p.id).is_none())
            .map(|p| (format!("@{}", p.id), clean(&p.name).into_owned())),
    );

    agents
}

fn editor(
    session: &Session,
    draft: &images::Draft,
    logo: motion::Logo,
    decorated: bool,
) -> Result<Editor<Shortcuts, MemHistory>> {
    let words: Vec<_> = HELP
        .lines()
        .filter_map(|line| {
            let first = line.split_whitespace().next()?;
            first.starts_with('/').then(|| first.to_string())
        })
        .collect();
    let agents = agent_hints(session);
    let config = Config::builder()
        .color_mode(if decorated {
            ColorMode::Enabled
        } else {
            ColorMode::Disabled
        })
        // Bound the wait for an escape sequence. A later slash starts a command.
        .keyseq_timeout(Some(35))
        .history_ignore_space(true)
        .max_history_size(100)?
        .build();
    let mut editor = Editor::with_config(config)?;
    // In Unix Emacs mode rustyline decodes ESC ESC as a single Esc event.
    for key in [
        KeyEvent(KeyCode::Esc, Modifiers::NONE),
        KeyEvent(KeyCode::Backspace, Modifiers::NONE),
        KeyEvent(KeyCode::BracketedPasteStart, Modifiers::NONE),
        KeyEvent(KeyCode::Enter, Modifiers::NONE),
        KeyEvent::ctrl('J'),
        KeyEvent::ctrl('M'),
        KeyEvent::ctrl('V'),
        #[cfg(target_os = "macos")]
        KeyEvent::ctrl('S'),
    ] {
        editor.bind_sequence(key, EventHandler::Conditional(Box::new(draft.clone())));
    }
    editor.bind_sequence(
        rustyline::Event::Any,
        EventHandler::Conditional(Box::new(images::AfterEscape(draft.clone()))),
    );
    let permissions = composer::Permissions::default();
    permissions.set(session.state.settings.ask_edits);
    editor.bind_sequence(
        KeyEvent(KeyCode::BackTab, Modifiers::NONE),
        EventHandler::Conditional(Box::new(permissions.clone())),
    );
    let exit = composer::Exit::default();
    editor.bind_sequence(
        KeyEvent::ctrl('C'),
        EventHandler::Conditional(Box::new(exit.clone())),
    );
    // Stop drawing before clear, search, suspend or exit.
    for key in [
        KeyEvent::ctrl('L'),
        KeyEvent::ctrl('R'),
        KeyEvent::ctrl('Z'),
        KeyEvent::ctrl('D'),
    ] {
        editor.bind_sequence(key, EventHandler::Conditional(Box::new(logo.clone())));
    }
    editor.set_helper(Some(Shortcuts {
        logo,
        words,
        agents,
        root: session.root.clone(),
        decorated,
        picker: None,
        palette: composer::Palette::default(),
        status: String::new(),
        follow_up: false,
        just_selected: false,
        committing: std::cell::Cell::new(false),
        exit,
        permissions,
        last_mode: std::cell::Cell::new(session.state.settings.ask_edits),
        draft: draft.clone(),
    }));
    Ok(editor)
}

fn edit_label(ask: bool) -> &'static str {
    if ask { "Ask first" } else { "Auto edits" }
}

impl Session {
    fn sync_permissions(&mut self, mode: &composer::Permissions) -> Result<()> {
        if self.state.settings.ask_edits != mode.ask() {
            self.state.settings.ask_edits = mode.ask();
            self.checkpoint("idle")?;
        }
        Ok(())
    }

    // Keep one native selection per provider. A named worker, reviewer or
    // automatic backup must use the same ID shown in the picker.
    pub(crate) fn sync_native(&mut self) {
        let settings = &mut self.state.settings;
        if let Some(cli) = Adapter::from_model(&self.state.model) {
            if self.state.model == cli.id() {
                settings.native_models.remove(cli.program());
            } else {
                settings
                    .native_models
                    .insert(cli.program().into(), self.state.model.clone());
            }
        }
        for agent in &mut self.direct {
            if let Some(cli) = Adapter::from_model(&agent.model) {
                agent.model = settings.preferred(cli).to_owned();
            }
        }
    }

    pub fn agent_label(&self) -> &str {
        if self.state.settings.agent.is_empty() {
            "solo"
        } else {
            &self.state.settings.agent
        }
    }

    fn model_label(&self) -> &str {
        Adapter::display(&self.state.model)
    }

    // Resolve against the same roster as @name. Never turn a missing CLI
    // into a server model ID or forward the request to the current worker.
    fn recipient(&mut self, request: &summon::Address<'_>) -> Result<String> {
        let id = request.id;
        let profile = self.profile(id).map_err(|_| {
            anyhow::anyhow!("@{id} unavailable · check /agents and installed CLIs. Nothing sent.")
        })?;
        let mut model = profile.model(&self.state.model);
        ensure!(!model.is_empty(), "Choose a model first with /model NAME.");
        let direct = self.direct.iter().any(|a| a.id == id);
        if let Some(cli) = Adapter::from_model(model) {
            ensure!(
                cli.executable().is_some(),
                "Install {} and sign in. Nothing sent.",
                cli.label()
            );
            // Keep a version selected with --model when reselecting the same CLI.
            if direct && Adapter::from_model(&self.state.model).is_some_and(|a| a.id() == cli.id())
            {
                model = &self.state.model;
            }
        }
        let pin = format!("@{id}");
        if request.once {
            return Ok(pin);
        }
        let agent = if direct { String::new() } else { pin };
        let changed = self.state.model != model || self.state.settings.agent != agent;
        self.handoff(model.to_owned(), agent);
        let label = if direct {
            clean(self.model_label()).into_owned()
        } else {
            format!("@{id}")
        };
        let verb = if changed {
            "Switched to"
        } else {
            "Already using"
        };
        let tick = if totemcli::styled() {
            "\x1b[38;5;78m✓\x1b[0m"
        } else {
            "✓"
        };
        println!("  {tick} {verb} {label} for this chat");
        Ok(String::new())
    }

    fn summary(&self, follow_up: bool) -> String {
        if let Some(link) = &self.mcp {
            return format!("{}  ·  {}  ·  /tools", clean(self.model_label()), link.id);
        }
        if !self.provider.pool.members.is_empty() && self.state.settings.agent == "@auto" {
            if let Some(owner) = self.state.routes.last() {
                return format!("Auto  ·  last @{}  ·  /context", owner.id);
            }
            return format!(
                "Auto  ·  {} models  ·  {}  ·  /pool",
                self.provider.pool.members.len(),
                if self.provider.router.is_some() {
                    "external router"
                } else {
                    "local routing"
                }
            );
        }
        if self.state.model.is_empty() {
            return String::new();
        }
        let model = clean(self.model_label());
        let mut label = model.into_owned();
        if !follow_up || self.agent_label() != "solo" {
            label.push_str(&format!("  ·  {}", clean(self.agent_label())));
        }
        let window = self.state.settings.window.name();
        if !follow_up || window != "balanced" {
            label.push_str(&format!("  ·  {window}"));
        }
        if self.auto_review {
            label.push_str("  ·  auto review");
        }
        if follow_up && let Some(file) = self.state.file.as_deref().or_else(|| self.focus()) {
            label.push_str(&format!("  ·  {}", clean(file)));
        }
        if let Some(target) = self.backup_target() {
            let next = clean(Adapter::display(target));
            let mode = if self.state.settings.auto_backup {
                "auto backup"
            } else {
                "backup"
            };
            if totemcli::columns() < 72 {
                return format!("{} · backup {next}", clean(self.model_label()));
            }
            label.push_str(&format!("  ·  {mode} → {next}"));
        }
        label
    }

    fn menu(&self, line: &str) -> Option<composer::Picker> {
        let mut menu = match line {
            "/connect" => connect::picker(),
            "/pool add" => connect::add_picker(),
            "/pool" => {
                let mut menu = composer::Picker::new("Model pool  ·  routing and backups");
                menu.add("Add a model…", "/pool add");
                if !self.provider.pool.members.is_empty() {
                    menu.add("Route automatically", "/agent auto");
                    menu.add("Inspect costs, limits and speed", "/pool list");
                    for member in &self.provider.pool.members {
                        menu.add(member.summary(), format!("/model {}", member.agent.model));
                    }
                }
                menu
            }
            "/tools" if self.mcp.is_some() => {
                let mut menu = composer::Picker::new("MCP tools  ·  Enter to see inputs");
                for (name, description) in self.mcp.as_ref()?.choices() {
                    menu.add(format!("{name}  {description}"), format!("/tools {name}"));
                }
                menu
            }
            "/mcp" | "/mcp native" => {
                let items = self.mcp_choices(line == "/mcp native");
                if items.is_empty() {
                    return None;
                }
                let mut menu = composer::Picker::new(if line == "/mcp native" {
                    "MCP servers  ·  Use Codex sign-in"
                } else {
                    "MCP servers  ·  Codex & Claude Code"
                });
                for (label, action) in items {
                    menu.add(label, action);
                }
                menu
            }
            "/model codex" | "/model claude" => {
                let cli = if line.ends_with("codex") {
                    Adapter::Codex
                } else {
                    Adapter::Claude
                };
                let mut menu = composer::Picker::new(match cli {
                    Adapter::Codex => "Codex CLI  ·  Choose a model",
                    Adapter::Claude => "Claude Code  ·  Choose a model",
                });
                menu.add("Use CLI default", format!("{line} default"));
                let selected = self.state.settings.preferred(cli);
                for id in cli.variants(selected) {
                    let active = if selected
                        .strip_prefix(cli.id())
                        .and_then(|s| s.strip_prefix(':'))
                        == Some(&id)
                    {
                        "  ✓"
                    } else {
                        ""
                    };
                    menu.add(format!("{id}{active}"), format!("{line} {id}"));
                }
                menu.add("Enter exact model ID…", format!("{line} "));
                menu.add("Back", "/model");
                return Some(menu);
            }
            "/model" => {
                let mut menu = composer::Picker::new("Choose a model");
                for cli in Adapter::installed() {
                    let chosen = self.state.settings.preferred(*cli);
                    let name = chosen
                        .strip_prefix(cli.id())
                        .and_then(|s| s.strip_prefix(':'))
                        .unwrap_or("default");
                    menu.add(
                        format!("{}  ·  {name}  ›", cli.label()),
                        format!("/model {}", cli.program()),
                    );
                }
                for m in &self.provider.pool.members {
                    menu.add(m.summary(), format!("/model {}", m.agent.model));
                }
                if menu.items.is_empty() {
                    menu.add("Connect an API", "/connect");
                    menu.add("Browse server models  ·  local or configured", "/models");
                } else {
                    menu.add("Browse server models", "/models");
                    menu.add("Connect an API", "/connect");
                }
                menu
            }
            "/permissions" => {
                let mut menu = composer::Picker::new("Edit permissions  ·  Shift+Tab");
                menu.add("Auto edits    Write workspace changes", "/permissions auto");
                menu.add(
                    "Ask first     Review each diff before writing",
                    "/permissions ask",
                );
                menu.select(usize::from(self.state.settings.ask_edits));
                menu
            }
            "/settings" => {
                let mut menu = composer::Picker::new("Settings");
                menu.add(format!("Model    {}", clean(self.model_label())), "/model");
                if self.agent_label() == "solo" {
                    menu.add("Use automatic routing", "/agent auto");
                } else {
                    menu.add("Use Solo", "/agent solo");
                }
                let next = match self.state.settings.window {
                    crate::Window::Lean => "balanced",
                    crate::Window::Balanced => "deep",
                    crate::Window::Deep => "lean",
                };
                menu.add(
                    format!("Switch to {next} context"),
                    format!("/context {next}"),
                );
                if self.state.settings.auto_backup || !self.state.settings.backup.is_empty() {
                    menu.add("Turn backup off", "/backup off");
                } else {
                    menu.add("Use automatic backup", "/backup auto");
                }
                menu.add("Save as default", "/default");
                menu.add("Connect an API", "/connect");
                menu.add("MCP tools", "/mcp");
                menu.add("Model pool", "/pool");
                if self.auto_review {
                    menu.add("Review only when asked", "/swarm off");
                } else {
                    menu.add("Auto-review complex fixes this session", "/swarm auto");
                }
                if self.provider.connected() {
                    menu.add("Disconnect API", "/disconnect");
                }
                menu.add(
                    format!(
                        "Edit permissions  ·  {}",
                        edit_label(self.state.settings.ask_edits)
                    ),
                    "/permissions",
                );
                menu
            }
            _ => return None,
        };
        menu.add("Back", "");
        Some(menu)
    }

    fn welcome(
        &self,
        decorated: bool,
        warning: Option<String>,
        updates: update::Updates,
    ) -> motion::Logo {
        let project = env::var_os("HOME")
            .and_then(|home| self.root.strip_prefix(home).ok())
            .map(|path| std::path::Path::new("~").join(path))
            .unwrap_or_else(|| {
                self.root
                    .file_name()
                    .unwrap_or(self.root.as_os_str())
                    .into()
            });
        let mut details = Vec::new();
        if let Some(warning) = warning {
            details.push(clean(&warning).into_owned());
        }
        if self.memory_on() && (!self.state.goal.is_empty() || !self.state.decisions.is_empty()) {
            details.push("  Project memory restored · /memory to review".into());
        }
        if self.state.model.is_empty() {
            details.push(
                "  No active model · install Codex or Claude Code, or use /connect for an API key"
                    .into(),
            );
        } else if !decorated {
            details.push(format!("  {}", self.summary(false)));
        }
        if self.provider.uses_tunnel() {
            details.push("  AWS router on demand".into());
        } else if self.provider.router.is_some() {
            details.push("  External router configured".into());
        }
        if !self.state.history.is_empty() {
            let n = self.state.history.len() / 2;
            details.push(format!(
                "  Resumed · {n} turn{} in context",
                if n == 1 { "" } else { "s" }
            ));
        }
        if let Some(file) = &self.state.file {
            details.push(format!("  file · {}", clean(file)));
        }
        details.extend(self.selection());
        if !decorated {
            details.push(format!(
                "  {}  ·  Shift+Tab to change  ·  /help  ·  Ctrl+C twice to exit",
                edit_label(self.state.settings.ask_edits)
            ));
        }
        if crate::workspace::recovery::pending(&self.root) {
            details.push(
                "  Interrupted multi-file write · /recover to inspect · no changes replayed".into(),
            );
        }
        motion::Logo::new(
            decorated,
            clean(&project.to_string_lossy()).into_owned(),
            details,
            updates,
        )
    }

    pub fn status(&self) {
        let name = self
            .root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(".");
        let model = &self.state.model;
        let mode = if self.state.team.is_empty() {
            self.agent_label()
        } else if self.state.race {
            "race"
        } else {
            "pair"
        };
        let provider = match Adapter::from_model(model) {
            Some(cli) => cli.label(),
            None => model
                .strip_prefix('@')
                .and_then(|id| self.provider.pool.get(id))
                .map_or(self.provider.base.as_str(), |m| m.agent.name.as_str()),
        };
        let model = if model.is_empty() {
            "choose a model"
        } else {
            model
        };
        println!(
            "  {}  ·  {}  ·  {mode}",
            clean(name),
            crate::native::describe(model)
        );
        println!(
            "  {provider}  ·  {}",
            clean(self.state.file.as_deref().unwrap_or("no file attached"))
        );
        println!("  Selected by {}", self.model_source);
        println!(
            "  {}  ·  Shift+Tab to change edit permissions",
            edit_label(self.state.settings.ask_edits)
        );
        println!(
            "  Agent · {} · {} context",
            self.agent_label(),
            self.state.settings.window.name()
        );
        println!("  {}", self.memory_status());
        if self.auto_review {
            println!("  Auto review · this session");
        }
        if let Some(path) = self.focus() {
            println!("  Discussing · {} (read only)", clean(path));
        }
        if self.provider.uses_tunnel() {
            println!("  AWS router on demand · /route or @auto connects");
        } else if self.provider.router.is_some() {
            println!("  External router configured for @auto");
        }
        println!("  Backup {}", self.backup_label());
        for detail in self.selection() {
            println!("{detail}");
        }
    }
    fn selection(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(link) = &self.mcp {
            lines.push(format!("  MCP · {} · /tools · /mcp off", link.id));
        }
        for path in &self.state.added {
            lines.push(format!("  editable · {}", clean(path)));
        }
        for path in &self.state.created {
            lines.push(format!("  new file · {} · not yet written", clean(path)));
        }
        if let Some((test, extra)) = self.state.inputs.split_first() {
            let runner = if self.state.pytest { "pytest" } else { "test" };
            lines.push(format!("  {runner} · {}", clean(test)));
            for path in extra {
                lines.push(format!("  with · {}", clean(path)));
            }
        }
        if !self.state.team.is_empty() {
            lines.push(format!("  solve team · {}", self.state.team.join(", ")));
        }
        if !self.state.goal.is_empty() {
            lines.push(
                "  Session goal retained · /memory to inspect · /goal clear to forget".to_owned(),
            );
        }
        if self.state.fallback_solo {
            lines.push("  @auto abstention · direct solo fallback enabled".to_owned());
        }
        for path in &self.state.guards {
            lines.push(format!("  local guard · {}", clean(path)));
        }
        if self.state.review_paused() {
            lines.push(
                "  Review paused · retry review   ·   show the diff   ·   discard it".to_owned(),
            );
        } else if let Some(patch) = &self.state.proposal {
            let status = if patch.check_failed {
                "test failed or incomplete"
            } else if patch.checked.is_empty() {
                "untested"
            } else if patch.baseline_passed {
                "existing checks passed"
            } else {
                "test passed"
            };
            lines.push(format!(
                "  Pending edit · {status} · show the diff   ·   discard it"
            ));
        }
        lines
    }

    // Listing local commands must not execute them or contact a provider.
    fn show_local_choices(&mut self) {
        self.choices.clear();
        for adapter in Adapter::installed() {
            self.choices.push(adapter.id().to_owned());
            println!("  {}  {}", self.choices.len(), adapter.label());
        }
    }

    pub fn list_local_models(&mut self) {
        self.choices.clear();
        for cli in Adapter::installed() {
            self.choices.push(cli.id().into());
            println!("  {}  {} · CLI default", self.choices.len(), cli.label());
            for id in cli.variants(self.state.settings.preferred(*cli)) {
                self.choices.push(format!("{}:{id}", cli.id()));
                println!("  {}    {} · {id}", self.choices.len(), cli.label());
            }
        }
        for member in &self.provider.pool.members {
            self.choices.push(member.agent.model.clone());
            println!("  {}  {}", self.choices.len(), member.summary());
        }
        println!(
            "  /model codex ID  ·  /model claude ID  ·  /models for server models  ·  /connect for an API"
        );
    }

    pub async fn list_models(&mut self) {
        self.show_local_choices();
        for m in &self.provider.pool.members {
            self.choices.push(m.agent.model.clone());
            println!("  {}  {}", self.choices.len(), m.summary());
        }
        println!("  Looking for models at {}", self.provider.base);
        let models =
            match tokio::time::timeout(Duration::from_secs(3), self.provider.models()).await {
                Ok(Ok(models)) => models,
                Ok(Err(err)) => {
                    eprintln!(
                        "  {}  Use /model NAME to select directly.",
                        clean(&err.to_string())
                    );
                    return;
                }
                Err(_) => {
                    eprintln!("  Model list timed out. Use /model NAME to select directly.");
                    return;
                }
            };
        let count = self.choices.len();
        for name in models {
            if name.trim().is_empty()
                || name.chars().any(char::is_control)
                || Adapter::from_model(&name).is_some()
            {
                continue;
            }
            println!("  {}  {}", self.choices.len() + 1, clean(&name));
            self.choices.push(name);
        }
        if self.choices.len() == count {
            println!("  No HTTP models found. Start or load a model on your server.");
        }
        if !self.choices.is_empty() {
            println!("  Type a number to select · /model NAME also works");
        }
    }

    pub fn set_model(&mut self, arg: &str) -> Result<()> {
        let canonical;
        let (provider, id) = split(arg);
        let name = if let Some(cli) = Adapter::ALL
            .into_iter()
            .find(|a| a.program() == provider && !id.is_empty())
        {
            canonical = cli.selection(id)?;
            canonical.as_str()
        } else if let Some(id) = arg.strip_prefix("claude:") {
            canonical = Adapter::Claude.selection(id)?;
            canonical.as_str()
        } else if arg == "claude" {
            Adapter::Claude.id()
        } else if let Ok(n) = arg.parse::<usize>()
            && !self.choices.is_empty()
        {
            n.checked_sub(1)
                .and_then(|index| self.choices.get(index))
                .ok_or_else(|| anyhow::anyhow!("Choose a listed number or use /model NAME."))?
        } else {
            arg
        };
        ensure!(
            crate::provider::valid_worker(name) && !name.bytes().all(|b| b.is_ascii_digit()),
            "Use /model NAME, /model codex ID or /model claude ID"
        );
        if let Some(cli) = Adapter::from_model(name) {
            ensure!(
                cli.executable().is_some(),
                "Install {} and sign in. Nothing sent.",
                cli.label()
            );
            if name != cli.id() {
                ensure!(
                    Adapter::valid_id(&name[cli.id().len() + 1..]),
                    "Expected a valid model ID."
                );
            }
        }
        if let Some(id) = name.strip_prefix('@') {
            ensure!(
                self.provider.pool.get(id).is_some(),
                "Unknown pooled model. Use /pool."
            );
        }
        if self.state.model != name {
            if !self.state.history.is_empty()
                || !self.state.goal.is_empty()
                || !self.state.decisions.is_empty()
            {
                println!(
                    "  Model changed · cleared earlier chat. Loading this worker's own notes."
                );
            }
            self.state.forget();
            self.state.model = name.to_owned();
            self.load_memory();
            self.state.settings.agent.clear();
            self.state.settings.backup.clear();
            self.state.exhausted.clear();
        } else if self.state.settings.agent == "@auto" {
            self.state.settings.agent.clear();
        }
        self.model_source = "/model";
        self.sync_native();
        self.choices.clear();
        if !totemcli::styled() || totemcli::columns() < 32 {
            println!("  ✓ {}    /default to remember", clean(self.model_label()));
        }
        Ok(())
    }
}

// Keep decisions and desktop instructions out of the chat editor's history.
pub(crate) fn question(question: &str, initial: &str) -> Result<String> {
    ensure!(!stopping(), "Request cancelled.");
    let mut input = Editor::<(), MemHistory>::with_config(
        Config::builder().history_ignore_space(true).build(),
    )?;
    println!("  {question}");
    match input.readline_with_initial("  ❯ ", (initial, "")) {
        Ok(line) if !stopping() => Ok(line.trim().to_owned()),
        Ok(_) | Err(ReadlineError::Interrupted | ReadlineError::Eof) => {
            anyhow::bail!("Request cancelled.")
        }
        Err(e) => Err(e.into()),
    }
}

async fn run_desktop(
    session: &Session,
    exit: &composer::Exit,
    task: &str,
    model: &str,
    suggestion: Option<&crate::computer::task::Invocation>,
) {
    let work = crate::computer::task::run(
        task,
        &session.state.latest,
        &session.provider,
        model,
        suggestion,
        question,
    );
    tokio::select! {
        biased;
        _=tokio::signal::ctrl_c()=> {
            exit.arm();
            eprintln!("  Desktop task stopped. Check the app for completed steps.");
        },
        result=work=>match result {
            Ok(Some(answer)) if totemcli::styled() => {
                let speaker = Speaker::new(session, model);
                let title = speaker.heading("", None, totemcli::columns().saturating_sub(4));
                println!("\n  {title}");
                if let Err(e) = reply::block(&clean(&answer)) {
                    eprintln!("  ! {e}");
                }
            }
            Ok(Some(answer)) => println!("\n  {}", clean(&answer)),
            Ok(None) => {}
            Err(e) => eprintln!("  ! {}", clean(&format!("{e:#}"))),
        }
    }
}

// Only the next typed answer to our own question can be a bare yes/no.
// After discussing a patch, require an explicit reference to the edit.
fn edit_answer(line: &str, just_asked: bool) -> Option<&'static str> {
    match line
        .trim_end_matches(['.', '!'])
        .to_ascii_lowercase()
        .as_str()
    {
        "y" | "yes" if just_asked => Some("/apply"),
        "n" | "no" if just_asked => Some("/discard"),
        "apply it"
        | "apply the change"
        | "apply the changes"
        | "yes apply it"
        | "yes, apply it"
        | "looks good, apply it"
        | "go ahead and apply it" => Some("/apply"),
        "discard it" | "discard the change" | "discard the changes" | "no, discard it" => {
            Some("/discard")
        }
        "show the diff" | "show me the diff" => Some("/diff"),
        _ => None,
    }
}

pub async fn run(session: Session, warning: Option<String>) -> Result<()> {
    #[cfg(unix)]
    {
        use nix::sys::{
            pthread::{Pthread, pthread_kill, pthread_self},
            signal::Signal,
            termios::{FlushArg, SetArg, Termios, tcflush, tcgetattr, tcsetattr},
        };
        use std::sync::mpsc::{self, RecvTimeoutError::Timeout};

        fn restore(original: &Termios) {
            // Don't let partial input from a hidden prompt reach the shell.
            let _ = tcsetattr(std::io::stdin(), SetArg::TCSANOW, original);
            let _ = tcflush(std::io::stdin(), FlushArg::TCIFLUSH);
            let _ = rustix::io::write(std::io::stdout(), b"\x1b[?2004l\x1b[?2026l\x1b[?25h");
        }

        // Subscribe before readline can disable echo. A newly spawned watcher
        // may not run until after the first prompt is already visible.
        let tty = tcgetattr(std::io::stdin())?;
        let original = tty.clone();
        let shutdown = crate::listen_for_shutdown()?;
        // Readline temporarily handles SIGINT itself. Keep an interrupt
        // listener installed across the gaps between prompts.
        let _interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
        let main_thread = pthread_self() as usize;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (finished, exit) = mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("totem-signals".into())
            .spawn(move || {
                if crate::run_async(shutdown).is_ok() {
                    STOPPING.store(true, Ordering::Relaxed);
                    if tx.send(()).is_err() {
                        return;
                    }
                    // The first wake-up may arrive between drawing the question
                    // and blocking for input. Retry only on this CLI's main thread.
                    for attempt in 0..20 {
                        if exit.recv_timeout(Duration::from_millis(50)) != Err(Timeout) {
                            return;
                        }
                        if attempt > 0 {
                            // A terminal that stopped reading can block readline's
                            // TCSADRAIN. Release queued output only on shutdown.
                            let _ = tcflush(std::io::stdin(), FlushArg::TCOFLUSH);
                        }
                        let _ = pthread_kill(main_thread as Pthread, Signal::SIGINT);
                    }
                    // A blocked device or a non-readline input may not wake.
                    restore(&tty);
                    std::process::exit(1);
                }
            })?;
        let result = tokio::select! {
            biased;
            _ = rx => Ok(()),
            result = Box::pin(conversation(session, warning)) => result,
        };
        drop(finished);
        // A normal /quit still gives a completed worker its cleanup grace.
        if stopping() {
            restore(&original);
            anyhow::bail!("Stopped locally.");
        }
        result
    }
    #[cfg(not(unix))]
    conversation(session, warning).await
}

async fn conversation(mut session: Session, warning: Option<String>) -> Result<()> {
    session.interactive = true;
    if let Some(mode) = env::var_os("TOTEMCLI_PERMISSIONS") {
        session.state.settings.ask_edits = match mode.to_str() {
            Some("ask") => true,
            Some("auto") => false,
            _ => anyhow::bail!("Set TOTEMCLI_PERMISSIONS to ask or auto."),
        };
    }
    session.load_memory();
    let decorated = totemcli::styled() && totemcli::columns() >= 32;
    let updates = update::Updates::start();
    let logo = session.welcome(decorated, warning, updates.clone());
    let draft = images::Draft::default();
    let mut editor = editor(&session, &draft, logo, decorated)?;
    // On Unix this handle makes rustyline wait on its signal pipe as well as
    // stdin. A resize can arrive on another thread or during a redraw, when
    // there is no blocking terminal read for SIGWINCH to interrupt.
    #[cfg(unix)]
    let _editor_events = match decorated.then(|| editor.create_external_printer()) {
        Some(Ok(events)) => Some(events),
        None | Some(Err(ReadlineError::Errno(nix::errno::Errno::ENOTTY))) => None,
        Some(Err(err)) => return Err(err.into()),
    };
    let exit = editor.helper().unwrap().exit.clone();
    let permissions = editor.helper().unwrap().permissions.clone();
    let arrows = [KeyCode::Up, KeyCode::Down];
    let bind_palette = |editor: &mut Editor<Shortcuts, MemHistory>| {
        let palette = editor.helper().unwrap().palette.clone();
        for key in arrows {
            editor.bind_sequence(
                KeyEvent(key, Modifiers::NONE),
                EventHandler::Conditional(Box::new(palette.clone())),
            );
        }
    };
    bind_palette(&mut editor);
    let mut initial = String::new();
    let mut confirming_edit = false;
    let mut desktop = crate::computer::Desktop::default();
    // A nested approval or connection prompt can receive the wake-up signal.
    // Unwind its session instead of blocking again in the outer editor.
    while !stopping() {
        let prompt = if decorated {
            let helper = editor.helper_mut().unwrap();
            helper.follow_up = !session.state.history.is_empty()
                || session.last_applied.is_some()
                || session.state.proposal.is_some()
                || session.state.review_paused();
            helper.status = session.summary(helper.follow_up);
            // Menu and file-drop erasures must reach the terminal before
            // rustyline paints the next prompt through its own writer.
            std::io::Write::flush(&mut std::io::stdout())?;
            "\n  ❯ "
        } else {
            "  ❯ "
        };
        editor.helper().unwrap().palette.reset();
        let mut raw = match editor.readline_with_initial(prompt, (&initial, "")) {
            Ok(line) if !stopping() => line,
            Ok(_) | Err(ReadlineError::Eof | ReadlineError::Interrupted) => {
                editor.helper().unwrap().logo.close();
                break;
            }
            Err(err) => return Err(err.into()),
        };
        exit.disarm();
        session.sync_permissions(&permissions)?;
        if let Some(c) = draft.take_prefix() {
            raw.insert(0, c);
        }
        let pasted = draft.take_paste();
        let just_asked = std::mem::take(&mut confirming_edit);
        let mut from_menu = false;
        let helper = editor.helper_mut().unwrap();
        // Very small terminals have no guide and skip the final editor repaint.
        if !helper.logo.docked() && !raw.trim().is_empty() {
            helper.logo.finish();
        }
        let departure = helper.logo.departure(
            !session.state.settings.agent.is_empty() || raw.trim_start().starts_with('@'),
        );
        helper.just_selected = false;
        let choice = helper.palette.choice(&raw);
        if let Some(picker) = &helper.picker {
            if picker.cancelled() {
                raw = picker.items.len().to_string();
            } else if raw.is_empty() {
                raw = (picker.current() + 1).to_string();
            }
            if raw.bytes().all(|c| c.is_ascii_digit()) {
                let n = raw.parse::<usize>().unwrap_or(0);
                let Some((_, action)) = n.checked_sub(1).and_then(|i| picker.items.get(i)) else {
                    eprintln!("  Choose a listed number.");
                    continue;
                };
                print!("\x1b[1A\r\x1b[2K");
                raw.clone_from(action);
                helper.just_selected = raw.starts_with("/model ");
                from_menu = true;
            }
            helper.picker = None;
            editor.bind_sequence(
                KeyEvent(KeyCode::Esc, Modifiers::NONE),
                EventHandler::Conditional(Box::new(draft.clone())),
            );
            bind_palette(&mut editor);
            if from_menu && raw.starts_with("/model ") && raw.ends_with(' ') {
                initial = raw;
                continue;
            }
        }
        if let Some(command) = choice
            && raw != command
        {
            // Never run an incomplete mutation or exit on a partial match.
            if !matches!(
                command,
                "/mcp"
                    | "/connect"
                    | "/pool"
                    | "/model"
                    | "/agent"
                    | "/agents"
                    | "/jobs"
                    | "/settings"
                    | "/permissions"
                    | "/help"
                    | "/tools"
                    | "/summon"
                    | "/status"
            ) {
                initial = format!("{command} ");
                continue;
            }
            raw = command.into();
            from_menu = true;
        }
        initial.clear();
        if session.state.proposal.is_some()
            || session.state.review_paused()
            || session.last_applied.is_some()
        {
            let answer = edit_answer(raw.trim(), just_asked);
            if pasted && (answer.is_some() || matches!(raw.trim(), "/apply" | "/discard")) {
                println!("  Pasted reply · Enter to confirm or Esc Esc to clear");
                initial = raw;
                confirming_edit = just_asked;
                continue;
            }
            if let Some(command) = answer {
                raw = command.into();
            }
        }
        let attachments = match draft.take(&mut raw) {
            Ok(images) => images,
            Err(e) => {
                eprintln!("  ! {e}");
                continue;
            }
        };
        if pasted && summon::pasted_request(raw.trim(), session.auto_review) {
            // Keep it in the editor. Only a separate submit can authorize a
            // pasted instruction that changes access, edits files or calls workers.
            if raw.trim().starts_with("/permissions") {
                println!("  Pasted permission change · Enter to confirm or Esc Esc to clear.");
            } else if crate::summon::discussion_path(raw.trim()).is_some() {
                println!("  Include this file? Enter to send or Esc Esc to clear.");
            } else {
                println!(
                    "  Pasted agent request · nothing sent. Enter to run or Esc Esc to clear."
                );
            }
            for image in attachments {
                initial.push_str(&draft.add(image.bytes)?);
            }
            initial.push_str(&raw);
            continue;
        }
        if decorated && attachments.is_empty() {
            match raw.trim() {
                "?" | "/" => raw = "/help".into(),
                "@" => raw = "/agents".into(),
                _ => {}
            }
        }
        let line = raw.trim();
        let (action, arg) = split(line);
        if decorated
            && attachments.is_empty()
            && let Some(picker) = session.menu(line)
        {
            session.choices.clear();
            let palette = editor.helper().unwrap().palette.clone();
            for key in arrows {
                editor.bind_sequence(
                    KeyEvent(key, Modifiers::NONE),
                    EventHandler::Conditional(Box::new(
                        picker.arrow(key == KeyCode::Down, palette.clone()),
                    )),
                );
            }
            // Escape selects the local Back entry, even if a number was typed.
            editor.bind_sequence(
                KeyEvent(KeyCode::Esc, Modifiers::NONE),
                EventHandler::Conditional(Box::new(picker.cancel())),
            );
            editor.helper_mut().unwrap().picker = Some(picker);
            continue;
        }
        if action == "/permissions" {
            if !attachments.is_empty() {
                eprintln!("  Image discarded · change permissions separately.");
                continue;
            }
            match arg {
                "ask" => permissions.set(true),
                "auto" => permissions.set(false),
                "" => {}
                _ => {
                    println!("  Use /permissions ask or /permissions auto.");
                    continue;
                }
            }
            session.sync_permissions(&permissions)?;
            editor.helper().unwrap().last_mode.set(permissions.ask());
            println!(
                "  {}  ·  /permissions auto or ask  ·  /default to save",
                edit_label(permissions.ask())
            );
            continue;
        }
        if action == "/update" {
            if !arg.is_empty() || !attachments.is_empty() {
                println!("  Use /update on its own. Nothing sent.");
                continue;
            }
            updates.show();
            continue;
        }
        if action == "/summon" && arg.is_empty() && attachments.is_empty() {
            println!("  Two workers by default · builder and reviewer on your selected model");
            println!("  Name up to four workers · /summon @codex @claude review this change");
            println!("  Split work · /summon @codex plan the fix | @claude design the tests");
            println!("  /jobs shows assignments and results · /stop 2 stops one worker");
            initial = "/summon ".into();
            continue;
        }
        if matches!(action, "/mcp" | "/tools") {
            if !attachments.is_empty() {
                eprintln!("  Image discarded · use a separate message for MCP commands.");
                continue;
            }
            session.choices.clear();
            // Poll Ctrl+C before the command can block for approval or announce a
            // running tool. A signal sent at that boundary must have a listener.
            tokio::select! {
                biased;
                _=tokio::signal::ctrl_c()=> {
                    exit.arm();
                    eprintln!("  Interrupted locally. Remote execution may continue.");
                },
                result=session.mcp_command(action,arg)=>match result {
                    Err(e)=>eprintln!("  ! {}",clean(&format!("{e:#}"))),
                    Ok(()) if from_menu && action=="/tools" && !arg.is_empty()=>{
                        initial=format!("/mcp call {arg} ");
                    }
                    Ok(())=>{}
                }
            }
            continue;
        }
        if matches!(action, "/connect" | "/disconnect" | "/pool") {
            if !attachments.is_empty() {
                eprintln!("  Image discarded · connect without attachments.");
                continue;
            }
            if action == "/pool" && matches!(arg, "" | "list") {
                if let Err(e) = session.manage_pool(arg).await {
                    eprintln!("  ! {}", clean(&format!("{e:#}")));
                }
                continue;
            }
            let outcome = if action == "/pool" {
                tokio::select! {
                    biased;
                    _=tokio::signal::ctrl_c()=>Err(anyhow::anyhow!("Connection cancelled.")),
                    outcome=session.manage_pool(arg)=>outcome,
                }
            } else if action == "/connect" {
                tokio::select! {
                    biased;
                    _=tokio::signal::ctrl_c()=>Err(anyhow::anyhow!("Connection cancelled.")),
                    outcome=session.connect(arg)=>outcome,
                }
            } else {
                session.disconnect(arg)
            };
            match outcome {
                Ok(()) => {
                    editor.helper_mut().unwrap().agents = agent_hints(&session);
                    session.choices.clear();
                    session.mcp = None;
                    desktop = crate::computer::Desktop::default();
                    editor.clear_history()?;
                    session.checkpoint("idle")?;
                }
                Err(e) => eprintln!("  ! {}", clean(&format!("{e:#}"))),
            }
            continue;
        }
        if let Some(task) = crate::computer::task::request(line) {
            if !attachments.is_empty() {
                eprintln!("  Image discarded · start a computer task without attachments.");
                continue;
            }
            desktop = crate::computer::Desktop::default();
            session.choices.clear();
            run_desktop(&session, &exit, task, &session.state.model, None).await;
            continue;
        }
        if action == "/computer" && attachments.is_empty() {
            tokio::select! {
                biased;
                _=tokio::signal::ctrl_c()=> {
                    exit.arm();
                    eprintln!("  Desktop request interrupted.");
                },
                outcome=desktop.command(arg,&session.provider,&session.state.model,&draft)=>match outcome {
                    Ok(label)=>initial=label,
                    Err(e)=>eprintln!("  ! {}",clean(&format!("{e:#}"))),
                }
            }
            continue;
        }
        if matches!(
            action,
            "/clear" | "/close" | "/model" | "/switch" | "/agent"
        ) {
            desktop = crate::computer::Desktop::default();
        }
        let dropped = images::dropped(line);
        if attachments.is_empty() && (dropped.is_some() || matches!(action, "/image" | "/paste")) {
            if decorated && dropped.is_some() {
                // Replace the whole dropped path (including wrapped rows) in place.
                use unicode_width::UnicodeWidthStr;
                let rows = 2 + (4 + raw.width()) / totemcli::columns().max(1);
                print!("\x1b[{rows}A\r\x1b[J");
            }
            let path = dropped.or_else(|| {
                (action == "/image")
                    .then(|| arg.trim_matches(['\'', '"']).replace("\\ ", " ").into())
            });
            match draft.attach(path.as_deref()) {
                Ok(label) => initial = label,
                Err(e) => eprintln!("  ! {e}"),
            }
            continue;
        }
        if !attachments.is_empty()
            && (line.is_empty()
                || action.starts_with('/')
                    && !matches!(action, "/edit" | "/solve" | "/fix" | "/trace")
                || !session.state.team.is_empty() && matches!(action, "/solve" | "/fix"))
        {
            eprintln!(
                "  Image discarded · add a message for a single worker before pressing Enter."
            );
            continue;
        }
        if line.is_empty() {
            continue;
        }
        if matches!(line, "/quit" | "/exit") {
            break;
        }
        let numeric;
        let menu_choice = attachments.is_empty()
            && !session.choices.is_empty()
            && line.bytes().all(|b| b.is_ascii_digit());
        let line = if menu_choice {
            numeric = format!("/model {line}");
            &numeric
        } else {
            if !line.starts_with("/model") {
                session.choices.clear();
            }
            line
        };
        let (action, arg) = split(line);
        let clear_history = matches!(action, "/clear" | "/close" | "/forget" | "/replace")
            || action == "/memory" && matches!(arg, "clear" | "off" | "reload")
            || action == "/goal" && arg == "clear";
        let remember = !clear_history
            && session.mcp.is_none()
            && !matches!(action, "/apply" | "/discard" | "/default" | "/recover")
            && raw.len() <= 32_000
            && attachments.is_empty()
            && !menu_choice
            && !from_menu;
        let address = match summon::address(line) {
            summon::Intent::Chat => None,
            summon::Intent::Direct(request) => Some(request),
            summon::Intent::Clarify => {
                println!("  Choose an agent with @name or /agents · nothing sent.");
                for image in attachments {
                    initial.push_str(&draft.add(image.bytes)?);
                }
                continue;
            }
        };
        let mut target = String::new();
        if let Some(request) = &address {
            target = match session.recipient(request) {
                Ok(pin) => pin,
                Err(err) => {
                    eprintln!("  ! {}", clean(&err.to_string()));
                    continue;
                }
            };
            if !request.once {
                desktop = crate::computer::Desktop::default();
                if request.task.is_empty() {
                    session.checkpoint("idle")?;
                    for image in attachments {
                        initial.push_str(&draft.add(image.bytes)?);
                    }
                    continue;
                }
            }
        }
        // Journal before a worker request or write. Local settings only need
        // one durable save, and read-only commands never touch the journal.
        let turn = !action.starts_with('/')
            || matches!(
                action,
                "/edit" | "/solve" | "/apply" | "/fix" | "/summon" | "/swarm"
            )
            || (action == "/trace" && !arg.is_empty());
        let settings = matches!(
            action,
            "/open"
                | "/add"
                | "/switch"
                | "/default"
                | "/agent"
                | "/backup"
                | "/context"
                | "/compact"
                | "/project"
                | "/create"
                | "/pytest"
                | "/test"
                | "/with"
                | "/guard"
                | "/pick"
                | "/goal"
                | "/decision"
                | "/remember"
                | "/replace"
                | "/forget"
                | "/fallback"
                | "/team"
                | "/race"
                | "/clear"
                | "/close"
                | "/discard"
        ) || (action == "/memory" && !arg.is_empty())
            || (action == "/model" && !arg.is_empty())
            || (action == "/recover" && arg == "finish");
        if turn {
            session.checkpoint(if action == "/apply" { "apply" } else { "turn" })?;
        }
        let waiting = !line.starts_with('/')
            || matches!(
                action,
                "/edit"
                    | "/summon"
                    | "/swarm"
                    | "/route"
                    | "/solve"
                    | "/check"
                    | "/find"
                    | "/fix"
                    | "/plan"
                    | "/project"
                    | "/trace"
            );
        if waiting && !decorated {
            eprintln!("  · working   Ctrl+C to stop");
        }
        session.images = attachments;
        let desktop_model = desktop.attached().then(|| session.state.model.clone());
        let departure =
            departure.filter(|_| !action.starts_with('/') || matches!(action, "/edit" | "/summon"));
        let had_proposal = session.state.proposal.is_some();
        // A newly granted permission is never retroactive. In particular
        // /diff, /pick, a resumed review and model replies cannot authorize a write.
        let auto_revision = permissions.auto_revision();
        let allow_edit = turn
            && !had_proposal
            && !session.state.review_paused()
            && auto_revision.is_some()
            && !pasted;
        let outcome = {
            #[cfg(unix)]
            let dock = (waiting && decorated && session.mcp.is_none()).then(|| {
                let label = if target.is_empty() {
                    session.summary(true)
                } else {
                    format!("{target}  ·  this reply")
                };
                (session.jobs.clone(), label)
            });
            let work = motion::during_send(
                departure,
                Box::pin(async {
                    if let Some(request) = address {
                        // The task is data. Never parse a second command or
                        // delegation from inside a single-recipient instruction.
                        session
                            .ask_target(&target, request.task, false, false, false)
                            .await
                    } else {
                        session.command(line).await
                    }
                }),
            );
            #[cfg(unix)]
            let work = async {
                if let Some((jobs, label)) = dock {
                    live::during(&jobs, &label, Some(&permissions), work).await
                } else {
                    work.await
                }
            };
            tokio::select! {
                biased;
                _=tokio::signal::ctrl_c()=> None,
                result=work=>Some(result),
            }
        };
        if outcome.is_none() {
            exit.arm();
            eprintln!("\n  Interrupted locally. Remote execution may continue.");
        }
        session.images.clear();
        initial = session.jobs.take_draft();
        if desktop_model.is_some_and(|model| model != session.state.model) {
            desktop = crate::computer::Desktop::default();
            eprintln!("  Model changed · desktop detached. Use /computer use APP to reconnect.");
        }
        if session.state.proposal.is_some() || session.state.review_paused() {
            session.last_applied = None;
        }
        let switched = session.state.settings.ask_edits != permissions.ask();
        session.state.settings.ask_edits = permissions.ask();
        if !stopping()
            && allow_edit
            && permissions.auto_revision() == auto_revision
            && matches!(outcome, Some(Ok(None)))
            && let Some(patch) = &session.state.proposal
            && !summon::declines_edit(line)
        {
            if patch.checked.is_empty()
                && (!session.state.inputs.is_empty() || !session.state.guards.is_empty())
            {
                println!("  Selected checks haven't run · /check pending to test before writing.");
            } else {
                if patch.baseline_passed {
                    println!("  Existing checks passed before this change too.");
                }
                session.checkpoint("apply")?;
                if let Err(err) = session.apply_proposal() {
                    eprintln!(
                        "  ! {} · /diff to inspect or /discard",
                        clean(&format!("{err:#}"))
                    );
                }
            }
        }
        if turn
            || switched
            || (action == "/check" && arg == "pending")
            || (settings && matches!(outcome, Some(Ok(_))))
        {
            session.checkpoint("idle")?;
        }
        if let Some(Ok(Some(call))) = &outcome {
            desktop = crate::computer::Desktop::default();
            run_desktop(&session, &exit, &call.task, &call.model, Some(call)).await;
            continue;
        }
        if matches!(&outcome, Some(Err(error)) if error.is::<crate::summon::MissingTask>()) {
            println!("  What should the agents work on?");
            initial = format!("{line} ");
            continue;
        }
        updates.announce(decorated);
        if clear_history && matches!(&outcome, Some(Ok(_))) {
            editor.clear_history()?;
            session.jobs.clear();
        }
        if remember {
            editor.add_history_entry(raw.as_str())?;
        }
        match outcome {
            Some(Err(err)) => eprintln!("  ! {}", clean(&format!("{err:#}"))),
            Some(Ok(None))
                if session.state.proposal.is_some() && (!had_proposal || action == "/diff") =>
            {
                let patch = session.state.proposal.as_ref().unwrap();
                if patch.checked.is_empty() {
                    println!("  Untested change");
                } else if patch.baseline_passed {
                    println!(
                        "  Existing tests also passed before this change. Check the new behavior."
                    );
                }
                if initial.is_empty() {
                    println!("  Apply this change?  [y] Yes  [n] No");
                    confirming_edit = true;
                } else {
                    println!("  Change ready · ask a question or say “apply it”");
                }
            }
            _ => {}
        }
    }
    println!();
    Ok(())
}

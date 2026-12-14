//! Interactive-only state. Scripts never see menus, prompts or history.
mod composer;
use crate::{HELP, Session, images, native::Adapter, provider::clean, split};
use anyhow::{Result, ensure};
use rustyline::{
    ColorMode, Config, Context, Editor, EventHandler, Helper, KeyCode, KeyEvent, Modifiers,
    completion::Completer, error::ReadlineError, history::MemHistory, validate::Validator,
};
use std::{
    env,
    time::{Duration, Instant},
};

struct Shortcuts {
    words: Vec<String>,
    root: std::path::PathBuf,
    decorated: bool,
    picker: Option<composer::Picker>,
    status: String,
    just_selected: bool,
}
impl Helper for Shortcuts {}
impl rustyline::highlight::Highlighter for Shortcuts {}
impl Validator for Shortcuts {}

impl Completer for Shortcuts {
    type Candidate = String;
    fn complete(
        &self,
        line: &str,
        pos: usize,
        _: &Context<'_>,
    ) -> rustyline::Result<(usize, Vec<String>)> {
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
            Some(("/edit" | "/solve" | "/plan" | "/fix", rest)) if rest.starts_with('@') => {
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
        if let Some(name) = word.strip_prefix('@') {
            matches.extend(
                crate::provider::direct_agents()
                    .iter()
                    .filter(|a| a.id.starts_with(name))
                    .map(|a| format!("@{}", a.id)),
            );
        }
        Ok((start, matches))
    }
}

fn editor(
    session: &Session,
    draft: &images::Draft,
    decorated: bool,
) -> Result<Editor<Shortcuts, MemHistory>> {
    let mut words: Vec<_> = HELP
        .lines()
        .filter_map(|line| {
            let first = line.split_whitespace().next()?;
            first.starts_with('/').then(|| first.to_string())
        })
        .collect();
    words.push("@auto".into());
    words.extend(session.profiles.iter().map(|p| format!("@{}", p.id)));
    let config = Config::builder()
        .color_mode(if decorated {
            ColorMode::Enabled
        } else {
            ColorMode::Disabled
        })
        .history_ignore_space(true)
        .max_history_size(100)?
        .build();
    let mut editor = Editor::with_config(config)?;
    // In Unix Emacs mode rustyline decodes ESC ESC as a single Esc event.
    editor.bind_sequence(
        KeyEvent(KeyCode::Esc, Modifiers::NONE),
        EventHandler::Conditional(Box::new(images::Key::Clear(draft.clone()))),
    );
    editor.bind_sequence(
        KeyEvent::ctrl('V'),
        EventHandler::Conditional(Box::new(images::Key::Paste(draft.clone()))),
    );
    editor.set_helper(Some(Shortcuts {
        words,
        root: session.root.clone(),
        decorated,
        picker: None,
        status: String::new(),
        just_selected: false,
    }));
    Ok(editor)
}

impl Session {
    pub fn agent_label(&self) -> &str {
        if self.state.settings.agent.is_empty() {
            "solo"
        } else {
            &self.state.settings.agent
        }
    }

    fn model_label(&self) -> &str {
        let model = self.state.model.as_str();
        match Adapter::from_model(model) {
            Some(adapter) if model == adapter.id() => adapter.label(),
            _ => model,
        }
    }

    fn summary(&self) -> String {
        if self.state.model.is_empty() {
            return String::new();
        }
        format!(
            "{}  ·  {}  ·  {}",
            clean(self.model_label()),
            clean(self.agent_label()),
            self.state.settings.window.name(),
        )
    }

    fn welcome(&mut self, decorated: bool) -> composer::Picker {
        let columns = totemcli::columns();
        let project = env::var_os("HOME")
            .and_then(|home| self.root.strip_prefix(home).ok())
            .map(|path| std::path::Path::new("~").join(path))
            .unwrap_or_else(|| {
                self.root
                    .file_name()
                    .unwrap_or(self.root.as_os_str())
                    .into()
            });
        print!(
            "{}",
            totemcli::header(columns, &clean(&project.to_string_lossy()), decorated)
        );
        let mut picker = composer::Picker::default();
        if self.state.model.is_empty() {
            if decorated {
                picker.labels = self.local_choices();
                if !picker.labels.is_empty() {
                    picker.labels.push("Browse server models");
                }
            } else {
                println!("  /model  choose a model");
                self.show_local_choices();
                if !self.choices.is_empty() {
                    println!("  Type 1 to select the first model");
                }
            }
        } else if !decorated {
            println!("  {}", self.summary());
        }
        if self.provider.uses_tunnel() {
            println!("  AWS router on demand");
        } else if self.provider.router.is_some() {
            println!("  External router configured");
        }
        if !self.state.history.is_empty() {
            println!(
                "  Resumed · {} turns in context",
                self.state.history.len() / 2
            );
        }
        if let Some(file) = &self.state.file {
            println!("  file · {}", clean(file));
        }
        self.selection();
        if !decorated {
            println!("  /help  commands    Ctrl+C  exit");
        }
        println!();
        picker
    }

    pub fn status(&self) {
        let name = self
            .root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(".");
        let model = &self.state.model;
        let mode = if self.state.team.is_empty() {
            "solo"
        } else if self.state.race {
            "race"
        } else {
            "pair"
        };
        let provider = match Adapter::from_model(model) {
            Some(cli) => cli.label(),
            None => self.provider.base.as_str(),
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
        println!(
            "  Agent · {} · {} context",
            self.agent_label(),
            self.state.settings.window.name()
        );
        if self.provider.uses_tunnel() {
            println!("  AWS router on demand · /route or @auto connects");
        } else if self.provider.router.is_some() {
            println!("  External router configured for @auto");
        }
        self.selection();
    }
    fn selection(&self) {
        if !self.state.settings.backup.is_empty() {
            println!("  On limit → {}", clean(&self.state.settings.backup));
        }
        for path in &self.state.added {
            println!("  editable · {}", clean(path));
        }
        for path in &self.state.created {
            println!("  new file · {} · not yet written", clean(path));
        }
        if let Some((test, extra)) = self.state.inputs.split_first() {
            let runner = if self.state.pytest { "pytest" } else { "test" };
            println!("  {runner} · {}", clean(test));
            for path in extra {
                println!("  with · {}", clean(path));
            }
        }
        if !self.state.team.is_empty() {
            println!("  solve team · {}", self.state.team.join(", "));
        }
        if !self.state.goal.is_empty() {
            println!("  Session goal retained · /memory to inspect · /goal clear to forget");
        }
        if self.state.fallback_solo {
            println!("  @auto abstention · direct solo fallback enabled");
        }
        for path in &self.state.guards {
            println!("  local guard · {}", clean(path));
        }
        if let Some(patch) = &self.state.proposal {
            let status = if patch.check_failed {
                "test failed or incomplete"
            } else if patch.checked.is_empty() {
                "untested"
            } else {
                "test passed"
            };
            println!("  Pending edit · {status} · /diff to review · /discard to drop");
        }
    }

    // Listing local commands must not execute them or contact a provider.
    fn local_choices(&mut self) -> Vec<&'static str> {
        self.choices.clear();
        let mut labels = Vec::new();
        for adapter in Adapter::ALL {
            if adapter.executable().is_some() {
                self.choices.push(adapter.id().into());
                labels.push(adapter.label());
            }
        }
        labels
    }

    fn show_local_choices(&mut self) {
        for (i, label) in self.local_choices().iter().enumerate() {
            println!("  {}  {label}", i + 1);
        }
    }

    pub async fn list_models(&mut self) {
        self.show_local_choices();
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
        let name = if let Ok(n) = arg.parse::<usize>()
            && !self.choices.is_empty()
        {
            n.checked_sub(1)
                .and_then(|index| self.choices.get(index))
                .ok_or_else(|| anyhow::anyhow!("Choose a listed number or use /model NAME."))?
        } else {
            arg
        };
        ensure!(
            !name.is_empty() && !name.chars().any(char::is_control),
            "Use /model NAME"
        );
        if self.state.model != name {
            if !self.state.history.is_empty() {
                println!("  Model changed · cleared earlier chat.");
            }
            self.state.forget();
            self.state.model = name.to_owned();
            self.state.settings.agent.clear();
            self.state.settings.backup.clear();
        }
        self.choices.clear();
        if !totemcli::styled() || totemcli::columns() < 32 {
            println!("  ✓ {}    /default to remember", clean(self.model_label()));
        }
        Ok(())
    }
}

pub async fn run(mut session: Session) -> Result<()> {
    session.interactive = true;
    let decorated = totemcli::styled() && totemcli::columns() >= 32;
    let picker = session.welcome(decorated);
    if crate::workspace::recovery::pending(&session.root) {
        println!("  Interrupted multi-file write · /recover to inspect · no changes replayed");
    }
    let draft = images::Draft::default();
    let mut editor = editor(&session, &draft, decorated)?;
    let arrows = [KeyCode::Up, KeyCode::Down];
    if !picker.labels.is_empty() {
        for key in arrows {
            editor.bind_sequence(
                KeyEvent(key, Modifiers::NONE),
                EventHandler::Conditional(Box::new(picker.arrow(key == KeyCode::Down))),
            );
        }
        editor.helper_mut().unwrap().picker = Some(picker);
    }
    let mut initial = String::new();
    let mut desktop = crate::computer::Desktop::default();
    loop {
        if decorated {
            let status = session.summary();
            if !status.is_empty() {
                println!("\x1b[2m{}\x1b[0m", totemcli::rule(totemcli::columns()));
            }
            editor.helper_mut().unwrap().status = status;
        }
        let mut raw = match editor.readline_with_initial("  ❯ ", (&initial, "")) {
            Ok(line) => line,
            Err(ReadlineError::Eof | ReadlineError::Interrupted) => break,
            Err(err) => return Err(err.into()),
        };
        let helper = editor.helper_mut().unwrap();
        helper.just_selected = false;
        if let Some(picker) = &helper.picker {
            if raw.is_empty() {
                raw = (picker.current() + 1).to_string();
            }
            if raw.bytes().all(|c| c.is_ascii_digit()) {
                let n = raw.parse::<usize>().unwrap_or(0);
                if !(1..=picker.labels.len()).contains(&n) {
                    eprintln!("  Choose a listed number or use /model NAME.");
                    continue;
                }
                print!("\x1b[1A\r\x1b[2K");
                if n == picker.labels.len() {
                    raw = "/model".to_owned();
                } else {
                    helper.just_selected = true;
                }
            }
            helper.picker = None;
            for key in arrows {
                editor.unbind_sequence(KeyEvent(key, Modifiers::NONE));
            }
        }
        initial.clear();
        let attachments = match draft.take(&mut raw) {
            Ok(images) => images,
            Err(e) => {
                eprintln!("  ! {e}");
                continue;
            }
        };
        let line = raw.trim();
        let (action, arg) = split(line);
        if action == "/computer" && attachments.is_empty() {
            tokio::select! {
                _=tokio::signal::ctrl_c()=>eprintln!("  Desktop request interrupted."),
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
        if matches!(action, "/image" | "/paste") && attachments.is_empty() {
            let path = arg.trim_matches(['\'', '"']).replace("\\ ", " ");
            match draft.attach((action == "/image").then(|| std::path::Path::new(&path))) {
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
        if matches!(action, "/clear" | "/close" | "/forget" | "/replace")
            || action == "/goal" && arg == "clear"
        {
            editor.clear_history()?;
        } else if !matches!(action, "/apply" | "/discard" | "/default" | "/recover")
            && raw.len() <= 32_000
            && attachments.is_empty()
            && !menu_choice
        {
            editor.add_history_entry(raw.as_str())?;
        }
        // Journal before a worker request or write. Local settings only need
        // one durable save, and read-only commands never touch the journal.
        let turn = !action.starts_with('/')
            || matches!(action, "/edit" | "/solve" | "/apply" | "/fix")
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
                | "/replace"
                | "/forget"
                | "/fallback"
                | "/team"
                | "/race"
                | "/clear"
                | "/close"
                | "/discard"
        ) || (action == "/model" && !arg.is_empty())
            || (action == "/recover" && arg == "finish");
        if turn {
            session.checkpoint(if action == "/apply" { "apply" } else { "turn" })?;
        }
        let waiting = !line.starts_with('/')
            || matches!(
                action,
                "/edit"
                    | "/route"
                    | "/solve"
                    | "/check"
                    | "/find"
                    | "/fix"
                    | "/plan"
                    | "/project"
                    | "/trace"
            );
        if waiting {
            eprintln!("  · working   Ctrl+C to stop");
        }
        let started = Instant::now();
        session.images = attachments;
        let outcome = tokio::select! {
            _=tokio::signal::ctrl_c()=> {
                eprintln!("\n  Interrupted locally. Remote execution may continue.");
                None
            },
            result=session.command(line)=>Some(result),
        };
        session.images.clear();
        if turn
            || (action == "/check" && arg == "pending")
            || (settings && matches!(outcome, Some(Ok(()))))
        {
            session.checkpoint("idle")?;
        }
        match outcome {
            Some(Err(err)) => eprintln!("  ! {}", clean(&format!("{err:#}"))),
            Some(Ok(())) if matches!(action, "/edit" | "/solve" | "/fix") => {
                if action == "/edit" && !session.state.inputs.is_empty() {
                    println!("  /check pending to test the proposed diff in isolation");
                }
                println!("  Review only · /apply to write · /discard to drop")
            }
            _ => {}
        }
        if waiting && started.elapsed() >= Duration::from_secs(1) {
            eprintln!("  {:.1}s elapsed", started.elapsed().as_secs_f32());
        }
    }
    println!();
    Ok(())
}

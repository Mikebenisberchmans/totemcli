//! Interactive-only state. Scripts never see menus, prompts or history.
use crate::{HELP, Session, images, native::Adapter, provider::clean, split};
use anyhow::{Result, ensure};
use rustyline::{
    ColorMode, Config, Context, Editor, EventHandler, Helper, KeyCode, KeyEvent, Modifiers,
    completion::Completer, error::ReadlineError, highlight::Highlighter, hint::Hinter,
    history::MemHistory, validate::Validator,
};
use std::{
    env,
    time::{Duration, Instant},
};

struct Shortcuts {
    words: Vec<String>,
    root: std::path::PathBuf,
}
impl Helper for Shortcuts {}
impl Highlighter for Shortcuts {}
impl Validator for Shortcuts {}
impl Hinter for Shortcuts {
    type Hint = String;
}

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

fn editor(session: &Session, draft: &images::Draft) -> Result<Editor<Shortcuts, MemHistory>> {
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
        .color_mode(ColorMode::Disabled)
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

    fn welcome(&mut self, plain: bool) {
        let columns = totemcli::columns();
        let project = self
            .root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(".");
        let model = match self.state.model.as_str() {
            "" => "choose a model",
            "codex" => "Codex CLI",
            "cli:claude" => "Claude Code",
            model => model,
        };
        let mut agent = self.agent_label().to_owned();
        if self.provider.uses_tunnel() {
            agent.push_str(" · AWS on demand");
        } else if self.provider.router.is_some() {
            agent.push_str(" · external router");
        }
        let context = format!(
            "{} · {} turns",
            self.state.settings.window.name(),
            self.state.history.len() / 2
        );
        if plain {
            println!(
                "  TotemCLI · {} · {} · {}",
                clean(project),
                clean(model),
                clean(&agent)
            );
        } else {
            print!(
                "{}",
                totemcli::header(
                    columns,
                    &clean(project),
                    &clean(model),
                    &clean(&agent),
                    &context
                )
            );
        }
        if let Some(file) = &self.state.file {
            println!("  file · {}", clean(file));
        }
        self.selection();
        if self.state.model.is_empty() {
            println!();
            self.local_choices();
            match self.choices.len() {
                0 => println!("  /model  choose a model    /help  commands"),
                1 => println!("  Type 1 to connect   /model for more   /help"),
                _ => println!("  Pick a number   /model for more   /help"),
            }
        } else if columns >= 58 {
            println!("\n  /open  file    /fix  repair    /help  commands");
        } else {
            println!("  /help  commands");
        }
        if columns >= 62 {
            println!("  Ctrl+V  image    Esc Esc  clear    Ctrl+C  exit");
        }
        println!();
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
    fn local_choices(&mut self) {
        self.choices.clear();
        for adapter in Adapter::ALL {
            if adapter.executable().is_some() {
                self.choices.push(adapter.id().into());
                println!("  {}  {}", self.choices.len(), adapter.label());
            }
        }
    }

    pub async fn list_models(&mut self) {
        self.local_choices();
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
        self.status();
        println!("  Ready · /open PATH to attach a file · /default to remember this model");
        Ok(())
    }
}

pub async fn run(mut session: Session) -> Result<()> {
    session.interactive = true;
    let plain = env::var("TERM").as_deref() == Ok("dumb");
    session.welcome(plain);
    if crate::workspace::recovery::pending(&session.root) {
        println!("  Interrupted multi-file write · /recover to inspect · no changes replayed");
    }
    let draft = images::Draft::default();
    let mut editor = editor(&session, &draft)?;
    let mut initial = String::new();
    let mut desktop = crate::computer::Desktop::default();
    loop {
        let mut raw = match editor.readline_with_initial("  ❯ ", (&initial, "")) {
            Ok(line) => line,
            Err(ReadlineError::Eof | ReadlineError::Interrupted) => break,
            Err(err) => return Err(err.into()),
        };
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

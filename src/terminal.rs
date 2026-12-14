//! Interactive-only state. Scripts never see menus, prompts or history.
use crate::{HELP, Session, native::Adapter, provider::clean, split};
use anyhow::{Result, ensure};
use rustyline::{
    ColorMode, Config, Context, Editor, Helper, completion::Completer, error::ReadlineError,
    highlight::Highlighter, hint::Hinter, history::MemHistory, validate::Validator,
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
            Some(("/open" | "/add" | "/test" | "/pytest" | "/with" | "/guard", rest))
                if pos == line.len() =>
            {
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

fn editor(session: &Session) -> Result<Editor<Shortcuts, MemHistory>> {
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
    editor.set_helper(Some(Shortcuts {
        words,
        root: session.root.clone(),
    }));
    Ok(editor)
}

impl Session {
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
        for path in &self.state.added {
            println!("  editable · {}", clean(path));
        }
        for path in &self.state.created {
            println!("  new file · {} · not yet written", clean(path));
        }
        if self.provider.uses_tunnel() {
            println!("  AWS router on demand · /route or @auto connects · solo works offline");
        } else if self.provider.router.is_some() {
            println!("  External router configured for @auto · regular prompts stay solo");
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
                println!(
                    "  {}  {} · /model {}",
                    self.choices.len(),
                    adapter.label(),
                    adapter.id()
                );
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
        }
        self.choices.clear();
        self.status();
        println!("  Ready · /open PATH to attach a file · /default to remember this model");
        Ok(())
    }
}

pub async fn run(mut session: Session) -> Result<()> {
    let plain = env::var("TERM").as_deref() == Ok("dumb");
    if !plain {
        print!("{}", totemcode::banner(totemcode::columns()));
    }
    session.status();
    if crate::workspace::recovery::pending(&session.root) {
        println!("  Interrupted multi-file write · /recover to inspect · no changes replayed");
    }
    if session.state.model.is_empty() {
        println!();
        session.local_choices();
        println!("  /model  Browse server models · /model NAME to choose directly");
        match session.choices.len() {
            0 => {}
            1 => println!("  Type 1 to use your existing CLI account. Calls may incur charges."),
            _ => println!(
                "  Type a number to use your existing CLI account. Calls may incur charges."
            ),
        }
    }
    let mut editor = editor(&session)?;
    if !plain {
        println!("  Tab to complete · ↑ history · Ctrl+C to cancel · /help\n");
    }
    loop {
        let raw = match editor.readline("  ❯ ") {
            Ok(line) => line,
            Err(ReadlineError::Eof) => break,
            Err(ReadlineError::Interrupted) => {
                println!("  Input cleared · /quit to exit");
                continue;
            }
            Err(err) => return Err(err.into()),
        };
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if matches!(line, "/quit" | "/exit") {
            break;
        }
        let numeric;
        let menu_choice = !session.choices.is_empty() && line.bytes().all(|b| b.is_ascii_digit());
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
        if matches!(action, "/clear" | "/close") || action == "/goal" && arg == "clear" {
            editor.clear_history()?;
        } else if !matches!(action, "/apply" | "/discard" | "/default" | "/recover")
            && raw.len() <= 32_000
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
                | "/project"
                | "/create"
                | "/pytest"
                | "/test"
                | "/with"
                | "/guard"
                | "/pick"
                | "/goal"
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
        let outcome = tokio::select! {
            _=tokio::signal::ctrl_c()=> {
                eprintln!("\n  Interrupted locally. Remote execution may continue.");
                None
            },
            result=session.command(line)=>Some(result),
        };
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

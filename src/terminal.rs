//! Interactive-only state. Scripts never see menus, prompts or history.
use crate::{HELP, Session, provider::clean, split};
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
            Some(("/open" | "/test" | "/with", rest)) if pos == line.len() => {
                return Ok((
                    pos - rest.len(),
                    crate::workspace::complete(&self.root, rest),
                ));
            }
            Some(("/edit" | "/solve", rest)) if rest.starts_with('@') => pos - rest.len(),
            _ => 0,
        };
        let word = &prefix[start..];
        let matches = self
            .words
            .iter()
            .filter(|s| !word.is_empty() && s.starts_with(word))
            .cloned()
            .collect();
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

fn installed(name: &str) -> bool {
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|dir| dir.is_absolute())
        .any(|dir| {
            let path = dir.join(name);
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
        let provider = if model == "codex" || model.starts_with("codex:") {
            "Codex CLI"
        } else {
            &self.provider.base
        };
        let model = if model.is_empty() {
            "choose a model"
        } else {
            model
        };
        println!("  {}  ·  {}  ·  {mode}", clean(name), clean(model));
        println!(
            "  {provider}  ·  {}",
            clean(self.state.file.as_deref().unwrap_or("no file attached"))
        );
        if self.provider.router.is_some() {
            println!("  External router configured for @auto · regular prompts stay solo");
        }
        if let Some((test, extra)) = self.state.inputs.split_first() {
            println!("  test · {}", clean(test));
            for path in extra {
                println!("  with · {}", clean(path));
            }
        }
        if !self.state.team.is_empty() {
            println!("  solve team · {}", self.state.team.join(", "));
        }
        if self.state.proposal.is_some() {
            println!("  Pending edit · /diff to review · /discard to drop");
        }
    }

    // Listing local commands must not execute them or contact a provider.
    fn local_choices(&mut self) {
        self.choices.clear();
        if installed("codex") {
            self.choices.push("codex".into());
            println!("  1  Codex CLI · uses your Codex account · /model codex");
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
                || name == "codex"
                || name.starts_with("codex:")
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
            self.state.history.clear();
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
    if session.state.model.is_empty() {
        println!();
        session.local_choices();
        println!("  /model  Browse server models · /model NAME to choose directly");
        if !session.choices.is_empty() {
            println!("  Type 1 to select Codex. No prompt is sent until you ask.");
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
        if matches!(action, "/clear" | "/close") {
            editor.clear_history()?;
        } else if !matches!(action, "/apply" | "/discard" | "/default")
            && raw.len() <= 32_000
            && !menu_choice
        {
            editor.add_history_entry(raw.as_str())?;
        }
        // Journal before a worker request or write. Local settings only need
        // one durable save, and read-only commands never touch the journal.
        let turn = !action.starts_with('/') || matches!(action, "/edit" | "/solve" | "/apply");
        let settings = matches!(
            action,
            "/open" | "/test" | "/with" | "/team" | "/race" | "/clear" | "/close" | "/discard"
        ) || (action == "/model" && !arg.is_empty());
        if turn {
            session.checkpoint(if action == "/apply" { "apply" } else { "turn" })?;
        }
        let waiting = !line.starts_with('/')
            || matches!(action, "/edit" | "/route" | "/solve" | "/check" | "/find");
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
        if turn || (settings && matches!(outcome, Some(Ok(())))) {
            session.checkpoint("idle")?;
        }
        match outcome {
            Some(Err(err)) => eprintln!("  ! {}", clean(&format!("{err:#}"))),
            Some(Ok(())) if matches!(action, "/edit" | "/solve") => {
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

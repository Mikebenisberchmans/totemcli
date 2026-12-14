//! Keep setup separate from the chat editor, keyboard history and checkpoints.
use super::composer::Picker;
use crate::{
    Session, journal,
    native::Adapter,
    provider::{
        Provider, clean,
        connection::{self, PROVIDERS, Saved, Secret},
    },
};
use anyhow::{Context, Result, bail, ensure};
use rustyline::{Editor, error::ReadlineError, history::MemHistory};
use std::time::Duration;

fn prompt(label: &str) -> Result<String> {
    let mut editor = Editor::<(), MemHistory>::with_config(rustyline::Config::default())?;
    match editor.readline(&format!("  {label}  › ")) {
        Ok(line) => Ok(line.trim().to_owned()),
        Err(ReadlineError::Eof | ReadlineError::Interrupted) => bail!("Connection cancelled."),
        Err(e) => Err(e.into()),
    }
}

// A separate no-echo input path avoids the line editor's undo, kill ring,
// completion and history. Enable paste framing so multiline pastes cannot
// send the remainder as a chat message. Restore terminal modes on every exit.
#[cfg(unix)]
fn read_key() -> Result<Secret> {
    use rustix::termios::{OptionalActions, Termios, tcgetattr, tcsetattr};
    use std::io::{Write, stdin, stdout};

    struct Restore(Termios);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = tcsetattr(stdin(), OptionalActions::Flush, &self.0);
            let _ = writeln!(stdout(), "\x1b[?2004l");
        }
    }
    let original = tcgetattr(stdin())?;
    let mut raw = original.clone();
    raw.make_raw();
    tcsetattr(stdin(), OptionalActions::Now, &raw)?;
    let _restore = Restore(original);
    print!("\x1b[?2004h  API key (hidden)  › ");
    stdout().flush()?;
    let mut key = Secret::new(Vec::with_capacity(4110));
    let mut paste = false;
    let mut invalid = false;
    let mut byte = [0u8; 1];
    loop {
        ensure!(
            rustix::io::read(stdin(), &mut byte)? == 1,
            "Connection cancelled."
        );
        match byte[0] {
            3 | 4 => bail!("Connection cancelled."),
            b'\r' | b'\n' if !paste => break,
            8 | 127 if !paste => {
                key.pop();
            }
            21 if !paste => {
                key.clear();
                invalid = false;
            }
            byte => {
                if key.len() >= 4104 {
                    invalid = true;
                    // Continue consuming the paste terminator even when oversized.
                    key.drain(..4096);
                }
                key.push(byte);
                if key.ends_with(b"\x1b[200~") {
                    let length = key.len() - 6;
                    key.truncate(length);
                    paste = true;
                } else if key.ends_with(b"\x1b[201~") {
                    let length = key.len() - 6;
                    key.truncate(length);
                    paste = false;
                }
            }
        }
    }
    ensure!(!invalid, "API key too long.");
    while key.last().is_some_and(u8::is_ascii_whitespace) {
        key.pop();
    }
    connection::validate(&key)?;
    Ok(key)
}

#[cfg(not(unix))]
fn read_key() -> Result<Secret> {
    bail!("Use TOTEMCLI_BASE_URL and TOTEMCLI_API_KEY on this platform.")
}

fn choices() -> Vec<(String, String)> {
    let mut choices = PROVIDERS
        .iter()
        .map(|(id, name, _)| (name.to_string(), id.to_string()))
        .collect::<Vec<_>>();
    choices.push(("Custom OpenAI-compatible server".into(), "custom".into()));
    if let Ok(saved) = Saved::load() {
        for (index, base) in saved.servers.iter().enumerate() {
            choices.push((format!("Saved · {base}"), format!("saved-{}", index + 1)));
        }
    }
    choices
}

pub(super) fn picker() -> Picker {
    let mut picker = Picker::new("Connect an API");
    for (name, id) in choices() {
        picker.add(name, format!("/connect {id}"));
    }
    picker
}

fn server(arg: &str) -> Result<(String, bool)> {
    let options = choices();
    let selection = if arg.is_empty() {
        println!("  Connect an API");
        for (i, (name, _)) in options.iter().enumerate() {
            println!("    {}  {name}", i + 1);
        }
        prompt("Provider")?
    } else {
        arg.to_owned()
    };
    let id = if let Ok(n) = selection.parse::<usize>() {
        &options
            .get(n.wrapping_sub(1))
            .context("Choose a listed provider.")?
            .1
    } else {
        &selection
    };
    if let Some(index) = id
        .strip_prefix("saved-")
        .and_then(|s| s.parse::<usize>().ok())
    {
        let base = Saved::load()?
            .servers
            .get(index.wrapping_sub(1))
            .context("No saved connection at that number.")?
            .clone();
        return Ok((base, true));
    }
    if id.eq_ignore_ascii_case("custom") {
        let base = prompt("API root including /v1")?;
        return Ok((connection::normalize(&base)?, false));
    }
    let (_, _, base) = PROVIDERS
        .iter()
        .find(|(p, _, _)| id.eq_ignore_ascii_case(p))
        .context("Use /connect to choose a provider. Only enter a key at the hidden prompt.")?;
    Ok((base.to_string(), false))
}

fn choose_model(models: &[String]) -> Result<String> {
    if let [only] = models {
        return Ok(only.clone());
    }
    let mut filter = String::new();
    loop {
        let list = models
            .iter()
            .filter(|name| name.to_ascii_lowercase().contains(&filter))
            .take(8)
            .collect::<Vec<_>>();
        for (index, name) in list.iter().enumerate() {
            println!("    {}  {name}", index + 1);
        }
        let input = prompt(if models.is_empty() {
            "Model ID"
        } else {
            "Model number, exact ID or /filter"
        })?;
        if let Some(query) = input.strip_prefix('/') {
            filter = query.to_ascii_lowercase();
        } else if let Ok(n) = input.parse::<usize>()
            && !list.is_empty()
        {
            if let Some(model) = list.get(n.wrapping_sub(1)) {
                return Ok(model.to_string());
            }
            println!("  Choose a listed number.");
        } else if input.is_empty() {
            bail!("Connection cancelled.");
        } else {
            ensure!(
                connection::valid_model(&input),
                "Enter a valid server model ID."
            );
            return Ok(input);
        }
    }
}

impl Session {
    fn reset_account(&mut self, model: String) {
        if !self.state.history.is_empty() || !self.state.goal.is_empty() {
            println!("  Account changed · cleared chat, goal and decisions.");
        }
        self.state.forget();
        self.state.model = model;
        self.state.settings.agent.clear();
        self.state.settings.backup.clear();
        self.state.exhausted.clear();
        self.choices.clear();
        self.alternatives.clear();
    }

    pub(super) async fn connect(&mut self, arg: &str) -> Result<()> {
        let (base, saved) = server(arg)?;
        ensure!(
            self.journal.is_none() || base == self.provider.base,
            "This checkpoint is bound to its server. Start a fresh session to change endpoints."
        );
        println!("  {base}  ·  Ctrl+C to cancel");
        let key = if saved { None } else { Some(read_key()?) };
        let mut candidate = Provider::connect(base, key)?;
        println!("  Checking available models…");
        let models = match tokio::time::timeout(Duration::from_secs(12), candidate.discover())
            .await
            .context("Server timed out. Previous connection unchanged.")?
        {
            Ok(list) => list,
            Err(e) if e.is::<connection::NoCatalog>() => vec![],
            Err(e) => return Err(e),
        };
        if models.is_empty() {
            println!("  No catalog available. The first task will test this key and model.");
        }
        let model = choose_model(&models)?;
        ensure!(
            !model.contains(candidate.token()?),
            "Enter a model ID, never an API key."
        );
        println!("  Selected {model} · API usage may incur charges.");
        let mut remember = false;
        if let Some(store) = connection::store_name() {
            let question = if saved {
                "Use as default on startup?".into()
            } else {
                format!("Save in {store} and use on startup?")
            };
            if matches!(
                prompt(&format!("{question} [y/N]"))?
                    .to_ascii_lowercase()
                    .as_str(),
                "yes" | "y"
            ) {
                match candidate.remember_connection() {
                    Ok(()) => remember = true,
                    Err(e) => eprintln!(
                        "  Could not save this connection · {}",
                        clean(&e.to_string())
                    ),
                }
            }
        }
        self.provider.adopt(candidate);
        self.reset_account(model);
        if remember {
            let scope = journal::preference_scope(&self.provider, &self.profiles)?;
            match journal::set_default(&self.provider.base, &scope, Some(&self.state)) {
                Ok(()) => println!("  Saved · shell overrides still take priority."),
                Err(e) => eprintln!(
                    "  Key saved, but could not save the model · {}",
                    clean(&e.to_string())
                ),
            }
        } else {
            println!("  Selected for this session only.");
        }
        println!(
            "  Connected · {} · /models to switch · /disconnect to remove",
            self.state.model
        );
        if self.state.file.is_some() {
            println!(
                "  Selected files stay attached. Use /close before your next request to detach."
            );
        }
        Ok(())
    }

    pub(super) fn disconnect(&mut self, arg: &str) -> Result<()> {
        ensure!(arg.is_empty(), "Use /disconnect by itself.");
        ensure!(
            self.journal.is_none(),
            "This session is bound to its server. Disconnect outside the checkpoint."
        );
        self.provider.disconnect()?;
        let model = Adapter::installed().first().map_or("", |cli| cli.id());
        self.reset_account(model.to_owned());
        println!("  Disconnected · use /connect or /model to choose a worker.");
        Ok(())
    }
}

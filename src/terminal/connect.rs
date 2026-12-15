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
    ensure!(!super::stopping(), "Connection cancelled.");
    let mut editor = Editor::<(), MemHistory>::with_config(rustyline::Config::default())?;
    match editor.readline(&format!("  {label}  › ")) {
        Ok(line) if !super::stopping() => Ok(line.trim().to_owned()),
        Ok(_) | Err(ReadlineError::Eof | ReadlineError::Interrupted) => {
            bail!("Connection cancelled.")
        }
        Err(e) => Err(e.into()),
    }
}

// A separate no-echo input path avoids the line editor's undo, kill ring,
// completion and history. Enable paste framing so multiline pastes cannot
// send the remainder as a chat message. Restore terminal modes on every exit.
#[cfg(unix)]
fn read_key() -> Result<Secret> {
    use nix::poll::{PollFd, PollFlags, poll};
    use nix::sys::termios::{SetArg, Termios, cfmakeraw, tcgetattr, tcsetattr};
    use std::io::{Write, stdin, stdout};
    use std::os::fd::AsFd;

    struct Restore(Termios);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = tcsetattr(stdin(), SetArg::TCSAFLUSH, &self.0);
            let _ = writeln!(stdout(), "\x1b[?2004l");
        }
    }
    let original = tcgetattr(stdin())?;
    let mut raw = original.clone();
    cfmakeraw(&mut raw);
    tcsetattr(stdin(), SetArg::TCSANOW, &raw)?;
    let _restore = Restore(original);
    print!("\x1b[?2004h  API key (hidden)  › ");
    stdout().flush()?;
    let mut key = Secret::new(Vec::with_capacity(4110));
    let mut paste = false;
    let mut invalid = false;
    let mut byte = [0u8; 1];
    // This raw input bypasses readline. Bound the wait so a shutdown can
    // restore echo, discard the partial key and drop the connected tools.
    let input = stdin();
    let mut fds = [PollFd::new(input.as_fd(), PollFlags::POLLIN)];
    loop {
        ensure!(!super::stopping(), "Connection cancelled.");
        if poll(&mut fds, 100u16)? == 0 {
            continue;
        }
        ensure!(
            rustix::io::read(&input, &mut byte)? == 1,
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
    ensure!(!super::stopping(), "Connection cancelled.");
    ensure!(!invalid, "API key too long.");
    while key.last().is_some_and(u8::is_ascii_whitespace) {
        key.pop();
    }
    if !key.is_empty() {
        connection::validate(&key)?;
    }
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

async fn checked_api(base: String, saved: bool, pool: bool) -> Result<(Provider, String)> {
    println!("  {base}  ·  Ctrl+C to cancel");
    let loopback = pool && crate::provider::pool::local(&base);
    if loopback {
        println!("  Local server · press Enter at the hidden prompt for no key.");
    }
    let key = if saved { None } else { Some(read_key()?) };
    let candidate = if loopback && key.as_ref().is_some_and(|v| v.is_empty()) {
        Provider::local(&base)?
    } else {
        Provider::connect(base, key)?
    };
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
        candidate.keyless || !model.contains(candidate.token()?),
        "Enter a model ID, never an API key."
    );
    println!("  Selected {model} · API usage may incur charges.");

    Ok((candidate, model))
}

impl Session {
    fn reset_account(&mut self, model: String) {
        if !self.state.history.is_empty() || !self.state.goal.is_empty() {
            println!("  Account changed · cleared chat, goal and decisions.");
        }
        self.state.forget();
        self.jobs.clear();
        self.state.model = model;
        self.model_source = "/connect";
        self.load_memory();
        self.state.settings.agent.clear();
        self.state.settings.backup.clear();
        self.state.exhausted.clear();
        self.choices.clear();
        self.alternatives.clear();
    }

    pub(super) async fn connect(&mut self, arg: &str) -> Result<()> {
        let (service, alias) = crate::split(arg);
        if !alias.is_empty() || service.starts_with('@') {
            let (service, alias) = if service.starts_with('@') {
                (alias, service)
            } else {
                (service, alias)
            };
            return self.add_member(service, alias).await;
        }
        let (base, saved) = server(arg)?;
        ensure!(
            self.journal.is_none() || base == self.provider.base,
            "This checkpoint is bound to its server. Start a fresh session to change endpoints."
        );
        let (mut candidate, model) = checked_api(base, saved, false).await?;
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
        if let Some(id) = arg.strip_prefix('@') {
            self.mutable_pool()?;
            self.provider.pool.remove(id)?;
            self.state.remove_route(id);
            if self.state.model == arg {
                let next = self
                    .provider
                    .pool
                    .members
                    .first()
                    .map(|m| m.agent.model.clone())
                    .or_else(|| {
                        Adapter::installed()
                            .first()
                            .map(|c| self.state.settings.preferred(*c).to_owned())
                    })
                    .unwrap_or_default();
                self.reset_account(next);
            }
            if self.state.settings.backup == arg {
                self.state.settings.backup.clear();
            }
            if self.state.team.iter().any(|member| member == id) {
                self.state.team.clear();
                self.state.race = false;
            }
            if self.provider.pool.members.is_empty() && self.state.settings.agent == "@auto" {
                self.state.settings.agent.clear();
            }
            println!("  Disconnected {arg} · other credentials unchanged.");
            return Ok(());
        }
        ensure!(arg.is_empty(), "Use /disconnect or /disconnect @NAME.");
        ensure!(
            self.journal.is_none(),
            "This session is bound to its server. Disconnect outside the checkpoint."
        );
        self.provider.disconnect()?;
        let model = Adapter::installed()
            .first()
            .map_or("", |cli| self.state.settings.preferred(*cli));
        self.reset_account(model.to_owned());
        self.model_source = "API disconnected";
        println!("  Disconnected · use /connect or /model to choose a worker.");
        Ok(())
    }
}

pub(super) fn add_picker() -> Picker {
    let mut picker = Picker::new("Add a model  ·  choose its provider");
    for (name, id) in choices() {
        picker.add(name, format!("/pool add {id}"));
    }
    for cli in Adapter::installed() {
        picker.add(cli.label(), format!("/pool add {}", cli.program()));
    }
    picker
}

impl Session {
    fn mutable_pool(&self) -> Result<()> {
        ensure!(
            self.journal.is_none(),
            "This session is bound to its pool. Change models outside the named checkpoint."
        );
        Ok(())
    }

    async fn add_member(&mut self, service: &str, alias: &str) -> Result<()> {
        use crate::provider::pool::{Spec, valid_id};
        self.mutable_pool()?;
        let id = alias
            .strip_prefix('@')
            .context("Use /connect PROVIDER @NAME. Enter credentials only at the hidden prompt.")?;
        valid_id(id)?;
        ensure!(
            self.provider.pool.get(id).is_none(),
            "Alias already exists. Change it with /pool @NAME or disconnect it first."
        );
        ensure!(
            !self
                .profiles
                .iter()
                .any(|a| a.id == id && !a.model.is_empty()),
            "That alias belongs to your custom agent roster."
        );
        let (client, spec) =
            if let Some(cli) = Adapter::ALL.into_iter().find(|a| a.program() == service) {
                ensure!(
                    cli.executable().is_some(),
                    "Install and sign in to the selected CLI first."
                );
                (
                    Provider::new()?,
                    Spec::new(
                        id,
                        String::new(),
                        self.state.settings.preferred(cli).into(),
                        true,
                    ),
                )
            } else {
                let (base, saved) = server(service)?;
                let (client, model) = checked_api(base.clone(), saved, true).await?;
                let spec = Spec::new(id, base, model, client.keyless);
                (client, spec)
            };
        println!(
            "  {alias} · {} · {} · {}",
            spec.provider(),
            spec.model,
            spec.role
        );
        println!("  Auto and pool backups can send tasks and selected files to this worker.");
        let save = if spec.keyless || connection::store_name().is_some() {
            let destination = if spec.keyless {
                "Save this model"
            } else {
                "Save this model and key in the OS credential store"
            };
            matches!(
                prompt(&format!("{destination}? [y/N]"))?
                    .to_ascii_lowercase()
                    .as_str(),
                "y" | "yes"
            )
        } else {
            false
        };
        self.provider.pool.add(spec, client, save)?;
        if self.provider.pool.members.len() == 1 {
            self.state.routes.clear();
        }
        if self.state.model.is_empty() {
            self.state.model = alias.to_owned();
            self.model_source = "connected pool member";
            self.load_memory();
        }
        println!(
            "  Connected {alias} · {} · /agent auto to route · /pool list to inspect",
            if save { "saved" } else { "session only" }
        );
        Ok(())
    }

    pub(super) async fn manage_pool(&mut self, arg: &str) -> Result<()> {
        let (action, options) = crate::split(arg);
        match action {
            "" | "list" => {
                println!(
                    "  Model pool · {} · {}",
                    self.provider.pool.members.len(),
                    if self.provider.router.is_some() {
                        "external routing"
                    } else {
                        "local routing"
                    }
                );
                for m in &self.provider.pool.members {
                    println!("    {}", m.summary());
                }
                println!(
                    "  /pool add    /connect PROVIDER @NAME    /pool save @NAME    /disconnect @NAME"
                );
                println!(
                    "  /agent auto    /route TASK    /pool @fast role=fast cost=10 context=32000 limit=50"
                );
                println!(
                    "  Roles · fast, build, review, local, general · lower cost wins ties · limits count calls this session"
                );
            }
            "save" => {
                let id = options.strip_prefix('@').context("Use /pool save @NAME")?;
                self.provider.pool.save(id)?;
                println!("  Saved @{id} · keys stay in the OS credential store.");
            }
            "add" => {
                self.mutable_pool()?;
                let name = prompt("Alias · fast, builder, review or your own name")?;
                let alias = format!("@{}", name.trim_start_matches('@'));
                self.add_member(options, &alias).await?;
            }
            _ => {
                self.mutable_pool()?;
                let id = action
                    .strip_prefix('@')
                    .context("Use /pool list, /pool add or /pool @NAME.")?;
                self.provider.pool.tune(id, options)?;
                let model_changed = options.split_whitespace().any(|s| s.starts_with("model="));
                if model_changed {
                    self.state.remove_route(id);
                }
                if model_changed && self.state.model == action {
                    self.state.forget();
                    self.jobs.clear();
                    self.load_memory();
                    println!("  Model changed · earlier conversation cleared.");
                }
                println!("  {}", self.provider.pool.get(id).unwrap().summary());
            }
        }
        Ok(())
    }
}

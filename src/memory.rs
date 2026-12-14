//! Ordinary interactive sessions retain short project goals and user decisions.
//! Named checkpoints keep their own history and never import or export these notes.
use crate::{Session, State, continuity::Decision, journal, native::Adapter};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs::File, path::PathBuf};

#[derive(Default, Serialize, Deserialize, PartialEq)]
struct Notes {
    off: bool,
    goal: String,
    pinned: bool,
    decisions: Vec<Decision>,
}

pub(crate) struct Project {
    dir: PathBuf,
    path: PathBuf,
    previous: Notes,
    paused: bool,
}

fn project_task(s: &str) -> bool {
    if s.len() > 512 || s.contains(['?', '`']) {
        return false;
    }
    let mut words = s.split_whitespace();
    let mut verb = words.next().unwrap_or_default();
    if verb.eq_ignore_ascii_case("please") {
        verb = words.next().unwrap_or_default();
    }
    words.nth(1).is_some()
        && matches!(
            verb.to_ascii_lowercase().as_str(),
            "build" | "create" | "implement" | "fix" | "refactor" | "migrate" | "debug" | "develop"
        )
}

// Filter common secret patterns. Never scan a transcript or assistant reply for notes.
fn storable(s: &str) -> bool {
    if s.chars()
        .any(|c| c.is_control() || !crate::provider::visible(c))
        || s.split_whitespace().any(|w| w.len() > 96)
    {
        return false;
    }
    let s = s.to_ascii_lowercase();
    ![
        "password",
        "secret",
        "private key",
        "authorization:",
        "bearer ",
        "api key",
        "apikey",
        "api_key",
        "api-key",
        "token=",
        "token:",
        "token is",
        "token ",
        "credentials",
        "access key",
        "ghs_",
        "glpat-",
        "xoxb-",
        "cookie",
        "://",
        "sk-",
        "ghp_",
        "github_pat_",
        "npm_",
        "akia",
        "-----begin",
        "~~~",
        "```",
    ]
    .iter()
    .any(|p| s.contains(p))
}

impl Project {
    fn active(&self) -> bool {
        !self.paused && !self.previous.off
    }

    fn open(session: &Session) -> Result<Option<Self>> {
        let model = &session.state.model;
        if session.journal.is_some() || model.is_empty() || std::env::var_os("HOME").is_none() {
            return Ok(None);
        }
        let home = journal::private_dir()?;
        let root = session
            .root
            .ancestors()
            .find(|p| p.join(".git").exists())
            .unwrap_or(&session.root);
        if home.starts_with(root) || root.starts_with(&home) {
            return Ok(None);
        }
        let dir = home.join("memory");
        // Group variants within a native client. Server models and pooled
        // aliases remain scoped to their configured endpoint and roster.
        let worker = Adapter::from_model(model).map_or(model.as_str(), |cli| cli.id());
        let scope = journal::preference_scope(&session.provider, &session.profiles)?;
        let pool = model
            .strip_prefix('@')
            .and_then(|alias| session.provider.pool.get(alias))
            .map(|member| (&member.spec.base, &member.spec.model));
        let binding = serde_json::to_vec(&(1, root, worker, &session.provider.base, pool, scope))?;
        let path = dir.join(format!("{:x}.json", Sha256::digest(binding)));
        let mut project = Self {
            dir,
            path,
            previous: Notes::default(),
            paused: false,
        };
        if home.try_exists()? {
            journal::ensure_private(&home, false)?;
            if project.dir.try_exists()? {
                journal::ensure_private(&project.dir, false)?;
                project.previous = project.read()?;
            }
        }
        Ok(Some(project))
    }

    fn read(&self) -> Result<Notes> {
        ensure!(!self.path.is_symlink(), "Memory links are not allowed.");
        if !self.path.try_exists()? {
            return Ok(Notes::default());
        }
        let notes: Notes = serde_json::from_slice(&journal::read_bounded(&self.path, 32_768)?)
            .context("Invalid project memory")?;
        ensure!(
            notes.goal.len() <= 4096
                && storable(&notes.goal)
                && notes.decisions.len() <= 16
                && notes.decisions.iter().all(|d| d.turn > 0
                    && d.turn < u64::MAX / 2
                    && d.text.len() <= 512
                    && storable(&d.text)),
            "Invalid project memory"
        );
        Ok(notes)
    }

    fn restore(&self, state: &mut State) {
        if self.previous.off {
            return;
        }
        if !self.previous.goal.is_empty() && state.goal.is_empty() {
            state.goal.clone_from(&self.previous.goal);
            state.pinned = self.previous.pinned;
        }
        state.decisions.clone_from(&self.previous.decisions);
        state.turn = state
            .decisions
            .iter()
            .map(|d| d.turn)
            .max()
            .unwrap_or_default();
    }

    fn save(&mut self, next: Notes) -> Result<()> {
        if next == self.previous {
            return Ok(());
        }
        journal::ensure_private(self.dir.parent().unwrap(), true)?;
        journal::ensure_private(&self.dir, true)?;
        let path = self.dir.join("write.lock");
        ensure!(!path.is_symlink(), "Memory lock links are not allowed.");
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)?;
        lock.try_lock().context("Memory is busy. Retry shortly.")?;
        ensure!(
            self.read()? == self.previous,
            "Another session changed memory. Use /memory reload first."
        );
        journal::write_private(&self.path, &next)?;
        self.previous = next;
        Ok(())
    }
}

impl Session {
    pub(crate) fn load_memory(&mut self) {
        self.memory = None;
        match Project::open(self) {
            Ok(Some(project)) => {
                project.restore(&mut self.state);
                self.memory = Some(project);
            }
            Ok(None) => (),
            Err(e) => eprintln!("  Project memory unavailable · {e}"),
        }
    }

    pub(crate) fn memory_on(&self) -> bool {
        self.memory.as_ref().is_some_and(Project::active)
    }

    pub(crate) fn reset_conversation(&mut self) {
        self.state.forget();
        // Start a blank conversation without copying the old notes back in,
        // or allowing the next chat turn to overwrite them with an empty set.
        if let Some(p) = self.memory.as_mut()
            && (!p.previous.goal.is_empty() || !p.previous.decisions.is_empty())
        {
            p.paused = true;
            println!("  Project notes kept separately · /memory reload to restore");
        }
    }

    pub(crate) fn remember_task(&mut self, task: &str) {
        if self
            .memory
            .as_ref()
            .is_some_and(|p| p.active() && p.previous.goal.is_empty())
            && !self.state.pinned
            && project_task(task)
            && storable(task)
        {
            self.state.goal = task.to_owned();
            self.save_memory();
        }
    }

    pub(crate) fn memory_status(&self) -> &'static str {
        match &self.memory {
            Some(p) if p.paused => "Project notes paused · /memory reload to restore",
            Some(p) if p.previous.off => "Project memory off · /memory on",
            Some(_) => "Project memory on · /memory clear or /memory off",
            None if self.journal.is_some() => "Named session · private checkpoint",
            None => "Session memory only · /memory reload to open this worker’s project notes",
        }
    }

    pub(crate) fn save_memory(&mut self) {
        let Some(p) = self.memory.as_mut().filter(|p| p.active()) else {
            return;
        };
        let mut next = Notes::default();
        let mut skipped = false;
        if self.state.pinned || project_task(&self.state.goal) {
            if self.state.goal.len() <= 4096 && storable(&self.state.goal) {
                next.goal.clone_from(&self.state.goal);
                next.pinned = self.state.pinned;
            } else {
                skipped = true;
            }
        }
        for d in &self.state.decisions {
            if storable(&d.text) {
                next.decisions.push(d.clone());
            } else {
                skipped = true;
            }
        }
        if skipped {
            eprintln!("  Sensitive or multiline note kept in this chat only.");
        }
        if let Err(e) = p.save(next) {
            eprintln!("  Memory not saved · {e}");
        }
    }

    pub(crate) fn memory_command(&mut self, action: &str) -> Result<()> {
        if action == "reload" || action == "on" && self.memory.as_ref().is_some_and(|p| p.paused) {
            let p = Project::open(self)?.context("No project memory for this session.")?;
            self.state.forget();
            p.restore(&mut self.state);
            self.memory = Some(p);
        } else {
            ensure!(
                matches!(action, "on" | "off" | "clear"),
                "Use /memory, /memory on, off, reload or clear."
            );
            if let Some(p) = &mut self.memory {
                let off = action == "off" || action == "clear" && p.previous.off;
                if action != "on" || p.previous.off {
                    p.save(Notes {
                        off,
                        ..Default::default()
                    })?;
                    p.paused = false;
                    // A later opt-in cannot save notes entered while off.
                    self.state.forget();
                }
            } else {
                ensure!(
                    action == "clear",
                    "Open a regular project session and select a model first."
                );
                self.state.forget();
            }
        }
        self.jobs.clear();
        self.discussion = None;
        println!("  {}", self.memory_status());
        Ok(())
    }
}

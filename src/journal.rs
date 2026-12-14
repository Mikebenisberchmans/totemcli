//! Named sessions only. Keep a single locked, atomically replaced checkpoint.
use crate::{
    provider::{Agent, Provider},
    workspace::{Proposal, Source},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Default, Serialize, Deserialize)]
pub struct State {
    pub model: String,
    pub file: Option<String>,
    pub proposal: Option<Proposal>,
    pub history: Vec<Value>,
    pub inputs: Vec<String>,
    pub team: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Record<T> {
    binding: String,
    operation: String,
    state: T,
}

pub struct Journal {
    path: PathBuf,
    binding: String,
    _lock: File,
}

impl Journal {
    pub fn open(
        name: &str,
        resume: bool,
        root: &Path,
        provider: &Provider,
        profiles: &[Agent],
        state: &mut State,
    ) -> Result<Self> {
        ensure!(
            !name.is_empty()
                && name.len() <= 64
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)),
            "Session names accept up to 64 letters, digits, hyphens or underscores"
        );
        let home = env::var_os("HOME").context("No private home directory")?;
        let dir = PathBuf::from(home).canonicalize()?.join(".totemcode");
        ensure!(
            !dir.starts_with(root),
            "The session directory must be outside the project"
        );
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        if !dir.exists() {
            builder.create(&dir)?;
        }
        ensure!(
            dir.is_dir() && !dir.is_symlink(),
            "Expected a private session directory"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                dir.metadata()?.permissions().mode() & 0o077 == 0,
                "Restrict ~/.totemcode to your user only"
            );
        }
        let binding = serde_json::to_vec(&(
            1,
            root,
            &provider.base,
            &provider.router,
            profiles,
            profiles
                .iter()
                .map(|a| (&a.model, &a.instructions))
                .collect::<Vec<_>>(),
        ))?;
        let binding = format!("{:x}", Sha256::digest(binding));
        let path = dir.join(format!("{name}.json"));
        let lock_path = path.with_extension("lock");
        ensure!(
            !path.is_symlink() && !lock_path.is_symlink(),
            "Session links are not allowed"
        );
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        lock.try_lock().context("Session already active")?;
        if resume {
            let file = File::open(&path).context("Session missing")?;
            ensure!(
                file.metadata()?.len() <= 12_000_000,
                "Session exceeds size limit"
            );
            let record: Record<State> = serde_json::from_reader(file).context("Invalid session")?;
            ensure!(
                record.binding == binding,
                "Workspace, provider or agent profiles changed. Open a new session."
            );
            *state = record.state;
            if record.operation == "apply"
                && let Some(p) = &state.proposal
                && Source::read(root, &p.source.path)?.text == p.revised
            {
                state.proposal = None;
                state.history.clear();
                eprintln!("  The proposed content is already present. Nothing reapplied.");
            } else if record.operation != "idle" {
                eprintln!(
                    "  Interrupted {}. Previous checkpoint restored. Nothing replayed.",
                    record.operation
                );
            }
            if let Some(p) = &state.proposal {
                if p.validate_base(root).is_ok() {
                    eprintln!("  Pending proposal restored. Review with /diff.");
                } else {
                    eprintln!("  Saved patch is stale. Review or discard it before continuing.");
                }
            }
        } else {
            ensure!(
                !path.exists(),
                "Session already exists. Use --resume {name}"
            );
        }
        let journal = Self {
            path,
            binding,
            _lock: lock,
        };
        journal.save(state, "idle")?;
        Ok(journal)
    }

    pub fn save(&self, state: &State, operation: &str) -> Result<()> {
        let dir = self.path.parent().unwrap();
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(
            &mut tmp,
            &Record {
                binding: self.binding.clone(),
                operation: operation.into(),
                state,
            },
        )?;
        tmp.flush()?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.path)?;
        #[cfg(unix)]
        File::open(dir)?.sync_all()?;
        Ok(())
    }
}

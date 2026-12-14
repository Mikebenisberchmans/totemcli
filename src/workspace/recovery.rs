//! Short-lived, project-scoped recovery for a group of atomic file replacements.
use super::{Change, Proposal, Source};
use crate::journal::{ensure_private, private_dir, read_bounded, write_private};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn path(root: &Path) -> Result<PathBuf> {
    Ok(private_dir()?.join(format!(
        "apply-{}.txn",
        hash(root.as_os_str().as_encoded_bytes())
    )))
}

pub fn pending(root: &Path) -> bool {
    path(root).is_ok_and(|file| file.symlink_metadata().is_ok())
}

struct Lock {
    path: PathBuf,
    _guard: File,
}

impl Lock {
    fn acquire(root: &Path) -> Result<Self> {
        let path = path(root)?;
        let dir = path.parent().unwrap();
        ensure!(
            !dir.starts_with(root),
            "Run from a project outside the private recovery directory."
        );
        ensure_private(dir, true)?;
        let lock = path.with_extension("lock");
        ensure!(
            !path.is_symlink() && !lock.is_symlink(),
            "Recovery links are not allowed"
        );
        let guard = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock)?;
        guard
            .try_lock()
            .context("Another process is applying or recovering this project")?;
        Ok(Self {
            path,
            _guard: guard,
        })
    }

    fn clear(&self) -> Result<()> {
        fs::remove_file(&self.path)?;
        #[cfg(unix)]
        File::open(self.path.parent().unwrap())?.sync_all()?;
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Transaction {
    project: String,
    files: Vec<Change>,
    // Unchanged sources, tests and helpers need only fingerprints.
    guards: Vec<(String, String)>,
    staged: Vec<(String, String)>,
}

type Staged<'a> = Vec<(&'a Change, NamedTempFile)>;

fn stages(root: &Path, staged: &Staged<'_>) -> Result<Vec<(String, String)>> {
    staged
        .iter()
        .map(|(file, temp)| {
            let name = temp
                .path()
                .strip_prefix(root)?
                .to_str()
                .context("Invalid staging path")?;
            Ok((name.to_owned(), hash(file.revised.as_bytes())))
        })
        .collect()
}

fn sync_dirs(root: &Path, files: &[Change]) -> Result<()> {
    #[cfg(unix)]
    {
        let parents = files
            .iter()
            .map(|file| Path::new(&file.source.path).parent().unwrap())
            .collect::<std::collections::BTreeSet<_>>();
        for parent in parents {
            File::open(root.join(parent))?.sync_all()?;
        }
    }
    Ok(())
}

pub(super) fn commit(root: &Path, proposal: &Proposal, staged: Staged<'_>) -> Result<()> {
    ensure!(
        !pending(root),
        "There is an interrupted apply. Use /recover before applying another patch."
    );
    if staged.len() < 2 {
        proposal.validate_base(root)?;
        return Proposal::commit_staged(root, staged);
    }
    let lock = Lock::acquire(root)?;
    ensure!(
        !lock.path.exists(),
        "Use /recover before applying another patch."
    );
    let txn = Transaction {
        project: hash(root.as_os_str().as_encoded_bytes()),
        files: proposal.changed().cloned().collect(),
        guards: proposal
            .files()
            .filter(|f| f.source.text == f.revised)
            .map(|f| &f.source)
            .chain(&proposal.checked)
            .map(|s| (s.path.clone(), hash(s.text.as_bytes())))
            .collect(),
        staged: stages(root, &staged)?,
    };
    write_private(&lock.path, &txn)?;
    let result = proposal
        .validate_base(root)
        .and_then(|_| Proposal::commit_staged(root, staged));
    sync_dirs(root, &txn.files)?;
    if result.is_ok()
        || txn
            .files
            .iter()
            .all(|f| current(root, f) == State::Original)
    {
        lock.clear()?;
    }
    result.context("Could not complete apply. Check /recover for outstanding changes.")
}

#[derive(PartialEq)]
enum State {
    Original,
    Applied,
    Conflict,
}

fn current(root: &Path, f: &Change) -> State {
    if f.source.create && Source::vacant(root, &f.source.path).is_ok() {
        return State::Original;
    }
    match Source::read(root, &f.source.path) {
        Ok(s) if !f.source.create && s.text == f.source.text => State::Original,
        Ok(s) if s.text == f.revised => State::Applied,
        _ => State::Conflict,
    }
}

impl Transaction {
    fn verify_guards(&self, root: &Path) -> Result<()> {
        for (path, digest) in &self.guards {
            ensure!(
                hash(Source::read(root, path)?.text.as_bytes()) == *digest,
                "{path} changed. Finish is blocked. Review the diff or undo the applied files."
            );
        }
        Ok(())
    }

    // Only remove exact, unchanged leftovers that this transaction created.
    fn clean_stages(&self, root: &Path) -> Result<()> {
        for (name, digest) in &self.staged {
            let path = root.join(name);
            if !path.try_exists()? {
                continue;
            }
            ensure!(
                path.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(".totemcode-stage-"))
                    && path.starts_with(root)
                    && path.canonicalize()? == path
                    && !Path::new(name).is_absolute()
                    && path.symlink_metadata()?.is_file(),
                "Unexpected staging path"
            );
            ensure!(
                hash(&read_bounded(&path, super::MAX_FILE as u64)?) == *digest,
                "A staged copy was edited. Move it outside the project first: {name}"
            );
            fs::remove_file(path)?;
        }
        Ok(())
    }

    fn resolve(&mut self, root: &Path, lock: &Lock, undo: bool) -> Result<()> {
        if !undo {
            self.verify_guards(root)?;
        }
        let mut todo = Vec::new();
        let mut remove = Vec::new();
        for f in &self.files {
            match (current(root, f), undo) {
                (State::Original, false) => todo.push(f.clone()),
                (State::Applied, true) if f.source.create => remove.push(f),
                (State::Applied, true) => todo.push(Change {
                    source: Source {
                        path: f.source.path.clone(),
                        text: f.revised.clone(),
                        create: false,
                    },
                    revised: f.source.text.clone(),
                }),
                (State::Conflict, _) => anyhow::bail!(
                    "{} is missing or has other edits. No files written. Review /recover diff.",
                    f.source.path
                ),
                _ => {}
            }
        }
        self.clean_stages(root)?;
        let staged = todo
            .iter()
            .map(|f| Ok((f, f.stage(root, &f.revised)?)))
            .collect::<Result<Staged>>()?;
        self.staged = stages(root, &staged)?;
        write_private(&lock.path, self)?;
        if !undo {
            self.verify_guards(root)?;
        }
        Source::validate_inputs(root, todo.iter().map(|f| &f.source))?;
        Proposal::commit_staged(root, staged)?;
        for file in &remove {
            file.restore(root)?;
        }
        sync_dirs(root, &self.files)?;
        let target = if undo {
            State::Original
        } else {
            State::Applied
        };
        ensure!(
            self.files.iter().all(|f| current(root, f) == target),
            "A file changed during recovery. Review /recover."
        );
        lock.clear()?;
        println!(
            "  {} · {} {} written",
            if undo {
                "Restored originals"
            } else {
                "Finished apply"
            },
            todo.len() + remove.len(),
            if todo.len() + remove.len() == 1 {
                "file"
            } else {
                "files"
            }
        );
        Ok(())
    }
}

pub fn run(root: &Path, action: &str) -> Result<()> {
    ensure!(
        matches!(action, "" | "status" | "diff" | "finish" | "undo" | "keep"),
        "Use /recover status, diff, finish, undo or keep."
    );
    let record = path(root)?;
    if !record.try_exists()? && !record.is_symlink() {
        ensure!(
            matches!(action, "" | "status"),
            "No interrupted apply in this project."
        );
        println!("  No interrupted apply in this project.");
        return Ok(());
    }
    let lock = Lock::acquire(root)?;
    let mut txn: Transaction = serde_json::from_slice(&read_bounded(&lock.path, 12_000_000)?)?;
    ensure!(
        txn.project == hash(root.as_os_str().as_encoded_bytes())
            && (2..=8).contains(&txn.files.len()),
        "Wrong recovery record"
    );
    match action {
        "finish" | "undo" => txn.resolve(root, &lock, action == "undo")?,
        "keep" => {
            txn.clean_stages(root)?;
            lock.clear()?;
            println!("  Kept files as they are. Recovery copy removed.");
        }
        "diff" => {
            for f in &txn.files {
                print!("{}", f.preview());
            }
        }
        _ => {
            for f in &txn.files {
                let state = match current(root, f) {
                    State::Original => "original",
                    State::Applied => "applied",
                    State::Conflict => "changed or missing",
                };
                println!("  {state} · {}", f.source.path);
            }
            if let Err(error) = txn.verify_guards(root) {
                println!("  {error}");
            }
            println!("  Actions · diff to review · finish to complete · undo to restore");
            println!("  keep removes the recovery copy and keeps current files.");
            println!("  Use /recover ACTION here or totemcode --recover ACTION in your shell.");
        }
    }
    Ok(())
}

//! Named sessions only. Keep a single locked, atomically replaced checkpoint.
use crate::{
    provider::{Agent, Provider},
    workspace::Proposal,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File},
    io::{BufWriter, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Default, Serialize, Deserialize)]
pub struct State {
    pub model: String,
    #[serde(default)]
    pub settings: crate::continuity::Settings,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exhausted: Vec<String>,
    pub file: Option<String>,
    #[serde(default)]
    pub added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created: Vec<String>,
    pub proposal: Option<Proposal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<crate::solve::SavedReview>,
    pub history: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<crate::routing::Activity>,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub latest: String,
    #[serde(default)]
    pub turn: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<crate::continuity::Decision>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub fallback_solo: bool,
    #[serde(default)]
    pub pytest: bool,
    pub inputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guards: Vec<String>,
    pub team: Vec<String>,
    #[serde(default)]
    pub race: bool,
}

impl State {
    pub fn forget(&mut self) {
        self.routes.clear();
        self.goal.clear();
        self.latest.clear();
        self.turn = 0;
        self.decisions.clear();
        self.pinned = false;
        self.history.clear();
    }
    pub fn context(&self, data: &mut Value, same_worker: bool, repair: bool) {
        if !self.goal.is_empty() && (same_worker || self.pinned) {
            data["session_goal"] = Value::String(self.goal.clone());
        }
        if same_worker && !self.decisions.is_empty() {
            data["active_decisions"] = serde_json::json!(self.decisions);
        }
        if repair && same_worker && !self.latest.is_empty() && self.latest != self.goal {
            data["recent_instruction"] = Value::String(self.latest.clone());
        }
    }
    pub fn editable(&self, path: &str) -> bool {
        self.file
            .iter()
            .chain(&self.added)
            .any(|p| Path::new(p) == Path::new(path))
    }

    pub fn input(&self, path: &str) -> bool {
        self.inputs
            .iter()
            .chain(&self.guards)
            .any(|p| Path::new(p) == Path::new(path))
    }

    // Older clients must never restore just the first file of a pending group.
    fn bound_to(&self, binding: &str) -> String {
        if self.review.is_some() {
            return format!("v5-{binding}");
        }
        if self.settings != Default::default() || !self.decisions.is_empty() {
            return format!("v4-{binding}");
        }
        if self.pytest
            || self.added.len() > 3
            || !self.guards.is_empty()
            || !self.created.is_empty()
            || self.pinned
            || self.fallback_solo
        {
            return format!("v3-{binding}");
        }
        if self.added.is_empty()
            && !self.model.starts_with("cli:")
            && !self.proposal.as_ref().is_some_and(|p| p.check_failed)
        {
            binding.to_owned()
        } else {
            format!("v2-{binding}")
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Record<T> {
    binding: String,
    operation: String,
    // Older checkpoints have no saved root; --sessions shows "-" for them.
    #[serde(default, skip_serializing_if = "path_is_empty")]
    root: PathBuf,
    state: T,
}

fn path_is_empty(path: &Path) -> bool {
    path.as_os_str().is_empty()
}

pub struct Journal {
    path: PathBuf,
    binding: String,
    root: PathBuf,
    _lock: File,
}

impl Journal {
    pub fn open(
        name: &str,
        resume: bool,
        root: &Path,
        provider: &mut Provider,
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
        let dir = private_dir()?;
        ensure!(
            !dir.starts_with(root),
            "The session directory must be outside the project"
        );
        ensure_private(&dir, true)?;
        // Older sessions with no custom profiles used an empty roster.
        let profiles = if profiles.first().is_some_and(|a| a.model.is_empty()) {
            &[][..]
        } else {
            profiles
        };
        let scope = |provider: &Provider| -> Result<String> {
            let mut binding = serde_json::to_vec(&(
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
            bind_pool(provider, &mut binding, false)?;
            Ok(format!("{:x}", Sha256::digest(binding)))
        };
        // An explicit --model session may have deliberately bypassed a saved API.
        // Try its original binding first. Never send data to a different endpoint.
        let mut binding = scope(provider)?;
        let path = dir.join(format!("{name}.json"));
        let lock_path = path.with_extension("lock");
        ensure!(
            !path.is_symlink() && !lock_path.is_symlink(),
            "Session links are not allowed"
        );
        ensure!(
            !resume || path.is_file(),
            "Cannot read session. Check the name and try again."
        );
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        lock.try_lock().context("Session already active")?;
        // The caller checkpoints a new session immediately before its first
        // operation. Only interrupted sessions need a repair write on open.
        let mut needs_save = false;
        if resume {
            let data = read_bounded(&path, 12_000_000).context("Cannot read session")?;
            let record: Record<State> = serde_json::from_slice(&data).context("Invalid session")?;
            if record.binding != record.state.bound_to(&binding) {
                provider.restore_connection()?;
                binding = scope(provider)?;
            }
            ensure!(
                record.binding == record.state.bound_to(&binding),
                "Workspace, provider or agent profiles changed. Open a new session."
            );
            *state = record.state;
            needs_save = record.operation != "idle";
            if record.operation == "apply"
                && let Some(p) = &state.proposal
                && p.already_applied(root)
            {
                state.proposal = None;
                state.created.clear();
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
                    eprintln!(
                        "  Saved patch is stale. Check each file against /diff before continuing."
                    );
                }
            }
            if state.review_paused() {
                eprintln!("  Review paused · say “retry review” or “discard it”");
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
            root: root.to_owned(),
            _lock: lock,
        };
        if needs_save {
            journal.save(state, "idle")?;
        }
        Ok(journal)
    }

    pub fn save(&self, state: &State, operation: &str) -> Result<()> {
        write_private(
            &self.path,
            &Record {
                binding: state.bound_to(&self.binding),
                operation: operation.into(),
                root: self.root.clone(),
                state,
            },
        )
    }
}

pub(crate) fn private_dir() -> Result<PathBuf> {
    let home = env::var_os("HOME").context("No private home directory")?;
    let home = PathBuf::from(home);
    ensure!(home.is_absolute(), "Expected an absolute HOME directory");
    Ok(home.canonicalize()?.join(".totemcode"))
}

pub(crate) fn ensure_private(dir: &Path, create: bool) -> Result<()> {
    if create && !dir.exists() {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(dir)?;
    }
    ensure!(
        dir.is_dir() && !dir.is_symlink(),
        "Expected a private settings directory"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            dir.metadata()?.permissions().mode() & 0o077 == 0,
            "Restrict ~/.totemcode to your user only"
        );
    }
    Ok(())
}

pub(crate) fn personal_file(path: &Path) -> Result<Option<Vec<u8>>> {
    ensure!(path.is_absolute(), "Use an absolute configuration path.");
    if !path.try_exists()? {
        return Ok(None);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = path.symlink_metadata()?;
        ensure!(
            meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o022 == 0,
            "Expected an owner-controlled configuration file."
        );
    }
    read_bounded(path, 8 * 1024 * 1024).map(Some)
}

pub(crate) fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= limit,
        "Invalid or oversized settings file"
    );
    let mut data = Vec::with_capacity(meta.len() as usize);
    File::open(path)?.take(limit + 1).read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 <= limit,
        "Settings file exceeds size limit"
    );
    Ok(data)
}

pub struct SessionSummary {
    pub name: String,
    pub root: String,
    pub model: String,
    pub modified: SystemTime,
    pub pending: bool,
    pub locked: bool,
}

// Light listing fields only; never deserialize the whole State on scan.
#[derive(Deserialize)]
struct SummaryState {
    #[serde(default)]
    model: String,
    #[serde(default)]
    proposal: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct SummaryRecord {
    #[serde(default)]
    root: PathBuf,
    state: SummaryState,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}

pub fn age_text(modified: SystemTime, now: SystemTime) -> String {
    let secs = now.duration_since(modified).unwrap_or_default().as_secs();
    if secs < 60 {
        "just now".into()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86400)
    }
}

fn safe_field(value: &str) -> String {
    // Root/model come from checkpoint JSON: a tab or newline in them would
    // split the TSV line (or break the table). Show control chars as spaces
    // instead of skipping a session over cosmetics. `is_control()` is
    // category Cc only, so also catch the Zl/Zp line/paragraph separators
    // (which Python's splitlines() treats as breaks) and the bidi/format
    // controls that re-order displayed text.
    value
        .chars()
        .map(|c| {
            if c.is_control()
                || matches!(
                    c,
                    '\u{200e}'
                        | '\u{200f}'
                        | '\u{61c}'
                        | '\u{2028}'
                        | '\u{2029}'
                        | '\u{202a}'..='\u{202e}'
                        | '\u{2066}'..='\u{2069}'
                )
            {
                ' '
            } else {
                c
            }
        })
        .collect()
}

fn locked(path: &Path) -> bool {
    // symlink_metadata first: opening a FIFO read-only blocks forever, and a
    // symlinked lockfile must not be followed (Journal::open rejects it too).
    // ponytail: small TOCTOU window between this check and the open; close it
    // with O_NOFOLLOW|O_NONBLOCK only if local symlink swaps become a concern.
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    let Ok(file) = File::options().read(true).open(path) else {
        return false;
    };
    // ponytail: probing a free lock takes it briefly, so a concurrent
    // Journal::open can get a spurious "Session already active" for
    // microseconds. Accepted: listing is rare and retryable.
    // Only WouldBlock means a live holder; other errors (no flock support,
    // EIO) report unlocked instead of a false "yes(active)". A stale lock
    // file left by a dead process is free, so it also reports unlocked.
    matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock))
}

#[test]
fn list_sessions_sanitizes_fields_and_notes_skips() -> Result<()> {
    let dir = tempfile::tempdir()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
    }
    let root = dir.path();
    // Tab/newline in JSON-controlled root+model must not split the TSV line.
    fs::write(
        root.join("tabbed.json"),
        serde_json::json!({
            "root": "/tmp/a\tb\nc",
            "state": {"model": "mo\tdel\nx", "proposal": null}
        })
        .to_string(),
    )?;
    // A symlink, a directory and a bad name are skipped -- each with a note.
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("tabbed.json"), root.join("linked.json"))?;
    fs::create_dir(root.join("dir.json"))?;
    fs::write(root.join("bad name.json"), "{}")?;
    let (sessions, skipped) = list_sessions(root)?;
    assert_eq!(sessions.len(), 1, "{skipped:?}");
    assert_eq!(sessions[0].root, "/tmp/a b c");
    assert_eq!(sessions[0].model, "mo del x");
    assert!(!sessions[0].root.contains(['\t', '\n', '\r']));
    assert!(skipped.iter().any(|n| n.contains("linked")), "{skipped:?}");
    assert!(skipped.iter().any(|n| n.contains("dir")), "{skipped:?}");
    assert_eq!(skipped.len(), 3, "{skipped:?}");
    Ok(())
}

#[test]
#[cfg(unix)]
fn list_sessions_sanitizes_crafted_names_and_unicode_fields() -> Result<()> {
    // Filenames are untrusted too: a crafted name must not inject raw
    // newline/tab/CR/ESC (or unicode separators/bidi) into skip-notes.
    for c in ['\u{2028}', '\u{2029}', '\u{61c}', '\u{200e}', '\u{200f}'] {
        assert_eq!(safe_field(&c.to_string()), " ", "{c:?}");
    }
    for c in ('\u{202a}'..='\u{202e}').chain('\u{2066}'..='\u{2069}') {
        assert_eq!(safe_field(&c.to_string()), " ", "{c:?}");
    }
    let dir = tempfile::tempdir()?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
    let root = dir.path();
    fs::write(
        root.join("uni.json"),
        serde_json::json!({
            "root": "/a\u{2028}FAKE\u{2029}b\u{85}c\u{b}d\u{202e}e\u{2066}f\u{200e}g\u{200f}h\u{61c}i\u{202a}j",
            "state": {"model": "uni\u{2028}mod\u{202e}el\u{2066}x", "proposal": null}
        })
        .to_string(),
    )?;
    for name in [
        "evil\ninj.json",
        "evil2\tinj.json",
        "evil\u{1b}[31mRED\u{1b}[0m.json",
        "evil2\rCR.json",
        "uni\u{2028}inj.json",
        "bidi\u{202e}inj.json",
    ] {
        fs::write(root.join(name), "{}")?;
    }
    let (sessions, skipped) = list_sessions(root)?;
    assert_eq!(sessions.len(), 1, "{skipped:?}");
    assert_eq!(sessions[0].root, "/a FAKE b c d e f g h i j");
    assert_eq!(sessions[0].model, "uni mod el x");
    assert_eq!(skipped.len(), 6, "{skipped:?}");
    for note in &skipped {
        assert!(
            !note.chars().any(|c| {
                c.is_control()
                    || matches!(
                        c,
                        '\u{2028}'
                            | '\u{2029}'
                            | '\u{61c}'
                            | '\u{200e}'
                            | '\u{200f}'
                            | '\u{202a}'..='\u{202e}'
                            | '\u{2066}'..='\u{2069}'
                    )
            }),
            "{note:?}"
        );
    }
    Ok(())
}

#[test]
#[cfg(unix)]
fn list_sessions_fifo_lock_does_not_hang() -> Result<()> {
    // A FIFO named *.lock used to block `--sessions` forever on open-read.
    let dir = tempfile::tempdir()?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
    let root = dir.path();
    fs::write(
        root.join("fifo.json"),
        serde_json::json!({"state": {"model": "m"}}).to_string(),
    )?;
    let fifo = root.join("fifo.lock");
    // No libc/mkfifo dep: the system tool is enough for the test fixture.
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()?
            .success()
    );
    let (sessions, _) = list_sessions(root)?;
    assert_eq!(sessions.len(), 1);
    assert!(!sessions[0].locked, "a FIFO lockfile is not a live holder");
    Ok(())
}

#[test]
fn list_sessions_empty_directory() -> Result<()> {
    let dir = tempfile::tempdir()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
    }
    let (sessions, skipped) = list_sessions(dir.path())?;
    assert!(sessions.is_empty() && skipped.is_empty());
    let missing = dir.path().join("absent");
    let (sessions, skipped) = list_sessions(&missing)?;
    assert!(sessions.is_empty() && skipped.is_empty());
    Ok(())
}

pub fn list_sessions(dir: &Path) -> Result<(Vec<SessionSummary>, Vec<String>)> {
    if !dir.exists() {
        return Ok((vec![], vec![]));
    }
    ensure_private(dir, false)?;
    let mut sessions = Vec::new();
    let mut skipped = Vec::new();
    for entry in fs::read_dir(dir)? {
        // One bad entry must not abort the whole listing; `?` stays reserved
        // for read_dir itself above.
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                skipped.push(safe_field(&format!(
                    "Skipped unreadable session entry in {}",
                    dir.display()
                )));
                continue;
            }
        };
        let path = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            // Only .json-looking entries are worth a note; other files are noise.
            if name.to_string_lossy().ends_with(".json") {
                skipped.push(safe_field(&format!(
                    "Skipped unreadable session {}: {}",
                    name.to_string_lossy(),
                    path.display()
                )));
            }
            continue;
        };
        let Some(stem) = name.strip_suffix(".json") else {
            continue;
        };
        let note = |skipped: &mut Vec<String>| {
            // Filenames are untrusted: sanitize the whole note so a crafted
            // name/path cannot inject raw controls into stderr or /sessions.
            skipped.push(safe_field(&format!(
                "Skipped unreadable session {stem}: {}",
                path.display()
            )));
        };
        if !valid_name(stem) {
            note(&mut skipped);
            continue;
        }
        // symlink_metadata (not entry.metadata): symlinks, directories and
        // other non-regular *.json entries get a note instead of silence.
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) if m.file_type().is_file() => m,
            _ => {
                note(&mut skipped);
                continue;
            }
        };
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if meta.len() > 12_000_000 {
            note(&mut skipped);
            continue;
        }
        let Ok(data) = read_bounded(&path, 12_000_000) else {
            note(&mut skipped);
            continue;
        };
        let Ok(record) = serde_json::from_slice::<SummaryRecord>(&data) else {
            note(&mut skipped);
            continue;
        };
        sessions.push(SessionSummary {
            name: stem.to_owned(),
            root: if record.root.as_os_str().is_empty() {
                "-".into()
            } else {
                safe_field(&record.root.display().to_string())
            },
            model: if record.state.model.is_empty() {
                "-".into()
            } else {
                safe_field(&record.state.model)
            },
            modified,
            pending: record.state.proposal.is_some(),
            locked: locked(&path.with_extension("lock")),
        });
    }
    sessions.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.name.cmp(&b.name))
    });
    skipped.sort();
    Ok((sessions, skipped))
}

pub(crate) fn write_private(path: &Path, value: &impl Serialize) -> Result<()> {
    let dir = path.parent().unwrap();
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    {
        let mut writer = BufWriter::new(&mut tmp);
        serde_json::to_writer(&mut writer, value)?;
        writer.flush()?;
    }
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

// This preference is interactive only. A new HTTP endpoint requires a fresh choice.
#[derive(Serialize, Deserialize)]
struct Preference {
    model: String,
    endpoint: String,
    #[serde(default)]
    settings: crate::continuity::Settings,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    fallback_solo: bool,
}

fn preference_endpoint(base: &str, model: &str) -> String {
    // Prevent a previous client interpreting a newly supported CLI as an HTTP model.
    let prefix = if model.starts_with("cli:") { "v2-" } else { "" };
    format!("{prefix}{:x}", Sha256::digest(base))
}

fn bind_pool(provider: &Provider, data: &mut Vec<u8>, saved_only: bool) -> Result<()> {
    let specs = provider.pool.specs(saved_only);
    if !specs.is_empty() {
        serde_json::to_writer(data, &specs)?;
    }
    Ok(())
}

pub fn preference_scope(provider: &Provider, agents: &[Agent]) -> Result<String> {
    let mut data = serde_json::to_vec(&(
        &provider.router,
        agents,
        agents
            .iter()
            .map(|a| (&a.model, &a.instructions))
            .collect::<Vec<_>>(),
    ))?;
    bind_pool(provider, &mut data, true)?;
    Ok(format!("{:x}", Sha256::digest(data)))
}

pub fn default_model(
    base: &str,
    scope: &str,
) -> Result<Option<(String, crate::continuity::Settings, bool)>> {
    let dir = private_dir()?;
    if !dir.exists() {
        return Ok(None);
    }
    ensure_private(&dir, false)?;
    let path = dir.join("default-model");
    if !path.exists() {
        return Ok(None);
    }
    let pref: Preference = serde_json::from_slice(&read_bounded(&path, 8191)?)
        .context("Invalid default model file")?;
    ensure!(
        !pref.model.is_empty() && !pref.model.chars().any(char::is_control),
        "Invalid saved model"
    );
    if pref.endpoint != preference_endpoint(base, &pref.model) {
        return Ok(None);
    }
    ensure!(
        pref.scope.is_empty() || pref.scope == scope,
        "Router or profiles changed. Select your defaults again."
    );
    Ok(Some((pref.model, pref.settings, pref.fallback_solo)))
}

pub fn set_default(base: &str, scope: &str, state: Option<&State>) -> Result<()> {
    let dir = private_dir()?;
    ensure_private(&dir, true)?;
    let path = dir.join("default-model");
    ensure!(!path.is_symlink(), "Settings links are not allowed");
    if let Some(state) = state {
        let model = &state.model;
        ensure!(
            !model.is_empty() && model.len() <= 512 && !model.chars().any(char::is_control),
            "Choose a model first with /model"
        );
        write_private(
            &path,
            &Preference {
                endpoint: preference_endpoint(base, model),
                model: model.to_owned(),
                settings: state.settings.clone(),
                fallback_solo: state.fallback_solo,
                scope: if state.settings == Default::default() && !state.fallback_solo {
                    String::new()
                } else {
                    scope.to_owned()
                },
            },
        )?;
    } else if path.exists() {
        fs::remove_file(path)?;
    }
    Ok(())
}

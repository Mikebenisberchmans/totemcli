//! File scope comes from the operator or explicit local discovery. A worker never supplies a path.
pub mod plan;
pub mod recovery;
mod render;
use anyhow::{Context, Result, ensure};
pub(crate) use render::show_job_diff;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::{Component, Path},
};

const MAX_FILE: usize = 128 * 1024;

fn allowed(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && Path::new(path).components().all(|c| {
            let Component::Normal(s) = c else {
                return false;
            };
            let name = s.to_string_lossy().to_lowercase();
            !name.starts_with('.')
                && !name.ends_with(".env")
                && ![
                    "credential",
                    "secret",
                    "id_rsa",
                    "id_ed25519",
                    "private_key",
                    "token.json",
                ]
                .iter()
                .any(|k| name.contains(k))
                && (Path::new(path).file_name() != Some(s)
                    || ![
                        "pem", "p12", "pfx", "key", "sqlite", "sqlite3", "db", "sql", "der", "jks",
                        "dump", "kdbx",
                    ]
                    .contains(&name.rsplit('.').next().unwrap()))
        })
}

// Path completion stays in the current project and only reads one directory.
pub fn complete(root: &Path, prefix: &str) -> Vec<String> {
    let prefix = prefix.strip_prefix("./").unwrap_or(prefix);
    let (parent, partial) = prefix.rsplit_once('/').unwrap_or(("", prefix));
    if prefix.starts_with('/') || (!parent.is_empty() && !allowed(parent)) {
        return vec![];
    }
    let dir = root.join(parent);
    if !dir.canonicalize().is_ok_and(|path| path == dir) {
        return vec![];
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return vec![];
    };
    let mut options: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !name.starts_with(partial)
                || !allowed(&name)
                || !name.chars().all(super::provider::visible)
            {
                return None;
            }
            let kind = entry.file_type().ok()?;
            let mut path = format!("{}{name}", &prefix[..prefix.len() - partial.len()]);
            if kind.is_dir() {
                path.push('/');
            } else if !kind.is_file() || entry.metadata().ok()?.len() > MAX_FILE as u64 {
                return None;
            }
            Some(path)
        })
        .take(64)
        .collect();
    options.sort_unstable();
    options
}

pub async fn find(needle: &str) -> Result<Vec<String>> {
    use tokio::{
        io::{AsyncBufReadExt, BufReader},
        process::Command,
    };
    ensure!(!needle.is_empty(), "Usage: /find literal text");
    let mut child = Command::new("git")
        .args(["grep", "--no-color", "-IlFz", "-e", needle, "--", "."])
        .kill_on_drop(true)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("Install Git to use /find")?;
    let mut paths = BufReader::new(child.stdout.take().unwrap()).split(0);
    let mut matches = Vec::new();
    while let Some(bytes) = paths.next_segment().await? {
        if let Ok(path) = std::str::from_utf8(&bytes)
            && allowed(path)
            && path.chars().all(super::provider::visible)
        {
            if matches.len() == 30 {
                // Stop Git when the user already has a full page to choose from.
                let _ = child.kill().await;
                println!(
                    "  Showing the first 30 matches · /open #1 to attach · narrow /find to see more"
                );
                return Ok(matches);
            }
            matches.push(path.to_owned());
            println!("  #{}  {path}", matches.len());
        }
    }
    let status = child.wait().await?;
    ensure!(
        status.success() || status.code() == Some(1),
        "Search needs a Git working tree"
    );
    if matches.is_empty() {
        println!("  No matches in tracked files. Try a shorter phrase or /open PATH.");
    } else {
        println!("  {} matches · /open #1 to attach the first", matches.len());
    }
    Ok(matches)
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub path: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub create: bool,
}

impl Source {
    pub fn vacant(root: &Path, name: &str) -> Result<Self> {
        let name = name.strip_prefix("./").unwrap_or(name);
        ensure!(
            allowed(name) && name.chars().all(crate::provider::visible) && !name.ends_with('/'),
            "Choose a new project-relative source path."
        );
        let path = root.join(name);
        let parent = path.parent().context("Missing parent")?;
        ensure!(
            parent.is_dir() && parent.canonicalize()? == parent,
            "New files require an existing project directory without symlinks."
        );
        ensure!(
            matches!(path.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound),
            "{name} already exists. Refusing to overwrite it."
        );
        Ok(Self {
            path: name.to_owned(),
            text: String::new(),
            create: true,
        })
    }
    pub fn validate_inputs<'a>(
        root: &Path,
        inputs: impl IntoIterator<Item = &'a Source>,
    ) -> Result<()> {
        for input in inputs {
            if input.create {
                Self::vacant(root, &input.path)?;
                continue;
            }
            ensure!(
                Self::read(root, &input.path)?.text == input.text,
                "{} changed during this run. Review the latest file and try again.",
                input.path
            );
        }
        Ok(())
    }

    pub fn read(root: &Path, name: &str) -> Result<Self> {
        let name = name.strip_prefix("./").unwrap_or(name);
        ensure!(
            allowed(name),
            "Select a project-relative source file. Private and hidden paths are excluded."
        );
        let path = root.join(name);
        ensure!(
            path.canonicalize().with_context(|| format!(
                "Cannot open {name}. Use /find TEXT or a path relative to this directory."
            ))? == path,
            "Symlinks are excluded"
        );
        let meta = path.symlink_metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= MAX_FILE as u64,
            "Choose a regular text file up to 128 KiB"
        );
        let mut text = String::with_capacity(meta.len() as usize);
        fs::File::open(path)?
            .take((MAX_FILE + 1) as u64)
            .read_to_string(&mut text)?;
        ensure!(
            text.len() <= MAX_FILE && !text.contains('\0') && !text.contains("PRIVATE KEY-----"),
            "Binary, oversized or private key file"
        );
        Ok(Self {
            path: name.into(),
            text,
            create: false,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    file: Option<usize>,
    before: String,
    after: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edits {
    edits: Vec<Edit>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Change {
    source: Source,
    revised: String,
}

#[derive(Serialize, Deserialize)]
pub struct Proposal {
    // Keep the original single-file checkpoint representation.
    #[serde(flatten)]
    first: Change,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    others: Vec<Change>,
    #[serde(default)]
    pub checked: Vec<Source>,
    #[serde(default)]
    pub check_failed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub baseline_passed: bool,
}

impl Change {
    fn replacement(source: &Source, edit: Edit) -> Result<String> {
        let Edit {
            mut before,
            mut after,
            ..
        } = edit;
        ensure!(
            (source.text.is_empty() || !before.is_empty()) && before != after,
            "Empty or unchanged proposal"
        );
        if source.text.contains("\r\n") && !source.text.replace("\r\n", "").contains('\n') {
            before = before.replace("\r\n", "\n").replace('\n', "\r\n");
            after = after.replace("\r\n", "\n").replace('\n', "\r\n");
        }
        let start = source
            .text
            .find(&before)
            .context("Edit does not match the selected file")?;
        ensure!(
            source.text.rfind(&before) == Some(start),
            "Ambiguous edit. Include more surrounding lines."
        );
        ensure!(
            source.text.len() - before.len() + after.len() <= MAX_FILE,
            "Proposed file exceeds 128 KiB"
        );
        let revised = source.text.replacen(&before, &after, 1);
        ensure!(
            !revised.contains("PRIVATE KEY-----"),
            "Refusing private key material"
        );
        ensure!(
            source.text != revised && !revised.is_empty(),
            "Refusing unchanged or empty output"
        );
        for s in [&source.text, &revised] {
            let normalized;
            let text = if s.contains('\r') {
                normalized = s.replace("\r\n", "\n");
                normalized.as_str()
            } else {
                s.as_str()
            };
            ensure!(
                text.chars().all(super::provider::visible),
                "Cannot safely display this edit"
            );
        }
        Ok(revised)
    }

    fn preview(&self) -> String {
        if self.source.create {
            let path = &self.source.path;
            let mut patch = format!(
                "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n",
                self.revised.lines().count()
            );
            for line in self.revised.split_inclusive('\n') {
                patch.push('+');
                patch.push_str(line);
            }
            if !self.revised.ends_with('\n') {
                patch.push_str("\n\\ No newline at end of file\n");
            }
            return patch;
        }
        let old: Vec<_> = self.source.text.split_inclusive('\n').collect();
        let new: Vec<_> = self.revised.split_inclusive('\n').collect();
        let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
        let suffix = old[prefix..]
            .iter()
            .rev()
            .zip(new[prefix..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let start = prefix.saturating_sub(3);
        let old_end = old.len() - suffix;
        let new_end = new.len() - suffix;
        let tail = suffix.min(3);
        let mut result = format!(
            "--- a/{0}\n+++ b/{0}\n@@ -{1},{2} +{3},{4} @@\n",
            self.source.path,
            if old.is_empty() { 0 } else { start + 1 },
            old_end + tail - start,
            start + 1,
            new_end + tail - start
        );
        for (sign, lines) in [
            (' ', &old[start..prefix]),
            ('-', &old[prefix..old_end]),
            ('+', &new[prefix..new_end]),
            (' ', &old[old_end..old_end + tail]),
        ] {
            for line in lines {
                result.push(sign);
                result.push_str(line);
                if !line.ends_with('\n') {
                    result.push_str("\n\\ No newline at end of file\n");
                }
            }
        }
        result
    }

    fn stage(&self, root: &Path, text: &str) -> Result<tempfile::NamedTempFile> {
        let path = root.join(&self.source.path);
        if self.source.create {
            Source::vacant(root, &self.source.path)?;
        }
        let mut temp = tempfile::Builder::new()
            .prefix(".totemcode-stage-")
            .tempfile_in(path.parent().unwrap())?;
        temp.write_all(text.as_bytes())?;
        if !self.source.create {
            let metadata = path.symlink_metadata()?;
            let mode = metadata.permissions();
            ensure!(
                metadata.is_file() && !mode.readonly(),
                "Cannot replace {}",
                self.source.path
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                ensure!(metadata.nlink() == 1, "Cannot safely replace a hard link");
            }
            temp.as_file().set_permissions(mode)?;
        }
        temp.as_file().sync_all()?;
        Ok(temp)
    }

    fn restore(&self, root: &Path) -> Result<()> {
        if self.source.create {
            ensure!(
                Source::read(root, &self.source.path)?.text == self.revised,
                "Concurrent edit"
            );
            fs::remove_file(root.join(&self.source.path))?;
            return Ok(());
        }
        let original = self.stage(root, &self.source.text)?;
        ensure!(
            Source::read(root, &self.source.path)?.text == self.revised,
            "Concurrent edit"
        );
        original.persist(root.join(&self.source.path))?;
        Ok(())
    }
}

// Accept a single fenced response. Never extract a fragment from prose or
// choose among multiple answers. The caller still checks the full JSON value.
pub(crate) fn json_body(answer: &str) -> &str {
    let text = answer.trim();
    if let Some(block) = text.strip_prefix("```").and_then(|s| s.strip_suffix("```"))
        && let Some(body) = block.strip_prefix("json").or_else(|| {
            let (language, body) = block.split_once('\n')?;
            (language.trim().is_empty() || language.trim().eq_ignore_ascii_case("json"))
                .then_some(body)
        })
    {
        return body.trim();
    }
    text
}

impl Proposal {
    pub fn same_sources(&self, files: &[Source]) -> bool {
        self.files().map(|c| &c.source).eq(files)
    }

    pub fn new(files: &[Source], answer: &str) -> Result<Self> {
        ensure!(!files.is_empty(), "Select a source file");
        let answer = json_body(answer);
        let edits = if files.len() == 1 {
            vec![
                serde_json::from_str::<Edit>(answer)
                    .context("Expected one JSON edit with before and after")?,
            ]
        } else {
            serde_json::from_str::<Edits>(answer)
                .context("Expected an edits array with file, before and after")?
                .edits
        };
        Self::from_edits(files, edits)
    }

    pub fn replace_file(file: &Source, after: String) -> Result<Self> {
        let edit = Edit {
            file: None,
            before: file.text.clone(),
            after,
        };
        Self::from_edits(std::slice::from_ref(file), vec![edit])
    }

    fn from_edits(files: &[Source], edits: Vec<Edit>) -> Result<Self> {
        ensure!(
            !edits.is_empty() && edits.len() <= files.len(),
            "Supply one edit per changed file"
        );
        let mut replacements: Vec<Option<String>> = vec![None; files.len()];
        for edit in edits {
            let number = edit.file.unwrap_or(if files.len() == 1 { 1 } else { 0 });
            ensure!(
                (1..=files.len()).contains(&number),
                "Choose a supplied file number"
            );
            let slot = &mut replacements[number - 1];
            ensure!(slot.is_none(), "Duplicate edit for file {number}");
            *slot = Some(
                Change::replacement(&files[number - 1], edit)
                    .with_context(|| format!("Invalid replacement for file {number}"))?,
            );
        }
        ensure!(
            files
                .iter()
                .zip(&replacements)
                .all(|(file, change)| !file.create || change.is_some()),
            "Provide contents for every requested new file."
        );
        let mut changes = files
            .iter()
            .zip(replacements)
            .map(|(source, replacement)| Change {
                source: source.clone(),
                revised: replacement.unwrap_or_else(|| source.text.clone()),
            });
        Ok(Self {
            first: changes.next().unwrap(),
            others: changes.collect(),
            checked: vec![],
            check_failed: false,
            baseline_passed: false,
        })
    }

    fn files(&self) -> impl Iterator<Item = &Change> {
        std::iter::once(&self.first).chain(&self.others)
    }

    fn changed(&self) -> impl Iterator<Item = &Change> {
        self.files().filter(|f| f.source.text != f.revised)
    }

    pub fn revised(&self) -> Vec<Source> {
        self.files()
            .map(|f| Source {
                path: f.source.path.clone(),
                text: f.revised.clone(),
                create: false,
            })
            .collect()
    }

    pub fn preview(&self) -> String {
        self.changed().map(Change::preview).collect()
    }

    pub fn already_applied(&self, root: &Path) -> bool {
        self.changed().all(|f| {
            Source::read(root, &f.source.path).is_ok_and(|source| source.text == f.revised)
        })
    }

    pub fn validate_base(&self, root: &Path) -> Result<()> {
        Source::validate_inputs(root, self.files().map(|f| &f.source).chain(&self.checked))
    }

    pub const PASSED_CHECKS: &str = "TotemCLI ran the configured checks on this change in isolation. They passed. Test contents and coverage are not provided.";

    // Share a verdict only. Test files, paths and captured output stay local.
    pub fn check_status(&self, root: &Path, applied: bool) -> &'static str {
        if self.check_failed {
            return "Checks failed or did not finish.";
        }
        if self.checked.is_empty() {
            return "No checks recorded.";
        }
        let current = if applied {
            self.files()
                .all(|f| Source::read(root, &f.source.path).is_ok_and(|s| s.text == f.revised))
                && Source::validate_inputs(root, self.checked.iter()).is_ok()
        } else {
            self.validate_base(root).is_ok()
        };
        if current {
            Self::PASSED_CHECKS
        } else {
            "Inputs changed. Earlier check results are stale."
        }
    }

    pub fn apply(&self, root: &Path) -> Result<()> {
        ensure!(
            !self.check_failed,
            "The pending test failed or did not finish. Retry /check pending or /discard this patch."
        );
        self.validate_base(root)?;
        // Prepare every replacement before changing any file. Each rename is
        // atomic. A whole group of renames is not a filesystem transaction.
        let staged = self
            .changed()
            .map(|f| Ok((f, f.stage(root, &f.revised)?)))
            .collect::<Result<Vec<_>>>()?;
        recovery::commit(root, self, staged)
    }

    fn commit_staged(root: &Path, staged: Vec<(&Change, tempfile::NamedTempFile)>) -> Result<()> {
        let mut written: Vec<&Change> = vec![];
        for (file, temp) in staged {
            let result = (|| -> Result<()> {
                Source::validate_inputs(root, [&file.source])?;
                let path = root.join(&file.source.path);
                if file.source.create {
                    temp.persist_noclobber(path)?;
                } else {
                    temp.persist(path)?;
                }
                Ok(())
            })();
            if let Err(error) = result {
                let conflicts: Vec<_> = written
                    .into_iter()
                    .rev()
                    .filter(|f| f.restore(root).is_err())
                    .map(|f| f.source.path.as_str())
                    .collect();
                ensure!(
                    conflicts.is_empty(),
                    "Apply failed ({error}). Review these files manually: {}",
                    conflicts.join(", ")
                );
                return Err(error.context("Apply failed. No changes retained."));
            }
            written.push(file);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multi_file_rejects_unknown_repeated_and_path_based_targets() {
        let files = ["a.rs", "b.rs"].map(|p| Source {
            path: p.into(),
            text: "before".into(),
            create: false,
        });
        for edits in [
            r#"[]"#,
            r#"[{"file":0,"before":"before","after":"a"}]"#,
            r#"[{"file":3,"before":"before","after":"a"}]"#,
            r#"[{"file":1,"before":"before","after":"a","path":"outside"}]"#,
            r#"[{"file":2,"before":"before","after":"a"},{"file":2,"before":"before","after":"b"}]"#,
            r#"[{"file":1,"before":"before","after":"a"},{"file":2,"before":"missing","after":"b"}]"#,
        ] {
            assert!(Proposal::new(&files, &format!(r#"{{"edits":{edits}}}"#)).is_err());
        }
    }

    #[test]
    fn commit_rolls_back_an_earlier_change_and_preserves_a_concurrent_edit() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let files = ["a.rs", "b.rs"].map(|p| Source {
            path: p.into(),
            text: "old".into(),
            create: false,
        });
        for f in &files {
            fs::write(root.join(&f.path), &f.text)?;
        }
        let proposal = Proposal::new(
            &files,
            r#"{"edits":[{"file":1,"before":"old","after":"A"},{"file":2,"before":"old","after":"B"}]}"#,
        )?;
        let staged = proposal
            .changed()
            .map(|f| Ok((f, f.stage(&root, &f.revised)?)))
            .collect::<Result<Vec<_>>>()?;
        proposal.validate_base(&root)?;
        fs::write(root.join("b.rs"), "manual")?;
        assert!(Proposal::commit_staged(&root, staged).is_err());
        assert_eq!(fs::read_to_string(root.join("a.rs"))?, "old");
        assert_eq!(fs::read_to_string(root.join("b.rs"))?, "manual");
        fs::write(root.join("a.rs"), "newer")?;
        assert!(proposal.first.restore(&root).is_err());
        assert_eq!(fs::read_to_string(root.join("a.rs"))?, "newer");
        Ok(())
    }
    #[test]
    fn edit_is_explicit_unique_and_stale_safe() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().canonicalize()?;
        let file = dir.join("demo.rs");
        fs::write(&file, "aa\r\none\r\n")?;
        let read = || Source::read(&dir, "demo.rs").unwrap();
        for invalid in [
            r#"{"before":"a","after":"b"}"#,
            r#"{"before":"invalid","after":"b"}"#,
            r#"{"before":"one","after":"b","path":"oops"}"#,
            r#"{"before":"one","after":"\u001b[31m"}"#,
        ] {
            assert!(Proposal::new(&[read()], invalid).is_err());
        }
        let proposal = Proposal::new(&[read()], r#"{"before":"one\n","after":"two\n"}"#)?;
        assert!(proposal.preview().contains("-one\r\n+two"));
        assert_eq!(read().text, "aa\r\none\r\n");
        proposal.apply(&dir)?;
        assert_eq!(read().text, "aa\r\ntwo\r\n");
        assert!(proposal.apply(&dir).is_err());
        fs::write(&file, "manual change")?;
        assert!(proposal.apply(&dir).is_err());
        assert_eq!(read().text, "manual change");
        Ok(())
    }

    #[test]
    fn changed_verification_input_blocks_apply() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().canonicalize()?;
        fs::write(dir.join("calc.py"), "value = 1")?;
        fs::write(dir.join("checks.py"), "import calc\nassert calc.value == 2")?;
        let mut proposal = Proposal::new(
            &[Source::read(&dir, "calc.py")?],
            r#"{"before":"1","after":"2"}"#,
        )?;
        proposal.checked.push(Source::read(&dir, "checks.py")?);
        proposal.validate_base(&dir)?;
        fs::write(dir.join("checks.py"), "import calc\nassert calc.value == 3")?;
        assert!(proposal.apply(&dir).is_err());
        assert_eq!(fs::read_to_string(dir.join("calc.py"))?, "value = 1");
        Ok(())
    }

    #[test]
    fn completion_skips_private_and_external_paths() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        fs::create_dir(root.join("src"))?;
        for path in [
            "src/main.rs",
            "src/more code.rs",
            "src/.env",
            "src/private_key.txt",
            "src/file.pem",
        ] {
            fs::write(root.join(path), "demo")?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("src"), root.join("link"))?;
        assert_eq!(complete(&root, ""), ["src/"]);
        assert_eq!(complete(&root, "src/"), ["src/main.rs", "src/more code.rs"]);
        assert_eq!(complete(&root, "./src/ma"), ["src/main.rs"]);
        for path in ["link/", "../", "src/../../", "/"] {
            assert!(complete(&root, path).is_empty());
        }
        Ok(())
    }
    #[test]
    fn empty_existing_file_is_a_modification() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("empty.rs"), "")?;
        let file = Source::read(&dir.path().canonicalize()?, "empty.rs")?;
        let patch = Proposal::new(&[file], r#"{"before":"","after":"fn main() {}\n"}"#)?;
        assert!(patch.preview().contains("@@ -0,0 +1,1 @@"));
        patch.apply(&dir.path().canonicalize()?)?;
        assert_eq!(
            fs::read_to_string(dir.path().join("empty.rs"))?,
            "fn main() {}\n"
        );
        Ok(())
    }

    #[test]
    fn private_paths_are_not_selectable() {
        assert!(allowed("app/db/models.py"));
        assert!(allowed("app/sql/queries.rs"));
        assert!(!allowed("app/sql/private.db"));
        for path in [
            ".env",
            ".env.test",
            "x/a.env",
            "../other",
            "src/../../x",
            "/etc/passwd",
            ".git/config",
            "src/credentials.json",
            "id_rsa",
            "test.key",
        ] {
            assert!(!allowed(path), "{path}");
        }
    }
}

//! Only the operator can select a file. Model output never supplies a path or command.
use anyhow::{Context, Result, ensure};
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
                && ![
                    "pem", "p12", "pfx", "key", "sqlite", "sqlite3", "db", "sql", "der", "jks",
                    "dump", "kdbx",
                ]
                .contains(&name.rsplit('.').next().unwrap())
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
                || super::provider::clean(&name) != name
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
            && super::provider::clean(path) == path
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

#[derive(Clone, Serialize, Deserialize)]
pub struct Source {
    pub path: String,
    pub text: String,
}

impl Source {
    pub fn validate_inputs(&self, root: &Path, inputs: &[Source]) -> Result<()> {
        for input in std::iter::once(self).chain(inputs) {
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
        let mut text = String::new();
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
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    before: String,
    after: String,
}

#[derive(Serialize, Deserialize)]
pub struct Proposal {
    pub source: Source,
    pub revised: String,
    #[serde(default)]
    pub checked: Vec<Source>,
}

impl Proposal {
    pub fn new(source: Source, answer: &str) -> Result<Self> {
        let answer = answer.trim();
        let answer = answer
            .strip_prefix("```json")
            .and_then(|s| s.strip_suffix("```"))
            .unwrap_or(answer);
        let Edit {
            mut before,
            mut after,
        } = serde_json::from_str(answer).context("Expected one JSON edit with before and after")?;
        ensure!(
            !before.is_empty() && before != after,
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
            source.text != revised && !revised.is_empty(),
            "Refusing unchanged or empty output"
        );
        for s in [&source.text, &revised] {
            let normalized = s.replace("\r\n", "\n");
            ensure!(
                super::provider::clean(&normalized) == normalized,
                "Cannot safely display this edit"
            );
        }
        Ok(Self {
            source,
            revised,
            checked: vec![],
        })
    }

    pub fn preview(&self) -> String {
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
            "--- a/{0}\n+++ b/{0}\n@@ -{1},{2} +{1},{3} @@\n",
            self.source.path,
            start + 1,
            old_end + tail - start,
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

    pub fn validate_base(&self, root: &Path) -> Result<()> {
        self.source.validate_inputs(root, &self.checked)
    }

    pub fn apply(&self, root: &Path) -> Result<()> {
        self.validate_base(root)?;
        let path = root.join(&self.source.path);
        let mode = path.metadata()?.permissions();
        ensure!(!mode.readonly(), "File is read-only");
        let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        temp.write_all(self.revised.as_bytes())?;
        temp.as_file().set_permissions(mode)?;
        temp.as_file().sync_all()?;
        self.validate_base(root)?;
        temp.persist(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
            assert!(Proposal::new(read(), invalid).is_err());
        }
        let proposal = Proposal::new(read(), r#"{"before":"one\n","after":"two\n"}"#)?;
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
            Source::read(&dir, "calc.py")?,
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
    fn private_paths_are_not_selectable() {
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

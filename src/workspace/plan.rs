//! Local, bounded test-first discovery. No repository code runs while planning.
use super::Source;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    process::Stdio,
};
use tokio::{io::AsyncReadExt, process::Command};

pub struct Plan {
    pub task: String,
    pub target: Source,
    pub checks: Vec<Source>,
}

impl Plan {
    pub fn json(&self) -> Value {
        json!({
            "editable":self.target.path, "test":self.checks[0].path,
            "supporting":self.checks[1..].iter().map(|s| &s.path).collect::<Vec<_>>(),
            "bytes": self.target.text.len() + self.checks.iter().map(|s| s.text.len()).sum::<usize>()
        })
    }

    pub fn describe(&self) {
        eprintln!(
            "  Proposed scope · {} bytes · edit {}",
            self.json()["bytes"],
            self.target.path
        );
        eprintln!("  Test · {}", self.checks[0].path);
        for f in &self.checks[1..] {
            eprintln!("  Read only · {}", f.path);
        }
    }
}

fn entry(path: &str) -> bool {
    let name = Path::new(path).file_stem().unwrap().to_string_lossy();
    matches!(name.as_ref(), "test" | "tests" | "check" | "checks")
        || name.starts_with("test_")
        || name.starts_with("check_")
        || name.ends_with("_test")
        || name.ends_with("_tests")
        || path.ends_with("/lib.rs")
        || path == "lib.rs"
}

pub fn read_only(path: &str) -> bool {
    entry(path)
        || path.ends_with("__init__.py")
        || path.ends_with("/mod.rs")
        || path == "mod.rs"
        || path.split('/').any(|part| matches!(part, "test" | "tests"))
}

fn eligible(path: &str) -> bool {
    super::allowed(path)
        && path.chars().all(crate::provider::visible)
        && (path.ends_with(".py") || path.ends_with(".rs"))
        && !path.split('/').any(|part| {
            matches!(
                part,
                "build.rs"
                    | "target"
                    | "dist"
                    | "build"
                    | "node_modules"
                    | "vendor"
                    | "venv"
                    | "generated"
                    | "fixtures"
                    | "third_party"
            )
        })
}

fn safe_read(root: &Path, name: &str) -> Option<Source> {
    let src = Source::read(root, name).ok()?;
    let text = src.text.to_ascii_lowercase();
    let private = [
        "api_key",
        "api-key",
        "access_token",
        "password",
        "bearer ",
        "client_secret",
        "github_pat_",
        "sk-proj-",
    ];
    (!private.iter().any(|m| text.contains(m))).then_some(src)
}

// Resolve only direct local modules. Package managers and dynamic imports
// are left to explicit selection. A missing module stops verification.
fn imports(file: &Source, known: impl Fn(&str) -> bool) -> BTreeSet<String> {
    let here = Path::new(&file.path);
    let parent = here.parent().unwrap();
    let mut edges = BTreeSet::new();
    let mut add = |base: &Path, name: &str| {
        if let Some(path) = base.join(name).to_str()
            && eligible(path)
            && known(path)
            && path != file.path
        {
            edges.insert(path.to_owned());
        }
    };
    if file.path == "Cargo.toml" {
        for path in ["src/lib.rs", "src/main.rs"] {
            add(parent, path);
        }
        return edges;
    }
    for line in file.text.lines().map(str::trim) {
        if file.path.ends_with(".py") {
            let mut parts = line.split_whitespace();
            let Some(kind @ ("from" | "import")) = parts.next() else {
                continue;
            };
            let Some(module) = parts.next() else { continue };
            let relative = module.starts_with('.');
            let name = module
                .trim_end_matches(',')
                .trim_start_matches('.')
                .replace('.', "/");
            let base = if relative { parent } else { Path::new("") };
            for (i, _) in name.match_indices('/') {
                add(base, &format!("{}/__init__.py", &name[..i]));
            }
            if !name.is_empty() {
                add(base, &format!("{name}.py"));
                add(base, &format!("{name}/__init__.py"));
            }
            if kind == "from"
                && parts.next() == Some("import")
                && let Some(child) = parts.next()
            {
                let dir = base.join(&name);
                add(&dir, &format!("{}.py", child.trim_end_matches(',')));
            }
        } else {
            let line = line.strip_prefix("#[cfg(test)]").unwrap_or(line).trim();
            let line = line
                .strip_prefix("pub ")
                .or_else(|| line.strip_prefix("pub(crate) "))
                .unwrap_or(line);
            let Some((name, _)) = line.strip_prefix("mod ").and_then(|m| m.split_once(';')) else {
                continue;
            };
            let base = if matches!(
                here.file_name().unwrap().to_str(),
                Some("lib.rs" | "main.rs" | "mod.rs")
            ) || entry(&file.path)
            {
                parent.to_path_buf()
            } else {
                parent.join(here.file_stem().unwrap())
            };
            add(&base, &format!("{name}.rs"));
            add(&base, &format!("{name}/mod.rs"));
        }
    }
    edges
}

fn score(name: &str, body: &str, terms: &BTreeSet<String>) -> usize {
    let path = name.to_ascii_lowercase();
    let text = body.to_ascii_lowercase();
    terms
        .iter()
        .map(|t| {
            if path
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|w| w == t)
            {
                12
            } else if path.contains(t) {
                7
            } else if text.contains(&format!("def {t}")) || text.contains(&format!("fn {t}")) {
                5
            } else if text.contains(t) {
                1
            } else {
                0
            }
        })
        .sum()
}

pub async fn discover(root: &Path, task: &str, guards: &[String]) -> Result<Plan> {
    ensure!(
        !task.is_empty() && task.len() <= 32_000,
        "Provide a task with a function, file or test name."
    );
    let query = if task.starts_with('@') {
        crate::split(task).1
    } else {
        task
    };
    let terms: BTreeSet<_> = query
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::to_ascii_lowercase)
        .filter(|w| {
            w.len() >= 3
                && !matches!(
                    w.as_str(),
                    "fix"
                        | "the"
                        | "and"
                        | "this"
                        | "that"
                        | "for"
                        | "return"
                        | "with"
                        | "when"
                        | "failing"
                        | "test"
                        | "tests"
                        | "bug"
                        | "issue"
                        | "repair"
                        | "from"
                        | "python"
                        | "rust"
                )
        })
        .take(16)
        .collect();
    ensure!(
        !terms.is_empty(),
        "Name the failing check or function, or use /open and /test."
    );
    let known = inventory(root, guards).await?;
    let mut entries: Vec<_> = known.iter().filter(|s| entry(s)).collect();
    entries.sort_by_cached_key(|s| std::cmp::Reverse(score(s, "", &terms)));
    let mut cache = BTreeMap::new();
    let mut best = None;
    let mut tie = false;
    let mut bytes = 0;
    for test in entries.into_iter().take(128) {
        tokio::task::yield_now().await;
        let mut ordered = vec![test.clone()];
        let mut index = 0;
        while index < ordered.len() && ordered.len() <= 8 {
            let name = &ordered[index];
            if !cache.contains_key(name) {
                let Some(src) = safe_read(root, name) else {
                    break;
                };
                bytes += src.text.len();
                ensure!(
                    bytes <= 8 * 1024 * 1024,
                    "Discovery reached 8 MiB. Narrow the project or use /open and /test."
                );
                cache.insert(name.clone(), src);
            }
            for edge in imports(&cache[name], |p| known.contains(p)) {
                if !ordered.contains(&edge) {
                    ordered.push(edge);
                }
            }
            index += 1;
        }
        if index != ordered.len() {
            continue;
        }
        let targets: Vec<_> = ordered.iter().skip(1).filter(|s| !read_only(s)).collect();
        let test_score = score(test, &cache[test].text, &terms);
        for name in &targets {
            let target_score = score(name, &cache[*name].text, &terms);
            if target_score == 0 && (targets.len() > 1 || test_score == 0) {
                continue;
            }
            let rank = target_score * 2 + test_score;
            let current = best.as_ref().map_or(0, |(n, _, _)| *n);
            if rank > current {
                best = Some((rank, (*name).clone(), ordered.clone()));
                tie = false;
            } else if rank == current {
                tie = true;
            }
        }
    }
    let (_, target, ids) = best.context(
        "No linked regression found. Name a tracked Python or Rust test, or use /open and /test.",
    )?;
    ensure!(
        !tie,
        "Several scopes match. Name the file or test more precisely, or use /open and /test."
    );
    ensure!(
        ids.iter().map(|s| cache[s].text.len()).sum::<usize>() <= 96 * 1024,
        "Scope exceeds 96 KiB. Select files explicitly."
    );
    let checks = ids
        .into_iter()
        .filter(|id| id != &target)
        .map(|id| cache.remove(&id).unwrap())
        .collect();
    Ok(Plan {
        task: task.to_owned(),
        target: cache.remove(&target).unwrap(),
        checks,
    })
}

async fn inventory(root: &Path, guards: &[String]) -> Result<BTreeSet<String>> {
    let mut git = Command::new("git")
        .args(["ls-files", "-z", "--cached", "--", "*.rs", "*.py"])
        .current_dir(root)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut inventory = Vec::new();
    git.stdout
        .take()
        .unwrap()
        .take(2_000_001)
        .read_to_end(&mut inventory)
        .await?;
    ensure!(
        inventory.len() <= 2_000_000,
        "Large checkout. Plan from a subdirectory or use /open."
    );
    ensure!(
        git.wait().await?.success(),
        "Planning requires a Git checkout. Use /open and /test for other projects."
    );
    let known: BTreeSet<_> = inventory
        .split(|c| *c == 0)
        .filter_map(|s| std::str::from_utf8(s).ok())
        .filter(|s| eligible(s) && !guards.iter().any(|g| Path::new(g) == Path::new(s)))
        .map(str::to_owned)
        .collect();
    Ok(known)
}

pub async fn trace(root: &Path, files: &[Source], guards: &[String]) -> Result<Vec<Source>> {
    ensure!(
        !files.is_empty(),
        "Select a starting file with /open or --file."
    );
    let tracked = if root.ancestors().any(|d| d.join(".git").exists()) {
        Some(inventory(root, guards).await?)
    } else {
        None
    };
    let mut seen: BTreeSet<_> = files.iter().map(|s| s.path.clone()).collect();
    let mut pending = files.to_vec();
    let mut size: usize = files.iter().map(|f| f.text.len()).sum();
    ensure!(
        size <= 96 * 1024,
        "Trace exceeds 96 KiB. Choose a narrower starting point."
    );
    let mut index = 0;
    while index < pending.len() {
        let edges = imports(&pending[index], |p| {
            if let Some(known) = &tracked {
                known.contains(p)
            } else {
                !guards.iter().any(|g| Path::new(g) == Path::new(p)) && root.join(p).is_file()
            }
        });
        for path in edges {
            if !seen.insert(path.clone()) {
                continue;
            }
            let source = safe_read(root, &path)
                .context("A linked file was excluded. Review the scope manually.")?;
            size += source.text.len();
            ensure!(
                size <= 96 * 1024 && pending.len() < 16,
                "Trace exceeds 16 files or 96 KiB. Choose a narrower starting point."
            );
            pending.push(source);
        }
        index += 1;
    }
    Ok(pending.split_off(files.len()))
}

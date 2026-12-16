//! Local health report for `totemcli doctor`. Read-only: no model call, no
//! network, and no secret values are ever printed.

use std::{
    env,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const VERSION_TIMEOUT: Duration = Duration::from_secs(2);
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    if Path::new(name).is_absolute() {
        return Path::new(name).is_file().then(|| PathBuf::from(name));
    }
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .map(|p| p.join(name))
        .find(|p| is_executable(p))
}

fn run_capture(program: &Path, args: &[&str], timeout: Duration) -> Option<(bool, String)> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return None,
        }
    };
    let output = child.wait_with_output().ok()?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    if text.trim().is_empty() {
        text = String::from_utf8_lossy(&output.stderr).into_owned();
    }
    Some((status.success(), text))
}

fn first_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(crate::provider::clean(line).chars().take(160).collect())
}

fn probe(program: &Path, args: &[&str], timeout: Duration) -> Option<String> {
    run_capture(program, args, timeout).and_then(|(ok, out)| ok.then(|| first_line(&out)).flatten())
}

fn redact_url(url: &str) -> String {
    let mut text: String = crate::provider::clean(url.trim()).into_owned();
    if let Some(i) = text.find(['?', '#']) {
        text.truncate(i);
    }
    let Some(scheme_end) = text.find("://") else {
        return text;
    };
    let rest_start = scheme_end + 3;
    let authority_end = text[rest_start..]
        .find('/')
        .map(|i| rest_start + i)
        .unwrap_or(text.len());
    let Some(at) = text[rest_start..authority_end]
        .rfind('@')
        .map(|i| rest_start + i)
    else {
        return text;
    };
    format!("{}://***@{}", &text[..scheme_end], &text[at + 1..])
}

fn platform() -> String {
    let os = match env::consts::OS {
        "macos" => "macOS",
        "linux" => "Linux",
        other => other,
    };
    format!("{os} · {}", env::consts::ARCH)
}

fn env_names() -> Vec<String> {
    let mut names: Vec<String> = env::vars_os()
        .filter_map(|(key, _)| key.into_string().ok())
        .filter(|key| key.starts_with("TOTEMCLI_") || key.starts_with("TOTEMCODE_"))
        .collect();
    names.sort();
    names.dedup();
    names
}

fn pool_count(dir: &Path) -> String {
    let path = dir.join("model-pool");
    if !path.try_exists().unwrap_or(false) {
        return "0 saved member(s)".to_owned();
    }
    match crate::journal::read_bounded(&path, 128 * 1024) {
        Ok(data) => match serde_json::from_slice::<Vec<serde_json::Value>>(&data) {
            Ok(members) => format!("{} saved member(s)", members.len()),
            Err(_) => "unreadable saved pool".to_owned(),
        },
        Err(_) => "unreadable saved pool".to_owned(),
    }
}

pub fn run() -> bool {
    let mut lines = vec!["TotemCLI doctor · local checks only · no model call".to_owned()];
    let mut failures = 0_u32;

    lines.push(String::new());
    lines.push("System".to_owned());
    lines.push(format!(
        "  version     totemcli {}",
        env!("CARGO_PKG_VERSION")
    ));
    lines.push(format!("  platform    {}", platform()));

    lines.push(String::new());
    lines.push("Isolated verifier".to_owned());
    if cfg!(target_os = "macos") {
        let sandbox = Path::new("/usr/bin/sandbox-exec");
        if is_executable(sandbox) {
            lines.push(
                "  [PASS] sandbox-exec · /usr/bin/sandbox-exec present and executable".to_owned(),
            );
        } else {
            failures += 1;
            lines.push(
                "  [FAIL] sandbox-exec · missing or not executable at /usr/bin/sandbox-exec"
                    .to_owned(),
            );
        }
        match find_on_path("xcrun") {
            Some(xcrun) => match probe(&xcrun, &["--find", "clang"], PROBE_TIMEOUT) {
                Some(path) => {
                    lines.push(format!("  [PASS] clang     · xcrun --find clang · {path}"))
                }
                None => {
                    failures += 1;
                    lines.push("  [FAIL] clang     · xcrun --find clang failed".to_owned());
                }
            },
            None => {
                failures += 1;
                lines.push("  [FAIL] clang     · xcrun not found on PATH".to_owned());
            }
        }
    } else {
        lines.push(
            "  [info] sandbox-exec · n/a on this platform · isolated verifier is macOS-only"
                .to_owned(),
        );
        lines.push("  [info] clang     · n/a on this platform · xcrun is macOS-only".to_owned());
    }
    match find_on_path("python3") {
        Some(python) => {
            match probe(&python, &["--version"], PROBE_TIMEOUT) {
                Some(version) => lines.push(format!(
                    "  [PASS] python3   · {} · {version}",
                    python.display()
                )),
                None => lines.push(format!(
                    "  [warn] python3   · {} · --version failed",
                    python.display()
                )),
            }
            match probe(
                &python,
                &["-c", "import pytest; print(pytest.__version__)"],
                PROBE_TIMEOUT,
            ) {
                Some(version) => lines.push(format!("  [PASS] pytest    · importable · {version}")),
                None => {
                    lines.push("  [warn] pytest    · not importable for this python3".to_owned())
                }
            }
        }
        None => {
            failures += 1;
            lines.push("  [FAIL] python3   · not found on PATH".to_owned());
            lines.push("  [warn] pytest    · not checked · python3 missing".to_owned());
        }
    }

    lines.push(String::new());
    lines.push("State directory".to_owned());
    match crate::journal::private_dir() {
        Ok(dir) => {
            lines.push("  path        ~/.totemcode".to_owned());
            if dir.try_exists().unwrap_or(false) {
                #[cfg(unix)]
                let mode = dir.metadata().ok().map(|meta| {
                    use std::os::unix::fs::PermissionsExt;
                    format!("0{:03o}", meta.permissions().mode() & 0o777)
                });
                #[cfg(not(unix))]
                let mode: Option<String> = None;
                match &mode {
                    Some(mode) if mode == "0700" => {
                        lines.push(format!("  exists      yes · mode {mode}"))
                    }
                    Some(mode) => {
                        lines.push(format!("  exists      yes · mode {mode} (expected 0700)"))
                    }
                    None => lines.push("  exists      yes".to_owned()),
                }
                let connections = if dir.join("connections").is_file() {
                    "present"
                } else {
                    "missing"
                };
                lines.push(format!("  connections {connections}"));
                lines.push(format!("  pool        {}", pool_count(&dir)));
            } else {
                lines.push("  exists      no · created on first connection or session".to_owned());
                lines.push("  connections missing".to_owned());
                lines.push("  pool        0 saved member(s)".to_owned());
            }
        }
        Err(_) => lines.push("  unavailable · no absolute HOME directory".to_owned()),
    }

    lines.push(String::new());
    lines.push("Configuration".to_owned());
    let names = env_names();
    lines.push(format!(
        "  env set     {}",
        if names.is_empty() {
            "(none)".to_owned()
        } else {
            names.join(", ")
        }
    ));
    match crate::provider::config("TOTEMCLI_BASE_URL") {
        Some(url) => lines.push(format!("  base URL    {}", redact_url(&url))),
        None => lines.push(format!(
            "  base URL    not set · default {}",
            crate::provider::DEFAULT_BASE
        )),
    }
    lines.push(format!(
        "  router URL  {}",
        if crate::provider::config("TOTEMCLI_ROUTER_URL").is_some() {
            "set"
        } else {
            "not set"
        }
    ));
    lines.push(format!(
        "  agents      {}",
        if crate::provider::config("TOTEMCLI_AGENTS").is_some() {
            "set (TOTEMCLI_AGENTS)"
        } else {
            "not set"
        }
    ));

    lines.push(String::new());
    lines.push("Native CLIs".to_owned());
    for name in ["codex", "claude"] {
        match find_on_path(name) {
            Some(path) => match probe(&path, &["--version"], VERSION_TIMEOUT) {
                Some(version) => lines.push(format!("  {name:<12}{} · {version}", path.display())),
                None => lines.push(format!(
                    "  {name:<12}{} · --version failed or timed out",
                    path.display()
                )),
            },
            None => lines.push(format!("  {name:<12}not found on PATH")),
        }
    }

    lines.push(String::new());
    if failures == 0 {
        lines.push("  Result      PASS · no required checks failed".to_owned());
    } else {
        lines.push(format!(
            "  Result      FAIL · {failures} required check(s) failed"
        ));
    }

    let mut stdout = std::io::stdout().lock();
    for line in &lines {
        if let Err(err) = writeln!(stdout, "{line}") {
            return err.kind() == std::io::ErrorKind::BrokenPipe && failures == 0;
        }
    }
    failures == 0
}

#[cfg(test)]
mod tests {
    use super::{first_line, redact_url};

    #[test]
    fn redacts_url_credentials_and_query() {
        assert_eq!(
            redact_url("https://user:secret@example.com/v1?key=1"),
            "https://***@example.com/v1"
        );
        assert_eq!(
            redact_url("http://127.0.0.1:11434/v1"),
            "http://127.0.0.1:11434/v1"
        );
    }

    #[test]
    fn first_line_skips_blanks() {
        assert_eq!(
            first_line("\n  \ncodex 1.0\nmore"),
            Some("codex 1.0".to_owned())
        );
        assert_eq!(first_line(" \n"), None);
    }
}

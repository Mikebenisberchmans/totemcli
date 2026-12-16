//! Local health report for `totemcli doctor`. Read-only: no model call, no
//! network, and no secret values are ever printed.

use std::{
    env,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const VERSION_TIMEOUT: Duration = Duration::from_secs(2);
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const HIDDEN_URL: &str = "(value hidden · not a valid http(s) URL)";
const CHILD_ENV: &[&str] = &["PATH", "HOME", "TERM", "LANG", "LC_ALL", "TMPDIR"];

pub const HELP: &str = "\
totemcli doctor · local health report · no model call, no network
Usage: totemcli doctor [--help]
Prints system, isolated-verifier, state-directory, configuration and native-CLI checks.
Secret values are never printed. Exit code is 1 when a required check fails.";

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

// Trimmed child output must never block past the deadline: a grandchild can
// inherit the pipes and hold them open after the direct child exits, so the
// pipes are drained on threads and the whole process group is killed on
// timeout instead of waiting for pipe EOF.
#[cfg(unix)]
fn kill_group(pid: u32, child: &mut Child) {
    if let Some(id) = rustix::process::Pid::from_raw(pid as i32) {
        let _ = rustix::process::kill_process_group(id, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(not(unix))]
fn kill_group(_pid: u32, child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn run_capture(
    program: &Path,
    args: &[&str],
    timeout: Duration,
    extra_env: &[(&str, &str)],
) -> Option<(bool, String)> {
    let cmd = &mut Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .current_dir("/")
        .env_clear();
    for name in CHILD_ENV {
        if let Some(value) = env::var_os(name) {
            cmd.env(name, value);
        }
    }
    for (key, value) in extra_env {
        cmd.env(key, value);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().ok()?;
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel::<(bool, Vec<u8>)>();
    let drain = |is_stdout: bool,
                 pipe: Option<Box<dyn Read + Send>>,
                 tx: std::sync::mpsc::Sender<(bool, Vec<u8>)>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(pipe) = pipe {
                // Retain only the cap, but keep draining (discarding) past it
                // so a verbose child does not die on EPIPE/SIGPIPE.
                let mut limited = pipe.take(65_537_u64);
                let _ = limited.read_to_end(&mut buf);
                let mut rest = limited.into_inner();
                let _ = std::io::copy(&mut rest, &mut std::io::sink());
            }
            let _ = tx.send((is_stdout, buf));
        });
    };
    drain(
        true,
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
        tx.clone(),
    );
    drain(
        false,
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
        tx.clone(),
    );
    drop(tx);
    let deadline = Instant::now() + timeout;
    let mut status = None;
    let mut stdout = None;
    let mut stderr = None;
    let mut disconnected = false;
    loop {
        if status.is_none() {
            match child.try_wait() {
                Ok(found) => status = found,
                Err(_) => {
                    kill_group(pid, &mut child);
                    return None;
                }
            }
        }
        if disconnected {
            std::thread::sleep(Duration::from_millis(10));
        } else {
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok((true, bytes)) => stdout = Some(bytes),
                Ok((false, bytes)) => stderr = Some(bytes),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => disconnected = true,
            }
        }
        if status.is_some() && (disconnected || (stdout.is_some() && stderr.is_some())) {
            break;
        }
        if Instant::now() >= deadline {
            kill_group(pid, &mut child);
            return None;
        }
    }
    let status = status?;
    let mut text = String::from_utf8_lossy(&stdout.unwrap_or_default()).into_owned();
    if text.trim().is_empty() {
        text = String::from_utf8_lossy(&stderr.unwrap_or_default()).into_owned();
    }
    Some((status.success(), text))
}

fn first_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(crate::provider::clean(line).chars().take(160).collect())
}

fn probe(
    program: &Path,
    args: &[&str],
    timeout: Duration,
    extra_env: &[(&str, &str)],
) -> Option<String> {
    run_capture(program, args, timeout, extra_env)
        .and_then(|(ok, out)| ok.then(|| first_line(&out)).flatten())
}

fn display_path(path: &Path) -> String {
    if let Some(home) = env::var_os("HOME") {
        let home = PathBuf::from(home);
        if home.is_absolute()
            && let Ok(rest) = path.strip_prefix(&home)
        {
            return if rest.as_os_str().is_empty() {
                "~".to_owned()
            } else {
                format!("~/{}", rest.display())
            };
        }
    }
    path.display().to_string()
}

fn redact_url(url: &str) -> String {
    let text = crate::provider::clean(url.trim());
    let Ok(mut parsed) = reqwest::Url::parse(&text) else {
        return HIDDEN_URL.to_owned();
    };
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
        return HIDDEN_URL.to_owned();
    }
    // Fail closed on '@' outside the authority: malformed passwords containing
    // '/' or '?' push the real '@' into the path or query, and the parser
    // would otherwise publish a password fragment as the host.
    let valid_shape = text.find("://").is_some_and(|start| {
        let rest = &text[start + 3..];
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(end);
        authority.matches('@').count() <= 1 && !tail.contains('@')
    });
    if !valid_shape {
        return HIDDEN_URL.to_owned();
    }
    let had_credentials = !parsed.username().is_empty() || parsed.password().is_some();
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    parsed.set_query(None);
    parsed.set_fragment(None);
    let text = parsed.to_string();
    if had_credentials {
        text.replacen("://", "://***@", 1)
    } else {
        text
    }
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

fn pool_count(dir: &Path) -> Option<String> {
    let path = dir.join("model-pool");
    if !path.try_exists().unwrap_or(false) {
        return Some("0 saved member(s)".to_owned());
    }
    let data = crate::journal::read_bounded(&path, 128 * 1024).ok()?;
    let members: Vec<crate::provider::pool::Spec> = serde_json::from_slice(&data).ok()?;
    members
        .iter()
        .all(|spec| !spec.id.is_empty() && !spec.model.is_empty())
        .then(|| format!("{} saved member(s)", members.len()))
}

fn home_dir() -> Result<PathBuf, &'static str> {
    let Some(raw) = env::var_os("HOME") else {
        return Err("HOME is not set");
    };
    let home = PathBuf::from(raw);
    if !home.is_absolute() {
        return Err("HOME is not an absolute path");
    }
    let home = home
        .canonicalize()
        .map_err(|_| "HOME does not exist or cannot be resolved")?;
    if !home.is_dir() {
        return Err("HOME is not a directory");
    }
    Ok(home)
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
            Some(xcrun) => match probe(&xcrun, &["--find", "clang"], PROBE_TIMEOUT, &[]) {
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
        lines.push(
            "  [info] isolator  · python3/pytest remain required on every platform; only sandbox-exec and xcrun are macOS-only"
                .to_owned(),
        );
    }
    match find_on_path("python3") {
        Some(python) => {
            match probe(&python, &["--version"], PROBE_TIMEOUT, &[]) {
                Some(version) => lines.push(format!(
                    "  [PASS] python3   · {} · {version}",
                    display_path(&python)
                )),
                None => {
                    failures += 1;
                    lines.push(format!(
                        "  [FAIL] python3   · {} · --version failed",
                        display_path(&python)
                    ));
                }
            }
            // Isolated mode drops the caller's cwd, PYTHONPATH and user site;
            // plugin autoload stays off so entry points cannot run code here.
            match probe(
                &python,
                &["-I", "-c", "import pytest; print(pytest.__version__)"],
                PROBE_TIMEOUT,
                &[("PYTEST_DISABLE_PLUGIN_AUTOLOAD", "1")],
            ) {
                Some(version) => lines.push(format!("  [PASS] pytest    · importable · {version}")),
                None => {
                    failures += 1;
                    lines.push("  [FAIL] pytest    · not importable for this python3".to_owned())
                }
            }
        }
        None => {
            failures += 1;
            lines.push("  [FAIL] python3   · not found on PATH".to_owned());
            lines.push("  [FAIL] pytest    · not checked · python3 missing".to_owned());
        }
    }

    lines.push(String::new());
    lines.push("State directory".to_owned());
    match home_dir() {
        Ok(home) => {
            let dir = home.join(".totemcode");
            lines.push("  path        ~/.totemcode".to_owned());
            if dir.try_exists().unwrap_or(false) {
                #[cfg(unix)]
                let mode = dir.symlink_metadata().ok().map(|meta| {
                    use std::os::unix::fs::PermissionsExt;
                    format!("0{:03o}", meta.permissions().mode() & 0o777)
                });
                #[cfg(not(unix))]
                let mode: Option<String> = None;
                match crate::journal::ensure_private(&dir, false) {
                    Ok(()) => {
                        let suffix = mode
                            .as_deref()
                            .map_or(String::new(), |mode| format!(" · mode {mode}"));
                        lines.push(format!("  [PASS] exists  yes{suffix}"));
                    }
                    Err(error) => {
                        failures += 1;
                        let suffix = mode
                            .as_deref()
                            .map_or(String::new(), |mode| format!(" · mode {mode}"));
                        lines.push(format!(
                            "  [FAIL] exists  yes{suffix} · {} (expected a private 0700 directory)",
                            crate::provider::clean(&error.to_string())
                        ));
                    }
                }
                let connections = if dir.join("connections").is_file() {
                    "present"
                } else {
                    "missing"
                };
                lines.push(format!("  connections {connections}"));
                match pool_count(&dir) {
                    Some(pool) => lines.push(format!("  pool        {pool}")),
                    None => {
                        failures += 1;
                        lines.push("  [FAIL] pool        unreadable saved pool".to_owned());
                    }
                }
            } else {
                lines.push("  exists      no · created on first connection or session".to_owned());
                lines.push("  connections missing".to_owned());
                lines.push("  pool        0 saved member(s)".to_owned());
            }
        }
        Err(reason) => {
            failures += 1;
            lines.push(format!("  [FAIL] unavailable · {reason}"));
        }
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
            Some(path) => match probe(&path, &["--version"], VERSION_TIMEOUT, &[]) {
                Some(version) => {
                    lines.push(format!("  {name:<12}{} · {version}", display_path(&path)))
                }
                None => lines.push(format!(
                    "  {name:<12}{} · --version failed or timed out",
                    display_path(&path)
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
    use super::{HIDDEN_URL, VERSION_TIMEOUT, first_line, redact_url, run_capture};
    use std::{
        path::Path,
        time::{Duration, Instant},
    };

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
        assert_eq!(
            redact_url("https://[::1]:8080/v1#frag"),
            "https://[::1]:8080/v1"
        );
    }

    #[test]
    fn malformed_url_shapes_never_leak() {
        // Every shape proven to leak verbatim under the old hand-rolled parser.
        for leaked in [
            "user:SECRET@host/v1",
            "https://user:pa/ss@host/v1",
            r"https:\\user:SECRET@host",
            "//user:SECRET@host/v1",
            "https:user:SECRET@host/v1",
            "https://user:pa?ss@host/v1",
        ] {
            let shown = redact_url(leaked);
            assert_eq!(shown, HIDDEN_URL, "{leaked}");
            assert!(
                !shown.contains("SECRET") && !shown.contains("pa"),
                "{leaked}"
            );
        }
        assert_eq!(redact_url("not a url"), HIDDEN_URL);
        assert_eq!(redact_url("ftp://user:secret@host/v1"), HIDDEN_URL);
    }

    #[cfg(unix)]
    fn fake_program(body: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fake");
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        (dir, path)
    }

    #[cfg(unix)]
    #[test]
    fn child_env_is_cleared() {
        let (_dir, program) = fake_program("#!/bin/sh\necho \"canary=$DOCTOR_TEST_CANARY\"\n");
        // SAFETY: only this test uses this variable name.
        unsafe { std::env::set_var("DOCTOR_TEST_CANARY", "sk-CANARY-12345") };
        let (_, out) = run_capture(&program, &[], Duration::from_secs(2), &[]).unwrap();
        assert!(!out.contains("sk-CANARY-12345"), "{out}");
        unsafe { std::env::remove_var("DOCTOR_TEST_CANARY") };
    }

    #[cfg(unix)]
    #[test]
    fn grandchild_holding_pipe_cannot_block_past_timeout() {
        let (_dir, program) = fake_program("#!/bin/sh\nsleep 5 &\necho done\n");
        let started = Instant::now();
        let result = run_capture(&program, &[], Duration::from_millis(300), &[]);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        // Either the pipe drains before EOF or the deadline wins; never 5s.
        let _ = result;
        let _ = Path::new("");
        let _ = VERSION_TIMEOUT;
    }

    #[cfg(unix)]
    #[test]
    fn verbose_child_output_is_drained_past_the_cap() {
        let (_dir, program) = fake_program(
            "#!/bin/sh\nprintf 'codex-fake 1.0\\n'\nhead -c 512000 /dev/zero | tr '\\0' 'x'\nprintf '\\n'\n",
        );
        let (ok, out) = run_capture(&program, &[], Duration::from_secs(5), &[]).unwrap();
        assert!(ok, "exit status must survive >128KB of output");
        assert!(out.len() <= 65_537, "retained output capped: {}", out.len());
        assert_eq!(first_line(&out), Some("codex-fake 1.0".to_owned()));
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

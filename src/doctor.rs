//! Local health report. Never display endpoint values or raw subprocess output.
use crate::{native::Adapter, provider};
use std::{
    env,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const VERSION_TIMEOUT: Duration = Duration::from_secs(2);
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const CHILD_ENV: &[&str] = &["PATH", "HOME", "TERM", "LANG", "LC_ALL", "TMPDIR"];

pub const HELP: &str = "\
totemcli doctor · local health report · no model call
Usage: totemcli doctor [--help]
Prints system, isolated-verifier, state-directory, configuration and native-CLI checks.
Runs local version checks. Omits endpoint and environment values.
Exit code is 1 when a required check fails.";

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

// Only a numeric version belongs in the report. A wrapper can print
// arbitrary diagnostics, including private configuration, on either pipe.
fn version(text: &str) -> Option<&str> {
    text.split_whitespace().take(2).find_map(|part| {
        let value = part.strip_prefix('v').unwrap_or(part);
        let numeric = (2..=3).contains(&value.split('.').count())
            && value
                .split('.')
                .all(|p| !p.is_empty() && p.len() <= 6 && p.bytes().all(|b| b.is_ascii_digit()));
        numeric.then_some(value)
    })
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
        .filter(|key| key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .collect();
    names.sort();
    names.dedup();
    names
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
                Some(_) => lines.push("  [PASS] clang     · available through xcrun".to_owned()),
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
        let python = find_on_path("python3");
        let detected = python
            .as_deref()
            .and_then(|path| probe(path, &["-I", "-S", "--version"], PROBE_TIMEOUT, &[]));
        if let Some(v) = detected.as_deref().and_then(version) {
            lines.push(format!("  [PASS] python3   · {v}"));
        } else {
            failures += 1;
            lines.push("  [FAIL] python3   · missing or version check failed".to_owned());
        }
        // Match the verifier's isolated import path. Skip .pth files and plugins.
        let pytest = python.as_deref().and_then(|path| {
            let script = "import sys, sysconfig\nsys.path.append(sysconfig.get_path('purelib'))\nimport pytest\nprint(pytest.__version__)";
            probe(
                path,
                &["-I", "-S", "-B", "-c", script],
                PROBE_TIMEOUT,
                &[("PYTEST_DISABLE_PLUGIN_AUTOLOAD", "1")],
            )
        });
        if let Some(v) = pytest.as_deref().and_then(version) {
            lines.push(format!("  [PASS] pytest    · {v}"));
        } else {
            lines.push(
                "  [info] pytest    · unavailable for this python3, needed only for --pytest"
                    .to_owned(),
            );
        }
    } else {
        lines.push("  [info] Isolated test execution is available only on macOS.".to_owned());
    }

    lines.push(String::new());
    lines.push("State directory".to_owned());
    match home_dir() {
        Ok(home) => {
            let dir = home.join(".totemcode");
            lines.push("  path        ~/.totemcode".to_owned());
            match dir.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    lines.push(
                        "  exists      no · created on first connection or session".to_owned(),
                    );
                }
                Ok(meta) if crate::journal::ensure_private(&dir, false).is_ok() => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        lines.push(format!(
                            "  [PASS] exists  yes · mode 0{:03o}",
                            meta.permissions().mode() & 0o777
                        ));
                    }
                    #[cfg(not(unix))]
                    lines.push("  [PASS] exists  yes".to_owned());

                    // Use the same metadata checks as startup. Neither loader reads keys.
                    match provider::connection::Saved::load() {
                        Ok(saved) => lines.push(format!(
                            "  connections {} saved server(s)",
                            saved.servers.len()
                        )),
                        Err(_) => {
                            failures += 1;
                            lines.push(
                                "  [FAIL] connections · invalid or unreadable settings".to_owned(),
                            );
                        }
                    }
                    match provider::pool::stored() {
                        Ok(pool) => {
                            lines.push(format!("  pool        {} saved member(s)", pool.len()))
                        }
                        Err(_) => {
                            failures += 1;
                            lines.push("  [FAIL] pool        unreadable saved pool".to_owned());
                        }
                    }
                }
                _ => {
                    failures += 1;
                    lines.push(
                        "  [FAIL] Expected a private 0700 directory. Settings skipped.".to_owned(),
                    );
                }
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
    // A valid base URL can still carry a private identifier in its path.
    for (label, key) in [
        ("base URL", "TOTEMCLI_BASE_URL"),
        ("router URL", "TOTEMCLI_ROUTER_URL"),
        ("agents", "TOTEMCLI_AGENTS"),
    ] {
        let status = if provider::setting(key).is_some() {
            "set"
        } else {
            "not set"
        };
        lines.push(format!("  {label:<12}{status}"));
    }
    if provider::Provider::new().is_err() {
        failures += 1;
        lines.push("  [FAIL] Check the base URL and router environment settings.".to_owned());
    }

    lines.push(String::new());
    lines.push("Native CLIs".to_owned());
    for adapter in Adapter::ALL {
        let name = adapter.program();
        let Some(path) = adapter.executable() else {
            lines.push(format!("  {name:<12}not found on PATH"));
            continue;
        };
        let output = probe(&path, &["--version"], VERSION_TIMEOUT, &[]);
        let shown = output
            .as_deref()
            .and_then(version)
            .unwrap_or("version unavailable");
        lines.push(format!("  {name:<12}installed · {shown}"));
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
    use super::{first_line, run_capture, version};
    use std::time::{Duration, Instant};

    #[test]
    fn only_numeric_versions_reach_the_report() {
        assert_eq!(version("codex-cli 1.24.0 extra"), Some("1.24.0"));
        assert_eq!(version("2.1.4 (Claude Code)"), Some("2.1.4"));
        assert_eq!(version("Python 3.13.2"), Some("3.13.2"));
        for diagnostic in [
            "private-output",
            "token=1.2.3",
            "https://example.invalid/1.2.3",
            "v3.14.0-private",
        ] {
            assert_eq!(version(diagnostic), None);
        }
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
    fn grandchild_holding_pipe_cannot_block_past_timeout() {
        let (_dir, program) = fake_program("#!/bin/sh\nsleep 5 &\necho done\n");
        let started = Instant::now();
        let _ = run_capture(&program, &[], Duration::from_millis(300), &[]);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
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

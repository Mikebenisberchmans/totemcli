//! Run only the operator's test entry point. No command strings from a model.
use crate::{provider::clean, workspace::Source};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command};

pub struct Check {
    pub passed: bool,
    pub output: String,
}

fn executable(name: &str) -> Result<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .map(|p| p.join(name))
        .find(|p| p.is_file())
        .with_context(|| format!("Cannot find {name} on PATH"))
}

async fn tool_path(tool: &str, args: &[&str], cwd: &Path) -> Result<PathBuf> {
    let result = Command::new(executable(tool)?)
        .args(args)
        .current_dir(cwd)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .output()
        .await?;
    ensure!(result.status.success(), "Cannot resolve {tool} toolchain");
    let path = PathBuf::from(String::from_utf8(result.stdout)?.trim());
    ensure!(path.is_absolute(), "Expected an absolute toolchain path");
    Ok(path)
}

const RULES: &str = r#"
(version 1)
(deny default)
(import "system.sb")
(deny network*)
(allow sysctl-read file-read-metadata process-info*)
(allow process-exec (literal (param "PROGRAM")))
(allow file-read* file-map-executable
    (subpath (param "WORK")) (subpath (param "RUNTIME"))
    (subpath "/System") (subpath "/usr/lib") (subpath "/usr/share")
    (literal "/dev/null") (literal "/dev/urandom"))
(allow file-write* (literal "/dev/null"))
"#;
const COMPILER: &str = r#"
(allow process-fork process-exec)
(allow file-read* file-map-executable (subpath "/Applications/Xcode.app")
    (subpath "/Library/Developer") (subpath "/usr/bin") (subpath "/bin"))
(allow file-write* (subpath (param "BUILD")))
"#;

fn isolated(work: &Path, program: &Path, runtime: &Path, compile: bool) -> Command {
    let build = work.join(".build");
    let mut cmd = Command::new("/usr/bin/sandbox-exec");
    cmd.current_dir(work)
        .env_clear()
        .env("HOME", work)
        .env("TMPDIR", &build)
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    for (key, value) in [
        ("PROGRAM", program),
        ("WORK", work),
        ("RUNTIME", runtime),
        ("BUILD", &build),
    ] {
        cmd.arg("-D").arg(format!("{key}={}", value.display()));
    }
    let rules = if compile {
        format!("{RULES}{COMPILER}")
    } else {
        RULES.to_string()
    };
    cmd.arg("-p").arg(rules).arg(program);
    cmd
}

async fn capture(cmd: &mut Command, fail_code: i32, completion: Option<&str>) -> Result<Check> {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Sandbox unavailable. Refusing unsandboxed verification.")?;
    async fn read(pipe: impl tokio::io::AsyncRead + Unpin) -> Result<String> {
        let mut buf = Vec::new();
        pipe.take(65_537).read_to_end(&mut buf).await?;
        ensure!(buf.len() <= 65_536, "Test output exceeded limit");
        Ok(clean(&String::from_utf8_lossy(&buf)))
    }
    let (stdout, stderr) = tokio::try_join!(
        read(child.stdout.take().unwrap()),
        read(child.stderr.take().unwrap())
    )?;
    let status = child.wait().await?;
    // An imported module can terminate Python successfully before the checks run.
    let stdout = match completion {
        Some(marker) if status.success() => stdout
            .strip_suffix(marker)
            .context("Python exited before the check script completed")?,
        _ => &stdout,
    };
    if completion.is_some() && status.code() == Some(78) {
        bail!(
            "Check setup failed. {}",
            stderr.chars().take(600).collect::<String>()
        );
    }
    let output = format!("{stdout}{stderr}");
    ensure!(
        !output.starts_with("sandbox-exec:")
            && (status.success() || status.code() == Some(fail_code)),
        "Test runner failed ({status}): {}",
        output.chars().take(300).collect::<String>()
    );
    Ok(Check {
        passed: status.success(),
        output: output.chars().take(4000).collect(),
    })
}

pub async fn check(sources: &[Source], inputs: &[Source]) -> Result<Check> {
    ensure!(
        cfg!(target_os = "macos"),
        "Isolated test execution currently requires macOS"
    );
    tokio::time::timeout(Duration::from_secs(30), run(sources, inputs))
        .await
        .context("Test exceeded 30 seconds")?
}

async fn run(sources: &[Source], inputs: &[Source]) -> Result<Check> {
    let test = inputs.first().context("Specify a test entry point")?;
    let dir = tempfile::tempdir()?;
    let work = dir.path().canonicalize()?;
    fs::create_dir(work.join(".build"))?;
    for input in inputs.iter().chain(sources) {
        let path = work.join(&input.path);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::File::create_new(&path)
            .context("Duplicate test, input or source file")?
            .write_all(input.text.as_bytes())?;
    }
    let entry = work.join(&test.path);
    if test.path.ends_with(".py") {
        let py = executable("python3")?.canonicalize()?;
        let runtime = py
            .parent()
            .and_then(Path::parent)
            .context("Invalid Python path")?;
        ensure!(
            runtime.parent().is_some(),
            "Python must have a dedicated install prefix"
        );
        let framework = runtime.join("Resources/Python.app/Contents/MacOS/Python");
        let program = if framework.is_file() { &framework } else { &py };
        let mut cmd = isolated(&work, program, runtime, false);
        let marker = format!("completed-{}", work.file_name().unwrap().to_string_lossy());
        cmd.args([
            "-I",
            "-S",
            "-B",
            "-c",
            r#"
import os, sys, runpy
marker = sys.argv.pop()
sys.argv = sys.argv[1:]
sys.path[:0] = [os.getcwd(), os.path.dirname(sys.argv[0])]
entry = sys.argv[0]
try:
    runpy.run_path(entry, run_name="__main__")
except ModuleNotFoundError as error:
    frame = error.__traceback__
    while frame.tb_next:
        frame = frame.tb_next
    # Keep import failures inside the source eligible for repair.
    if frame.tb_frame.f_code.co_filename != entry:
        raise
    print(f"{error}. Attach a local dependency with /with PATH or --with PATH. "
          "The isolated Python runner excludes site packages.", file=sys.stderr)
    raise SystemExit(78)
except SyntaxError as error:
    if error.filename != entry:
        raise
    print(f"Fix the test syntax on line {error.lineno} before retrying.", file=sys.stderr)
    raise SystemExit(78)
sys.stdout.flush()
os.write(1, marker.encode())
"#,
        ])
        .arg(entry)
        .arg(&marker);
        return capture(&mut cmd, 1, Some(&marker)).await;
    }
    if test.path.ends_with(".rs") {
        static TOOLS: tokio::sync::OnceCell<(PathBuf, PathBuf, PathBuf)> =
            tokio::sync::OnceCell::const_new();
        let (root, cc, sdk) = TOOLS
            .get_or_try_init(|| async {
                tokio::try_join!(
                    tool_path("rustc", &["--print", "sysroot"], &work),
                    tool_path("xcrun", &["--find", "clang"], &work),
                    tool_path("xcrun", &["--show-sdk-path"], &work)
                )
            })
            .await?;
        let bin = work.join(".build/check");
        let mut rustc = isolated(&work, &root.join("bin/rustc"), root, true);
        rustc
            .env("SDKROOT", sdk)
            .args([
                "--edition=2021",
                "--test",
                "--crate-name",
                "totem_check",
                "-C",
            ])
            .arg(format!("linker={}", cc.display()))
            .arg(&entry)
            .arg("-o")
            .arg(&bin);
        let built = capture(&mut rustc, 1, None).await?;
        if !built.passed {
            let mut lines = built.output.lines();
            while let Some(line) = lines.next() {
                if line.starts_with("error[E0583]")
                    && lines.next().is_some_and(|location| {
                        location
                            .trim_start()
                            .starts_with(&format!("--> {}:", entry.display()))
                    })
                {
                    bail!(
                        "Check setup failed. {line}. Attach the missing module with /with PATH or --with PATH."
                    );
                }
            }
            return Ok(built);
        }
        let mut runner = isolated(&work, &bin, &work, false);
        let result = capture(runner.arg("--test-threads=1"), 101, None).await?;
        ensure!(
            !result.passed
                || result.output.contains("test result: ok.")
                    && !result.output.contains("test result: ok. 0 passed"),
            "No passing Rust tests were reported"
        );
        return Ok(result);
    }
    bail!("Use a standalone Python or Rust test file")
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    fn file(path: &str, text: &str) -> Source {
        Source {
            path: path.into(),
            text: text.into(),
        }
    }
    #[tokio::test]
    async fn rust_compiles_and_proves_regression() -> Result<()> {
        let tests = [file(
            "tests.rs",
            "mod math; #[test] fn answer(){assert_eq!(math::value(),42)}",
        )];
        for (input, expected) in [
            ("pub fn value()->i32{41}", false),
            ("pub fn value()->i32{42}", true),
        ] {
            let result = check(&[file("math.rs", input)], &tests).await?;
            assert_eq!(result.passed, expected, "{}", result.output);
        }
        Ok(())
    }
    #[tokio::test]
    async fn source_errors_remain_repairable() -> Result<()> {
        let checks = [file("checks.py", "import demo\nassert demo.value == 3")];
        for code in ["value = ", "import missing_dependency\nvalue = 3"] {
            let result = check(&[file("demo.py", code)], &checks).await?;
            assert!(!result.passed);
        }
        Ok(())
    }
    #[tokio::test]
    async fn early_python_exit_is_not_a_pass() {
        let checks = [file("checks.py", "import demo\nassert False")];
        let result = check(&[file("demo.py", "import os; os._exit(0)")], &checks).await;
        assert!(
            matches!(result, Err(e) if e.to_string().contains("before the check script completed"))
        );
    }
    #[tokio::test]
    async fn python_is_scoped_and_cannot_rewrite_tests() -> Result<()> {
        let private = tempfile::NamedTempFile::new()?;
        let tests = [file(
            "checks.py",
            &format!(
                r#"import os, socket, calc
assert calc.value == 42
assert not any(k.startswith('TOTEMCODE_') for k in os.environ)
for action in [lambda: open('{}'),lambda: open('checks.py','w'),lambda: socket.socket().bind(('127.0.0.1',0))]:
    try: action()
    except PermissionError: pass
    else: raise AssertionError('access unexpectedly permitted')
"#,
                private.path().display()
            ),
        )];
        let result = check(&[file("calc.py", "value=42")], &tests).await?;
        assert!(result.passed, "{}", result.output);
        Ok(())
    }
}

//! Use an operator-owned connector only for explicit routing. Its credential
//! stays in the connector's child. The main process sees only the decision.
use super::{Provider, read_json};
use crate::native::Worker;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    env,
    io::{BufRead, Write},
    path::PathBuf,
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout, Command},
    sync::Mutex,
};

#[derive(Default)]
pub struct Tunnel(Mutex<Option<Link>>);

struct Link {
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    worker: Worker,
    _dir: tempfile::TempDir,
}

impl Tunnel {
    pub async fn route(&self, payload: &Value) -> Result<Value> {
        let mut data = serde_json::to_vec(payload)?;
        ensure!(data.len() <= 200_000, "Router request too large");
        data.push(b'\n');
        let mut cache = self.0.lock().await;
        // A timeout or Ctrl+C drops the connection. Never let a late reply
        // answer the next request, and never implicitly repeat a route.
        if let Some(active) = cache.as_mut()
            && active.worker.0.try_wait()?.is_some()
        {
            *cache = None;
        }
        let mut link = match cache.take() {
            Some(link) => link,
            _ => Link::start().await.context("AWS router unavailable. Check the connector, AWS sign-in and tunnel port. Solo work is still available.")?,
        };
        link.input
            .as_mut()
            .unwrap()
            .write_all(&data)
            .await
            .context("AWS connector closed. Retry /route to reconnect.")?;
        let reply: Value = serde_json::from_str(&link.line().await?)?;
        ensure!(
            reply.get("agentId").is_some(),
            "AWS router rejected the request. Check the connection and router credentials."
        );
        *cache = Some(link);
        Ok(reply)
    }
}

impl Link {
    async fn start() -> Result<Self> {
        let home = PathBuf::from(env::var_os("HOME").context("Missing HOME")?);
        ensure!(home.is_absolute(), "Expected an absolute home directory");
        let connector = home.join(".local/share/totemcode/connect.sh");
        let meta = connector
            .symlink_metadata()
            .context("Install ~/.local/share/totemcode/connect.sh")?;
        ensure!(meta.is_file(), "Expected a regular connection script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                meta.permissions().mode() & 0o022 == 0,
                "Restrict write access to the connector"
            );
        }
        eprintln!("  Opening private AWS router connection · Ctrl+C to cancel");
        let dir = tempfile::tempdir()?;
        let mut cmd = Command::new(connector);
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd
            .arg(env::current_exe()?)
            .arg("--internal-router")
            .current_dir(dir.path())
            .env_remove("TOTEMCLI_API_KEY")
            .env_remove("TOTEMCLI_ROUTER_KEY")
            .env_remove("TOTEMCODE_API_KEY")
            .env_remove("TOTEMCODE_ROUTER_KEY")
            .env_remove("OPENAI_API_KEY")
            .env_remove("ANTHROPIC_API_KEY")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut link = Self {
            input: child.stdin.take(),
            output: BufReader::new(child.stdout.take().unwrap()),
            worker: Worker(child),
            _dir: dir,
        };
        ensure!(
            link.line().await?.trim() == "ready",
            "Invalid connector handshake"
        );
        Ok(link)
    }

    async fn line(&mut self) -> Result<String> {
        let mut line = String::new();
        (&mut self.output).take(8192).read_line(&mut line).await?;
        ensure!(
            line.ends_with('\n'),
            "AWS connector disconnected. Check /route before retrying."
        );
        Ok(line)
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        // EOF lets the connector run its EXIT trap. Worker handles a stalled
        // connector or an interruption during setup.
        drop(self.input.take());
        let deadline = Instant::now() + Duration::from_millis(150);
        while matches!(self.worker.0.try_wait(), Ok(None)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

pub async fn serve() -> Result<()> {
    let provider = Provider::new()?;
    let url = provider
        .router
        .as_deref()
        .context("Connector supplied no router")?;
    ensure!(
        url.starts_with("http://127.0.0.1:") && url.ends_with("/v1/route"),
        "Expected a local forwarded router"
    );
    println!("ready");
    std::io::stdout().flush()?;
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        ensure!(line.len() <= 200_000, "Router request too large");
        let payload: Value = serde_json::from_str(&line)?;
        let response = provider
            .request(url, "TOTEMCLI_ROUTER_KEY", Some(payload))
            .await?;
        let decision = read_json(response).await?;
        ensure!(decision.get("agentId").is_some(), "Invalid router decision");
        println!(
            "{}",
            json!({"agentId": decision["agentId"], "abstained": decision["abstained"]})
        );
        std::io::stdout().flush()?;
    }
    Ok(())
}

//! Read personal configuration only after /mcp. Never run a CLI, a project
//! .mcp.json, or a credentials helper during discovery.
use crate::{journal::read_bounded, provider::endpoint};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    env,
    path::{Path, PathBuf},
};

pub struct Server {
    pub id: String,
    pub config: Value,
}

pub fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn includes(list: &Value, name: &str) -> bool {
    list.as_array()
        .is_some_and(|items| items.iter().any(|v| v == name))
}

impl Server {
    pub fn permits(&self, tool: &str) -> bool {
        let c = &self.config;
        (c.get("enabled_tools").is_none() || includes(&c["enabled_tools"], tool))
            && !includes(&c["disabled_tools"], tool)
            && c["tools"][tool]["enabled"] != false
            && c["tools"][tool]["approval_mode"] != "deny"
    }
    pub fn transport(&self) -> &str {
        let c = &self.config;
        match c["type"].as_str() {
            Some("stdio") if c["command"].is_string() => "stdio",
            Some("http" | "streamable-http") if c["url"].is_string() => "http",
            None if c["command"].is_string() => "stdio",
            None if self.id.starts_with("codex:") && c["url"].is_string() => "http",
            _ => "unsupported",
        }
    }

    pub fn destination(&self) -> Result<String> {
        match self.transport() {
            "stdio" => {
                let cmd = self.config["command"].as_str().unwrap();
                ensure!(
                    !cmd.is_empty() && cmd.chars().all(|c| !c.is_control()),
                    "Invalid command."
                );
                Ok(format!("start {}", crate::provider::clean(cmd)))
            }
            "http" => {
                let url = endpoint(self.config["url"].as_str().unwrap())?;
                Ok(format!("contact {}", url.origin().ascii_serialization()))
            }
            _ => bail!("This transport requires the native client. Use stdio or Streamable HTTP."),
        }
    }
}

fn read(path: &Path, is_toml: bool) -> Result<Value> {
    ensure!(path.is_absolute(), "Use an absolute configuration path.");
    if !path.try_exists()? {
        return Ok(Value::Null);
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
    let bytes = read_bounded(path, 8 * 1024 * 1024)?;
    // Parser diagnostics can include a line of the user's configuration.
    if is_toml {
        toml::from_str(std::str::from_utf8(&bytes)?).map_err(|_| anyhow::anyhow!("Invalid TOML"))
    } else {
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("Invalid JSON"))
    }
}

#[derive(Default)]
pub struct Catalog {
    pub servers: Vec<Server>,
    pub codex_names: Vec<String>,
}

pub fn list(root: &Path) -> Catalog {
    let mut catalog = Catalog::default();
    let Some(home) = env::var_os("HOME").map(PathBuf::from) else {
        return catalog;
    };
    let codex = env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"))
        .join("config.toml");
    let claude = env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or(home)
        .join(".claude.json");
    for (client, path) in [("codex", codex), ("claude", claude)] {
        let Ok(mut data) = read(&path, client == "codex") else {
            eprintln!(
                "  Could not read personal {client} settings. Check ownership, format and file permissions."
            );
            continue;
        };
        let key = if client == "codex" {
            "mcp_servers"
        } else {
            "mcpServers"
        };
        let mut entries = data.get_mut(key).map(Value::take).unwrap_or_default();
        let project = &data["projects"][root.to_string_lossy().as_ref()];
        if client == "claude"
            && let Some(local) = project["mcpServers"].as_object()
        {
            if entries.is_null() {
                entries = serde_json::json!({});
            }
            if let Some(all) = entries.as_object_mut() {
                all.extend(local.clone());
            }
        }
        let Value::Object(map) = entries else {
            continue;
        };
        if client == "codex" {
            // Native mode must also account for names excluded from the picker.
            catalog.codex_names.extend(map.keys().cloned());
        }
        for (name, config) in map {
            if !valid_name(&name)
                || !config.is_object()
                || config["enabled"] == false
                || config["disabled"] == true
                || includes(&data["disabledMcpServers"], &name)
                || includes(&project["disabledMcpServers"], &name)
            {
                continue;
            }
            catalog.servers.push(Server {
                id: format!("{client}:{name}"),
                config,
            });
        }
    }
    catalog
}

pub fn choose(mut servers: Vec<Server>, id: &str) -> Result<Server> {
    let pos = if let Ok(n) = id.parse::<usize>() {
        n.checked_sub(1).filter(|i| *i < servers.len())
    } else {
        let mut matching = servers.iter().enumerate().filter(|(_, s)| {
            s.id == id || s.id.split_once(':').is_some_and(|(_, name)| name == id)
        });
        let pos = matching.next().map(|(n, _)| n);
        ensure!(
            matching.next().is_none(),
            "Both clients have that server. Use its full name from /mcp."
        );
        pos
    }
    .context("Unknown server. Use /mcp to list personal servers.")?;
    Ok(servers.swap_remove(pos))
}

//! Endpoint metadata may live in the private settings directory. Keys live
//! only in memory or the user's OS credential store, scoped to the full URL.
use super::{Provider, config, endpoint};
use crate::{journal, native::Adapter};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::OnceLock};
use zeroize::Zeroizing;

#[derive(Debug)]
pub struct NoCatalog;
impl std::fmt::Display for NoCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("This server does not list models.")
    }
}
impl std::error::Error for NoCatalog {}

pub type Secret = Zeroizing<Vec<u8>>;

pub(super) struct ApiKey {
    token: OnceLock<Secret>,
    saved: bool,
    account: String,
}

pub const PROVIDERS: &[(&str, &str, &str)] = &[
    ("openai", "OpenAI", "https://api.openai.com/v1"),
    ("anthropic", "Anthropic", "https://api.anthropic.com/v1"),
    (
        "gemini",
        "Google Gemini",
        "https://generativelanguage.googleapis.com/v1beta/openai",
    ),
    ("openrouter", "OpenRouter", "https://openrouter.ai/api/v1"),
];

pub fn normalize(raw: &str) -> Result<String> {
    ensure!(
        raw.len() <= 2048 && !raw.chars().any(char::is_whitespace),
        "Invalid API root."
    );
    let url = endpoint(raw)?;
    let base = url.as_str().trim_end_matches('/');
    ensure!(
        !base.ends_with("/chat/completions") && !base.ends_with("/models"),
        "Enter the API root, including /v1 if required."
    );
    Ok(base.to_owned())
}

pub fn valid_model(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 512
        && id.chars().all(|c| c.is_ascii_graphic())
        && Adapter::from_model(id).is_none()
        && !id.starts_with(['-', '@'])
}

pub fn validate(key: &[u8]) -> Result<&str> {
    ensure!(
        !key.is_empty() && key.len() <= 4096 && key.iter().all(u8::is_ascii_graphic),
        "Enter a single API key with no spaces."
    );
    Ok(std::str::from_utf8(key)?)
}

pub(super) fn account(base: &str) -> String {
    format!("{:x}", Sha256::digest(base))
}

#[derive(Default, Serialize, Deserialize)]
pub struct Saved {
    active: Option<String>,
    pub servers: Vec<String>,
}

impl Saved {
    pub fn load() -> Result<Self> {
        let dir = journal::private_dir()?;
        let path = dir.join("connections");
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        journal::ensure_private(&dir, false)?;
        let record: Self = serde_json::from_slice(&journal::read_bounded(&path, 65536)?)
            .context("Invalid saved connections")?;
        for base in &record.servers {
            ensure!(&normalize(base)? == base, "Invalid saved API root.");
        }
        ensure!(
            record
                .active
                .as_ref()
                .is_none_or(|a| record.servers.contains(a)),
            "Invalid active API root."
        );
        Ok(record)
    }

    fn update(&mut self, base: &str, key: Option<&[u8]>) -> Result<()> {
        let dir = journal::private_dir()?;
        journal::ensure_private(&dir, true)?;
        let path = dir.join("connections");
        ensure!(!path.is_symlink(), "Settings links are not allowed.");
        self.servers.retain(|s| s != base);
        if let Some(key) = key {
            ensure!(
                self.servers.len() < 24,
                "Remove an unused connection first with /disconnect."
            );
            store::save(&account(base), key)?;
            self.servers.push(base.to_owned());
            self.active = Some(base.to_owned());
        } else {
            store::remove(&account(base))?;
            if self.active.as_deref() == Some(base) {
                self.active = None;
            }
        }
        journal::write_private(&path, self)
    }
}

impl Provider {
    pub fn restore_connection(&mut self) -> Result<()> {
        // Shell configuration always wins as a unit. Never combine a saved
        // credential with an environment endpoint, or vice versa.
        if super::setting("TOTEMCLI_BASE_URL").is_none()
            && super::setting("TOTEMCLI_API_KEY").is_none()
            && let Some(base) = Saved::load()?.active
        {
            self.base = base;
            self.connection = Some(ApiKey {
                token: OnceLock::new(),
                saved: true,
                account: account(&self.base),
            });
        }
        Ok(())
    }

    pub fn connected(&self) -> bool {
        self.connection.is_some()
    }

    pub fn connect(base: String, key: Option<Secret>) -> Result<Self> {
        let mut candidate = Self::new()?;
        candidate.base = normalize(&base)?;
        let entry = OnceLock::new();
        let saved = key.is_none();
        if let Some(key) = key {
            validate(&key)?;
            let _ = entry.set(key);
        }
        candidate.connection = Some(ApiKey {
            token: entry,
            saved,
            account: account(&candidate.base),
        });
        Ok(candidate)
    }

    pub(super) fn scope_credential(&mut self, name: String) {
        if let Some(api) = &mut self.connection {
            api.account = name;
        }
    }

    pub(crate) fn token(&self) -> Result<&str> {
        let api = self.connection.as_ref().context("Use /connect first.")?;
        let key = &api.token;
        if key.get().is_none() {
            let saved = store::load(&api.account)
                .context("Unable to retrieve the saved API key. Use /connect to sign in again.")?;
            let _ = key.set(saved);
        }
        validate(key.get().unwrap())
    }

    pub async fn discover(&self) -> Result<Vec<String>> {
        // The OpenRouter catalog is public. Check the current key separately.
        if self.base == PROVIDERS[3].2 {
            self.request(&format!("{}/key", self.base), "TOTEMCLI_API_KEY", None)
                .await?;
        }
        self.models().await
    }

    pub fn remember_connection(&mut self) -> Result<()> {
        Saved::load()?.update(&self.base, Some(self.token()?.as_bytes()))?;
        self.connection.as_mut().unwrap().saved = true;
        Ok(())
    }

    pub fn disconnect(&mut self) -> Result<()> {
        ensure!(
            self.connected(),
            "No active API connection. Environment settings are managed in your shell."
        );
        let base = config("TOTEMCLI_BASE_URL").unwrap_or_else(|| super::DEFAULT_BASE.into());
        let base = endpoint(&base)?.as_str().trim_end_matches('/').to_owned();
        if self.connection.as_ref().is_some_and(|c| c.saved) {
            let mut saved = Saved::load()?;
            if saved.servers.contains(&self.base) {
                saved.update(&self.base, None)?;
            }
        }
        self.connection = None;
        self.base = base;
        Ok(())
    }

    pub fn adopt(&mut self, other: Self) {
        self.base = other.base;
        self.connection = other.connection;
        self.http = other.http;
    }
}

pub fn store_name() -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        Some("macOS Keychain")
    } else if cfg!(target_os = "linux") && Path::new("/usr/bin/secret-tool").is_file() {
        Some("Secret Service")
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
pub(super) mod store {
    use super::*;
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };
    const SERVICE: &str = "TotemCLI API";
    pub fn save(account: &str, key: &[u8]) -> Result<()> {
        // Avoid an indefinite system dialog on machines with no login keychain.
        security_framework::os::macos::keychain::SecKeychain::default()
            .context("No login keychain available.")?;
        Ok(set_generic_password(SERVICE, account, key)?)
    }
    pub fn load(account: &str) -> Result<Secret> {
        Ok(Zeroizing::new(get_generic_password(SERVICE, account)?))
    }
    pub fn remove(account: &str) -> Result<()> {
        match delete_generic_password(SERVICE, account) {
            Err(e) if e.code() == -25300 => Ok(()), // Already removed in Keychain Access.
            other => Ok(other?),
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) mod store {
    use super::*;
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    fn run(action: &str, account: &str, key: Option<&[u8]>) -> Result<Secret> {
        ensure!(store_name().is_some(), "No OS credential store available.");
        let mut cmd = Command::new("/usr/bin/secret-tool");
        cmd.arg(action);
        if key.is_some() {
            cmd.arg("--label=TotemCLI API");
        }
        let mut child = cmd
            .args(["application", "totemcli", "endpoint", account])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        if let Some(bytes) = key {
            child.stdin.take().unwrap().write_all(bytes)?;
        }
        let out = child.wait_with_output()?;
        ensure!(
            out.status.success(),
            "Unlock the OS credential store and try again."
        );
        Ok(Zeroizing::new(out.stdout))
    }
    pub fn save(account: &str, key: &[u8]) -> Result<()> {
        run("store", account, Some(key)).map(drop)
    }
    pub fn load(account: &str) -> Result<Secret> {
        run("lookup", account, None)
    }
    pub fn remove(account: &str) -> Result<()> {
        run("clear", account, None).map(drop)
    }
}

//! Check public release metadata without blocking readline or sharing provider state.
use crate::journal::{ensure_private, private_dir, read_bounded, write_private};
use serde::{Deserialize, Serialize};
use std::{
    env,
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use unicode_width::UnicodeWidthStr;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES: &str = "https://github.com/brandontautuan/totemcli/releases/latest";

#[derive(Serialize, Deserialize, Default)]
struct Cache {
    checked: u64,
    latest: String,
    installed: String,
}

fn stable(s: &str) -> Option<[u32; 3]> {
    let mut parts = s.split('.');
    let mut version = [0; 3];
    for n in &mut version {
        let part = parts.next()?;
        *n = part.parse().ok()?;
        if part != n.to_string() {
            return None;
        }
    }
    parts.next().is_none().then_some(version)
}

fn newer(candidate: &str, installed: &str) -> bool {
    matches!((stable(candidate), stable(installed)), (Some(a), Some(b)) if a > b)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

async fn fetch() -> Option<String> {
    let mut response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .ok()?
        .get("https://registry.npmjs.org/totemcli/latest")
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > 65536 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let meta: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let version = meta["version"].as_str()?;
    (meta["name"] == "totemcli" && stable(version).is_some()).then(|| version.to_owned())
}

fn instruction(path: &Path) -> &'static str {
    if let Some(package) = path.ancestors().nth(3)
        && package.ends_with("node_modules/totemcli")
    {
        if package.iter().any(|c| c == "_npx") {
            return "npx totemcli@latest";
        }
        if package.ends_with("lib/node_modules/totemcli") {
            return "npm install -g totemcli@latest";
        }
        return "npm install totemcli@latest";
    }
    if path.ends_with(".cargo/bin/totemcli")
        || ["CARGO_HOME", "CARGO_INSTALL_ROOT"]
            .iter()
            .filter_map(env::var_os)
            .any(|root| Path::new(&root).join("bin/totemcli") == path)
    {
        return "cargo install --locked --git https://github.com/brandontautuan/totemcli.git totemcli";
    }
    RELEASES
}

#[derive(Clone, Default)]
pub(super) struct Updates {
    latest: Arc<OnceLock<String>>,
    shown: Arc<AtomicBool>,
    upgraded: bool,
    disabled: bool,
}

impl Updates {
    pub fn start() -> Self {
        let mut view = Self::default();
        if ["TOTEMCLI_NO_UPDATE_CHECK", "NO_UPDATE_NOTIFIER", "CI"]
            .iter()
            .any(|k| env::var_os(k).is_some())
            || env::var("npm_config_offline").is_ok_and(|v| v == "true" || v == "1")
        {
            view.disabled = true;
            return view;
        }
        let Ok(dir) = private_dir() else {
            view.disabled = true;
            return view;
        };
        let path = dir.join("release-status");
        let mut cache: Cache = ensure_private(&dir, false)
            .ok()
            .and_then(|_| read_bounded(&path, 512).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        view.upgraded = newer(VERSION, &cache.installed);
        let fresh = now().checked_sub(cache.checked).is_some_and(|age| {
            if cache.latest.is_empty() {
                age < 3600
            } else {
                age < 86400 && stable(&cache.latest).is_some()
            }
        });
        if fresh {
            let _ = view.latest.set(cache.latest.clone());
            if cache.installed == VERSION {
                return view;
            }
        }
        let latest = view.latest.clone();
        let _ = std::thread::Builder::new()
            .name("totem-update".into())
            .spawn(move || {
                if !fresh {
                    let Ok(result) = crate::run_async(async { Ok(fetch().await) }) else {
                        return;
                    };
                    cache.latest = result.unwrap_or_default();
                    cache.checked = now();
                    let _ = latest.set(cache.latest.clone());
                }
                cache.installed = VERSION.into();
                if ensure_private(&dir, true).is_ok() {
                    let _ = write_private(&path, &cache);
                }
            });
        view
    }

    fn notice(&self, width: usize, styled: bool) -> Option<String> {
        let text = if let Some(latest) = self.latest.get().filter(|v| newer(v, VERSION)) {
            [
                format!("↑ Update available   v{VERSION} → v{latest}   /update"),
                format!("↑ v{latest} available   /update"),
                "↑ /update".to_owned(),
            ]
            .into_iter()
            .find(|s| s.width() <= width)?
        } else if self.upgraded {
            format!("✓ Updated to v{VERSION}")
        } else {
            return None;
        };
        if text.width() > width {
            return None;
        }
        self.shown.store(true, Ordering::Relaxed);
        Some(if styled {
            format!("\x1b[1;92m{text}\x1b[0m")
        } else {
            text
        })
    }

    pub fn unseen(&self) -> bool {
        !self.shown.load(Ordering::Relaxed)
    }

    pub fn header(&self, cols: usize) -> Option<String> {
        let left = 23 + VERSION.len();
        let text = self.notice(cols.saturating_sub(left + 1), true)?;
        Some(format!("\x1b7\x1b[2;{left}H{text}\x1b8"))
    }

    pub fn announce(&self, styled: bool) {
        if self.unseen()
            && let Some(line) = self.notice(totemcli::columns().saturating_sub(3), styled)
        {
            println!("  {line}");
        }
    }

    pub fn show(&self) {
        let text = if self.disabled {
            format!("TotemCLI v{VERSION} · update checks disabled")
        } else if let Some(latest) = self.latest.get() {
            if newer(latest, VERSION) {
                self.shown.store(true, Ordering::Relaxed);
                if totemcli::styled() {
                    format!("\x1b[1;92m↑ v{latest}\x1b[0m  ·  Restart TotemCLI after updating.")
                } else {
                    format!("v{VERSION} → v{latest}  ·  Restart TotemCLI after updating.")
                }
            } else if stable(latest).is_some() {
                format!("TotemCLI v{VERSION} · up to date")
            } else {
                format!("TotemCLI v{VERSION} · could not reach the registry")
            }
        } else {
            format!("TotemCLI v{VERSION} · latest version not yet available")
        };
        let path = env::current_exe().unwrap_or_default();
        let command = instruction(&path);
        let label = if command == RELEASES {
            "Releases"
        } else {
            "Run in your shell"
        };
        println!("  {text}\n  {label}  {command}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_stable_releases_can_reach_the_terminal() {
        assert!(newer("0.4.10", "0.4.9"));
        assert!(newer("1.0.0", "0.9.99"));
        for v in [
            "0.4.1",
            "0.4.2",
            "0.0.0-stage",
            "2.0.0+one",
            "2.0.00",
            "3.0.0\n",
            "3.0.0\x1b[2J",
            "+7.8.9",
        ] {
            assert!(!newer(v, "0.4.2"));
        }
    }
    #[test]
    fn commands_match_the_running_binary() {
        let node = |root: &str| {
            instruction(&Path::new(root).join("node_modules/totemcli/bin/linux-x64/totemcli"))
        };
        assert_eq!(node("/usr/lib"), "npm install -g totemcli@latest");
        assert_eq!(node("/.npm/_npx/cached"), "npx totemcli@latest");
        assert_eq!(node("/work"), "npm install totemcli@latest");
        assert!(instruction(Path::new("/user/.cargo/bin/totemcli")).starts_with("cargo install"));
        assert_eq!(instruction(Path::new("/usr/bin/totemcli")), RELEASES);
    }
}

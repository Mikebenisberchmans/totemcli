//! Each named worker owns its transport. A model ID or server response never
//! chooses the endpoint, and a missing account never falls back to shell keys.
use super::{
    Agent, Output, Provider,
    connection::{self, store},
};
use crate::{continuity::Limit, images::Image, journal, native::Adapter};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    cell::Cell,
    fs::File,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub id: String,
    pub model: String,
    pub base: String,
    pub keyless: bool,
    pub role: String,
    pub cost: Option<u8>,
    pub context: Option<usize>,
    pub limit: Option<u32>,
}

pub fn local(base: &str) -> bool {
    super::endpoint(base)
        .is_ok_and(|url| matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")))
}

pub fn valid_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 32
            && id
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_".contains(&c))
            && !matches!(id, "auto" | "solo" | "codex" | "claude" | "off"),
        "Use a unique alias like @fast or @builder. Use lowercase letters, digits, - or _."
    );
    Ok(())
}

impl Spec {
    pub fn new(id: &str, base: String, model: String, keyless: bool) -> Self {
        let role = match id {
            "fast" | "quick" | "cheap" => "fast",
            "review" | "reviewer" => "review",
            "builder" | "build" | "coder" => "build",
            "local" => "local",
            _ => "general",
        };
        Self {
            id: id.into(),
            base,
            model,
            keyless,
            role: role.into(),
            cost: None,
            context: None,
            limit: None,
        }
    }

    fn check(&self) -> Result<()> {
        valid_id(&self.id)?;
        if self.base.is_empty() {
            ensure!(
                self.keyless
                    && Adapter::from_model(&self.model).is_some()
                    && self.model.len() <= 512
                    && self.model.bytes().all(|b| b.is_ascii_graphic()),
                "Invalid CLI profile."
            );
        } else {
            ensure!(
                connection::normalize(&self.base)? == self.base
                    && connection::valid_model(&self.model),
                "Invalid API profile."
            );
            ensure!(
                !self.keyless || local(&self.base),
                "Only loopback servers can skip API authentication."
            );
        }
        ensure!(
            matches!(
                self.role.as_str(),
                "general" | "fast" | "build" | "review" | "local"
            ),
            "Choose role=general, fast, build, review or local."
        );
        ensure!(
            self.role != "local" || local(&self.base),
            "The local role requires a loopback endpoint."
        );
        ensure!(
            self.cost.is_none_or(|v| v <= 100)
                && self.limit != Some(0)
                && self.context.is_none_or(|v| v > 0),
            "Use cost=0..100, a positive context size in tokens and a positive call limit."
        );
        Ok(())
    }

    fn account(&self) -> String {
        connection::account(&format!("pool\n{}\n{}", self.id, self.base))
    }

    pub fn provider(&self) -> &str {
        if self.base.is_empty() {
            return "CLI";
        }
        connection::PROVIDERS
            .iter()
            .find(|(_, _, base)| *base == self.base)
            .map(|(_, name, _)| *name)
            .unwrap_or(&self.base)
    }

    fn agent(&self) -> Agent {
        let mut agent = Agent::on_model(&format!("@{}", self.id));
        agent.id.clone_from(&self.id);
        agent.name = format!("{} · {}", self.provider(), self.model);
        agent.capabilities.push(
            match self.role.as_str() {
                "fast" => "quick explanations, simple questions and small edits",
                "build" => "implementation, debugging, architecture and multi-file tasks",
                "review" => "code review, regressions, test coverage and critique",
                "local" => "local inference for coding tasks",
                _ => "general coding and reasoning",
            }
            .into(),
        );
        agent
    }
}

#[derive(Default, Clone, Copy)]
struct Usage {
    calls: u32,
    remaining: Option<u32>,
    tokens: Option<usize>,
    measured: Option<Instant>,
    latency_ms: Option<u64>,
}

pub struct Member {
    pub spec: Spec,
    pub agent: Agent,
    client: Box<Provider>,
    pub saved: bool,
    usage: Cell<Usage>,
}

impl Member {
    fn new(spec: Spec, mut client: Provider, saved: bool) -> Self {
        client.scope_credential(spec.account());
        Self {
            agent: spec.agent(),
            spec,
            client: Box::new(client),
            saved,
            usage: Cell::default(),
        }
    }

    fn usage(&self) -> Usage {
        let mut u = self.usage.get();
        if u.measured
            .is_some_and(|when| when.elapsed() >= Duration::from_secs(60))
        {
            u.remaining = None;
            u.tokens = None;
        }
        u
    }

    pub fn headers(&self, headers: &reqwest::header::HeaderMap) {
        let read = |keys: &[&str]| {
            keys.iter()
                .find_map(|k| headers.get(*k)?.to_str().ok()?.parse::<u32>().ok())
        };
        let mut u = self.usage();
        u.remaining = read(&[
            "x-ratelimit-remaining-requests",
            "anthropic-ratelimit-requests-remaining",
        ]);
        u.tokens = read(&[
            "x-ratelimit-remaining-tokens",
            "anthropic-ratelimit-tokens-remaining",
        ])
        .map(|t| t as usize);
        u.measured = Some(Instant::now());
        self.usage.set(u);
    }

    fn left(&self) -> Option<u32> {
        let u = self.usage();
        self.spec
            .limit
            .map(|max| max.saturating_sub(u.calls))
            .into_iter()
            .chain(u.remaining)
            .min()
    }

    pub fn available(&self) -> bool {
        self.left() != Some(0) && self.usage().tokens != Some(0)
    }

    pub fn summary(&self) -> String {
        let usage = self.usage();
        let mut row = format!(
            "@{}  {}  ·  {}  ·  {}",
            self.spec.id,
            self.agent.name,
            self.spec.role,
            if self.saved { "saved" } else { "session" }
        );
        if let Some(v) = self.spec.cost {
            row.push_str(&format!("  ·  cost {v}"));
        }
        if let Some(v) = self.spec.context {
            row.push_str(&format!("  ·  {v} ctx"));
        }
        if let Some(v) = self.left() {
            row.push_str(&format!("  ·  {v} calls left"));
        }
        if let Some(v) = usage.tokens {
            row.push_str(&format!("  ·  {v} tokens left"));
        }
        if let Some(ms) = usage.latency_ms {
            row.push_str(&format!("  ·  {ms} ms"));
        }
        row
    }

    pub async fn chat(&self, messages: &[Value], out: Output, images: &[Image]) -> Result<String> {
        let mut usage = self.usage();
        if self.left() == Some(0) || usage.tokens == Some(0) {
            return Err(Limit::Usage.into());
        }
        // Reserve before yielding, even if several agents share the same slot.
        usage.calls = usage.calls.saturating_add(1);
        usage.remaining = usage.remaining.map(|n| n.saturating_sub(1));
        self.usage.set(usage);
        let started = Instant::now();
        let result = self
            .client
            .dispatch(&self.spec.model, messages, out, images, Some(self))
            .await;
        let mut usage = self.usage();
        if result.is_ok() {
            let ms = started.elapsed().as_millis() as u64;
            usage.latency_ms = Some(usage.latency_ms.map_or(ms, |old| (old * 3 + ms) / 4));
        } else if matches!(
            result
                .as_ref()
                .err()
                .and_then(|e| e.downcast_ref::<Limit>()),
            Some(Limit::Usage)
        ) {
            usage.remaining = Some(0);
            usage.measured = Some(Instant::now());
        }
        self.usage.set(usage);
        result
    }
}

#[derive(Default)]
pub struct Pool {
    pub members: Vec<Member>,
}

fn stored() -> Result<Vec<Spec>> {
    let dir = journal::private_dir()?;
    let path = dir.join("model-pool");
    if !path.try_exists()? {
        return Ok(vec![]);
    }
    journal::ensure_private(&dir, false)?;
    let specs: Vec<Spec> = serde_json::from_slice(&journal::read_bounded(&path, 128 * 1024)?)
        .ok()
        .context("Invalid saved model pool.")?;
    ensure!(specs.len() <= 24, "Too many saved models.");
    for (i, spec) in specs.iter().enumerate() {
        spec.check()?;
        ensure!(
            !specs[..i].iter().any(|s| s.id == spec.id),
            "Duplicate model alias."
        );
    }
    Ok(specs)
}

impl Pool {
    pub fn load() -> Result<Self> {
        let mut pool = Self::default();
        for spec in stored()? {
            let client = if spec.base.is_empty() {
                Provider::new()?
            } else if spec.keyless {
                Provider::local(&spec.base)?
            } else {
                Provider::connect(spec.base.clone(), None)?
            };
            pool.members.push(Member::new(spec, client, true));
        }
        Ok(pool)
    }

    pub fn get(&self, id: &str) -> Option<&Member> {
        self.members.iter().find(|m| m.spec.id == id)
    }

    pub fn specs(&self, saved_only: bool) -> Vec<&Spec> {
        let mut entries = self
            .members
            .iter()
            .filter(|m| !saved_only || m.saved)
            .map(|m| &m.spec)
            .collect::<Vec<_>>();
        entries.sort_by_key(|s| &s.id);
        entries
    }

    fn persist(previous: Option<&Spec>, next: Option<&Spec>, new_key: Option<&[u8]>) -> Result<()> {
        let dir = journal::private_dir()?;
        journal::ensure_private(&dir, true)?;
        let lock = dir.join("model-pool.lock");
        ensure!(!lock.is_symlink(), "Unexpected settings link.");
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock)?;
        lock.try_lock()
            .context("Another process is saving the pool.")?;
        let mut records = stored()?;
        let id = &next.or(previous).unwrap().id;
        let found = records.iter().position(|s| s.id == *id);
        ensure!(
            found.map(|i| &records[i]) == previous,
            "This profile changed in another terminal. Restart TotemCLI."
        );
        match (found, next) {
            (Some(i), Some(spec)) => records[i] = spec.clone(),
            (Some(i), None) => {
                records.remove(i);
            }
            (None, Some(spec)) => records.push(spec.clone()),
            _ => bail!("Unknown profile."),
        }
        ensure!(records.len() <= 24, "At most 24 saved models.");
        if let (Some(spec), Some(key)) = (next, new_key) {
            store::save(&spec.account(), key)?;
        }
        if let Err(e) = journal::write_private(&dir.join("model-pool"), &records) {
            if let Some(spec) = next
                && new_key.is_some()
            {
                let _ = store::remove(&spec.account());
            }
            return Err(e);
        }
        if next.is_none()
            && let Some(spec) = previous
            && !spec.keyless
        {
            store::remove(&spec.account()).context(
                "Profile removed but its credential could not be removed from the OS store.",
            )?;
        }
        Ok(())
    }

    pub fn add(&mut self, spec: Spec, client: Provider, save: bool) -> Result<()> {
        spec.check()?;
        ensure!(
            self.get(&spec.id).is_none(),
            "Alias already exists. Choose another or remove it with /disconnect @NAME."
        );
        ensure!(self.members.len() < 24, "At most 24 pooled models.");
        if save {
            let key = if spec.keyless {
                None
            } else {
                Some(client.token()?.as_bytes())
            };
            Self::persist(None, Some(&spec), key)?;
        }
        self.members.push(Member::new(spec, client, save));
        Ok(())
    }

    pub fn save(&mut self, id: &str) -> Result<()> {
        let m = self
            .members
            .iter_mut()
            .find(|m| m.spec.id == id)
            .context("Unknown alias. Use /pool list.")?;
        if !m.saved {
            let key = if m.spec.keyless {
                None
            } else {
                Some(m.client.token()?.as_bytes())
            };
            Self::persist(None, Some(&m.spec), key)?;
            m.saved = true;
        }
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Result<()> {
        let m = self.get(id).context("Unknown alias. Use /pool.")?;
        if m.saved {
            Self::persist(Some(&m.spec), None, None)?;
        }
        self.members.retain(|m| m.spec.id != id);
        Ok(())
    }

    pub fn tune(&mut self, id: &str, options: &str) -> Result<()> {
        let m = self.get(id).context("Unknown alias. Use /pool.")?;
        let mut next = m.spec.clone();
        for opt in options.split_whitespace() {
            let (key, v) = opt
                .split_once('=')
                .context("Use /pool @NAME role=build cost=50 context=64000 limit=100")?;
            match key {
                "role" => next.role = v.into(),
                "cost" => next.cost = (v != "off").then(|| v.parse()).transpose()?,
                "context" => next.context = (v != "off").then(|| v.parse()).transpose()?,
                "limit" => next.limit = (v != "off").then(|| v.parse()).transpose()?,
                "model" if !next.base.is_empty() => {
                    ensure!(
                        next.keyless || !v.contains(m.client.token()?),
                        "Use a model ID only."
                    );
                    next.model = v.into();
                }
                _ => bail!("Choose role, cost, context, limit or an API model ID."),
            }
        }
        next.check()?;
        if m.saved {
            Self::persist(Some(&m.spec), Some(&next), None)?;
        }
        let m = self.members.iter_mut().find(|m| m.spec.id == id).unwrap();
        if m.spec.model != next.model {
            m.usage.set(Usage {
                latency_ms: None,
                ..m.usage()
            });
        }
        m.agent = next.agent();
        m.spec = next;
        Ok(())
    }

    // Rank locally before an optional external router. Known hard limits
    // exclude a worker. Preferences break ties between compatible models.
    pub fn ranked(&self, task: &str, extra_bytes: usize) -> Vec<&Member> {
        let lower = task.to_ascii_lowercase();
        let tokens = (task.len() + extra_bytes).div_ceil(3) + 512;
        let word = |needle: &&str| {
            lower
                .split(|c: char| !c.is_alphanumeric() && c != '-')
                .any(|w| w == *needle)
        };
        let review = ["review", "audit", "regression", "critique"]
            .iter()
            .any(word);
        let complex = tokens > 4000
            || task.len() > 600
            || [
                "implement",
                "build",
                "design",
                "refactor",
                "debug",
                "repair",
                "migration",
                "multi-file",
                "architecture",
                "fix",
            ]
            .iter()
            .any(word);
        let role = if review {
            "review"
        } else if complex {
            "build"
        } else {
            "fast"
        };
        let mut candidates = self
            .members
            .iter()
            .filter(|m| {
                m.left() != Some(0)
                    && m.spec.context.is_none_or(|n| n >= tokens)
                    && m.usage().tokens.is_none_or(|n| n >= tokens)
            })
            .collect::<Vec<_>>();
        candidates.sort_by_cached_key(|m| {
            let fit = if m.spec.role == role {
                0
            } else if m.spec.role == "general" {
                40
            } else {
                75
            };
            let cost = i64::from(m.spec.cost.unwrap_or(50));
            let speed = (m.usage().latency_ms.unwrap_or(2000) / 100).min(100) as i64;
            let scarce = match m.left() {
                Some(1) => 80,
                Some(2..=5) => 30,
                _ => 0,
            };
            fit + scarce
                + if complex || review {
                    cost / 4 + speed / 4
                } else {
                    cost + speed
                }
        });
        candidates
    }
}

impl Provider {
    pub fn local(base: &str) -> Result<Self> {
        ensure!(local(base), "A keyless endpoint must be on loopback.");
        let mut client = Self::new()?;
        client.base = connection::normalize(base)?;
        client.keyless = true;
        Ok(client)
    }
}

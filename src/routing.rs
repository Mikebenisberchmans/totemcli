//! Local continuity decisions and dispatch to eligible workers. A route
//! preview never changes ownership or consumes a worker's budget.
mod context;
mod task;

use crate::{Agent, Session, native, provider::pool::Member};
use anyhow::{Context, Result, bail, ensure};
pub(crate) use context::{Activity, FEEDBACK, HANDOFF, Scope, estimate, message_estimate};
use std::time::{Duration, Instant};
use task::related_task;
pub(crate) use task::{Intent, Work, intent};

#[derive(Default)]
pub(crate) struct Selection<'a> {
    pub agent: Option<&'a Agent>,
    pub compact: bool,
    pub prior_task: Option<&'a str>,
    reason: &'static str,
    blocked: bool,
}

struct Candidate<'a> {
    agent: &'a Agent,
    member: Option<&'a Member>,
    recent: Option<&'a Activity>,
    owner: bool,
    overlap: bool,
    topic: bool,
    prior_task: Option<&'a str>,
    tight: bool,
    compact: bool,
}

impl<'a> Candidate<'a> {
    fn pick(&self, reason: &'static str) -> Selection<'a> {
        Selection {
            agent: Some(self.agent),
            prior_task: self.prior_task,
            blocked: false,
            compact: self.compact,
            reason: if self.compact {
                "compact context"
            } else {
                reason
            },
        }
    }

    // This is the complete allowlist for dynamic context on the wire. Never
    // concatenate user text, file paths, endpoints, model IDs or usage figures.
    fn public_profile(&self) -> Agent {
        let mut a = self.agent.clone();
        if self.member.is_some() {
            a.name = a.id.clone();
        }
        let mut tags = Vec::new();
        if let Some(recent) = self.recent {
            tags.push(if self.owner {
                "current owner"
            } else {
                "recent worker"
            });
            tags.push(match recent.work {
                Work::Chat => "chat",
                Work::Build => "build",
                Work::Review => "review",
            });
            if self.overlap {
                tags.push("related files");
            }
            if self.topic {
                tags.push("related task");
            }
        }
        if self.tight {
            tags.push("low context");
        }
        if !tags.is_empty() {
            let summary = a.shared_context.get_or_insert_default();
            if !summary.is_empty() {
                summary.push_str(". ");
            }
            summary.push_str(&tags.join(", "));
        }
        a
    }
}

impl Session {
    async fn decide<'a>(&'a self, task: &str, scope: Scope) -> Result<Selection<'a>> {
        let state = &self.state;
        let pool = &self.provider.pool;
        let pooled = !pool.members.is_empty();
        let activity = if scope.ordinary {
            state.routes.as_slice()
        } else {
            &[]
        };
        let owner = activity.last();
        let follow = intent(task);
        let budget = self.budget(task, scope);
        let work = Work::resolve(
            task,
            budget.compact,
            follow,
            owner.map(|a| a.work),
            scope.writing,
        );
        let mask = state.file_mask(task);
        let candidate = |agent: &'a Agent, member: Option<&'a Member>| {
            let recent = activity.iter().rev().find(|a| a.id == agent.id);
            let current = owner.is_some_and(|o| o.id == agent.id);
            let topic = follow == Intent::Other
                && recent.is_some_and(|a| related_task(task, &a.assignment));
            let mut c = Candidate {
                agent,
                member,
                recent,
                owner: current,
                overlap: recent.is_some_and(|a| a.files & mask != 0),
                topic,
                prior_task: None,
                tight: false,
                compact: false,
            };
            if let Some(m) = member {
                let same = m.agent.model == state.model;
                // Once a recalled assignment falls out of a lean transcript,
                // keep its brief visible to that alias on subsequent turns.
                if !scope.writing
                    && (topic && work == Work::Chat
                        || current && follow == Intent::Continue
                        || follow == Intent::Revise
                            && state.review_builder().is_some_and(|a| a.id == agent.id))
                {
                    c.prior_task = recent
                        .map(|a| a.assignment.as_str())
                        .filter(|s| !s.is_empty() && *s != state.goal && *s != state.latest)
                        .filter(|s| {
                            !same || !state.history.iter().step_by(2).any(|v| v["content"] == **s)
                        });
                }
                let prior = c
                    .prior_task
                    .map_or(0, |s| (context::encoded_len(s) + 22).div_ceil(3));
                let handoff = if owner.is_some() && !scope.writing {
                    state.handoff_tokens(task, &agent.id)
                } else {
                    0
                };
                let compact = budget.compact + prior + handoff;
                let tokens = if same { budget.full + prior } else { compact };
                // Reserve room for the next reply. A long transcript can be
                // omitted for this worker too, but only if that actually helps.
                c.tight = m
                    .spec
                    .context
                    .is_some_and(|n| tokens >= n - n.saturating_mul(15) / 100);
                c.compact = same && compact < tokens && (c.tight || !m.fits(tokens));
                if !m.fits(if c.compact { compact } else { tokens }) {
                    return None;
                }
            }
            Some(c)
        };
        let mut candidates: Vec<_> = if pooled {
            pool.members
                .iter()
                .filter_map(|m| candidate(&m.agent, Some(m)))
                .collect()
        } else {
            self.profiles
                .iter()
                .filter_map(|a| candidate(a, None))
                .collect()
        };
        if !pooled {
            ensure!(!candidates.is_empty(), "No agents configured. See /agents");
        }
        candidates.sort_by_cached_key(|c| {
            let score = c.member.map_or(0, |m| m.score(work));
            let affinity = if c.overlap || c.topic {
                match work {
                    Work::Chat if c.topic => 150,
                    Work::Chat if c.owner => 100,
                    Work::Chat => 80,
                    _ if c.recent.is_some_and(|a| a.work == work) => 25,
                    _ => 0,
                }
            } else {
                0
            };
            (c.tight || c.compact, score as i32 - affinity)
        });
        if let Some(last) = owner {
            let previous_builder = state.review_builder();
            let preferred = match follow {
                Intent::Continue => Some(last),
                Intent::Revise if last.work == Work::Review => previous_builder,
                Intent::Revise if last.work == Work::Build => Some(last),
                _ => None,
            };
            if let Some(previous) = preferred {
                let active = candidates.iter().find(|c| c.agent.id == previous.id);
                if let Some(c) = active
                    && (!c.tight && !c.compact
                        || !state.settings.auto_backup
                        || !self.images.is_empty())
                {
                    return Ok(c.pick(if previous.id == last.id {
                        "continuation"
                    } else {
                        "previous builder"
                    }));
                }
                if !state.settings.auto_backup
                    && self.images.is_empty()
                    && let Some(c) = candidates
                        .iter()
                        .find(|c| c.member.is_some() && c.agent.model == state.settings.backup)
                {
                    return Ok(c.pick("named backup"));
                }
                ensure!(
                    state.settings.auto_backup && self.images.is_empty(),
                    "Previous worker is at its limit. Use /compact, choose an available worker or enable /backup auto."
                );
                // Don't hand the review back to its author or ask the
                // reviewer to implement their own feedback if we have a choice.
                let other_role = match work {
                    Work::Review => previous_builder,
                    Work::Build if last.work == Work::Review => Some(last),
                    _ => None,
                };
                let independent =
                    |c: &&Candidate<'_>| other_role.is_none_or(|a| c.agent.id != a.id);
                if let Some(c) = candidates
                    .iter()
                    .filter(independent)
                    .find(|c| !c.tight && !c.compact)
                {
                    return Ok(c.pick(if active.is_some() {
                        "context handoff"
                    } else {
                        "worker limit"
                    }));
                }
                if let Some(c) = active
                    .or_else(|| candidates.iter().find(independent))
                    .or_else(|| candidates.first())
                {
                    return Ok(c.pick("worker limit"));
                }
            }
            if follow == Intent::Review && !scope.writing {
                if let Some(author) = previous_builder
                    && candidates.iter().any(|c| c.agent.id != author.id)
                {
                    candidates.retain(|c| c.agent.id != author.id);
                }
                if let Some(c) = candidates.iter().find(|c| {
                    c.member.map_or_else(
                        || matches!(c.agent.id.as_str(), "review" | "reviewer"),
                        |m| m.spec.role == "review",
                    )
                }) {
                    return Ok(c.pick(if c.owner { "review" } else { "review handoff" }));
                }
            }
        }
        if candidates.is_empty() {
            return Ok(Selection {
                blocked: true,
                ..Default::default()
            });
        }
        if pooled && self.provider.router.is_none() {
            return Ok(candidates.first().map_or_else(Selection::default, |c| {
                c.pick(if c.overlap && work != Work::Review {
                    "related files"
                } else if c.topic && work == Work::Chat {
                    "related task"
                } else {
                    ""
                })
            }));
        }
        let profiles = candidates
            .iter()
            .map(Candidate::public_profile)
            .collect::<Vec<_>>();
        let current = candidates
            .iter()
            .find(|c| c.owner)
            .map(|c| c.agent.id.as_str());
        let picked = tokio::time::timeout(
            Duration::from_secs(60),
            self.provider.route(&profiles, &state.model, task, current),
        )
        .await
        .context("Routing timed out. No agent called.")??;
        if let Some(picked) = picked {
            let c = candidates
                .iter()
                .find(|c| c.agent.id == picked.id)
                .context("Router chose an ineligible worker.")?;
            return Ok(c.pick(""));
        }
        // An abstention cannot promote a filtered-out or over-budget pool
        // member to Solo. A fallback would otherwise send its full history.
        let blocked = state.model.starts_with('@')
            && !candidates
                .iter()
                .any(|c| c.agent.model == state.model && !c.compact);
        Ok(Selection {
            blocked,
            ..Default::default()
        })
    }
    pub(crate) async fn select(
        &self,
        pin: &str,
        task: &str,
        scope: Scope,
    ) -> Result<Selection<'_>> {
        if pin == "@auto"
            && self.provider.pool.members.is_empty()
            && self.state.model.is_empty()
            && self.profiles.first().is_some_and(|a| a.model.is_empty())
        {
            bail!(
                "Choose a worker model with /model NAME before using @auto. Use /route to preview."
            );
        }
        match pin {
            "" => Ok(Selection::default()),
            "@auto" => {
                let selected = self.choose(task, scope).await?;
                if selected.agent.is_none() {
                    ensure!(
                        !selected.blocked,
                        "No eligible pool member · check /pool limits and context sizes."
                    );
                    ensure!(
                        self.state.fallback_solo && !self.state.model.is_empty(),
                        "Router abstained. No worker called. Run directly or enable /fallback solo for a separate worker request."
                    );
                    eprintln!(
                        "  Explicit solo fallback · {} · worker usage may incur charges",
                        native::describe(&self.state.model)
                    );
                }
                Ok(selected)
            }
            _ => self
                .profile(pin.strip_prefix('@').context("Invalid agent selection.")?)
                .map(|a| Selection {
                    agent: Some(a),
                    ..Default::default()
                }),
        }
    }

    pub(crate) async fn route(&self, task: &str, scope: Scope) -> Result<(Selection<'_>, f64)> {
        ensure!(
            !task.is_empty() && task.len() <= 32_000,
            "Supply a routing task up to 32,000 bytes"
        );
        let start = Instant::now();
        let chosen = self.decide(task, scope).await?;
        Ok((chosen, start.elapsed().as_secs_f64() * 1000.0))
    }
    pub(crate) async fn preview_route(&self, task: &str) -> Result<()> {
        let (selection, ms) = self.route(task, self.preview_scope()?).await?;
        if let Some(a) = selection.agent {
            let name = self.provider.pool.get(&a.id).map_or_else(
                || native::describe(a.display_model(&self.state.model)),
                |m| m.agent.name.clone(),
            );
            let why = if selection.reason.is_empty() {
                "preview"
            } else {
                selection.reason
            };
            println!(
                "  @{} · {name} · {why} · {ms:.3} ms · no worker started",
                a.id
            );
        } else if !selection.blocked {
            println!("  Router abstained · /fallback solo allows direct work on @auto");
        } else {
            println!("  No eligible pool member · check /pool limits and context sizes.");
        }
        Ok(())
    }

    async fn choose(&self, task: &str, scope: Scope) -> Result<Selection<'_>> {
        let (selection, ms) = self.route(task, scope).await?;
        let chosen = selection.agent;
        if selection.blocked {
            return Ok(selection);
        }
        let target = chosen.map_or("abstained", |a| a.id.as_str());
        if self.interactive && totemcli::styled() && chosen.is_some() {
            if !selection.reason.is_empty() && selection.reason != "continuation" {
                eprintln!("  \x1b[2m{} → @{target}\x1b[0m", selection.reason);
            }
            return Ok(selection);
        }
        let reason = if selection.reason.is_empty() {
            String::new()
        } else {
            format!(" · {}", selection.reason)
        };
        if let Some(member) = self.provider.pool.get(target) {
            eprintln!(
                "  route · @{target} · {}{reason} · {ms:.3} ms",
                member.agent.name
            );
        } else {
            eprintln!("  route · {target}{reason} · {ms:.3} ms");
        }
        Ok(selection)
    }

    pub(crate) fn pool_backup(
        &self,
        primary: &str,
        task: &str,
        bytes: usize,
        ordinary: bool,
    ) -> Option<&str> {
        let owner = self.state.routes.last().filter(|_| ordinary);
        let follow = intent(task);
        let tokens = estimate(bytes);
        let work = Work::resolve(task, tokens, follow, owner.map(|a| a.work), false);
        let author = self
            .state
            .review_builder()
            .filter(|_| ordinary && work == Work::Review);
        // Keep the original assignment on retry. If the previous worker
        // handed it off, prefer a third eligible worker before going back.
        self.provider
            .pool
            .members
            .iter()
            .filter(|m| m.agent.model != primary && m.fits(tokens))
            .min_by_key(|m| {
                (
                    author.is_some_and(|a| a.id == m.agent.id),
                    follow != Intent::Other && owner.is_some_and(|a| a.id == m.agent.id),
                    m.score(work),
                )
            })
            .map(|m| m.agent.model.as_str())
    }
}

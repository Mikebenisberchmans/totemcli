//! Private worker threads, local file affinity and projected request sizes.
use super::{Intent, Work, intent, related_task};
use crate::{Agent, Session, Source, State, provider::pool::Member};
use serde::{Deserialize, Serialize};

// At most eight recently active workers, scoped to this chat. Repeated
// follow-ups must not push out the original builder during a long review.
// The mask refers to selected file slots. A fixed specialist outside the pool
// has a private active transcript, never merged into the primary model's chat.
#[derive(Serialize, Deserialize)]
pub(crate) struct Activity {
    pub id: String,
    pub(super) work: Work,
    pub(super) files: u8,
    // Local matching and return to this exact alias only. Never a reply.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) assignment: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<serde_json::Value>,
}

impl State {
    // Only after the user explicitly asks to act on feedback, and only
    // after routing. A reply cannot choose a worker, a tool or a verdict.
    pub fn review_topics(&self, task: &str, builder: &str) -> Vec<&'static str> {
        if !matches!(self.routes.as_slice(), [.., prior, reviewer]
            if prior.id == builder && prior.work == Work::Build
                && reviewer.work == Work::Review
                && self.model.strip_prefix('@') == Some(reviewer.id.as_str()))
            || intent(task) != Intent::Revise
            || !task
                .split(|c: char| !c.is_alphabetic())
                .any(|s| s.eq_ignore_ascii_case("feedback") || s.eq_ignore_ascii_case("comments"))
        {
            return Vec::new();
        }
        let mut topics = Vec::new();
        if let Some(text) = self
            .history
            .last()
            .filter(|v| v["role"] == "assistant")
            .and_then(|v| v["content"].as_str())
        {
            for word in text
                .split(|c: char| !c.is_ascii_alphabetic())
                .filter(|s| (4..=13).contains(&s.len()))
            {
                let label = match word.to_ascii_lowercase().as_str() {
                    "test" | "tests" | "tested" | "coverage" | "assertions" => "tests",
                    "boundary" | "boundaries" | "threshold" | "edge" => "boundaries",
                    "validation" | "invalid" | "malformed" => "input validation",
                    "error" | "errors" | "exception" => "error handling",
                    "performance" | "latency" | "complexity" => "performance",
                    "compatibility" | "compatible" => "compatibility",
                    _ => continue,
                };
                if !topics.contains(&label) {
                    topics.push(label);
                }
            }
        }
        topics
    }

    pub(super) fn file_mask(&self, task: &str) -> u8 {
        self.file
            .iter()
            .chain(&self.added)
            .take(8)
            .enumerate()
            .filter(|(_, path)| {
                task.split_whitespace().any(|w| {
                    w.trim_matches(['`', '"', '\'', ',', '!', '?', '(', ')'])
                        .trim_end_matches('.')
                        .trim_start_matches("./")
                        == path.trim_start_matches("./")
                })
            })
            .fold(0, |mask, (i, _)| mask | 1 << i)
    }

    pub fn record_specialist_chat(&mut self, task: &str, answer: String) {
        if let Some(last) = self.routes.last_mut() {
            last.history
                .push(serde_json::json!({"role":"user","content":task}));
            last.history
                .push(serde_json::json!({"role":"assistant","content":answer}));
            Self::trim_pairs(&mut last.history, self.settings.window);
        }
    }

    pub fn record_route(&mut self, id: String, task: &str, writing: bool) {
        let previous = self.routes.last();
        let follow = intent(task);
        let mut work = Work::resolve(
            task,
            estimate(task.len()),
            follow,
            previous.map(|a| a.work),
            writing,
        );
        let mut files = self.file_mask(task);
        if files == 0 && follow != Intent::Other {
            files = previous.map_or(0, |a| a.files);
        }
        if files == 0 && self.file.is_some() {
            files = (1u16 << (1 + self.added.len()).min(8)).wrapping_sub(1) as u8;
        }
        let earlier = self.routes.iter().find(|a| a.id == id);
        let assignment = if let Some(a) = earlier
            && match follow {
                Intent::Other => work == Work::Chat && related_task(task, &a.assignment),
                Intent::Revise => a.work == Work::Build,
                _ => previous.is_some_and(|last| last.id == id),
            } {
            if work == Work::Chat {
                work = a.work;
            }
            a.assignment.clone()
        } else if follow == Intent::Other {
            task[..task.floor_char_boundary(1024)].to_owned()
        } else {
            String::new()
        };
        let history = self
            .routes
            .last_mut()
            .map(|last| {
                let thread = std::mem::take(&mut last.history);
                if last.id == id { thread } else { vec![] }
            })
            .unwrap_or_default();
        self.routes.retain(|a| a.id != id);
        self.routes.push(Activity {
            id,
            work,
            files,
            assignment,
            history,
        });
        self.routes.drain(..self.routes.len().saturating_sub(8));
    }

    pub fn remove_route(&mut self, id: &str) {
        if self.routes.last().is_some_and(|a| a.id == id) {
            self.routes.clear();
        } else {
            self.routes.retain(|a| a.id != id);
        }
    }
}

pub(crate) fn estimate(bytes: usize) -> usize {
    bytes.div_ceil(3) + 512
}

#[derive(Clone, Copy)]
pub(crate) struct Scope {
    bytes: Option<usize>,
    history: bool,
    pub(super) writing: bool,
    pub(super) ordinary: bool,
}

impl Scope {
    pub const PREVIEW: Self = Self {
        bytes: None,
        history: true,
        writing: false,
        ordinary: true,
    };

    pub fn chat(
        files: &[Source],
        related: &[Source],
        writing: bool,
        ordinary: bool,
        pending: usize,
    ) -> Self {
        let bytes = files
            .iter()
            .chain(related)
            .map(|f| f.path.len() + f.text.len())
            .sum::<usize>();
        Self {
            bytes: Some(bytes + pending),
            history: true,
            writing,
            ordinary,
        }
    }

    pub fn repair(files: &[Source], visible: &[Source], ordinary: bool) -> Self {
        Self {
            history: false,
            ..Self::chat(files, visible, true, ordinary, 0)
        }
    }
}

pub(super) struct Budget {
    pub full: usize,
    pub compact: usize,
}

impl Session {
    pub fn accept_worker(&mut self, worker: String, task: &str, writing: bool, compact: bool) {
        if worker != self.state.model || compact {
            self.state.history.clear();
        }
        if worker != self.state.model {
            self.state.model = worker;
            self.model_source = "pool routing";
            self.memory = None;
        }
        if writing && intent(task) == Intent::Other {
            self.state.latest = task.chars().take(4096).collect();
        }
    }

    pub(super) fn budget(&self, task: &str, scope: Scope) -> Budget {
        let state = &self.state;
        let files = scope.bytes.unwrap_or_else(|| {
            state
                .file
                .iter()
                .chain(&state.added)
                .map(|p| {
                    std::fs::symlink_metadata(self.root.join(p))
                        .ok()
                        .filter(|m| m.is_file())
                        .map_or(0, |m| m.len().min(131072) as usize + p.len())
                })
                .sum()
        });
        let mut bytes = task.len() + files;
        if scope.bytes.is_none()
            && let Some(change) = &state.proposal
        {
            bytes += change.preview().len();
        }
        if scope.ordinary || state.pinned {
            bytes += state.goal.len();
        }
        if scope.ordinary {
            bytes += state
                .decisions
                .iter()
                .map(|d| d.text.len() + 24)
                .sum::<usize>();
        }
        let latest = if scope.ordinary && state.latest != state.goal {
            state.latest.len()
        } else {
            0
        };
        let history = if scope.history && scope.ordinary {
            state.history_bytes()
        } else {
            0
        };
        Budget {
            full: estimate(
                bytes
                    + history
                    + if scope.writing || history == 0 || intent(task) != Intent::Other {
                        latest
                    } else {
                        0
                    },
            ),
            compact: estimate(bytes + latest),
        }
    }

    pub fn routing_status(&self) {
        let state = &self.state;
        if state.routes.is_empty() && self.provider.pool.members.is_empty() {
            return;
        }
        let estimate = self.budget("", Scope::PREVIEW);
        let show = |agent: &Agent, member: Option<&Member>| {
            let id = &agent.id;
            let activity = state.routes.iter().rev().find(|a| a.id == *id);
            if activity.is_none() && member.is_none() {
                return;
            }
            let current = state.routes.last().is_some_and(|a| a.id == *id);
            let mut row = format!(
                "  @{id} · {}",
                if current {
                    "current owner"
                } else if activity.is_some() {
                    "recent"
                } else {
                    "idle"
                }
            );
            if let Some(m) = member
                && m.spec.base.is_empty()
                && let Some(cli) = crate::native::Adapter::from_model(&m.spec.model)
            {
                row.push_str(&format!(" · {}", cli.label()));
            }
            if let Some(a) = activity {
                row.push_str(match a.work {
                    Work::Chat => " · chat",
                    Work::Build => " · build",
                    Work::Review => " · review",
                });
            }
            if let Some(m) = member {
                let size = if m.agent.model == state.model {
                    estimate.full
                } else {
                    estimate.compact
                };
                if let Some(free) = m.free_percent(size) {
                    row.push_str(&format!(" · ~{free}% context free"));
                } else {
                    row.push_str(" · context unknown");
                }
                if !m.fits(size) {
                    row.push_str(" · limited");
                }
            }
            if let Some(a) = activity.filter(|a| a.files != 0)
                && let Some(path) = state
                    .file
                    .iter()
                    .chain(&state.added)
                    .nth(a.files.trailing_zeros() as usize)
            {
                row.push_str(&format!(" · {}", crate::provider::clean(path)));
                if a.files.count_ones() > 1 {
                    row.push_str(&format!(" +{}", a.files.count_ones() - 1));
                }
            }
            println!(
                "{}",
                totemcli::fit(&row, totemcli::columns().saturating_sub(1))
            );
        };
        if self.provider.pool.members.is_empty() {
            for a in &self.profiles {
                show(a, None);
            }
        } else {
            for m in &self.provider.pool.members {
                show(&m.agent, Some(m));
            }
        }
    }
}

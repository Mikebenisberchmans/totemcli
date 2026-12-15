//! Private worker threads, local file affinity and projected request sizes.
use super::{Intent, Work, intent, related_task};
use crate::{Agent, Session, Source, State, provider::pool::Member};
use serde::{Deserialize, Serialize};

pub(crate) const HANDOFF: &str =
    "Earlier messages are private. Use the supplied task and artifacts.";
pub(crate) const FEEDBACK: &str = "The review topics imply no verdict. Independently inspect the change. Give a concrete correction or a regression case with input and expected result. Do not request private messages or tests. Ask only if a requirement is missing.";
// Reserve the entire fixed vocabulary without consulting the reviewer's reply.
const TOPICS_BYTES: usize = 128;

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
    // A review can move through multiple workers before the user requests
    // changes. Only look through that chain, never through an unrelated chat.
    pub(super) fn review_builder(&self) -> Option<&Activity> {
        self.routes
            .iter()
            .rev()
            .find(|a| a.work != Work::Review)
            .filter(|a| a.work == Work::Build)
    }

    fn feedback_for(&self, task: &str, builder: &str) -> bool {
        matches!(self.routes.last(), Some(reviewer)
            if reviewer.work == Work::Review
                && self.model.strip_prefix('@') == Some(reviewer.id.as_str()))
            && self.review_builder().is_some_and(|a| a.id == builder)
            && intent(task) == Intent::Revise
            && task.split(|c: char| !c.is_alphabetic()).any(|s| {
                matches!(
                    s.to_ascii_lowercase().as_str(),
                    "feedback" | "comments" | "suggestions" | "findings"
                )
            })
    }

    pub(super) fn handoff_tokens(&self, task: &str, recipient: &str) -> usize {
        let bytes = if self.feedback_for(task, recipient) {
            FEEDBACK.len() + TOPICS_BYTES
        } else {
            HANDOFF.len()
        };
        (bytes + r#","handoff":"""#.len()).div_ceil(3)
    }

    // Only after the user explicitly asks to act on feedback, and only
    // after routing. A reply cannot choose a worker, a tool or a verdict.
    pub fn review_topics(&self, task: &str, builder: &str) -> Vec<&'static str> {
        if !self.feedback_for(task, builder) {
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
                    "test" | "tests" | "tested" | "untested" | "coverage" | "assertions"
                    | "regression" => "tests",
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
        debug_assert!(
            serde_json::json!({"review_topics": topics})
                .to_string()
                .len()
                <= TOPICS_BYTES
        );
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

// The model sees a JSON document in the user message. Count the escapes in
// that document once, without allocating another copy of every source file.
pub(super) fn encoded_len(text: &str) -> usize {
    text.bytes()
        .map(|b| match b {
            b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 8 | 12 => 2,
            0..32 => 6,
            _ => 1,
        })
        .sum()
}

#[test]
fn estimates_match_the_encoded_source_without_the_surrounding_quotes() {
    let mut text: String = (0..=127).map(char::from).collect();
    text.push_str("⅓ price · 雪 · café 🧪\n");
    assert_eq!(
        encoded_len(&text) + 2,
        serde_json::to_string(&text).unwrap().len()
    );
}

pub(crate) fn message_estimate(messages: &[serde_json::Value]) -> usize {
    // The ordinary system instruction fits inside the reserved headroom.
    // Large tool catalogs and custom profiles may need more room.
    estimate(
        messages
            .iter()
            .map(|m| {
                let bytes = m["content"].as_str().map_or(0, str::len);
                if m["role"] == "system" {
                    bytes.saturating_sub(1024)
                } else {
                    bytes
                }
            })
            .sum(),
    )
}

#[derive(Clone, Copy)]
pub(crate) struct Scope {
    bytes: usize,
    history: bool,
    pub(super) writing: bool,
    pub(super) ordinary: bool,
}

impl Scope {
    pub const EMPTY: Self = Self {
        bytes: 0,
        history: true,
        writing: false,
        ordinary: true,
    };

    pub fn chat(
        files: &[Source],
        related: &[Source],
        writing: bool,
        ordinary: bool,
        pending: Option<&str>,
    ) -> Self {
        let bytes = files
            .iter()
            .chain(related)
            .map(|f| encoded_len(&f.path) + encoded_len(&f.text) + 48)
            .sum::<usize>();
        Self {
            bytes: bytes + pending.map_or(0, |s| encoded_len(s) + 21),
            history: true,
            writing,
            ordinary,
        }
    }

    pub fn repair(files: &[Source], visible: &[Source], ordinary: bool) -> Self {
        Self {
            history: false,
            ..Self::chat(files, visible, true, ordinary, None)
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

    pub(crate) fn preview_scope(&self) -> anyhow::Result<Scope> {
        if self.provider.pool.members.is_empty() {
            return Ok(Scope::EMPTY);
        }
        let pending = self.state.proposal.as_ref().map(|p| p.preview());
        Ok(Scope::chat(
            &self.selected()?,
            &[],
            false,
            true,
            pending.as_deref(),
        ))
    }

    pub(super) fn budget(&self, task: &str, scope: Scope) -> Budget {
        let state = &self.state;
        let mut bytes = encoded_len(task) + scope.bytes + 11;
        if scope.ordinary
            && !scope.writing
            && !state.routes.is_empty()
            && (state.proposal.is_some() || self.last_applied.is_some())
        {
            // Bound the longest verdict without rereading files for a preview.
            bytes += crate::Proposal::PASSED_CHECKS.len() + r#","verification":"""#.len();
        }
        if (scope.ordinary || state.pinned) && !state.goal.is_empty() {
            bytes += encoded_len(&state.goal) + 18;
        }
        if scope.ordinary {
            bytes += state
                .decisions
                .iter()
                .map(|d| encoded_len(&d.text) + 24)
                .sum::<usize>();
        }
        let latest = if scope.ordinary && !state.latest.is_empty() && state.latest != state.goal {
            encoded_len(&state.latest) + 24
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
        let estimate = self
            .preview_scope()
            .ok()
            .map(|scope| self.budget("", scope));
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
            if let (Some(m), Some(estimate)) = (member, &estimate) {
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
            } else if member.is_some() {
                row.push_str(" · check selected files");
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

//! These guides live in the editor's hint area. They vanish on submit and
//! cannot become part of a completion, draft, history entry or worker request.
use super::{HELP, Shortcuts};
use rustyline::{
    Cmd, ConditionalEventHandler, Context, Event, EventContext, RepeatCount,
    hint::{Hint, Hinter},
};
use std::{
    fmt::Write,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use totemcli::{PLACEHOLDER, columns, fit, footer, rule};

#[derive(Default)]
pub(super) struct Picker {
    title: &'static str,
    pub items: Vec<(String, String)>,
    focus: Arc<AtomicUsize>,
}

impl Picker {
    pub fn new(title: &'static str) -> Self {
        Self {
            title,
            ..Self::default()
        }
    }

    pub fn add(&mut self, label: impl Into<String>, action: impl Into<String>) {
        self.items.push((label.into(), action.into()));
    }

    pub fn current(&self) -> usize {
        self.focus.load(Ordering::Relaxed)
    }

    pub fn arrow(&self, down: bool) -> impl ConditionalEventHandler + 'static {
        Arrow {
            focus: self.focus.clone(),
            count: self.items.len(),
            down,
        }
    }

    fn hint(&self, line: &str, width: usize) -> Option<Guide> {
        let active = if line.is_empty() {
            self.current()
        } else {
            line.parse::<usize>().ok()?.checked_sub(1)?
        };
        self.items.get(active)?;
        let mut text = String::new();
        if line.is_empty() {
            write!(text, "\x1b[2m{}\x1b[0m", self.title).unwrap();
        }
        text.push('\n');
        for (i, (label, _)) in self.items.iter().enumerate() {
            let key = i + 1;
            let label = fit(label, width.saturating_sub(10));
            if i == active {
                write!(text, "\n  › \x1b[7m {key} \x1b[0m  \x1b[1m{label}\x1b[0m").unwrap();
            } else {
                write!(text, "\n     {key}   {label}").unwrap();
            }
        }
        let keys = if width >= 49 {
            "↑↓ move     Enter select     Ctrl+C exit"
        } else {
            "↑↓ move    Enter select"
        };
        write!(text, "\n\n     \x1b[2m{keys}\x1b[0m").unwrap();
        Some(Guide(text))
    }
}

struct Arrow {
    focus: Arc<AtomicUsize>,
    count: usize,
    down: bool,
}

impl ConditionalEventHandler for Arrow {
    fn handle(&self, _: &Event, _: RepeatCount, _: bool, ctx: &EventContext) -> Option<Cmd> {
        if !ctx.line().is_empty() {
            return None;
        }
        let delta = if self.down { 1 } else { self.count - 1 };
        let next = (self.focus.load(Ordering::Relaxed) + delta) % self.count;
        self.focus.store(next, Ordering::Relaxed);
        Some(Cmd::Repaint)
    }
}

pub(super) struct Guide(String);
impl Hint for Guide {
    fn display(&self) -> &str {
        &self.0
    }
    fn completion(&self) -> Option<&str> {
        None
    }
}

impl Hinter for Shortcuts {
    type Hint = Guide;

    fn hint(&self, line: &str, pos: usize, _: &Context<'_>) -> Option<Guide> {
        if !self.decorated {
            return None;
        }
        let width = columns();
        if let Some(picker) = &self.picker
            && let Some(menu) = picker.hint(line, width)
        {
            return Some(menu);
        }
        if width < 32 {
            return None;
        }
        let mut text = String::new();
        let mut action = if line.is_empty() {
            "/settings"
        } else {
            "Enter send"
        };
        if line.is_empty() {
            let placeholder = if self.status.is_empty() {
                "/model to choose a model"
            } else {
                PLACEHOLDER
            };
            write!(text, "\x1b[2m{placeholder}\x1b[0m").unwrap();
            if self.just_selected {
                action = "/default to save";
            }
        } else if line.starts_with('/') && pos == line.len() && !line.contains(char::is_whitespace)
        {
            let entries = HELP
                .lines()
                .map(str::trim_start)
                .filter(|s| s.starts_with(line));
            for entry in entries.take(5) {
                let entry = fit(entry, width - 6);
                let (command, rest) = entry.split_at(entry.find(' ').unwrap_or(entry.len()));
                write!(text, "\n    {command}\x1b[2m{rest}\x1b[0m").unwrap();
                action = "Tab complete";
            }
        }
        if !self.status.is_empty() {
            let status = footer(width, &self.status, action);
            write!(text, "\n\x1b[2m{}\n{status}\x1b[0m", rule(width)).unwrap();
        }
        (!text.is_empty()).then_some(Guide(text))
    }
}

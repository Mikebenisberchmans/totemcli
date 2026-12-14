//! These guides live in the editor's hint area. They vanish on submit and
//! cannot become part of a completion, draft, history entry or worker request.
use super::{HELP, Shortcuts};
use rustyline::{
    Cmd, ConditionalEventHandler, Context, Event, EventContext, RepeatCount,
    highlight::CmdKind,
    hint::{Hint, Hinter},
};
use std::{
    borrow::Cow,
    fmt::Write,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use totemcli::{BAR, DOCK_HINT, DOCK_PROMPT, columns, dimensions, fit, footer, rule};

// Stay inside readline on the first press. This preserves the cursor, pasted
// images and draft, even when both keys arrive in a single terminal read.
#[derive(Clone, Default)]
pub(super) struct Exit(Arc<Mutex<Option<(Instant, bool)>>>);

impl Exit {
    pub fn arm(&self) {
        *self.0.lock().unwrap() = Some((Instant::now(), true));
    }

    pub fn disarm(&self) {
        *self.0.lock().unwrap() = None;
    }

    fn notice(&self) -> bool {
        let mut state = self.0.lock().unwrap();
        if let Some((_, fresh)) = &mut *state {
            if std::mem::take(fresh) {
                return true;
            }
            // A subsequent edit or navigation redraw cancels confirmation.
            *state = None;
        }
        false
    }
}

impl ConditionalEventHandler for Exit {
    fn handle(&self, _: &Event, _: RepeatCount, _: bool, _: &EventContext) -> Option<Cmd> {
        if self
            .0
            .lock()
            .unwrap()
            .is_some_and(|(at, _)| at.elapsed() < Duration::from_secs(2))
        {
            return Some(Cmd::Interrupt);
        }
        self.arm();
        Some(Cmd::Repaint)
    }
}

impl rustyline::highlight::Highlighter for Shortcuts {
    // Rustyline redraws the submitted line *before* validation. Collapse the
    // welcome screen in that redraw, so the next prompt cannot erase a reply.
    fn highlight_char(&self, line: &str, _: usize, kind: CmdKind) -> bool {
        if matches!(kind, CmdKind::ForcedRefresh)
            && self.logo.docked()
            && !line.trim().is_empty()
            && super::images::dropped(line).is_none()
            && !matches!(crate::split(line.trim()).0, "/image" | "/paste")
        {
            self.logo.finish();
        }
        false
    }

    fn highlight<'a>(&self, line: &'a str, _: usize) -> Cow<'a, str> {
        let text = self.draft.highlight(line);
        if self.logo.docked() {
            Cow::Owned(format!("{text}\x1b[48;5;236m\x1b[K\x1b[0m"))
        } else {
            text
        }
    }

    fn highlight_prompt<'b, 's: 'b, 'p: 'b>(
        &'s self,
        prompt: &'p str,
        default: bool,
    ) -> Cow<'b, str> {
        // Both layouts reserve one row and four columns before the draft.
        if default && prompt.starts_with('\n') {
            let (mut page, docked) = self.logo.prefix();
            if docked {
                page.push_str(DOCK_PROMPT);
            } else {
                write!(page, "\x1b[2m{}\x1b[0m{prompt}", rule(columns())).unwrap();
            }
            Cow::Owned(page)
        } else {
            Cow::Borrowed(prompt)
        }
    }
}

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
            "↑↓ move    Enter select    Ctrl+C ×2 exit"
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
        let notice = if self.exit.notice() {
            Some("Press Ctrl+C again within 2s to exit".into())
        } else {
            self.draft.notice()
        };
        if !self.decorated {
            return notice.map(|message| Guide(format!("\n    {message}")));
        }
        let size = dimensions();
        let width = size.0;
        if notice.is_none()
            && let Some(picker) = &self.picker
            && let Some(menu) = picker.hint(line, width)
        {
            return Some(menu);
        }
        let mut text = String::new();
        if width < 32 {
            self.logo.refresh(size, line, &self.status, &mut text);
            return notice.map(|message| Guide(format!("\n    {message}")));
        }
        let mut action = if line.is_empty() {
            totemcli::shortcuts(width)
        } else {
            "Enter send"
        };
        let mut label = String::new();
        if line.is_empty() {
            label = totemcli::empty_prompt(width, totemcli::placeholder(&self.status));
            if self.just_selected {
                action = "/default to save";
            }
        } else if self.draft.images_only(line) {
            label = "Ask about this image…".into();
            action = "⌫ remove";
        } else if super::images::dropped(line).is_some() {
            action = "Enter attach";
        } else if line == "?" {
            let capture = if cfg!(target_os = "macos") {
                "Ctrl+S  screenshot      Ctrl+V  paste image"
            } else {
                "Ctrl+V  paste image"
            };
            for row in [
                "@       agents          /       commands",
                "Tab     complete        ↑ ↓     history",
                capture,
                "Esc ×2  clear draft     Ctrl+C ×2  exit",
            ] {
                write!(text, "\n    \x1b[2m{}\x1b[0m", fit(row, width - 6)).unwrap();
            }
            action = "Enter full help";
        } else if line.starts_with('@') && pos == line.len() && !line.contains(char::is_whitespace)
        {
            for (id, name) in self
                .agents
                .iter()
                .filter(|(id, _)| id.starts_with(line))
                .take(6)
            {
                let id = fit(id, width - 7);
                let room = width.saturating_sub(8 + id.chars().count().max(12));
                write!(text, "\n    {id:<12}  \x1b[2m{}\x1b[0m", fit(name, room)).unwrap();
            }
            action = if line == "@" {
                "Enter all agents"
            } else {
                "Tab complete"
            };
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
        if let Some(notice) = notice {
            text = format!("\n    {}", fit(&notice, width - 6));
        }
        let docked = self.logo.refresh(size, line, &self.status, &mut text);
        if text.is_empty() && !label.is_empty() {
            let style = if docked { DOCK_HINT } else { "\x1b[2m" };
            write!(text, "{style}{label}\x1b[0m").unwrap();
        }
        if docked {
            let status = footer(width, &self.status, action);
            write!(text, "\n{BAR}\x1b[0m\n{status}").unwrap();
        } else if !self.status.is_empty() {
            let status = footer(width, &self.status, action);
            write!(text, "\n\x1b[2m{}\n{status}\x1b[0m", rule(width)).unwrap();
        }
        (!text.is_empty()).then_some(Guide(text))
    }
}

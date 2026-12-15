//! Live worker state is transient. Only the last review is checkpointed separately.
//! Only the foreground task polls the terminal. No detached workers or readers.
use crate::{Agent, Session, provider::clean, summon::ROLES, terminal};
use anyhow::{Context, Result, ensure};
use futures_util::future::{AbortHandle, AbortRegistration, Abortable};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthStr;

pub enum Work<'a> {
    Advice(&'a [&'a str]),
    Compare,
    Handoff,
}

struct Worker {
    name: String,
    speaker: terminal::Speaker,
    assignment: String,
    stage: &'static str,
    detail: String,
    stop: Option<AbortHandle>,
    registration: Option<AbortRegistration>,
    started: Instant,
    elapsed: Option<Duration>,
}

impl Worker {
    fn step(&self, index: usize, detail: &str) -> String {
        let (bold, dim, reset) = if totemcli::styled() {
            ("\x1b[1m", "\x1b[2m", "\x1b[0m")
        } else {
            ("", "", "")
        };
        let provider = self.speaker.provider;
        let owner = if !matches!(self.name.as_str(), "builder" | "reviewer")
            && !provider.eq_ignore_ascii_case(&self.name)
        {
            format!("{provider} @{}", self.name)
        } else if matches!(provider, "API" | "Local") && !self.speaker.model.is_empty() {
            self.speaker.model.clone()
        } else {
            provider.to_owned()
        };
        let role = ["Builder", "Reviewer"][index];
        let n = index + 1;
        let room = totemcli::columns().saturating_sub(17);
        let owner = totemcli::fit(&owner, room.min(26));
        let gap = " ".repeat(10usize.saturating_sub(owner.width()));
        let text = format!("  {dim}{n}{reset}  {bold}{role:<10}{reset} {owner}{gap}");
        if room < owner.width().max(10) + detail.width() + 2 {
            format!("{text}\n     {}", totemcli::fit(detail, room + 11))
        } else {
            format!("{text}  {detail}")
        }
    }
}

struct Run {
    task: String,
    files: String,
    handoff: bool,
    workers: Vec<Worker>,
}

#[derive(Default)]
pub struct Jobs {
    last: RefCell<Option<Run>>,
    draft: RefCell<String>,
}

struct Line;
impl Drop for Line {
    fn drop(&mut self) {
        eprint!("\r\x1b[2K");
    }
}

struct Finish<'a>(&'a Jobs);
impl Drop for Finish<'_> {
    fn drop(&mut self) {
        if let Some(run) = &mut *self.0.last.borrow_mut() {
            for w in &mut run.workers {
                if w.elapsed.is_none() {
                    w.stage = if w.stage == "waiting" {
                        "skipped"
                    } else {
                        "stopped"
                    };
                    w.elapsed = Some(w.started.elapsed());
                    w.stop = None;
                }
            }
        }
    }
}

impl Jobs {
    pub fn switch_handoff(&self, session: &Session, model: &str) {
        if let Some(run) = &mut *self.last.borrow_mut()
            && run.handoff
        {
            for w in run.workers.iter_mut().filter(|w| w.elapsed.is_none()) {
                w.speaker = terminal::Speaker::new(session, model);
            }
        }
    }

    pub fn running(&self) -> bool {
        self.last
            .borrow()
            .as_ref()
            .is_some_and(|run| run.workers.iter().any(|w| w.elapsed.is_none()))
    }

    pub fn clear(&self) {
        self.last.take();
        self.draft.take();
    }

    pub fn take_draft(&self) -> String {
        self.draft.take()
    }

    pub fn completed(&self, index: usize, detail: &str) {
        if let Some(run) = self.last.borrow().as_ref() {
            let worker = &run.workers[index];
            let seconds = worker
                .elapsed
                .unwrap_or_else(|| worker.started.elapsed())
                .as_secs_f32();
            if totemcli::styled() {
                eprint!("\r\x1b[2K");
            }
            eprintln!(
                "{}",
                worker.step(index, &format!("✓ {detail}   {seconds:.1}s"))
            );
        }
    }

    pub fn title(&self, id: &str) -> String {
        self.last
            .borrow()
            .as_ref()
            .and_then(|r| r.workers.iter().find(|w| w.name == id))
            .map_or_else(
                || format!("@{id}"),
                |w| {
                    if totemcli::styled() {
                        w.speaker
                            .heading(id, None, totemcli::columns().saturating_sub(4))
                    } else {
                        format!("{} agent · @{id}", w.speaker.provider)
                    }
                },
            )
    }

    // Only the live names occupy a temporary row. The verbose assignments,
    // timings and controls remain available through /jobs.
    pub async fn next_reply<T>(&self, next: impl Future<Output = T>) -> T {
        let names = if totemcli::styled() {
            self.last.borrow().as_ref().map(|run| {
                run.workers
                    .iter()
                    .filter(|w| w.elapsed.is_none())
                    .map(|w| format!("@{}", w.name))
                    .collect::<Vec<_>>()
                    .join("  ")
            })
        } else {
            None
        };
        let Some(names) = names.filter(|s| !s.is_empty()) else {
            return next.await;
        };
        let _line = Line;
        let label = format!("  ·  {names}");
        eprint!(
            "\x1b[2m{}\x1b[0m",
            totemcli::fit(&label, totemcli::columns().saturating_sub(1))
        );
        next.await
    }

    // Answer short status questions from the live run, without a model call.
    pub fn question(&self, line: &str) -> Result<bool> {
        let current = self.last.borrow();
        let Some(run) = current.as_ref() else {
            return Ok(false);
        };
        let selected = match line
            .trim_end_matches(['?', '.'])
            .to_ascii_lowercase()
            .as_str()
        {
            "who's working on what"
            | "who is working on what"
            | "what are the agents doing"
            | "what are they working on" => None,
            line if run.handoff && asks_review(line) => Some(1),
            "what did the builder change" | "show me the builder's changes" if run.handoff => {
                Some(0)
            }
            _ => return Ok(false),
        };
        Self::show_workers(run, selected)?;
        Ok(true)
    }

    pub fn command(&self, cmd: &str, arg: &str) -> Result<()> {
        let current = self.last.borrow();
        let Some(run) = current.as_ref() else {
            println!("  No parallel jobs yet · /summon TASK to start · /agents for profiles");
            return Ok(());
        };
        if cmd == "/jobs" && arg == "clear" {
            ensure!(
                run.workers.iter().all(|w| w.elapsed.is_some()),
                "Wait for workers or press Ctrl+C first."
            );
            drop(current);
            self.clear();
            println!("  Cleared the job list. Chat and proposals are unchanged.");
            return Ok(());
        }
        let selected = if arg.is_empty() {
            None
        } else {
            let index = run
                .workers
                .iter()
                .enumerate()
                .position(|(i, w)| {
                    arg == (i + 1).to_string() || arg.strip_prefix('@') == Some(w.name.as_str())
                })
                .context("Choose a worker by number or @name from /jobs.")?;
            Some(index)
        };
        if cmd == "/stop" {
            let w = &run.workers
                [selected.context("Use /stop N or press Ctrl+C to stop all workers.")?];
            w.stop
                .as_ref()
                .context("Worker is no longer running.")?
                .abort();
            eprintln!("  Stopping @{} locally · remote work may continue", w.name);
            return Ok(());
        }
        let width = totemcli::columns().saturating_sub(4);
        let task = clean(&run.task);
        if run.task.is_empty() {
            eprintln!("  Separate assignments");
        } else if selected.is_some() {
            eprintln!("  Task  {task}");
        } else {
            eprintln!("  Task  {}", totemcli::fit(&task, width.saturating_sub(6)));
        }
        if !run.files.is_empty() {
            eprintln!(
                "  Files  {}",
                totemcli::fit(&clean(&run.files), width.saturating_sub(7))
            );
        }
        Self::show_workers(run, selected)?;
        if selected.is_none() && run.workers.iter().all(|w| w.elapsed.is_some()) {
            eprintln!("  /jobs 1 to inspect   ·   /jobs clear");
        }
        Ok(())
    }

    fn show_workers(run: &Run, selected: Option<usize>) -> Result<()> {
        let width = totemcli::columns().saturating_sub(4);
        for (i, w) in run.workers.iter().enumerate() {
            if selected.is_some_and(|index| index != i) {
                continue;
            }
            let elapsed = w
                .elapsed
                .unwrap_or_else(|| w.started.elapsed())
                .as_secs_f32();
            let dot = match w.stage {
                "done" | "passed" | "proposed" | "approved" => "✓",
                "stopped" | "skipped" => "–",
                "waiting" => "○",
                "failed" => "!",
                _ => "●",
            };
            let state = if matches!(w.stage, "waiting" | "skipped") {
                format!("{dot} {}", w.stage)
            } else {
                format!("{dot} {}  {elapsed:.1}s", w.stage)
            };
            if run.handoff {
                eprintln!("{}", w.step(i, &state));
            } else if totemcli::styled() {
                let stacked = width < 54;
                let room = if stacked {
                    width
                } else {
                    width.saturating_sub(state.chars().count() + 3)
                };
                let title = w.speaker.heading(&w.name, Some(i + 1), room);
                let gap = if stacked { "\n     " } else { "   " };
                eprintln!("  {title}{gap}\x1b[2m{state}\x1b[0m");
            } else {
                let mut line = format!(
                    "{}  {dot} {} agent  ·  {}  {elapsed:.1}s  ·  @{}",
                    i + 1,
                    w.speaker.provider,
                    w.stage,
                    w.name
                );
                if !w.speaker.model.is_empty() {
                    line.push_str(&format!("  ·  {}", w.speaker.model));
                }
                eprintln!("  {}", totemcli::fit(&line, width));
            }
            if !run.handoff {
                let focus = clean(&w.assignment);
                eprintln!(
                    "     └ {}",
                    if selected.is_some() {
                        focus.into_owned()
                    } else {
                        totemcli::fit(&focus, width.saturating_sub(5))
                    }
                );
            }
            if selected.is_some() && !w.detail.is_empty() {
                if matches!(w.stage, "proposed" | "passed") {
                    crate::workspace::show_job_diff(&w.detail);
                } else {
                    terminal::reply::block(&w.detail)?;
                }
            }
        }
        Ok(())
    }

    pub fn stage(&self, id: &str, label: &'static str) {
        if let Some(run) = &mut *self.last.borrow_mut()
            && let Some(w) = run
                .workers
                .iter_mut()
                .find(|w| w.name == id && w.elapsed.is_none())
        {
            w.stage = label;
        }
    }

    pub async fn track<T>(
        &self,
        index: usize,
        work: impl Future<Output = Result<T>>,
        success: &'static str,
        preview: impl FnOnce(&T) -> String,
    ) -> Result<T> {
        if self.last.borrow().is_none() {
            return work.await;
        }
        let (reg, progress) = {
            let mut current = self.last.borrow_mut();
            let run = current.as_mut().unwrap();
            let w = &mut run.workers[index];
            w.started = Instant::now();
            if run.handoff && !totemcli::styled() {
                eprintln!("{}", w.step(index, &w.assignment));
            }
            let progress = if run.handoff && totemcli::styled() {
                let text = w.step(index, &w.assignment);
                let line = text
                    .split_once('\n')
                    .map_or(text.as_str(), |(heading, _)| heading);
                eprint!("{line}\r");
                Some(Line)
            } else {
                None
            };
            (
                w.registration.take().expect("each worker starts once"),
                progress,
            )
        };
        let result = Abortable::new(work, reg).await;
        drop(progress);
        let mut report = self.last.borrow_mut();
        let run = report.as_mut().expect("active group");
        let w = &mut run.workers[index];
        w.stop = None;
        w.elapsed = Some(w.started.elapsed());
        let (state, detail) = match &result {
            Ok(Ok(value)) => (success, preview(value)),
            Ok(Err(e)) => ("failed", format!("{e:#}")),
            Err(_) => ("stopped", "Stopped locally.".to_owned()),
        };
        w.stage = state;
        w.detail = clean(&detail).chars().take(8192).collect();
        if detail.chars().nth(8192).is_some() {
            w.detail.push_str("\n  … preview clipped");
        }
        match result {
            Ok(value) => value,
            Err(e) => Err(e.into()),
        }
    }

    pub async fn watch<'a, T>(
        &self,
        session: &Session,
        task: &str,
        agents: impl IntoIterator<Item = &'a Agent>,
        work_kind: Work<'_>,
        work: impl Future<Output = T>,
    ) -> T {
        if !session.interactive {
            return work.await;
        }
        let workers = agents
            .into_iter()
            .enumerate()
            .map(|(i, a)| {
                // A queued reviewer can be stopped before its first poll.
                let (stop, reg) = AbortHandle::new_pair();
                Worker {
                    name: a.id.clone(),
                    speaker: terminal::Speaker::new(session, a.model(&session.state.model)),
                    assignment: match work_kind {
                        Work::Compare => "Propose a repair and run the selected checks.".to_owned(),
                        Work::Advice([]) => ROLES[i].1.to_owned(),
                        Work::Advice(tasks) => tasks[i].to_owned(),
                        Work::Handoff if i == 0 => "Building a fix".into(),
                        Work::Handoff if session.state.inputs.is_empty() => {
                            "Reviewing the untested diff".into()
                        }
                        Work::Handoff => "Reviewing the tested diff".into(),
                    },
                    stage: if matches!(work_kind, Work::Handoff) && i == 1 {
                        "waiting"
                    } else {
                        "running"
                    },
                    detail: String::new(),
                    stop: Some(stop),
                    registration: Some(reg),
                    started: Instant::now(),
                    elapsed: None,
                }
            })
            .collect();
        self.last.replace(Some(Run {
            task: if matches!(work_kind, Work::Advice(tasks) if !tasks.is_empty()) {
                String::new()
            } else {
                task.into()
            },
            files: session
                .state
                .file
                .iter()
                .chain(&session.state.added)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", "),
            handoff: matches!(work_kind, Work::Handoff),
            workers,
        }));
        let _finish = Finish(self);
        let compact = matches!(work_kind, Work::Handoff)
            || matches!(work_kind, Work::Advice(_)) && totemcli::styled();
        if !compact {
            let _ = self.command("/jobs", "");
        }
        #[cfg(unix)]
        if let Some(input) = input() {
            if !compact {
                eprintln!("  /jobs [N] inspect · /stop N cancel one · Ctrl+C stop all");
            }
            tokio::pin!(work);
            tokio::select! {
                biased;
                result=&mut work=>return result,
                _=self.controls(input)=>return work.await,
            }
        }
        if !totemcli::styled() {
            eprintln!("  Ctrl+C to stop");
        }
        work.await
    }

    #[cfg(unix)]
    async fn controls(
        &self,
        input: tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>,
    ) -> std::io::Result<()> {
        let mut buf = vec![0; 4096];
        loop {
            let n = input
                .async_io(tokio::io::Interest::READABLE, |fd| {
                    Ok(rustix::io::read(fd, buf.as_mut_slice())?)
                })
                .await?;
            if n == 0 {
                return Ok(());
            }
            let Some(line) = std::str::from_utf8(&buf[..n])
                .ok()
                .and_then(|s| s.strip_suffix('\n'))
                .filter(|s| s.chars().all(crate::provider::visible))
            else {
                eprintln!("  Can't save this input. Try again at the prompt.");
                continue;
            };
            self.control(line.trim());
        }
    }

    #[cfg(unix)]
    pub fn control(&self, line: &str) {
        terminal::before_reply();
        if totemcli::styled() {
            eprint!("\r\x1b[2K");
        }
        let (cmd, arg) = crate::split(line);
        if matches!(cmd, "/jobs" | "/stop") {
            if let Err(e) = self.command(cmd, arg) {
                eprintln!("  {e}");
            }
        } else if line.starts_with('/') {
            eprintln!("  Input ignored during parallel work · wait for the prompt");
        } else if !line.is_empty() {
            match self.question(line) {
                Ok(false) => {
                    if self.save_draft(line) {
                        eprintln!("  Draft saved · Enter to send after this run");
                    }
                }
                Ok(true) => {}
                Err(e) => eprintln!("  {e}"),
            }
        }
    }

    #[cfg(unix)]
    pub fn save_draft(&self, line: &str) -> bool {
        let mut draft = self.draft.borrow_mut();
        if draft.len() + line.len() + usize::from(!draft.is_empty()) > 32_000 {
            eprintln!("  Draft full. Keep the next message for the prompt.");
            return false;
        }
        if !draft.is_empty() {
            draft.push('\n');
        }
        draft.push_str(line);
        true
    }
}

pub fn asks_review(line: &str) -> bool {
    matches!(
        line.trim_end_matches(['?', '.'])
            .to_ascii_lowercase()
            .as_str(),
        "what did the reviewer say" | "show me the review" | "what did the reviewer say about it"
    )
}

// Open a separate handle so nonblocking mode never changes the shell's stdin.
// Canonical terminal input supplies a full line with normal backspace and SIGINT.
#[cfg(unix)]
pub(crate) fn input() -> Option<tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>> {
    use nix::sys::termios::{LocalFlags, tcgetattr};
    use rustix::{
        fs::{Mode, OFlags, open},
        termios::ttyname,
    };
    let stdin = std::io::stdin();
    if !tcgetattr(&stdin)
        .ok()?
        .local_flags
        .contains(LocalFlags::ICANON)
    {
        return None;
    }
    let path = ttyname(&stdin, Vec::new()).ok()?;
    let fd = open(
        path.as_c_str(),
        OFlags::RDONLY | OFlags::NOCTTY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .ok()?;
    // SAFETY: the registration exclusively owns this fresh OwnedFd. No
    // other handle can close or replace its descriptor during the run.
    unsafe { tokio::io::unix::AsyncFd::register_with_interest(fd, tokio::io::Interest::READABLE) }
        .ok()
}

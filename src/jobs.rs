//! The most recent interactive group lives in memory, outside chat and checkpoints.
//! Only the foreground task polls the terminal. No detached workers or readers.
use crate::{Agent, Session, provider::clean, summon::ROLES, terminal};
use anyhow::{Context, Result, ensure};
use futures_util::future::{AbortHandle, Abortable};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

struct Worker {
    name: String,
    speaker: terminal::Speaker,
    assignment: String,
    stage: &'static str,
    detail: String,
    stop: Option<AbortHandle>,
    elapsed: Option<Duration>,
}

struct Run {
    task: String,
    files: String,
    started: Instant,
    workers: Vec<Worker>,
}

#[derive(Default)]
pub struct Jobs {
    last: RefCell<Option<Run>>,
}

struct Finish<'a>(&'a Jobs);
impl Drop for Finish<'_> {
    fn drop(&mut self) {
        if let Some(run) = &mut *self.0.last.borrow_mut() {
            for w in &mut run.workers {
                if w.elapsed.is_none() {
                    w.stage = "stopped";
                    w.elapsed = Some(run.started.elapsed());
                    w.stop = None;
                }
            }
        }
    }
}

impl Jobs {
    pub fn running(&self) -> bool {
        self.last
            .borrow()
            .as_ref()
            .is_some_and(|run| run.workers.iter().any(|w| w.elapsed.is_none()))
    }

    pub fn clear(&self) {
        self.last.take();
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
        struct Line;
        impl Drop for Line {
            fn drop(&mut self) {
                eprint!("\r\x1b[2K");
            }
        }
        let _line = Line;
        let label = format!("  ·  {names}     /jobs   /stop N   ");
        eprint!(
            "\x1b[2m{}\x1b[0m",
            totemcli::fit(&label, totemcli::columns().saturating_sub(1))
        );
        next.await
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
        for (i, w) in run.workers.iter().enumerate() {
            if selected.is_some_and(|index| index != i) {
                continue;
            }
            let elapsed = w
                .elapsed
                .unwrap_or_else(|| run.started.elapsed())
                .as_secs_f32();
            let dot = match w.stage {
                "done" | "passed" | "proposed" => "✓",
                "stopped" => "–",
                "failed" => "!",
                _ => "●",
            };
            if totemcli::styled() {
                let state = format!("{dot} {}  {elapsed:.1}s", w.stage);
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
            let focus = clean(&w.assignment);
            eprintln!(
                "     └ {}",
                if selected.is_some() {
                    focus.into_owned()
                } else {
                    totemcli::fit(&focus, width.saturating_sub(5))
                }
            );
            if selected.is_some() && !w.detail.is_empty() {
                if matches!(w.stage, "proposed" | "passed") {
                    crate::workspace::show_job_diff(&w.detail);
                } else {
                    terminal::reply::block(&w.detail)?;
                }
            }
        }
        if selected.is_none() && run.workers.iter().all(|w| w.elapsed.is_some()) {
            eprintln!("  /jobs 1 to inspect · /jobs clear to forget this list");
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
        let (handle, reg) = AbortHandle::new_pair();
        if let Some(run) = &mut *self.last.borrow_mut() {
            run.workers[index].stop = Some(handle);
        }
        let result = Abortable::new(work, reg).await;
        let mut report = self.last.borrow_mut();
        let run = report.as_mut().expect("active group");
        let w = &mut run.workers[index];
        w.stop = None;
        w.elapsed = Some(run.started.elapsed());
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
        assignments: Option<&[&str]>,
        work: impl Future<Output = T>,
    ) -> T {
        if !session.interactive {
            return work.await;
        }
        let workers = agents
            .into_iter()
            .enumerate()
            .map(|(i, a)| Worker {
                name: a.id.clone(),
                speaker: terminal::Speaker::new(session, a.model(&session.state.model)),
                assignment: match assignments {
                    None => "Propose a repair and run the selected checks.".to_owned(),
                    Some([]) => ROLES[i].1.to_owned(),
                    Some(tasks) => tasks[i].to_owned(),
                },
                stage: "running",
                detail: String::new(),
                stop: None,
                elapsed: None,
            })
            .collect();
        self.last.replace(Some(Run {
            task: if assignments.is_some_and(|a| !a.is_empty()) {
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
            started: Instant::now(),
            workers,
        }));
        let _finish = Finish(self);
        let compact = assignments.is_some() && totemcli::styled();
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
        eprintln!("  Ctrl+C to stop · /jobs after the run");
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
            terminal::before_reply();
            // A canonical PTY can deliver a command before its echo. End the
            // live row before printing the requested report in either case.
            if totemcli::styled() {
                eprint!("\r\x1b[2K");
            }
            let text = String::from_utf8_lossy(&buf[..n]);
            let (cmd, arg) = crate::split(text.trim());
            // No dispatch back into the prompt, tools, file operations or models.
            if matches!(cmd, "/jobs" | "/stop") && text.ends_with('\n') {
                if let Err(e) = self.command(cmd, arg) {
                    eprintln!("  {e}");
                }
            } else {
                eprintln!("  Input ignored during parallel work · /jobs or /stop N");
            }
        }
    }
}

// Open a separate handle so nonblocking mode never changes the shell's stdin.
// Canonical terminal input supplies a full line with normal backspace and SIGINT.
#[cfg(unix)]
fn input() -> Option<tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>> {
    use rustix::{
        fs::{Mode, OFlags, open},
        termios::{LocalModes, tcgetattr, ttyname},
    };
    let stdin = std::io::stdin();
    if !tcgetattr(&stdin)
        .ok()?
        .local_modes
        .contains(LocalModes::ICANON)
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

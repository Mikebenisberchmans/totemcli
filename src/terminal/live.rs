//! The normal editor yields the terminal to the foreground turn. Between
//! updates reserve the same four rows for a local, unsent follow-up. No
//! alternate screen or scroll margins, so long answers stay in scrollback.
use super::composer::Permissions;
use crate::jobs::Jobs;
use nix::sys::termios::{
    InputFlags, LocalFlags, SetArg, SpecialCharacterIndices, Termios, tcgetattr, tcsetattr,
};
use std::{
    cell::Cell,
    future::poll_fn,
    io::{self, Write},
    task::Poll,
};
use totemcli::{BAR, DOCK_HINT, DOCK_PROMPT, dimensions, footer};
use unicode_width::UnicodeWidthChar;

#[derive(Default)]
struct Draft {
    line: String,
    cursor: usize,
    partial: Vec<u8>,
    escape: Vec<u8>,
    paste: bool,
    pasted: bool,
    full: bool,
}

impl Draft {
    fn previous(&self) -> usize {
        self.line[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(n, _)| n)
    }

    fn next(&self) -> usize {
        self.line[self.cursor..]
            .chars()
            .next()
            .map_or(self.cursor, |ch| self.cursor + ch.len_utf8())
    }

    // Never dispatch a pasted command. The ordinary editor must see a new
    // Enter before any draft can send a message or approve a file operation.
    fn key(&mut self, byte: u8, jobs: &Jobs, permissions: Option<&Permissions>) {
        if byte == 27 || !self.escape.is_empty() {
            self.escape.push(byte);
            match self.escape.as_slice() {
                b"\x1b" | b"\x1b[" | b"\x1bO" => return,
                b"\x1b[200~" => {
                    self.paste = true;
                    self.pasted = true;
                }
                b"\x1b[201~" => self.paste = false,
                _ if byte.is_ascii_digit() || byte == b';' => {
                    if self.escape.len() < 24 {
                        return;
                    }
                }
                _ if self.paste => {}
                b"\x1b\x1b" => *self = Self::default(),
                b"\x1b[Z" => {
                    if let Some(mode) = permissions {
                        mode.toggle();
                    }
                }
                b"\x1b[D" => self.cursor = self.previous(),
                b"\x1b[C" => self.cursor = self.next(),
                b"\x1b[H" => self.cursor = 0,
                b"\x1b[F" => self.cursor = self.line.len(),
                _ => {}
            }
            self.escape.clear();
            return;
        }
        match byte {
            b'\n' | b'\r' if !self.paste => {
                let text = self.line.trim();
                if text.is_empty() {
                    return;
                }
                if jobs.running() && !self.pasted {
                    jobs.control(text);
                    *self = Self::default();
                }
            }
            8 | 127 if !self.paste => {
                let pos = self.previous();
                self.line.drain(pos..self.cursor);
                self.cursor = pos;
                self.full = false;
            }
            21 if !self.paste => *self = Self::default(),
            1 if !self.paste => self.cursor = 0,
            5 if !self.paste => self.cursor = self.line.len(),
            32..=126 | 128..=255 | b'\n' | b'\r' | b'\t' => {
                self.partial.push(byte);
                match std::str::from_utf8(&self.partial) {
                    Ok(s) if self.line.len() + s.len() > 32_000 => self.full = true,
                    Ok(s) if s.chars().all(crate::provider::visible) => {
                        self.line.insert_str(self.cursor, s);
                        self.cursor += s.len();
                    }
                    Err(e) if e.error_len().is_none() => return,
                    _ => {}
                }
                self.partial.clear();
            }
            _ => {}
        }
    }

    fn draw(&self, cols: usize, rows: usize, model: &str) -> (String, Position) {
        let (label, hint, pos) = if self.line.is_empty() {
            (format!("{DOCK_HINT}Draft a follow-up…"), "", 0)
        } else {
            let line = self.line.replace(['\n', '\t'], " ");
            let mut start = self.cursor;
            let mut pos = 0;
            for (i, c) in line[..self.cursor].char_indices().rev() {
                let width = c.width().unwrap_or(0);
                if pos + width > cols - 7 {
                    break;
                }
                pos += width;
                start = i;
            }
            let visible = totemcli::fit(&line[start..], cols - 5);
            let hint = if self.full {
                "Draft full"
            } else {
                "Send after reply"
            };
            (visible, hint, pos)
        };
        let top = rows - 3;
        let status = footer(cols, model, hint);
        let caret = pos + 5;
        let page = format!(
            "\x1b[{top};1H{DOCK_PROMPT}{label}\x1b[0m\n{BAR}\x1b[0m\n{status}\x1b[{};{caret}H",
            rows - 2
        );
        (page, Position { top, caret })
    }
}

#[derive(Clone, Copy)]
struct Position {
    top: usize,
    caret: usize,
}

// A streamed reply owns the transcript until its final chunk. Ordinary
// deltas can keep the editor in place and move just the cursor. Anything
// that may advance a row releases the reserved lines before writing.
#[derive(Clone, Copy)]
enum Stream {
    Idle,
    Active,
    Retained(Position),
}

tokio::task_local! {
    static STREAM: Cell<Stream>;
}

pub(super) fn before_chunk(done: bool, same_row: bool, out: &mut impl Write) -> io::Result<()> {
    STREAM
        .try_with(|frame| {
            if let Stream::Retained(pos) = frame.get() {
                if !done && same_row {
                    return Ok(());
                }
                write!(out, "\x1b7\x1b[{};1H\x1b[J\x1b8", pos.top)?;
            }
            frame.set(if done { Stream::Idle } else { Stream::Active });
            Ok(())
        })
        .unwrap_or(Ok(()))
}

struct Dock<'a> {
    original: Termios,
    shown: Option<Position>,
    draft: Draft,
    jobs: &'a Jobs,
}

impl Dock<'_> {
    fn hide(&mut self) {
        if let Some(Position { top, .. }) = self.shown.take() {
            print!("\x1b[{top};1H\x1b[J\x1b8");
        }
    }

    fn show(&mut self, model: &str) {
        let (cols, rows) = dimensions();
        if cols < 32 || !(16..=300).contains(&rows) {
            return;
        }
        // IND, unlike a cooked newline, preserves the column of a partial
        // token. Reserve space by scrolling the main buffer only if needed.
        let (page, pos) = self.draft.draw(cols, rows, model);
        print!("\x1bD\x1bD\x1bD\x1bD\x1b[4A\x1b7{page}");
        self.shown = Some(pos);
    }
}

impl Drop for Dock<'_> {
    fn drop(&mut self) {
        self.hide();
        let _ = tcsetattr(io::stdin(), SetArg::TCSANOW, &self.original);
        let _ = io::stdout().write_all(b"\x1b[?2004l\x1b[?2026l");
        let _ = io::stdout().flush();
        if !self.draft.line.is_empty() {
            self.jobs.save_draft(&self.draft.line);
        }
    }
}

pub(super) async fn during<T>(
    jobs: &Jobs,
    model: &str,
    permissions: Option<&Permissions>,
    work: impl Future<Output = T>,
) -> T {
    let (cols, rows) = dimensions();
    if cols < 32 || !(16..=300).contains(&rows) {
        return work.await;
    }
    let (Some(input), Ok(original)) = (crate::jobs::input(), tcgetattr(io::stdin())) else {
        return work.await;
    };
    let mut typing = original.clone();
    typing
        .local_flags
        .remove(LocalFlags::ICANON | LocalFlags::ECHO | LocalFlags::IEXTEN);
    typing.input_flags.remove(InputFlags::IXON);
    typing.control_chars[SpecialCharacterIndices::VMIN as usize] = 1;
    typing.control_chars[SpecialCharacterIndices::VTIME as usize] = 0;
    if tcsetattr(io::stdin(), SetArg::TCSANOW, &typing).is_err() {
        return work.await;
    }
    tokio::pin!(work);
    let mut dock = Dock {
        original,
        shown: None,
        draft: Draft::default(),
        jobs,
    };
    let mut resize =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::window_change()).ok();
    let mut reading = true;
    let mut bytes = vec![0; 8192];
    let mut finished = None;
    print!("\x1b[?2004h");
    let turn = poll_fn(|cx| {
        // One foreground poll owns the transcript, including animations,
        // worker progress, errors, and partial tokens. No second stdin reader.
        print!("\x1b[?2026h");
        let resized = resize
            .as_mut()
            .is_some_and(|signal| signal.poll_recv(cx).is_ready());
        let mut ready = reading.then(|| input.poll_read_ready(cx));
        if matches!(STREAM.with(Cell::get), Stream::Active)
            && !resized
            && !matches!(ready, Some(Poll::Ready(_)))
            && !dock.draft.paste
            && let Some(pos) = dock.shown.take()
        {
            print!("\x1b8");
            STREAM.with(|s| s.set(Stream::Retained(pos)));
        } else {
            dock.hide();
        }
        let _ = io::stdout().flush();
        while let Some(Poll::Ready(result)) = ready {
            let Ok(mut guard) = result else {
                reading = false;
                break;
            };
            match guard.try_io(|fd| Ok(rustix::io::read(fd, &mut bytes[..])?)) {
                Ok(Ok(0) | Err(_)) => reading = false,
                Ok(Ok(n)) => {
                    for &byte in &bytes[..n] {
                        dock.draft.key(byte, jobs, permissions);
                    }
                    // Give the worker a turn even during a large paste.
                    if n == bytes.len() {
                        cx.waker().wake_by_ref();
                        break;
                    }
                }
                Err(_) => {}
            }
            ready = reading.then(|| input.poll_read_ready(cx));
        }
        if finished.is_none()
            && let Poll::Ready(result) = work.as_mut().poll(cx)
        {
            finished = Some(result);
        }
        if let Stream::Retained(pos) = STREAM.with(Cell::get) {
            STREAM.with(|s| s.set(Stream::Active));
            print!("\x1b7\x1b[{};{}H", pos.top + 1, pos.caret);
            dock.shown = Some(pos);
        }
        // If the reply ends halfway through a paste, stay its sole reader
        // through the closing delimiter. A pasted newline must never arrive
        // at a new readline prompt as a submit key.
        if reading && dock.draft.paste {
            dock.show("Pasting…   Ctrl+C to stop");
        } else if let Some(result) = finished.take() {
            return Poll::Ready(result);
        } else if dock.shown.is_none() {
            if let Some(mode) = permissions {
                dock.show(&mode.status(model, dimensions().0));
            } else {
                dock.show(model);
            }
        }
        print!("\x1b[?2026l");
        let _ = io::stdout().flush();
        Poll::Pending
    });
    STREAM.scope(Cell::new(Stream::Idle), turn).await
}

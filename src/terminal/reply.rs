//! A transient wait line belongs to one foreground request. Only actual
//! answers get a transcript heading. Piped output and saved text stay raw.
use super::Speaker;
use std::{
    cell::{Cell, RefCell},
    io::{self, Write},
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthStr;

tokio::task_local! {
    static REPLY: Reply;
}

struct Reply {
    speaker: Speaker,
    id: String,
    waiting: Cell<bool>,
    started: Cell<bool>,
    body: RefCell<Body>,
}

#[derive(Default)]
struct Body {
    column: usize,
    pending: String,
    in_word: bool,
    fenced: bool,
    literal: bool,
}

impl Body {
    // Keep the first token immediate. Near the right edge, wait for at most
    // one unfinished word so arbitrarily split deltas wrap like a CLI answer.
    fn render(
        &mut self,
        text: &str,
        width: usize,
        done: bool,
        out: &mut impl Write,
    ) -> io::Result<()> {
        let mut joined;
        let text = if self.pending.is_empty() {
            text
        } else {
            joined = std::mem::take(&mut self.pending);
            joined.push_str(text);
            &joined
        };
        for part in text.split_inclusive([' ', '\n', '\t']) {
            let word = part.trim_end_matches([' ', '\n', '\t']);
            let partial = part == word;
            if partial
                && !done
                && !self.in_word
                && part.len() < 128
                && ((self.column > 0 && !self.literal && self.column + 24 >= width)
                    || (self.column == 0 && ("```".starts_with(part) || "~~~".starts_with(part))))
            {
                self.pending.push_str(part);
                break;
            }
            if self.column == 0 {
                let fence = word.starts_with("```") || word.starts_with("~~~");
                self.literal = self.fenced || fence || word.is_empty();
                self.fenced ^= fence;
            } else if !self.literal
                && !self.in_word
                && !word.is_empty()
                && self.column + word.width() > width
            {
                writeln!(out)?;
                self.column = 0;
            }
            if self.column == 0 && part != "\n" {
                if self.literal {
                    out.write_all(b"    ")?;
                } else {
                    out.write_all("  \x1b[2m│\x1b[0m ".as_bytes())?;
                }
            }
            out.write_all(part.as_bytes())?;
            self.in_word = partial;
            if part.ends_with('\n') {
                self.column = 0;
            } else {
                self.column += part.width();
            }
        }
        if done && self.column != 0 {
            writeln!(out)?;
        }
        Ok(())
    }
}

impl Reply {
    fn clear(&self, out: &mut impl Write) -> io::Result<()> {
        if self.waiting.replace(false) {
            out.write_all(b"\r\x1b[2K")?;
        }
        Ok(())
    }

    fn progress(&self, elapsed: Duration, frame: usize) {
        const DOTS: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        let mark = DOTS[frame % DOTS.len()];
        let cols = totemcli::columns();
        let time = elapsed.as_secs();
        let stop = if cols >= 48 { "    Ctrl+C to stop" } else { "" };
        let mut line = format!("  {mark} {}", self.speaker.provider);
        if !self.id.is_empty() {
            line.push_str(&format!("  @{}", self.id));
        }
        if time > 0 {
            line.push_str(&format!("  ·  {time}s"));
        }
        line.push_str(stop);
        let mut out = io::stdout().lock();
        let _ = write!(
            out,
            "\r\x1b[2K\x1b[2m{}\x1b[0m\r",
            totemcli::fit(&line, cols.saturating_sub(1))
        )
        .and_then(|_| out.flush());
        self.waiting.set(true);
    }

    fn chunk(&self, text: &str, done: bool, out: &mut impl Write) -> io::Result<()> {
        if text.is_empty() && (!done || !self.started.get()) {
            return Ok(());
        }
        if !self.started.replace(true) {
            self.clear(out)?;
            let title = self
                .speaker
                .heading(&self.id, None, totemcli::columns().saturating_sub(4));
            writeln!(out, "\n  {title}")?;
        }
        let width = totemcli::columns().saturating_sub(6).clamp(1, 100);
        self.body.borrow_mut().render(text, width, done, out)
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if self.waiting.get() {
            let mut out = io::stdout().lock();
            let _ = self.clear(&mut out).and_then(|_| out.flush());
        }
    }
}

pub fn active() -> bool {
    REPLY.try_with(|_| ()).is_ok()
}

pub fn write(text: &str, done: bool) -> io::Result<()> {
    let mut out = io::stdout().lock();
    match REPLY.try_with(|reply| reply.chunk(text, done, &mut out)) {
        Ok(result) => result?,
        Err(_) => {
            out.write_all(text.as_bytes())?;
            if done {
                writeln!(out)?;
            }
        }
    }
    out.flush()
}

pub fn block(text: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if totemcli::styled() {
        let width = totemcli::columns().saturating_sub(6).clamp(1, 100);
        Body::default().render(text, width, true, &mut out)?;
    } else {
        writeln!(out, "{text}")?;
    }
    out.flush()
}

pub async fn run<T>(
    session: &crate::Session,
    model: &str,
    id: &str,
    request: impl Future<Output = T>,
) -> T {
    let reply = Reply {
        speaker: Speaker::new(session, model),
        id: crate::provider::clean(id).into_owned(),
        waiting: Cell::new(false),
        started: Cell::new(false),
        body: RefCell::default(),
    };
    let moving = std::env::var("TOTEMCLI_MOTION").as_deref() != Ok("off");
    REPLY
        .scope(reply, async {
            let start = Instant::now();
            let mut frame = 0;
            tokio::pin!(request);
            loop {
                let delay = if frame == 0 {
                    150
                } else if moving {
                    100
                } else {
                    1000
                };
                tokio::select! {
                    biased;
                    value = &mut request => return value,
                    _ = tokio::time::sleep(Duration::from_millis(delay)) => {}
                }
                if REPLY.with(|r| r.started.get()) {
                    return request.await;
                }
                REPLY.with(|r| r.progress(start.elapsed(), if moving { frame } else { 0 }));
                frame += 1;
            }
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_prose_across_deltas_without_reformatting_code() {
        let mut body = Body::default();
        let mut out = Vec::new();
        for token in [
            "Wide 界 ",
            "wor",
            "ds\n",
            "`",
            "``rs\n",
            "let n = 1;\n```\n",
            "end",
        ] {
            body.render(token, 10, false, &mut out).unwrap();
        }
        body.render("", 10, true, &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "  \x1b[2m│\x1b[0m Wide 界 \n  \x1b[2m│\x1b[0m words\n    ```rs\n    let n = 1;\n    ```\n  \x1b[2m│\x1b[0m end\n"
        );
    }

    #[test]
    fn streamed_text_gets_one_heading_and_one_indent_per_nonempty_line() {
        let r = Reply {
            speaker: Speaker {
                provider: "Codex",
                model: String::new(),
            },
            id: String::new(),
            waiting: Cell::new(true),
            started: Cell::new(false),
            body: RefCell::default(),
        };
        let mut out = Vec::new();
        for token in ["", "Hel", "lo\n", "\n  let ", "n = 1;\nNext"] {
            r.chunk(token, false, &mut out).unwrap();
        }
        r.chunk("", true, &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "\r\x1b[2K\n  \x1b[2m●\x1b[0m \x1b[1mCodex\x1b[0m\n  \x1b[2m│\x1b[0m Hello\n\n      let n = 1;\n  \x1b[2m│\x1b[0m Next\n"
        );
        assert!(!r.waiting.get());
    }
}

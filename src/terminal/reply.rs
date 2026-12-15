//! A transient wait line belongs to one foreground request. Only actual
//! answers get a transcript heading. Piped output and saved text stay raw.
use super::{
    Speaker,
    highlight::{self, GREEN},
};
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
    since: Instant,
    stage: Cell<Option<&'static str>>,
    started: Cell<bool>,
    body: RefCell<Body>,
}

const RESET: &str = "\x1b[0m";
const RAIL: &str = "  \x1b[2m│\x1b[0m ";

#[derive(Default)]
struct Body {
    column: usize,
    pending: String,
    in_word: bool,
    literal: bool,
    fence: Option<(char, usize)>,
    diff: bool,
}

impl Body {
    // Only the terminal interprets presentation markup. Never change the
    // provider response, patch content, saved history or piped output.
    fn render(
        &mut self,
        text: &str,
        width: usize,
        done: bool,
        out: &mut impl Write,
    ) -> io::Result<()> {
        // A patch can split its sign, file header or a wide glyph across
        // provider chunks. Complete one logical line before filling its cells.
        if self.diff && !done && !text.contains('\n') {
            self.pending.push_str(text);
            return Ok(());
        }
        let mut joined;
        let text = if self.pending.is_empty() {
            text
        } else {
            joined = std::mem::take(&mut self.pending);
            joined.push_str(text);
            &joined
        };
        for part in text.split_inclusive('\n') {
            let line = part.strip_suffix('\n').unwrap_or(part);
            let complete = done || part.ends_with('\n');
            if self.column == 0 {
                let start = line.trim_start_matches(' ');
                let indent = line.len() - start.len();
                if indent <= 3 && (start.is_empty() || start.starts_with(['`', '~'])) {
                    // A fence or language tag can arrive a byte at a time.
                    if !complete && line.len() < 96 {
                        self.pending.push_str(line);
                        break;
                    }
                    if let Some(ch) = start.chars().next() {
                        let rest = start.trim_start_matches(ch);
                        let n = start.len() - rest.len();
                        if let Some((marker, count)) = self.fence {
                            if marker == ch && n >= count && rest.trim().is_empty() {
                                self.fence = None;
                                self.diff = false;
                                writeln!(out, "  \x1b[2m╰─{RESET}")?;
                                continue;
                            }
                        } else if n >= 3 && line.len() < 96 {
                            let lang = rest.split_whitespace().next().unwrap_or("code");
                            self.diff = lang.eq_ignore_ascii_case("diff")
                                || lang.eq_ignore_ascii_case("patch");
                            self.fence = Some((ch, n));
                            writeln!(
                                out,
                                "  \x1b[2m╭─{RESET} {GREEN}{}{RESET}",
                                totemcli::fit(lang, width.saturating_sub(1))
                            )?;
                            continue;
                        }
                    }
                }
                self.literal = line.starts_with([' ', '\t']);
            }
            if self.diff {
                if !complete {
                    self.pending.push_str(line);
                    break;
                }
                for row in highlight::patch(line, width) {
                    writeln!(out, "{row}")?;
                }
                continue;
            } else if self.fence.is_some() {
                if self.column == 0 {
                    out.write_all(RAIL.as_bytes())?;
                }
                if !line.is_empty() {
                    self.span(line, GREEN, width, out)?;
                }
            } else {
                self.prose(line, width, complete, out)?;
            }
            if part.ends_with('\n') {
                writeln!(out)?;
                self.column = 0;
                self.in_word = false;
            }
        }
        if done && self.column > 0 {
            writeln!(out)?;
            self.column = 0;
        }
        Ok(())
    }

    // Moving the cursor to the composer clears the terminal's deferred
    // auto-wrap flag. Continue on the next row after a full last cell.
    fn span(
        &mut self,
        text: &str,
        paint: &str,
        columns: usize,
        out: &mut impl Write,
    ) -> io::Result<()> {
        if self.column > 0 && (self.column + 4).is_multiple_of(columns) {
            writeln!(out)?;
        }
        if paint.is_empty() {
            out.write_all(text.as_bytes())?;
        } else {
            write!(out, "{paint}{text}{RESET}")?;
        }
        for (i, run) in text.split('\t').enumerate() {
            if i > 0 {
                self.column += 8 - ((self.column + 4) % columns) % 8;
            }
            self.column += run.width();
        }
        Ok(())
    }

    // Return the text to display, its style and the unconsumed input. Only
    // style closed spans. A marker can straddle two provider chunks.
    fn inline(line: &str, complete: bool) -> Option<(&str, &'static str, &str)> {
        let end = line.find([' ', '\t', '`', '*']).unwrap_or(line.len());
        if end == 0 {
            let marker = if line.starts_with('`') { "`" } else { "**" };
            if let Some((word, rest)) = line.strip_prefix(marker).and_then(|s| s.split_once(marker))
            {
                return Some((word, if marker == "`" { GREEN } else { "\x1b[1m" }, rest));
            }
            if !complete && line.len() < 256 && (line.starts_with(marker) || line == "*") {
                return None;
            }
        }
        let (word, rest) = line.split_at(end.max(1));
        Some((word, "", rest))
    }

    fn prose(
        &mut self,
        mut line: &str,
        width: usize,
        complete: bool,
        out: &mut impl Write,
    ) -> io::Result<()> {
        let columns = width;
        let width = columns.saturating_sub(6).clamp(1, 100);
        'fragments: while !line.is_empty() {
            let (word, paint, rest) = if self.literal {
                (line, "", "")
            } else if let Some(span) = Self::inline(line, complete) {
                span
            } else {
                self.pending.push_str(line);
                break;
            };
            let space = word == " " || word == "\t";
            if !self.literal && !self.in_word && !space && self.column > 0 {
                // A word can cross style boundaries, e.g. `src`/`main.rs`.
                // Wrap before its first span, keeping trailing punctuation with it.
                let mut cells = self.column + word.width();
                let mut ahead = rest;
                while cells <= width && !ahead.is_empty() && !ahead.starts_with([' ', '\t']) {
                    let Some((next, _, tail)) = Self::inline(ahead, complete) else {
                        self.pending.push_str(line);
                        break 'fragments;
                    };
                    cells += next.width();
                    ahead = tail;
                }
                if ahead.is_empty() && !complete && line.len() < 128 && self.column + 24 >= width {
                    self.pending.push_str(line);
                    break;
                }
                if cells > width {
                    writeln!(out)?;
                    self.column = 0;
                }
            }
            if self.column == 0 {
                out.write_all(if self.literal {
                    b"    "
                } else {
                    RAIL.as_bytes()
                })?;
            }
            self.span(word, paint, columns, out)?;
            self.in_word = !space;
            line = rest;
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

    fn progress(&self, frame: usize) {
        const DOTS: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        let mark = DOTS[frame % DOTS.len()];
        let cols = totemcli::columns();
        let time = self.since.elapsed().as_secs();
        let stop = if cols >= 48 { "    Ctrl+C to stop" } else { "" };
        let mut line = format!("  {mark} {}", self.speaker.provider);
        if !self.id.is_empty() {
            line.push_str(&format!("  @{}", self.id));
        }
        if let Some(stage) = self.stage.get()
            && line.width() + stage.len() + stop.len() + 13 < cols
        {
            line.push_str("  ·  ");
            line.push_str(stage);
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
        let width = totemcli::columns().max(1);
        let mut body = self.body.borrow_mut();
        #[cfg(unix)]
        {
            // Keep the fast path conservative. A pending markup fragment,
            // word wrap or wide glyph can change the terminal row.
            let same_row = body.column > 0
                && body.pending.is_empty()
                && body.column + text.len() <= width.saturating_sub(6).min(100)
                && text.is_ascii()
                && !text.contains(['\n', '\t']);
            super::live::before_chunk(done, same_row, out)?;
        }
        body.render(text, width, done, out)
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

pub(crate) fn stage(name: &'static str) {
    // A state transition can land between timer ticks, particularly when
    // motion is disabled. Refresh a visible wait line immediately.
    let _ = REPLY.try_with(|reply| {
        if reply.stage.replace(Some(name)) != Some(name) && reply.waiting.get() {
            reply.progress(0);
        }
    });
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
        let width = totemcli::columns().max(1);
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
        since: Instant::now(),
        stage: Cell::new(None),
        started: Cell::new(false),
        body: RefCell::default(),
    };
    let moving = std::env::var("TOTEMCLI_MOTION").as_deref() != Ok("off");
    let response = REPLY.scope(reply, async {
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
            REPLY.with(|r| r.progress(if moving { frame } else { 0 }));
            frame += 1;
        }
    });
    // With MCP the command itself may ask for approval. Yield the tty
    // between model requests so the approval reader has exclusive input.
    #[cfg(unix)]
    if session.mcp.is_some() && !session.jobs.running() {
        super::before_reply();
        return super::live::during(
            &session.jobs,
            &session.summary(true),
            None,
            Box::pin(response),
        )
        .await;
    }
    response.await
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
            body.render(token, 16, false, &mut out).unwrap();
        }
        body.render("", 16, true, &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "  \x1b[2m│\x1b[0m Wide 界 \n  \x1b[2m│\x1b[0m words\n  \x1b[2m╭─\x1b[0m \x1b[38;5;114mrs\x1b[0m\n  \x1b[2m│\x1b[0m \x1b[38;5;114mlet n = 1;\x1b[0m\n  \x1b[2m╰─\x1b[0m\n  \x1b[2m│\x1b[0m end\n"
        );
    }

    #[test]
    fn adjacent_inline_spans_wrap_as_one_word_across_deltas() {
        for (columns, count) in [(32, 16), (106, 90)] {
            let start = "a".repeat(count);
            for (raw, styled) in [
                (
                    "`599`/`350`-cent",
                    format!("{GREEN}599{RESET}/{GREEN}350{RESET}-cent"),
                ),
                (
                    "**界面**-`api.rs`.",
                    format!("\x1b[1m界面{RESET}-{GREEN}api.rs{RESET}."),
                ),
            ] {
                let input = format!("{start} {raw} fee paths.");
                let expected = format!("{RAIL}{start} \n{RAIL}{styled} fee paths.\n");
                for split in input.char_indices().map(|(i, _)| i).chain([input.len()]) {
                    let mut body = Body::default();
                    let mut out = Vec::new();
                    for text in [&input[..split], &input[split..]] {
                        body.render(text, columns, false, &mut out).unwrap();
                    }
                    body.render("", columns, true, &mut out).unwrap();
                    assert_eq!(String::from_utf8(out).unwrap(), expected, "split {split}");
                }
            }
        }
    }

    #[test]
    fn fragmented_fences_and_inline_code_preserve_literal_contents() {
        let mut body = Body::default();
        let mut out = Vec::new();
        for token in [
            "Try *",
            "*this** in `gam",
            "e.py`.\n``",
            "`py",
            "thon\n",
            "    print('`hi` **')\n",
            "``",
            "`\n~~~diff\n",
            "-old\n",
            "+new\n",
            "~~~\n",
            "unmatched `",
        ] {
            body.render(token, 80, false, &mut out).unwrap();
        }
        body.render("", 80, true, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(&format!("Try \x1b[1mthis{RESET} in {GREEN}game.py{RESET}.")));
        assert!(text.contains(&format!("{GREEN}    print('`hi` **'){RESET}")));
        for (content, background) in [("-old", 52), ("+new", 22)] {
            let line = text.lines().find(|l| l.contains(content)).unwrap();
            assert!(line.contains(&format!("\x1b[48;5;{background}m")));
            assert!(line.ends_with(RESET));
        }
        assert!(text.ends_with("unmatched `\n"));
        assert!(!text.contains("```"));
        assert_eq!(text.matches("╰─").count(), 2);
    }

    #[test]
    fn diff_streams_match_a_single_response_at_every_split() {
        let patch = "~~~patch\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-\told 界\n+new 👩🏽‍💻 e\u{301} text that wraps\n+\n~~~\nend";
        for width in [16, 38, 80, 487] {
            let mut full = Vec::new();
            Body::default()
                .render(patch, width, true, &mut full)
                .unwrap();
            let text = std::str::from_utf8(&full).unwrap();
            assert!(text.ends_with(&format!("{RAIL}end\n")));
            for line in text.lines().filter(|s| s.contains("\x1b[48;")) {
                assert!(line.ends_with(RESET));
                assert!(!line.contains("+++ ") && !line.contains("--- "));
            }
            for (i, _) in patch.char_indices() {
                let mut body = Body::default();
                let mut out = Vec::new();
                body.render(&patch[..i], width, false, &mut out).unwrap();
                body.render(&patch[i..], width, false, &mut out).unwrap();
                body.render("", width, true, &mut out).unwrap();
                assert_eq!(out, full, "split at byte {i} with width {width}");
            }
        }
        let mut body = Body::default();
        let mut out = Vec::new();
        body.render("~~~diff\n+", 106, false, &mut out).unwrap();
        body.render("0123456789012345", 16, false, &mut out)
            .unwrap();
        body.render("", 16, true, &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out)
                .unwrap()
                .matches("\x1b[48;5;22m")
                .count(),
            2
        );
    }

    #[test]
    fn right_margin_continues_before_the_next_chunk_only() {
        for columns in [32, 80, 106, 487] {
            let mut body = Body::default();
            let mut out = Vec::new();
            let row = "a".repeat(columns - 4);
            body.render(&format!("```text\n{row}"), columns, false, &mut out)
                .unwrap();
            body.render("next\n", columns, false, &mut out).unwrap();
            body.render(&row, columns, false, &mut out).unwrap();
            body.render("\n```", columns, true, &mut out).unwrap();
            let rendered = String::from_utf8(out).unwrap();
            assert!(rendered.contains(&format!("{row}{RESET}\n{GREEN}next")));
            assert!(!rendered.contains("\n\n"));
        }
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
            since: Instant::now(),
            stage: Cell::new(None),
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
            "\r\x1b[2K\n  \x1b[38;5;78m●\x1b[0m \x1b[1mCodex\x1b[0m\n  \x1b[2m│\x1b[0m Hello\n\n      let n = 1;\n  \x1b[2m│\x1b[0m Next\n"
        );
        assert!(!r.waiting.get());
    }
}

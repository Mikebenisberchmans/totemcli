//! The welcome screen owns the viewport only until the first submission.
//! The editor owns the draft throughout, including across terminal resizes.
use rustyline::{Cmd, ConditionalEventHandler, Event, EventContext, KeyCode, RepeatCount};
use std::{
    cell::Cell,
    fmt::Write as _,
    hash::{BuildHasher, RandomState},
    io::{self, Write},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};
use totemcli::{
    dimensions,
    mark::{Animation, Mark},
};
use unicode_width::UnicodeWidthStr;

const FRAMES: usize = 36;
const REST_TICKS: usize = 10;
const BURST_FRAMES: u64 = 16;
const BURST_MS: u64 = 480;

pub(super) struct Departure {
    mark: Mark,
    size: (usize, usize),
    first_free: usize,
}

// Only the first interactive request owns the space below the transcript.
// A provider may stream a token long before its request future completes.
tokio::task_local! {
    static EXIT: Canvas;
}

#[derive(Default)]
struct Canvas {
    finished: Cell<bool>,
    visible: Cell<bool>,
}

impl Canvas {
    fn clear(&self) {
        self.finished.set(true);
        if self.visible.replace(false) {
            let mut out = io::stdout().lock();
            let _ = out.write_all(b"\x1b[J").and_then(|_| out.flush());
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        self.clear();
    }
}

pub(crate) fn before_reply() {
    let _ = EXIT.try_with(Canvas::clear);
}

impl Departure {
    async fn play(self) {
        // Let the I/O driver dispatch the request before rasterizing a large
        // mark. An immediate response can skip the particle work entirely.
        tokio::time::sleep(Duration::from_millis(2)).await;
        if EXIT.with(|c| c.finished.get()) {
            return;
        }
        let Some(burst) = self.mark.burst(self.size, self.first_free) else {
            return;
        };
        let start = tokio::time::Instant::now();
        for frame in 0..BURST_FRAMES {
            if frame > 0 {
                tokio::time::sleep_until(
                    start + Duration::from_millis(frame * BURST_MS / BURST_FRAMES),
                )
                .await;
            }
            if EXIT.with(|c| c.finished.get()) {
                return;
            }
            let t = start.elapsed().as_secs_f32() * 1000. / BURST_MS as f32;
            if t >= 1. || dimensions() != self.size {
                break;
            }
            let art = burst.frame(t);
            EXIT.with(|c| c.visible.set(true));
            let mut out = io::stdout().lock();
            if write!(out, "\x1b7{art}\x1b8")
                .and_then(|_| out.flush())
                .is_err()
            {
                break;
            }
        }
        before_reply();
    }
}

pub(super) async fn during_send<T>(exit: Option<Departure>, work: impl Future<Output = T>) -> T {
    let Some(exit) = exit else { return work.await };
    // Start the request on the first poll. Reuse that same future after the
    // burst so a slow model never gets a duplicate request.
    EXIT.scope(Canvas::default(), async {
        tokio::pin!(work);
        tokio::select! {
            biased;
            result = &mut work => result,
            () = exit.play() => work.await,
        }
    })
    .await
}

// Start with a complete turn, then shuffle without replacement. Avoid
// repeating the last animation when a fresh round starts.
fn animations() -> impl Iterator<Item = Animation> {
    let random = RandomState::new();
    let mut remaining = Animation::ALL.to_vec();
    let mut index = 0;
    (0u64..).map(move |cycle| {
        let next = remaining.swap_remove(index);
        if remaining.is_empty() {
            remaining.extend(Animation::ALL);
        }
        index = random.hash_one(cycle) as usize % remaining.len();
        if remaining[index] == next {
            index = (index + 1) % remaining.len();
        }
        next
    })
}

#[derive(Default)]
struct State {
    project: String,
    details: Vec<String>,
    updates: super::update::Updates,
    active: bool,
    motion: bool,
    size: (usize, usize),
    mark: Option<Mark>,
    first_free: usize,
    pending: String,
    dock: usize,
    overlay: usize,
    // While editing, the saved terminal cursor marks the end of real output.
    // Reserve lines with ordinary line feeds so history stays in scrollback.
    reserved: usize,
    spin: Option<(mpsc::Sender<()>, thread::JoinHandle<usize>)>,
}

impl State {
    fn stop(&mut self) {
        if let Some((cancel, worker)) = self.spin.take() {
            drop(cancel);
            if let Ok(rows) = worker.join() {
                self.size.1 = rows;
            }
        }
    }

    fn spin(&mut self, mark: Mark, details: usize, status: &str) {
        let (cols, mut rows) = self.size;
        let header = self.page(cols);
        let releases = self.updates.clone();
        let status = status.to_owned();
        let (cancel, rx) = mpsc::channel();
        if let Ok(worker) = thread::Builder::new()
            .name("totem-mark".into())
            .spawn(move || {
                let mut mark = Some(mark);
                for animation in animations() {
                    // Check the height during the resting interval too.
                    for step in 1..=FRAMES + REST_TICKS {
                        let ms = if step <= FRAMES { 55 } else { 250 };
                        if rx.recv_timeout(Duration::from_millis(ms))
                            != Err(mpsc::RecvTimeoutError::Timeout)
                        {
                            return rows;
                        }
                        let (width, height) = dimensions();
                        if width != cols {
                            return rows;
                        }
                        // Rustyline only repaints on a column change. When
                        // idle we can reflow a height-only change ourselves.
                        let mut update = String::new();
                        if rows != height {
                            if !(details + 10..=300).contains(&height) {
                                continue;
                            }
                            scroll_growth(&mut update, rows, height);
                            rows = height;
                            mark = Mark::centered(cols, rows, details);
                            update.push_str(&header);
                            if let Some(line) = releases.header(cols) {
                                update.push_str(&line);
                            }
                            if let Some(m) = mark {
                                update.push_str(&m.still());
                                update.push_str(&m.wordmark());
                            }
                            update.push_str(&totemcli::empty_dock(cols, rows, &status));
                            write!(update, "\x1b[{};5H", rows - 2).unwrap();
                        } else if step <= FRAMES
                            && let Some(m) = mark
                        {
                            let frame = m.render(animation, step as f32 / FRAMES as f32);
                            write!(update, "\x1b7{frame}\x1b8").unwrap();
                        } else {
                            continue;
                        }
                        if releases.unseen()
                            && let Some(line) = releases.header(cols)
                        {
                            update.push_str(&line);
                        }
                        let mut out = io::stdout().lock();
                        if out
                            .write_all(update.as_bytes())
                            .and_then(|_| out.flush())
                            .is_err()
                        {
                            return rows;
                        }
                    }
                }
                rows
            })
        {
            self.spin = Some((cancel, worker));
        }
    }

    fn page(&self, width: usize) -> String {
        let mut out = String::from("\x1b[H\x1b[J");
        out.push_str(&totemcli::masthead(width, &self.project));
        if let Some(line) = self.updates.header(width) {
            out.push_str(&line);
        }
        for line in &self.details {
            writeln!(out, "{line}").unwrap();
        }
        out
    }

    fn place_guide(&mut self, top: usize, guide: &mut String) {
        if self.overlay > 0 {
            write!(self.pending, "\x1b[{};1H\x1b[J", self.overlay).unwrap();
            self.overlay = 0;
        }
        if let Some(lines) = guide.strip_prefix('\n') {
            write!(self.pending, "\x1b[{top};1H{lines}").unwrap();
            self.overlay = top;
            guide.clear();
        }
    }

    fn transcript(
        &mut self,
        size: (usize, usize),
        dock: usize,
        top: usize,
        guide: &mut String,
    ) -> bool {
        let (cols, rows) = size;
        let needed = rows + 1 - top;
        if self.size != size {
            self.release();
            self.size = size;
        }
        if cols < 32 || !(16..=300).contains(&rows) || needed >= rows {
            self.release();
            return false;
        }
        if needed > self.reserved {
            self.release();
            let gap = needed - 1;
            write!(self.pending, "{}\r\x1b[{gap}A\x1b7", "\n".repeat(gap)).unwrap();
            self.reserved = needed;
        }
        self.dock = dock;
        self.place_guide(top, guide);
        true
    }

    fn release(&mut self) {
        if self.reserved > 0 {
            self.pending.push_str("\x1b8\x1b[J");
            self.reserved = 0;
        }
        self.dock = 0;
        self.overlay = 0;
    }
}

// Taller windows can pull earlier shell output into view. Scroll those
// rows back into history before repainting the welcome screen.
fn scroll_growth(page: &mut String, prev: usize, rows: usize) {
    if prev > 0 && rows > prev {
        write!(page, "\x1b[{rows};1H{}", "\n".repeat(rows - prev)).unwrap();
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone, Default)]
pub(super) struct Logo(Arc<Mutex<State>>);

impl Logo {
    pub fn docked(&self) -> bool {
        self.0.lock().unwrap().dock > 0
    }

    pub fn new(
        decorated: bool,
        project: String,
        details: Vec<String>,
        updates: super::update::Updates,
    ) -> Self {
        let (cols, rows) = dimensions();
        if !decorated || !(16..=300).contains(&rows) {
            println!("{}", totemcli::header(cols, &project, decorated));
            updates.announce(decorated);
            for line in details {
                println!("{line}");
            }
            return Self::default();
        }
        Self(Arc::new(Mutex::new(State {
            project,
            details,
            updates,
            active: true,
            motion: std::env::var("TOTEMCLI_MOTION").as_deref() != Ok("off"),
            size: (0, 0),
            mark: None,
            first_free: 0,
            pending: String::new(),
            dock: 0,
            overlay: 0,
            reserved: 0,
            spin: None,
        })))
    }

    // Include the page and input in the same synchronized editor repaint.
    pub fn prefix(&self) -> (String, bool) {
        let mut state = self.0.lock().unwrap();
        let mut out = std::mem::take(&mut state.pending);
        if state.dock > 0 {
            write!(out, "\x1b[{};1H", state.dock).unwrap();
        }
        (out, state.dock > 0)
    }

    pub fn finish(&self) {
        let mut state = self.0.lock().unwrap();
        if state.active {
            state.stop();
            state.active = false;
            if state.dock > 0 {
                state.pending = state.page(state.size.0);
                state.dock = 0;
            }
            state.overlay = 0;
        } else {
            state.release();
        }
    }

    pub fn close(&self) {
        let mut state = self.0.lock().unwrap();
        state.stop();
        if state.reserved > 0 {
            print!("\x1b8\x1b[J");
            state.reserved = 0;
        }
    }

    pub fn departure(&self, agent: bool) -> Option<Departure> {
        let mut state = self.0.lock().unwrap();
        if state.active || !state.motion {
            return None;
        }
        Some(Departure {
            mark: state.mark.take()?,
            size: state.size,
            first_free: state.first_free + if agent { 3 } else { 0 },
        })
    }

    pub fn refresh(
        &self,
        size: (usize, usize),
        line: &str,
        status: &str,
        guide: &mut String,
    ) -> bool {
        let mut state = self.0.lock().unwrap();
        let (cols, rows) = size;
        let changed = state.size != size;
        let overlay = guide.matches('\n').count();
        let lines = line
            .split('\n')
            .enumerate()
            .map(|(i, s)| 1 + (s.width() + if i == 0 { 4 } else { 0 }) / cols.max(1))
            .sum::<usize>();
        let dock = rows.saturating_sub(lines + 2);
        let top = dock.saturating_sub(overlay);
        if !state.active {
            return state.transcript(size, dock, top, guide);
        }
        let details = state
            .details
            .iter()
            .map(|s| s.width() / cols.max(1) + 1)
            .sum();
        let mark = Mark::centered(cols, rows, details).filter(|m| m.bottom() < top);
        let moving = state.spin.is_some();
        if changed || !line.is_empty() || overlay > 0 || mark.is_none() {
            state.stop();
        }
        if changed || mark != state.mark {
            let prev = state.size.1;
            state.size = size;
            state.mark = mark;
            let mut page = String::new();
            scroll_growth(&mut page, prev, rows);
            page.push_str(&state.page(cols));
            if let Some(mark) = mark {
                page.push_str(&mark.still());
                page.push_str(&mark.wordmark());
            }
            state.pending = page;
            state.overlay = 0;
        } else if moving
            && state.spin.is_none()
            && let Some(mark) = mark
        {
            state.pending = mark.still();
        }
        // Short windows can lose the artwork while a guide is open.
        // Keep the caret in place and restore the artwork on dismiss.
        if cols < 32 || top < 6 + details {
            if state.dock > 0 {
                state.pending = state.page(cols);
            }
            state.dock = 0;
            state.overlay = 0;
            return false;
        }
        state.dock = dock;
        // Leave the submitted input and its transient progress line clear.
        state.first_free = 6 + details + lines;
        state.place_guide(top, guide);
        if state.motion
            && line.is_empty()
            && overlay == 0
            && state.spin.is_none()
            && let Some(mark) = mark
        {
            state.spin(mark, details, status);
        }
        true
    }
}

impl ConditionalEventHandler for Logo {
    fn handle(&self, event: &Event, _: RepeatCount, _: bool, _: &EventContext) -> Option<Cmd> {
        if matches!(event.get(0)?.0, KeyCode::Char('L')) {
            self.0.lock().unwrap().size = (0, 0);
        } else {
            self.finish();
            self.0.lock().unwrap().mark = None;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spin_first_then_shuffle_every_animation_without_repeating() {
        let order: Vec<_> = animations().take(20 * Animation::ALL.len()).collect();
        assert_eq!(order[0], Animation::Spin);
        assert!(order.windows(2).all(|pair| pair[0] != pair[1]));
        for round in order.chunks(Animation::ALL.len()) {
            assert!(Animation::ALL.iter().all(|a| round.contains(a)));
        }
    }
}

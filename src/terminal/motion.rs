//! The welcome mark occupies a fixed rectangle above the first prompt.
//! Rustyline calls the hinter on resize, so idle terminals need no polling.
use rustyline::{Cmd, ConditionalEventHandler, Event, EventContext, RepeatCount};
use std::{
    f32::consts::TAU,
    io::{self, Write},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};
use totemcli::MARK;
use unicode_width::UnicodeWidthStr;

const WIDE: usize = 120;
const FRAMES: usize = 24;
// Braille numbers its eight dots down each column, then across the bottom.
const DOTS: [[u8; 2]; 4] = [[1, 8], [2, 16], [4, 32], [64, 128]];

fn frame(rows_up: usize, angle: f32, scale: f32) -> String {
    // Sample the same 24x28 dots as the static mark, leaving room on all
    // sides for the tips. Foreshorten the horizontal axis as it turns.
    let (sin, cos) = angle.sin_cos();
    let tilt = 1.0 - 0.28 * sin * sin;
    let mut pixels = [[0u8; 12]; 7];
    for (row, text) in pixels.iter_mut().zip(MARK) {
        for (cell, ch) in row.iter_mut().zip(text.chars()) {
            *cell = (ch as u32).saturating_sub(0x2800) as u8;
        }
    }
    let mut out = format!("\x1b7\x1b[{rows_up}A");
    for row in 0..9 {
        if row > 0 {
            out.push_str("\x1b[B");
        }
        out.push_str("\r\x1b[C");
        for col in 0..16 {
            let mut cell = 0;
            for (dy, dots) in DOTS.iter().enumerate() {
                for (dx, dot) in dots.iter().enumerate() {
                    let x = ((col * 2 + dx) as f32 - 15.5) / (scale * tilt);
                    let y = ((row * 4 + dy) as f32 - 17.5) / scale;
                    let u = (x * cos + y * sin + 11.5).round() as i32 as usize;
                    let v = (y * cos - x * sin + 13.5).round() as i32 as usize;
                    if u < 24 && v < 28 && pixels[v / 4][u / 2] & DOTS[v % 4][u % 2] != 0 {
                        cell |= *dot;
                    }
                }
            }
            out.push(if cell == 0 {
                ' '
            } else {
                char::from_u32(0x2800 + u32::from(cell)).unwrap()
            });
        }
    }
    out.push_str("\x1b8");
    out
}

fn draw(rows_up: usize, angle: f32, scale: f32) -> io::Result<()> {
    if !fits(rows_up) {
        return Ok(());
    }
    let data = frame(rows_up, angle, scale);
    let mut out = io::stdout().lock();
    out.write_all(data.as_bytes())?;
    out.flush()
}

#[derive(Default)]
struct State {
    rows: usize,
    width: usize,
    spin: Option<(mpsc::Sender<()>, thread::JoinHandle<()>)>,
}

impl State {
    fn stop(&mut self) {
        if let Some((cancel, worker)) = self.spin.take() {
            drop(cancel);
            let _ = worker.join();
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Logo(Arc<Mutex<State>>);

impl Logo {
    pub fn new(decorated: bool, width: usize, details: &[String]) -> Self {
        let rows = MARK.len() + 2 + details.len() + 1;
        if !decorated
            || width < 50
            || !fits(rows)
            || details.iter().any(|line| line.width() >= width)
            || std::env::var("TOTEMCLI_MOTION").as_deref() == Ok("off")
        {
            return Self::default();
        }
        Self(Arc::new(Mutex::new(State {
            rows,
            ..State::default()
        })))
    }

    pub fn finish(&self) {
        let mut state = self.0.lock().unwrap();
        state.stop();
        state.rows = 0;
    }

    pub fn refresh(&self, width: usize, line: &str) {
        let mut state = self.0.lock().unwrap();
        let rows = state.rows;
        if rows == 0 {
            return;
        }
        // A wrapped or multiline draft can move the anchor off screen.
        if width < 50 || line.contains('\n') || line.len() + 5 >= width {
            state.stop();
            state.rows = 0;
            return;
        }
        let last = state.width;
        if width == last {
            return;
        }
        if !fits(rows) {
            state.stop();
            state.rows = 0;
            return;
        }
        if width < WIDE {
            state.stop();
            if last >= WIDE {
                let _ = draw(rows, 0., 1.);
            }
            state.width = width;
            return;
        }
        if last >= WIDE {
            if state
                .spin
                .as_ref()
                .is_some_and(|(_, job)| !job.is_finished())
            {
                // Coalesce intermediate sizes from a single fullscreen gesture.
                state.width = width;
                return;
            }
            if width < last + 24 {
                state.width = last.min(width);
                return;
            }
        }
        state.width = width;
        state.stop();
        let (cancel, rx) = mpsc::channel();
        if let Ok(worker) = thread::Builder::new().spawn(move || {
            for step in 1..FRAMES {
                if rx.recv_timeout(Duration::from_millis(34))
                    != Err(mpsc::RecvTimeoutError::Timeout)
                {
                    break;
                }
                let t = step as f32 / FRAMES as f32;
                let ease = t * t * (3. - 2. * t);
                let scale = if last >= WIDE { 1.16 } else { 1. + 0.16 * ease };
                if draw(rows, TAU * ease, scale).is_err() {
                    return;
                }
            }
            let _ = draw(rows, 0., 1.16);
        }) {
            state.spin = Some((cancel, worker));
        }
    }
}

#[cfg(unix)]
fn fits(rows: usize) -> bool {
    rustix::termios::tcgetwinsize(io::stdout())
        .is_ok_and(|s| s.ws_col >= 50 && usize::from(s.ws_row) >= rows + 6)
}

#[cfg(not(unix))]
fn fits(_: usize) -> bool {
    false
}

impl ConditionalEventHandler for Logo {
    fn handle(&self, _: &Event, _: RepeatCount, _: bool, _: &EventContext) -> Option<Cmd> {
        self.finish();
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logo_spins_in_its_own_cells_and_returns_to_the_original_dots() {
        let still = frame(10, 0., 1.);
        let mut lines = still.split("\r\x1b[C").skip(2);
        for mark in MARK {
            assert!(lines.next().unwrap().starts_with(&format!("  {mark}")));
        }
        for n in 0..FRAMES {
            let image = frame(10, TAU * n as f32 / FRAMES as f32, 1.16);
            assert!(image.starts_with("\x1b7\x1b[10A"));
            assert!(image.ends_with("\x1b8"));
            let rows: Vec<_> = image.split("\r\x1b[C").skip(1).collect();
            assert_eq!(rows.len(), 9);
            for row in rows {
                assert_eq!(row.split('\x1b').next().unwrap().width(), 16);
            }
        }
    }
}

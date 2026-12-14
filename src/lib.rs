//! TotemCLI welcome screen. Rendering needs no model, network, or filesystem.

use std::env;

pub fn columns() -> usize {
    if let Ok(width) = env::var("COLUMNS")
        && let Ok(width) = width.parse()
    {
        return width;
    }
    #[cfg(unix)]
    if let Ok(size) = rustix::termios::tcgetwinsize(std::io::stdout())
        && size.ws_col != 0
    {
        return usize::from(size.ws_col);
    }
    80
}

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const MARK: [&str; 5] = [
    "      ▟▌  ",
    "  ✦  ▟█   ",
    " ▄▟████▙  ",
    "    ▜██▀▀▘",
    "     ▛    ",
];

fn fit(s: &str, n: usize) -> String {
    let mut text = String::new();
    let mut used = 0;
    for ch in s.chars().filter(|c| !c.is_control()) {
        let width = ch.width().unwrap_or(0);
        if used + width > n {
            while used >= n && !text.is_empty() {
                used -= text.pop().unwrap().width().unwrap_or(0);
            }
            text.push('…');
            break;
        }
        used += width;
        text.push(ch);
    }
    text
}

pub fn header(columns: usize, project: &str, model: &str, agent: &str, context: &str) -> String {
    if columns < 34 {
        return format!(
            "{}\n{}\n",
            fit("TotemCLI", columns.saturating_sub(1)),
            fit(model, columns.saturating_sub(1))
        );
    }
    let width = columns.saturating_sub(4).min(74);
    let mark = width >= 58;
    let inner = width - 4;
    let room = inner - if mark { 12 } else { 0 };
    let rule = "─".repeat(width - 2);
    let title = format!("TotemCLI  v{}", env!("CARGO_PKG_VERSION"));
    let mut screen = format!("\n  ╭{rule}╮\n");
    for (row, (label, value, hint)) in [
        ("", &title[..], ""),
        ("project  ", project, ""),
        ("model    ", model, "/model"),
        ("agent    ", agent, "/agent"),
        ("context  ", context, "/context"),
    ]
    .iter()
    .enumerate()
    {
        let logo = if mark { MARK[row] } else { "" };
        let gap = if mark { 2 } else { 0 };
        let hint = if room >= 38 { *hint } else { "" };
        let value = fit(
            value,
            room - label.len() - hint.len() - usize::from(!hint.is_empty()) * 2,
        );
        let pad = room - label.len() - value.width() - hint.len();
        screen.push_str(&format!(
            "  │ {logo}{}{label}{value}{}{hint} │\n",
            " ".repeat(gap),
            " ".repeat(pad)
        ));
    }
    screen.push_str(&format!("  ╰{rule}╯\n"));
    screen
}

pub fn welcome(columns: usize) -> String {
    let mut text = header(
        columns,
        "~/workspace",
        "Codex CLI",
        "solo",
        "balanced · 0 turns",
    );
    if columns >= 44 {
        text.push_str("\n  /open  attach file    /help  commands\n\n  ❯ What are we building?\n");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_fit_unicode_without_terminal_color_or_wrapping() {
        for width in 10..=140 {
            let frame = welcome(width);
            assert!(!frame.contains('\x1b'));
            assert!(
                frame
                    .lines()
                    .all(|s| s.width() < width && !s.ends_with(' '))
            );
            assert_eq!(frame.contains("▟▌"), width >= 62);
            let long = header(width, "~/项目/🦀", &"界".repeat(100), "@review", "balanced");
            assert!(long.lines().all(|s| s.width() < width));
            if width >= 34 {
                assert!(
                    long.lines()
                        .filter(|s| s.starts_with("  │"))
                        .all(|s| s.width() == (width - 4).min(74) + 2)
                );
            }
        }
    }

    #[test]
    fn header_is_compact_and_scrubs_control_characters() {
        let text = header(99, "project\n\x1b", "codex", "solo", "balanced");
        assert_eq!(text.lines().count(), 8);
        assert!(text.contains("/agent") && text.contains("/context"));
        assert!(!text.contains('\x1b'));
    }
}

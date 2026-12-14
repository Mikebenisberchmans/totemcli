//! TotemCode welcome screen. Rendering needs no model, network, or filesystem.

use std::env;

pub fn columns() -> usize {
    if let Ok(width) = env::var("COLUMNS")
        && let Ok(width) = width.parse()
    {
        return width;
    }
    #[cfg(unix)]
    {
        use std::process::{Command, Stdio};
        if let Ok(size) = Command::new("stty")
            .arg("size")
            .stdin(Stdio::inherit())
            .output()
            && size.status.success()
            && let Some(width) = String::from_utf8_lossy(&size.stdout)
                .split_whitespace()
                .nth(1)
            && let Ok(width) = width.parse()
        {
            return width;
        }
    }
    80
}

// The Totem mark in full and compact terminal layouts.
const MARK: [&str; 10] = [
    "           ▟▌",
    "   ˚      ▗█▘",
    "          █▛    ·",
    "    ✦    ▟█▘",
    "        ▟██",
    "▗▄▄▄▄▄▟████▖   ·",
    "  ▝▀████████▖",
    "     ▜████████▄▄▖",
    " ·    ███▀▘",
    "      ▜█▘    ✧",
];

const SMALL: [&str; 8] = [
    "        ▗▌",
    "  ✦     █▘",
    "       ▟▛  ·",
    "      ▄█▌",
    "▗▄▄▄▄███▙",
    "  ▝▜█████▙▖",
    "    ▜██▛▀▀▀▀▀",
    "    ▐█▘   +",
];

const TITLE: [&str; 3] = [
    "▀▀█▀▀ ▟▀▀▀▙ ▀▀█▀▀ █▀▀▀▀ █▙ ▟█  ▟▀▀▀▀ ▟▀▀▀▙ █▀▀▀▙ █▀▀▀▀",
    "  █   █   █   █   █▀▀   █ ▀ █  █     █   █ █   █ █▀▀",
    "  █   ▜▄▄▄▛   █   █▄▄▄▄ █   █  ▜▄▄▄▄ ▜▄▄▄▛ █▄▄▄▛ █▄▄▄▄",
];

/// Keep the terminal's foreground color and leave its final column free for auto-wrap.
pub fn welcome(columns: usize) -> String {
    let mut screen = banner(columns);
    if columns >= 44 {
        let rule = "─".repeat(columns.min(80) - 4);
        screen.push_str(&format!("  ❯ What are we building?\n  {rule}\n"));
    }
    screen
}

pub fn banner(columns: usize) -> String {
    if columns < 44 {
        return "TotemCode\n".into();
    }
    let wide = columns >= 80;
    let (mark, gap): (&[&str], usize) = if wide { (&MARK, 21) } else { (&SMALL, 16) };
    let mut screen = String::new();
    for (row, line) in mark.iter().enumerate() {
        screen.push_str("  ");
        screen.push_str(line);
        let label = match (wide, row) {
            (true, 2..=4) => TITLE[row - 2],
            (false, 2) => "TotemCode",
            (true, 6) => "/model   Choose a model    /open   Attach a file",
            (false, 4) => "/model   Choose a model",
            (true, 7) => "@name    Ask an agent      /edit   Propose a change",
            (false, 5) => "@name    Ask an agent",
            _ => "",
        };
        if !label.is_empty() {
            screen.push_str(&" ".repeat(gap - line.chars().count()));
            screen.push_str(label);
        }
        screen.push('\n');
    }
    let rule = "─".repeat(columns.min(80) - 4);
    format!("{screen}\n  {rule}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_layouts_fit_without_escape_sequences_or_trailing_spaces() {
        for width in 10..=130 {
            let frame = welcome(width);
            assert!(!frame.contains('\x1b'));
            assert!(
                frame
                    .lines()
                    .all(|s| s.chars().count() < width && !s.ends_with(' '))
            );
            assert_eq!(frame.contains(TITLE[0]), width >= 80);
            assert_eq!(frame.contains("@name"), width >= 44);
        }
    }

    #[test]
    fn compact_and_full_wordmarks_line_up_with_shortcuts() {
        for (width, title) in [(44, "TotemCode"), (80, TITLE[0])] {
            let frame = welcome(width);
            let column = |text| {
                frame
                    .lines()
                    .find_map(|s| s.split_once(text))
                    .unwrap()
                    .0
                    .chars()
                    .count()
            };
            assert_eq!(column(title), column("/model"));
            assert_eq!(column(title), column("@name"));
        }
    }
}

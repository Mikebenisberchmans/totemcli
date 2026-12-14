//! Monochrome startup and composer. No provider calls or filesystem scans.
use std::{env, io::IsTerminal};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub fn styled() -> bool {
    std::io::stdout().is_terminal()
        && env::var_os("NO_COLOR").is_none()
        && env::var("TERM").as_deref() != Ok("dumb")
}

pub fn columns() -> usize {
    #[cfg(unix)]
    if let Ok(size) = rustix::termios::tcgetwinsize(std::io::stdout())
        && size.ws_col != 0
    {
        return usize::from(size.ws_col);
    }
    env::var("COLUMNS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(80)
}

// Scroll the previous command into history once. Never erase the scrollback
// or switch to an alternate screen that would hide the session on exit.
pub fn start_page() {
    #[cfg(unix)]
    if styled()
        && let Ok(size) = rustix::termios::tcgetwinsize(std::io::stdout())
        && (16..=300).contains(&size.ws_row)
    {
        print!("{}\x1b[H", "\n".repeat(usize::from(size.ws_row - 1)));
    }
}

pub const MARK: [&str; 7] = [
    "       ⢀⣿",
    "       ⣾⡇",
    "      ⣸⣿⠁",
    "⣀⡀ ⢀⣠⣴⣿⣿",
    "⠈⠙⠻⣿⣿⣿⣿⣿⣧⡀",
    "   ⠘⣿⣿⣿⡿⠿⠿⠷⠦",
    "    ⢿⡿⠁",
];

const WORD: [&str; 3] = [
    "⣀⣿⣇⡀ ⢀⣀⣀  ⣀⣿⣇⡀ ⢀⣀⣀  ⣀⣀⣀ ⣀⣀",
    "⠛⣿⡟⠃⢰⣿⠛⢻⣷ ⠛⣿⡟⠃⢰⣿⣛⣻⣷ ⣿⡟⢹⣿⠟⢻⣧",
    " ⠿⣷⡆⠈⠿⣶⡾⠏  ⠿⣷⡆⠈⠿⣶⡶⠆ ⣿⡇⢸⣿ ⢸⣿",
];

pub fn fit(s: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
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

fn folder(project: &str, room: usize) -> String {
    if project.width() > room
        && let Some((_, name)) = project.rsplit_once('/')
    {
        return fit(&format!("…/{name}"), room);
    }
    fit(project, room)
}

pub fn header(columns: usize, project: &str, decorated: bool) -> String {
    let version = env!("CARGO_PKG_VERSION");
    let room = columns.saturating_sub(3);
    if !decorated || columns < 50 {
        let title = fit(&format!("TotemCLI  v{version}"), room);
        let folder = folder(project, room);
        return format!("\n  {title}\n  {folder}\n");
    }
    let mut out = String::from("\n");
    for (i, mark) in MARK.iter().enumerate() {
        out.push_str("   ");
        out.push_str(mark);
        if matches!(i, 1..=3 | 5) {
            out.push_str(&" ".repeat(16 - mark.width()));
            if i == 5 {
                let path = folder(project, columns - 21);
                let end = path.rfind('/').map_or(0, |p| p + 1);
                out.push_str(&format!("\x1b[2m{}\x1b[0m{}", &path[..end], &path[end..]));
            } else {
                out.push_str(WORD[i - 1]);
                if i == 3 && columns >= 60 {
                    out.push_str(&format!("  \x1b[2mcli  v{version}\x1b[0m"));
                }
            }
        }
        out.push('\n');
    }
    out
}

pub fn rule(columns: usize) -> String {
    format!("  {}", "─".repeat(columns.saturating_sub(4).min(104)))
}

pub const PLACEHOLDER: &str = "What should we build?";

pub fn empty_prompt(columns: usize, placeholder: &str) -> String {
    let keys = if cfg!(target_os = "macos") {
        "Ctrl+S screenshot   Ctrl+V paste"
    } else {
        "Ctrl+V paste image"
    };
    footer(columns, placeholder, keys).trim_start().to_owned()
}

pub fn footer(columns: usize, status: &str, hint: &str) -> String {
    let room = columns.saturating_sub(7).min(101);
    let label = fit(status, room);
    let pad = room.saturating_sub(label.width() + hint.width());
    if pad < 5 {
        return format!("    {label}");
    }
    format!("    {label}{}{hint}", " ".repeat(pad))
}

pub fn welcome(columns: usize) -> String {
    let rich = styled() && columns >= 32;
    let mut text = header(columns, "~/workspace", rich);
    if rich {
        let line = rule(columns);
        let placeholder = empty_prompt(columns, PLACEHOLDER);
        let status = footer(
            columns,
            "Codex CLI  ·  solo  ·  balanced  ·  auto backup → Claude Code",
            "/settings",
        );
        text.push_str(&format!(
            "\n\x1b[2m{line}\x1b[0m\n  ❯ \x1b[2m{placeholder}\n{line}\n{status}\x1b[0m\n"
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_and_composer_fit_a_resized_terminal() {
        for cols in 10..=240 {
            let name = "~/项目/🦀".repeat(80);
            let screen = header(cols, &name, true)
                .replace("\x1b[2m", "")
                .replace("\x1b[0m", "");
            assert_eq!(screen.contains(MARK[0]), cols >= 50);
            for line in screen.lines().chain(
                [rule(cols), footer(cols, &name, "/settings")]
                    .iter()
                    .map(String::as_str),
            ) {
                assert!(line.width() < cols, "{cols}: {line:?}");
            }
        }
    }

    #[test]
    fn plain_launch_is_readable_without_art_or_escape_codes() {
        let text = header(99, "project\n\x1b", false);
        assert_eq!(
            text,
            format!("\n  TotemCLI  v{}\n  project\n", env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(fit("界界", 0), "");
        assert_eq!(fit("界界", 2), "…");
        assert!(footer(99, "Codex CLI", "/settings").ends_with("/settings"));
        assert_eq!(folder("~/Documents/long/path/project", 14), "…/project");
    }
}

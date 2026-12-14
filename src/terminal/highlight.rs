//! Presentation only. Measure source cells before adding terminal escapes.
use similar::ChangeTag;
use std::{
    borrow::Cow,
    fmt::{self, Write},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const RESET: &str = "\x1b[0m";
const DIM: &str = "\x1b[2m";
pub const GREEN: &str = "\x1b[38;5;114m";
pub const RED: &str = "\x1b[38;5;210m";
const ADD: &str = "\x1b[48;5;22m\x1b[38;5;120m";
const REMOVE: &str = "\x1b[48;5;52m\x1b[38;5;210m";

// Store only the content. In a large folded preview most rows never reach
// the terminal. Padding with cells works even without background-color erase.
pub struct Row {
    pub tag: ChangeTag,
    body: String,
    padding: Padding,
}

enum Padding {
    Right(usize),
    Under(usize),
}

impl fmt::Display for Row {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let band = match self.tag {
            ChangeTag::Insert => ADD,
            ChangeTag::Delete => REMOVE,
            ChangeTag::Equal => "",
        };
        write!(f, "  {band}")?;
        match self.padding {
            Padding::Right(width) => write!(f, "{}{:width$}{RESET}", self.body, ""),
            // Terminals disagree on the width of emoji. Paint the background
            // first, then write the original glyphs over it from the left.
            Padding::Under(width) => write!(f, "{:width$}\x1b[{width}D{}{RESET}", "", self.body),
        }
    }
}

impl Row {
    pub fn note(text: String) -> Self {
        Self {
            tag: ChangeTag::Equal,
            body: format!("{DIM}{text}"),
            padding: Padding::Right(0),
        }
    }
}

fn expand_tabs(text: &str) -> Cow<'_, str> {
    if !text.contains('\t') {
        return Cow::Borrowed(text);
    }
    let mut expanded = String::with_capacity(text.len());
    let mut column = 0;
    for (i, part) in text.split('\t').enumerate() {
        if i > 0 {
            let spaces = 4 - column % 4;
            expanded.push_str(&"    "[..spaces]);
            column += spaces;
        }
        expanded.push_str(part);
        column += part.width();
    }
    Cow::Owned(expanded)
}

pub fn patch(line: &str, columns: usize) -> Vec<Row> {
    let tag = if line.starts_with('+') && !line.starts_with("+++ ") {
        ChangeTag::Insert
    } else if line.starts_with('-') && !line.starts_with("--- ") {
        ChangeTag::Delete
    } else {
        ChangeTag::Equal
    };
    rows(tag, "", line, "", columns)
}

pub fn rows(tag: ChangeTag, gutter: &str, text: &str, path: &str, columns: usize) -> Vec<Row> {
    let text = expand_tabs(text);
    let gutter = if columns < 6 + gutter.len() {
        match tag {
            ChangeTag::Insert => "+ ",
            ChangeTag::Delete => "- ",
            ChangeTag::Equal => "",
        }
    } else {
        gutter
    };
    let gutter_width = gutter.len();
    let room = columns.saturating_sub(4 + gutter_width).max(2);
    let mut result = Vec::new();
    let mut syntax = Syntax::new(path, &text);
    let mut push = |code: &str, used: usize| {
        let mut body = String::new();
        let prefix = if result.is_empty() { gutter } else { "" };
        match tag {
            ChangeTag::Equal => {
                if !gutter.is_empty() {
                    write!(body, "{DIM}{prefix:<gutter_width$}{RESET}").unwrap();
                }
                syntax.paint(&mut body, code.len());
            }
            ChangeTag::Insert | ChangeTag::Delete => {
                let ink = if tag == ChangeTag::Insert {
                    "\x1b[38;5;194m"
                } else {
                    "\x1b[38;5;224m"
                };
                write!(body, "{prefix:<gutter_width$}{ink}{code}").unwrap();
            }
        }
        let padding = match tag {
            ChangeTag::Equal => Padding::Right(0),
            _ if code.is_ascii() => Padding::Right(room.saturating_sub(used)),
            _ => Padding::Under(room + gutter_width),
        };
        result.push(Row { tag, body, padding });
    };
    if text.len() <= room {
        push(&text, text.width());
    } else {
        let (mut start, mut used) = (0, 0);
        let mut boundary = None;
        for (pos, cluster) in text.grapheme_indices(true) {
            // Reserve enough room for terminals that display the parts of
            // a joined emoji separately. Always wrap the cluster as a unit.
            let width = if cluster.len() > 4 {
                cluster
                    .width()
                    .max(cluster.chars().filter_map(UnicodeWidthChar::width).sum())
            } else {
                cluster.width()
            };
            if used > 0 && used + width > room {
                // Prefer a nearby space, but never drop it or break a grapheme.
                let (end, cells) = boundary
                    .take()
                    .filter(|&(_, size)| used + width <= room + size)
                    .unwrap_or((pos, used));
                push(&text[start..end], cells);
                start = end;
                used -= cells;
            }
            used += width;
            if cluster == " " && used >= room.div_ceil(2) {
                boundary = Some((pos + 1, used));
            }
        }
        push(&text[start..], used);
    }
    result
}

// A lightweight lexer for nearby source lines. Unknown file types stay plain.
// No source or model text is ever interpreted as a terminal escape.
struct Syntax<'a> {
    rest: &'a str,
    hash_comments: Option<bool>,
    remaining: usize,
    color: u8,
}

impl<'a> Syntax<'a> {
    fn new(path: &str, text: &'a str) -> Self {
        let hash_comments = match path.rsplit('.').next().unwrap_or("") {
            "py" | "pyi" | "rb" | "sh" | "bash" | "zsh" | "toml" | "yaml" | "yml" => Some(true),
            "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts" | "json" | "go"
            | "c" | "h" | "cpp" | "hpp" | "swift" | "java" | "kt" | "cs" | "css" => Some(false),
            _ => None,
        };
        Self {
            rest: text,
            hash_comments,
            remaining: 0,
            color: 0,
        }
    }

    // Tokenize the original line once so quotes and comments keep their
    // color after wrapping without leaving a color active between rows.
    fn paint(&mut self, out: &mut String, mut bytes: usize) {
        while bytes > 0 {
            if self.remaining == 0 {
                (self.remaining, self.color) = match self.hash_comments {
                    Some(hash) => token(self.rest, hash),
                    None => (self.rest.len(), 0),
                };
            }
            let take = bytes.min(self.remaining);
            let (span, rest) = self.rest.split_at(take);
            if self.color == 0 {
                out.push_str(span);
            } else {
                write!(out, "\x1b[38;5;{}m{span}{RESET}", self.color).unwrap();
            }
            self.rest = rest;
            self.remaining -= take;
            bytes -= take;
        }
    }
}

fn token(code: &str, hash: bool) -> (usize, u8) {
    let first = code.chars().next().unwrap();
    if (hash && first == '#') || (!hash && code.starts_with("//")) {
        (code.len(), 248)
    } else if matches!(first, '\'' | '"' | '\x60') {
        let mut escaped = false;
        let mut end = code.len();
        for (i, ch) in code.char_indices().skip(1) {
            if ch == first && !escaped {
                end = i + 1;
                break;
            }
            escaped = ch == '\\' && !escaped;
        }
        (end, 186)
    } else if first.is_alphanumeric() || first == '_' {
        let end = code
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(code.len());
        let color = match &code[..end] {
            "import" | "export" | "from" | "as" | "return" | "if" | "else" | "elif" | "for"
            | "in" | "while" | "try" | "except" | "catch" | "throw" | "break" | "continue"
            | "async" | "await" | "match" | "use" | "pub" | "switch" | "case" | "default" => 204,
            "type" | "let" | "const" | "var" | "mut" | "fn" | "def" | "func" | "function"
            | "class" | "interface" | "struct" | "enum" | "impl" | "trait" | "new" => 81,
            "true" | "false" | "null" | "undefined" | "True" | "False" | "None" => 183,
            _ if first.is_ascii_digit() => 183,
            _ if code[end..].starts_with('(')
                || (first.is_uppercase() && code[..end].contains(char::is_lowercase)) =>
            {
                155
            }
            _ => 0,
        };
        (end, color)
    } else {
        (first.len_utf8(), 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(row: &Row) -> String {
        let mut text = String::new();
        let mut escape = false;
        for c in row.body.chars() {
            if c == '\x1b' {
                escape = true;
            } else if !escape {
                text.push(c);
            } else if c == 'm' {
                escape = false;
            }
        }
        assert!(!escape);
        text
    }

    #[test]
    fn changed_rows_fill_cells_without_losing_code() {
        let cases = [
            "",
            "        ",
            "\t界\treturn 🧑‍💻 + cafe\u{301}  ",
            &"x👩🏽‍💻e\u{301}🇺🇸界🦀".repeat(10),
            &"unbroken_identifier".repeat(16),
        ];
        for width in 12..=512 {
            for source in cases {
                for (tag, gutter, start) in [
                    (ChangeTag::Insert, "  9 + ", ADD),
                    (ChangeTag::Delete, "  9 - ", REMOVE),
                ] {
                    let mut recovered = String::new();
                    let code = expand_tabs(source);
                    let rows = rows(tag, gutter, source, "x.rs", width);
                    assert!(!rows.is_empty());
                    for (i, row) in rows.iter().enumerate() {
                        let text = plain(row);
                        let rendered = row.to_string();
                        assert!(
                            rendered.starts_with(&format!("  {start}"))
                                && rendered.ends_with(RESET)
                        );
                        let band_width = width - 4;
                        assert!(text.width() <= band_width);
                        match row.padding {
                            Padding::Right(n) => assert_eq!(text.width() + n, band_width),
                            Padding::Under(n) => {
                                assert_eq!(n, band_width);
                                assert!(
                                    rendered.starts_with(&format!("  {start}{:n$}\x1b[{n}D", ""))
                                );
                            }
                        }
                        assert!(text.starts_with(if i == 0 { gutter } else { "      " }));
                        recovered.push_str(&text[gutter.len()..]);
                        assert!(
                            recovered.len() == code.len()
                                || code
                                    .grapheme_indices(true)
                                    .any(|(j, _)| j == recovered.len())
                        );
                    }
                    assert_eq!(recovered, code);
                }
            }
        }
    }

    #[test]
    fn context_preserves_wrapped_strings_and_comments() {
        let original = r#"export const key = "a \"quoted\" value"; // return 42"#;
        let lines = rows(ChangeTag::Equal, "", original, "file.ts", 20);
        let output: String = lines.iter().map(|r| r.to_string()).collect();
        assert!(output.contains("\x1b[38;5;204mexport") && output.contains("\x1b[38;5;81mconst"));
        assert!(output.contains("\x1b[38;5;186m"));
        assert!(output.contains("\x1b[38;5;248m"));
        assert!(!output.contains("\x1b[38;5;204mreturn"));
        assert!(!output.contains("\x1b[48;"));
        let text: String = lines.iter().map(plain).collect();
        assert_eq!(text, original);
        assert_eq!(expand_tabs("界\ta\tb"), "界  a   b");
    }

    #[test]
    fn file_headers_are_not_changed_lines() {
        for line in ["--- a/file.rs", "+++ b/file.rs", "@@ -1 +1 @@", " context"] {
            assert!(patch(line, 32).iter().all(|r| r.tag == ChangeTag::Equal));
        }
        assert_eq!(patch("+", 32)[0].tag, ChangeTag::Insert);
        assert_eq!(patch("-", 32)[0].tag, ChangeTag::Delete);
    }
}

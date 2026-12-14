//! Human review is separate from the exact patch used for workers and pipes.
use super::{Change, Proposal};
use crate::{
    provider::clean,
    terminal::highlight::{self, GREEN, RED, Row},
};
use similar::{ChangeTag, TextDiff};
use std::time::Duration;
use totemcli::styled;

const DIM: &str = "\x1b[2m";
const RESET: &str = "\x1b[0m";

pub(crate) fn show_job_diff(preview: &str) {
    let color = styled();
    let columns = totemcli::columns();
    for line in preview.lines() {
        if color {
            for row in highlight::patch(line, columns) {
                println!("{row}");
            }
        } else {
            println!("{line}");
        }
    }
}

impl crate::verify::Check {
    pub fn show_output(&self, path: &str, interactive: bool) {
        if !interactive || self.guard_failed || self.output.trim().is_empty() {
            return;
        }
        let color = styled();
        let (result, paint) = if self.passed {
            ("PASS", GREEN)
        } else {
            ("FAIL", RED)
        };
        let (paint, reset) = if color { (paint, RESET) } else { ("", "") };
        println!("  {paint}{result}  {}{reset}", clean(path));
        let output = clean(&self.output);
        let lines = output.trim().lines();
        let skip = lines.clone().count().saturating_sub(8);
        if skip > 0 {
            println!("    │ … {skip} earlier lines");
        }
        for line in lines.skip(skip) {
            let mut chars = line.chars();
            let body: String = chars.by_ref().take(240).collect();
            let tail = if chars.next().is_some() { "…" } else { "" };
            println!("    │ {body}{tail}");
        }
    }
}

enum View {
    Applied,
    Full,
    Preview(usize),
}

impl Change {
    fn review(&self, view: View) -> bool {
        let diff = TextDiff::configure()
            .timeout(Duration::from_millis(45))
            .diff_lines(self.source.text.as_str(), self.revised.as_str());
        let (mut added, mut removed) = (0, 0);
        for line in diff.iter_all_changes() {
            match line.tag() {
                ChangeTag::Insert => added += 1,
                ChangeTag::Delete => removed += 1,
                ChangeTag::Equal => {}
            }
        }
        let filename = clean(&self.source.path);
        let color = if added == 0 { RED } else { GREEN };
        let status = match view {
            View::Applied => "Applied",
            _ if self.source.create => "New",
            _ => "Edit",
        };
        println!(
            "  {status}  {color}{filename}{RESET}  {GREEN}+{added}{RESET}  {RED}-{removed}{RESET}"
        );
        if matches!(view, View::Applied) {
            return false;
        }
        // Stream full reviews immediately. In an automatic preview keep only
        // the visible rows, dropping context before folding the middle.
        let mut rows: Vec<Row> = Vec::new();
        let mut folded = false;
        let mut skipped = 0;
        let mut emit = |row: Row| {
            let View::Preview(budget) = view else {
                println!("{row}");
                return;
            };
            if !folded && rows.len() == budget {
                folded = true;
                rows.retain(|r| r.tag != ChangeTag::Equal);
            }
            if folded && row.tag == ChangeTag::Equal {
                return;
            }
            if rows.len() == budget {
                rows.remove(budget.div_ceil(2));
                skipped += 1;
            }
            rows.push(row);
        };
        let columns = totemcli::columns();
        let width = (self
            .source
            .text
            .lines()
            .count()
            .max(self.revised.lines().count()))
        .to_string()
        .len()
        .max(3);
        for (i, group) in diff.grouped_ops(3).iter().enumerate() {
            if i > 0 {
                emit(Row::note(format!("{:>width$}  ···", "")));
            }
            for op in group {
                for line in diff.iter_changes(op) {
                    let sign = match line.tag() {
                        ChangeTag::Insert => '+',
                        ChangeTag::Delete => '-',
                        ChangeTag::Equal => ' ',
                    };
                    let number = line.new_index().or_else(|| line.old_index()).unwrap() + 1;
                    let text = clean(line.value().trim_end_matches(['\n', '\r']));
                    let gutter = format!("{number:>width$} {sign} ");
                    for row in highlight::rows(line.tag(), &gutter, &text, &filename, columns) {
                        emit(row);
                    }
                    if line.missing_newline() {
                        emit(Row::note(format!(
                            "{:>width$}   No newline at end of file",
                            ""
                        )));
                    }
                }
            }
        }
        let middle = rows.len().div_ceil(2);
        for (i, row) in rows.iter().enumerate() {
            if skipped > 0 && i == middle {
                println!("     {DIM}… {skipped} more changed lines{RESET}");
            }
            println!("{row}");
        }
        folded
    }

    pub(super) fn show(&self) {
        if styled() {
            println!();
            self.review(View::Full);
            println!();
        } else {
            print!("{}", self.preview());
        }
    }
}

impl Proposal {
    // Keep the workers and filenames visible on short terminals. Only this
    // automatic preview can fold. Explicit diff, pipes and review inputs stay full.
    pub fn show_review(&self) {
        let (_, rows) = totemcli::dimensions();
        if !styled() || rows == 0 {
            return self.show();
        }
        let files = self.changed().count().max(1);
        let budget = (rows.saturating_sub(14) / files).saturating_sub(1).max(2);
        let mut folded = false;
        println!();
        for file in self.changed() {
            folded |= file.review(View::Preview(budget));
        }
        if folded {
            println!("  {DIM}Preview · say “show the diff” for all lines{RESET}");
        }
        println!();
    }

    pub fn show(&self) {
        for file in self.changed() {
            file.show();
        }
    }

    pub fn show_applied(&self) {
        if styled() {
            for file in self.changed() {
                file.review(View::Applied);
            }
        }
    }
}

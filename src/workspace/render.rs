//! Human review is separate from the exact patch used for workers and pipes.
use super::{Change, Proposal};
use crate::provider::clean;
use similar::{ChangeTag, TextDiff};
use std::{fmt::Write, time::Duration};
use totemcli::styled;

const GREEN: &str = "\x1b[32m";
const RED: &str = "\x1b[31m";
const DIM: &str = "\x1b[2m";
const RESET: &str = "\x1b[0m";

pub(crate) fn show_job_diff(preview: &str) {
    for line in preview.lines() {
        let color = match line.as_bytes().first() {
            Some(b'+') => GREEN,
            Some(b'-') => RED,
            _ => DIM,
        };
        if styled() {
            println!("  {color}{line}{RESET}");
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

impl Change {
    fn review(&self, summary: bool) -> String {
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
        let status = match (summary, self.source.create) {
            (true, _) => "Applied",
            (false, true) => "New",
            _ => "Edit",
        };
        let mut out = format!(
            "  {status}  {color}{filename}{RESET}  {GREEN}+{added}{RESET}  {RED}-{removed}{RESET}\n"
        );
        if summary {
            return out;
        }
        let width = (self
            .source
            .text
            .lines()
            .count()
            .max(self.revised.lines().count()))
        .to_string()
        .len()
        .max(3);
        for (i, group) in diff.grouped_ops(2).iter().enumerate() {
            if i > 0 {
                writeln!(out, "  {DIM}{:>width$}  ···{RESET}", "").unwrap();
            }
            for op in group {
                for line in diff.iter_changes(op) {
                    let (color, sign) = match line.tag() {
                        ChangeTag::Insert => (GREEN, '+'),
                        ChangeTag::Delete => (RED, '-'),
                        ChangeTag::Equal => (DIM, '│'),
                    };
                    let number = line.new_index().or_else(|| line.old_index()).unwrap() + 1;
                    let text = clean(line.value().trim_end_matches(['\n', '\r']));
                    writeln!(out, "  {color}{number:>width$}  {sign} {text}{RESET}").unwrap();
                    if line.missing_newline() {
                        writeln!(
                            out,
                            "  {DIM}{:>width$}    No newline at end of file{RESET}",
                            ""
                        )
                        .unwrap();
                    }
                }
            }
        }
        out
    }

    pub(super) fn show(&self) {
        if styled() {
            println!("\n{}", self.review(false));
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
            let diff = file.review(false);
            let mut lines = diff.lines();
            println!("{}", lines.next().unwrap_or_default());
            if lines.clone().count() <= budget {
                for line in lines {
                    println!("{line}");
                }
                continue;
            }
            folded = true;
            let changed: Vec<_> = lines.filter(|l| !l.starts_with("  \x1b[2m")).collect();
            let head = budget.div_ceil(2).min(changed.len());
            let tail = head.max(changed.len().saturating_sub(budget / 2));
            for line in &changed[..head] {
                println!("{line}");
            }
            if tail > head {
                println!("     {DIM}… {} more changed lines{RESET}", tail - head);
            }
            for line in &changed[tail..] {
                println!("{line}");
            }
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
                print!("{}", file.review(true));
            }
        }
    }
}

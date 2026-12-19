#!/usr/bin/env python3
"""Check commit messages and pull request titles.

Standard library only. Usage:

    check-commit-message.py FILE            message file, as passed to a commit-msg hook ("-" reads stdin)
    check-commit-message.py --title TEXT    a pull request title (subject rules only)
    check-commit-message.py --range SPEC    every commit `git log SPEC` lists, e.g. origin/main..HEAD

Add --warn-only to report problems without failing. Add --allow-fixup to accept fixup!/squash!/amend! subjects, which
the commit-msg hook does so that `git commit --fixup` keeps working. Exit status: 0 ok, 1 problems found, 2 usage or git error.

The rules are deliberately small. There are no line-length limits. See "Commit messages" in CONTRIBUTING.md.
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
from typing import NamedTuple

TYPES = ("feat", "fix", "docs", "style", "refactor", "perf", "test", "build", "ci", "chore", "revert")
PREFIX = re.compile(r"^(?:%s)(?:\([^()\s][^()]*\))?!?: (?=\S)" % "|".join(TYPES), re.IGNORECASE)
FIXUP = re.compile(r"^(?:fixup|squash|amend)!", re.IGNORECASE)
MERGE = re.compile(r"^Merge (?:branch(?:es)?|remote-tracking branch(?:es)?|tag|commit|pull request|refs/)")
SCISSORS = re.compile(r"^# -+ >8 -+$")
# Words that say nothing on their own. A subject made only of these is rejected.
VAGUE = frozenset(
    "a an the and or some more other various misc stuff things thing minor small tiny quick "
    "wip tmp temp todo asdf test tests change changes changed update updates updated "
    "fix fixes fixed work progress cleanup tweak tweaks edit edits".split()
)
# A closing quote, bracket or backtick is fine: Revert "Add x", Fix parser (#12), Rename `a` to `b`.
BAD_ENDINGS = ".,;:!?\u2026"
MIN_WORDS = 3
HELP = (
    "Subjects need a capital letter or a type prefix (fix:, feat(cli):), at least three words, "
    "no trailing punctuation, and a blank line before any body. See CONTRIBUTING.md#commit-messages."
)


class Problem(NamedTuple):
    label: str  # "abc1234", "pull request title" or a file name
    subject: str
    reasons: list[str]


def check_subject(subject: str, allow_fixup: bool = False) -> list[str]:
    """Return what is wrong with one subject line. An empty list means it passes."""
    subject = subject.rstrip()
    if not subject.strip():
        return ["subject is empty"]
    if FIXUP.match(subject):
        if allow_fixup:
            return []
        return ["fixup!/squash!/amend! commits must be folded in with `git rebase -i --autosquash`"]
    prefix = PREFIX.match(subject)
    description = subject[prefix.end():] if prefix else subject
    reasons = []
    tokens = [t for t in description.split() if any(c.isalnum() for c in t)]
    if len(tokens) < MIN_WORDS:
        reasons.append(f"subject has {len(tokens)} word(s); describe the change in at least {MIN_WORDS}")
    elif all(re.sub(r"[^a-z]", "", t.lower()) in VAGUE for t in tokens):
        reasons.append("subject is too vague; say what changed and where")
    if not prefix and not subject[0].isupper():
        reasons.append("subject must start with a capital letter or a type prefix such as `fix:`")
    if subject[-1] in BAD_ENDINGS:
        reasons.append(f"subject must not end with {subject[-1]!r}")
    return reasons


def clean_message(text: str) -> list[str]:
    """Drop git's comment lines, anything after the scissors line and leading blank lines."""
    lines = []
    for line in text.splitlines():
        if SCISSORS.match(line):
            break
        if not line.startswith("#"):
            lines.append(line)
    while lines and not lines[0].strip():
        lines.pop(0)
    return lines


def check_message(text: str, title_only: bool = False, allow_fixup: bool = False) -> tuple[str, list[str]]:
    """Return (subject, reasons). Merge commits pass without checks."""
    lines = clean_message(text)
    subject = lines[0] if lines else ""
    if MERGE.match(subject):
        return subject, []
    reasons = check_subject(subject, allow_fixup)
    if not title_only and len(lines) > 1 and lines[1].strip():
        reasons.append("second line must be blank; separate the subject from the body")
    return subject, reasons


def is_dependabot(name: str, email: str) -> bool:
    return name.lower() == "dependabot[bot]" or "dependabot[bot]" in email.lower()


def commits_in(spec: str) -> list[tuple[str, str, str, list[str], str]]:
    """Return (sha, name, email, parents, message) for each commit `git log SPEC` lists."""
    if spec.startswith("-"):
        raise ValueError(f"not a revision range: {spec}")
    fmt = "--format=%H%x1f%an%x1f%ae%x1f%P%x1f%B%x1e"
    done = subprocess.run(
        ["git", "log", fmt, spec], capture_output=True, text=True, encoding="utf-8", errors="replace"
    )
    if done.returncode:
        raise ValueError(done.stderr.strip() or f"git log failed for {spec}")
    commits = []
    for record in done.stdout.split("\x1e"):
        record = record.lstrip("\n")
        if record:
            sha, name, email, parents, message = record.split("\x1f", 4)
            commits.append((sha, name, email, parents.split(), message))
    return commits


def annotation(level: str, text: str) -> str:
    """A GitHub Actions workflow command. Escape so a title cannot inject another command."""
    text = text.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
    return f"::{level} title=Commit message::{text}"


def report(problems: list[Problem], level: str) -> None:
    actions = os.environ.get("GITHUB_ACTIONS") == "true"
    for label, subject, reasons in problems:
        for reason in reasons:
            text = f'{label} "{subject}": {reason}'
            print(annotation(level, text) if actions else f"{level}: {text}")
    if problems:
        print(HELP)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Check commit messages and pull request titles.")
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("file", nargs="?", help='commit message file, or "-" for stdin')
    source.add_argument("--title", help="a pull request title")
    source.add_argument("--range", dest="spec", help="revisions to check, as git log takes them")
    parser.add_argument("--warn-only", action="store_true", help="report problems but exit 0")
    parser.add_argument("--allow-fixup", action="store_true", help="accept fixup!/squash!/amend! subjects")
    args = parser.parse_args(argv)

    problems: list[Problem] = []
    if args.title is not None:
        subject, reasons = check_message(args.title, title_only=True, allow_fixup=args.allow_fixup)
        if reasons:
            problems.append(Problem("pull request title", subject, reasons))
    elif args.file is not None:
        try:
            text = sys.stdin.read() if args.file == "-" else open(args.file, encoding="utf-8", errors="replace").read()
        except OSError as error:
            print(f"error: {error}", file=sys.stderr)
            return 2
        subject, reasons = check_message(text, allow_fixup=args.allow_fixup)
        if reasons:
            problems.append(Problem("commit message", subject, reasons))
    else:
        try:
            commits = commits_in(args.spec)
        except ValueError as error:
            print(f"error: {error}", file=sys.stderr)
            return 2
        for sha, name, email, parents, message in commits:
            if len(parents) > 1 or is_dependabot(name, email):
                continue
            subject, reasons = check_message(message, allow_fixup=args.allow_fixup)
            if reasons:
                problems.append(Problem(sha[:7], subject, reasons))
        print(f"Checked {len(commits)} commit(s) in {args.spec}.")

    report(problems, "warning" if args.warn_only else "error")
    return 1 if problems and not args.warn_only else 0


if __name__ == "__main__":
    sys.exit(main())

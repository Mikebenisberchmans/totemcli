"""Use only Python's standard library. Tests scripts/check-commit-message.py, including range mode in a temporary repository."""

import importlib.util
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "check-commit-message.py"
spec = importlib.util.spec_from_file_location("check_commit_message", SCRIPT)
checker = importlib.util.module_from_spec(spec)
sys.modules["check_commit_message"] = checker
spec.loader.exec_module(checker)


# CI sets GITHUB_ACTIONS=true, which switches the script to workflow annotations. Tests opt in explicitly.
PLAIN_ENV = {key: value for key, value in os.environ.items() if key != "GITHUB_ACTIONS"}


def run(*args, stdin=None, env=None):
    return subprocess.run(
        [sys.executable, "-I", str(SCRIPT), *args], input=stdin, capture_output=True, text=True, env=env or PLAIN_ENV
    )


class Subjects(unittest.TestCase):
    def test_accepts_clear_subjects(self):
        for subject in [
            "Add terminal resize handling",
            "fix: handle empty input",
            "feat(cli)!: drop the legacy flag",
            'Revert "Add terminal resize handling"',
            "Fix parser crash on empty input (#123)",
            "Rename `foo` to `bar` in the router",
            "Bump serde from 1.0.1 to 1.0.2",
            "Add " + "very " * 40 + "long subject",  # no length limit
        ]:
            with self.subTest(subject=subject):
                self.assertEqual(checker.check_subject(subject), [])

    def test_rejects_vague_or_short_subjects(self):
        for subject in ["wip", "Fix", "update stuff", "Update stuff", "Fix stuff", "Fix some stuff", "Fix typo", "fix: wip", "fix: update stuff", ""]:
            with self.subTest(subject=subject):
                self.assertTrue(checker.check_subject(subject))

    def test_rejects_autosquash_commits(self):
        for subject in ["fixup! Add the thing now", "squash! Add the thing now", "amend! Add the thing now"]:
            with self.subTest(subject=subject):
                self.assertIn("autosquash", checker.check_subject(subject)[0])

    def test_allow_fixup_accepts_autosquash_commits(self):
        self.assertEqual(checker.check_subject("fixup! Add the thing now", allow_fixup=True), [])
        self.assertTrue(checker.check_subject("wip", allow_fixup=True), "other rules still apply")

    def test_requires_capital_or_type_prefix(self):
        self.assertTrue(checker.check_subject("add terminal resize handling"))
        self.assertEqual(checker.check_subject("docs: add terminal resize notes"), [])
        self.assertTrue(checker.check_subject("fix: "), "a prefix alone is not a subject")

    def test_rejects_trailing_punctuation_but_allows_closers(self):
        for ending in ".,;:!?\u2026":
            with self.subTest(ending=ending):
                self.assertTrue(checker.check_subject(f"Add terminal resize handling{ending}"))
        for ending in [")", '"', "'", "`"]:
            with self.subTest(ending=ending):
                self.assertEqual(checker.check_subject(f"Add terminal resize handling{ending}"), [])


class Messages(unittest.TestCase):
    def reasons(self, text, **kwargs):
        return checker.check_message(text, **kwargs)[1]

    def test_body_needs_a_blank_line(self):
        self.assertEqual(self.reasons("Add terminal resize handling\n\nWhy it matters.\n"), [])
        self.assertTrue(self.reasons("Add terminal resize handling\nWhy it matters.\n"))

    def test_no_line_length_limits(self):
        self.assertEqual(self.reasons("Add terminal resize handling\n\n" + "word " * 200 + "\n"), [])

    def test_ignores_git_comments_and_scissors(self):
        text = "Add terminal resize handling\n\n# Please enter the commit message\n# ------------------------ >8 ------------------------\ndiff --git a b\n"
        self.assertEqual(self.reasons(text), [])
        self.assertTrue(self.reasons("# comment\n\nwip\n"))
        self.assertTrue(self.reasons("# only comments\n"))

    def test_skips_merge_commits(self):
        for subject in ["Merge branch 'side' into main", "Merge pull request #4 from a/b", "Merge remote-tracking branch 'origin/main'"]:
            with self.subTest(subject=subject):
                self.assertEqual(self.reasons(subject), [])
        self.assertTrue(self.reasons("Merge stuff"), "an ordinary subject that starts with Merge is still checked")

    def test_title_mode_ignores_the_body_rule(self):
        self.assertEqual(self.reasons("Add terminal resize handling\nextra", title_only=True), [])


class CommandLine(unittest.TestCase):
    def test_file_and_stdin(self):
        with tempfile.TemporaryDirectory() as tmp:
            good, bad = Path(tmp, "good"), Path(tmp, "bad")
            good.write_text("Add terminal resize handling\n\nBody.\n")
            bad.write_text("wip\n")
            self.assertEqual(run(str(good)).returncode, 0)
            done = run(str(bad))
            self.assertEqual(done.returncode, 1)
            self.assertIn("CONTRIBUTING.md#commit-messages", done.stdout)
            self.assertEqual(run("-", stdin="Add terminal resize handling\n").returncode, 0)
            self.assertEqual(run("-", stdin="wip\n").returncode, 1)
            self.assertEqual(run("-", stdin="fixup! Add the thing now\n").returncode, 1)
            self.assertEqual(run("-", "--allow-fixup", stdin="fixup! Add the thing now\n").returncode, 0)
            self.assertEqual(run(str(Path(tmp, "missing"))).returncode, 2)

    def test_title(self):
        self.assertEqual(run("--title", "Add terminal resize handling").returncode, 0)
        self.assertEqual(run("--title", "update stuff").returncode, 1)
        self.assertEqual(run("--title", "update stuff", "--warn-only").returncode, 0)

    def test_github_annotations_cannot_be_injected(self):
        env = {**PLAIN_ENV, "GITHUB_ACTIONS": "true"}
        done = run("--title", "wip\n::error::forged", env=env)
        self.assertEqual(done.returncode, 1)
        for line in done.stdout.splitlines():
            self.assertTrue(line.startswith("::error title=") or not line.startswith("::"), line)


@unittest.skipUnless(shutil.which("git"), "git is required")
class Range(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.env = {
            **PLAIN_ENV,
            "HOME": self.tmp.name,
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_AUTHOR_NAME": "A Person",
            "GIT_AUTHOR_EMAIL": "a@example.com",
            "GIT_COMMITTER_NAME": "A Person",
            "GIT_COMMITTER_EMAIL": "a@example.com",
        }
        self.repo = Path(self.tmp.name, "repo")
        self.repo.mkdir()
        self.git("init", "-q", "-b", "main")
        self.git("config", "commit.gpgsign", "false")

    def git(self, *args, env=None):
        done = subprocess.run(["git", *args], cwd=self.repo, env=env or self.env, capture_output=True, text=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        return done.stdout.strip()

    def commit(self, message, **env):
        self.git("commit", "-q", "--allow-empty", "-m", message, env={**self.env, **env})
        return self.git("rev-parse", "HEAD")

    def check(self, *args):
        return subprocess.run(
            [sys.executable, "-I", str(SCRIPT), *args], cwd=self.repo, env=self.env, capture_output=True, text=True
        )

    def test_range(self):
        base = self.commit("Add the first commit here")
        self.commit("Add terminal resize handling")
        bad = self.commit("update stuff")
        self.git("switch", "-q", "-c", "side")
        self.commit("Add a side branch change")
        self.git("switch", "-q", "main")
        self.commit("Add a main branch change")
        self.git("merge", "-q", "--no-ff", "-m", "oops not a good merge subject", "side")
        self.commit(
            "Bump something from 1 to 2.",
            GIT_AUTHOR_NAME="dependabot[bot]",
            GIT_AUTHOR_EMAIL="49699333+dependabot[bot]@users.noreply.github.com",
        )
        done = self.check("--range", f"{base}..HEAD")
        self.assertEqual(done.returncode, 1, done.stdout)
        self.assertIn(bad[:7], done.stdout)
        self.assertIn("Checked 6 commit(s)", done.stdout)
        self.assertEqual(done.stdout.count("error:"), 2, done.stdout)  # two reasons, both for the one bad commit
        self.assertNotIn("not a good merge subject", done.stdout)
        self.assertNotIn("Bump something", done.stdout)
        warned = self.check("--range", f"{base}..HEAD", "--warn-only")
        self.assertEqual(warned.returncode, 0)
        self.assertIn("warning:", warned.stdout)

    def test_clean_range_and_errors(self):
        base = self.commit("Add the first commit here")
        self.commit("Fix parser crash on empty input")
        self.assertEqual(self.check("--range", f"{base}..HEAD").returncode, 0)
        self.assertEqual(self.check("--range", "HEAD..HEAD").returncode, 0)
        self.assertEqual(self.check("--range", "no-such-ref..HEAD").returncode, 2)
        self.assertEqual(self.check("--range", "--all").returncode, 2)


if __name__ == "__main__":
    unittest.main()

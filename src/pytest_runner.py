"""Explicit, isolated pytest entry point. No repository config or plugin discovery."""

import os
import sys
import sysconfig


def setup_error(message):
    print(message, file=sys.stderr)
    raise SystemExit(78)


# Add only this interpreter's own packages. Do not execute .pth files.
sys.path.append(sysconfig.get_path("purelib"))
try:
    import pytest
except ImportError:
    setup_error(
        "Use a Python installation with pytest on PATH, or select --test for plain assertions."
    )

entry = sys.argv[1]
marker = sys.stdin.buffer.read(32).decode("ascii")
if len(marker) != 32:
    setup_error("Incomplete check channel.")
sys.path[:0] = [os.getcwd(), os.path.dirname(entry)]


class Evidence:
    passed = 0
    missing = False
    setup_failed = False

    def pytest_runtest_logreport(self, report):
        if report.when != "call" and report.failed:
            self.setup_failed = True
        if report.when == "call" and report.passed:
            self.passed += 1
        if report.failed and "ModuleNotFoundError:" in str(report.longrepr):
            self.missing = True

    def pytest_collectreport(self, report):
        if report.failed and "ModuleNotFoundError:" in str(report.longrepr):
            self.missing = True


audit = Evidence()
status = pytest.main(
    [
        "-q",
        "-s",
        "-c",
        os.path.join(os.getcwd(), ".build", "empty.ini"),
        "--noconftest",
        "--tb=short",
        "--color=no",
        "-p",
        "no:cacheprovider",
        entry,
    ],
    plugins=[audit],
)
if audit.missing:
    setup_error(
        "Missing pytest dependency. Check the selected Python installation and --with files."
    )
if audit.setup_failed:
    setup_error(
        "The pytest fixture or teardown failed. Project plugins and conftest are disabled."
    )
if status == pytest.ExitCode.NO_TESTS_COLLECTED or (status == 0 and not audit.passed):
    setup_error("No active pytest cases passed.")
if status:
    raise SystemExit(int(status))
sys.stdout.flush()
os.write(1, f"{marker} 0 {audit.passed} 0".encode())

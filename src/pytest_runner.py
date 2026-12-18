"""Explicit, isolated pytest entry point. No repository config or plugin discovery.

The completion marker lives only in a local of _main, never in a module global.
An audit hook refuses native calls, gc scans, tracing, further audit hooks and
fresh signal modules. pytest needs frame access for its reports, so frames stay
available here: a pytest pass is weaker evidence than a plain --test pass.
"""


def _main():
    import _imp
    import _signal
    import builtins
    import os
    import signal
    import sys
    import sysconfig

    globals().pop("_main", None)

    write, exit_now, read, audit = os.write, os._exit, os.read, sys.audit
    stdout, stderr = sys.stdout, sys.stderr
    len_, str_ = builtins.len, builtins.str
    RuntimeError_, ImportError_ = builtins.RuntimeError, builtins.ImportError
    PermissionError_ = builtins.PermissionError

    def setup_error(message):
        stdout.flush()
        stderr.flush()
        write(2, (message + "\n").encode())
        exit_now(78)

    BUILTIN = "totemcli.check.builtin"
    create_builtin = _imp.create_builtin
    refused = frozenset(
        {
            "sys._current_frames",
            "sys.settrace",
            "sys.setprofile",
            "sys.addaudithook",
            "gc.get_objects",
            "gc.get_referrers",
            "gc.get_referents",
        }
    )
    native = frozenset(
        {
            "ctypes",
            "_ctypes",
            "cffi",
            "_cffi_backend",
            "_interpreters",
            "_xxsubinterpreters",
            "_interpqueues",
            "_interpchannels",
        }
    )

    def hook(event, args):
        if event == BUILTIN:
            spec, box = args
            if spec.name == "_signal":
                raise ImportError_("_signal is disabled during TotemCLI checks.")
            box.append(create_builtin(spec))
            return
        if event in refused or event.startswith("sys.monitoring") or event.startswith("ctypes."):
            raise RuntimeError_(f"{event} is disabled during TotemCLI checks.")
        if event == "import":
            root = args[0].partition(".")[0]
            if root in native or root.startswith("_test"):
                raise ImportError_(f"{root} is disabled during TotemCLI checks.")

    # Add only this interpreter's own packages. Do not execute .pth files.
    sys.path.append(sysconfig.get_path("purelib"))
    try:
        import pytest
    except ImportError:
        setup_error(
            "Use a Python installation with pytest on PATH, or select --test for plain assertions."
        )
    exit_codes = pytest.ExitCode
    run = pytest.main

    sys.addaudithook(hook)
    del hook

    def refuse_signal(*args, **kwargs):
        raise PermissionError_("Signal handlers are disabled during TotemCLI checks.")

    def guarded_builtin(spec):
        box = []
        audit(BUILTIN, spec, box)
        return box[0]

    signal.signal = refuse_signal
    _signal.signal = refuse_signal
    _imp.create_builtin = guarded_builtin

    entry = sys.argv[1]
    challenge = b""
    while len_(challenge) < 32:
        chunk = read(0, 32 - len_(challenge))
        if not chunk:
            break
        challenge += chunk
    if len_(challenge) != 32:
        setup_error("Incomplete check channel.")
    marker = challenge.decode("ascii")
    del challenge, chunk
    sys.path[:0] = [os.getcwd(), os.path.dirname(entry)]

    # Outcomes only accumulate; the plugin holds no reference to the marker.
    seen = {"passed": 0, "missing": False, "setup_failed": False}

    class Evidence:
        def pytest_runtest_logreport(self, report):
            if report.when != "call" and report.failed:
                seen["setup_failed"] = True
            if report.when == "call" and report.passed:
                seen["passed"] += 1
            if report.failed and "ModuleNotFoundError:" in str_(report.longrepr):
                seen["missing"] = True

        def pytest_collectreport(self, report):
            if report.failed and "ModuleNotFoundError:" in str_(report.longrepr):
                seen["missing"] = True

    status = run(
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
        plugins=[Evidence()],
    )
    passed = seen["passed"]
    if seen["missing"]:
        setup_error(
            "Missing pytest dependency. Check the selected Python installation and --with files."
        )
    if seen["setup_failed"]:
        setup_error(
            "The pytest fixture or teardown failed. Project plugins and conftest are disabled."
        )
    if status == exit_codes.NO_TESTS_COLLECTED or (status == 0 and not passed):
        setup_error("No active pytest cases passed.")
    if status:
        stdout.flush()
        stderr.flush()
        exit_now(int(status))
    stdout.flush()
    stderr.flush()
    write(1, f"{marker} 0 {passed} 0".encode())
    exit_now(0)


_main()

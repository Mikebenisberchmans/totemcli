"""Trusted runner embedded in TotemCLI. Executes only in the verifier sandbox.

Checked project code runs in this interpreter, so it can reach anything the
runner leaves reachable. The completion marker therefore lives only in a local
of _main. An audit hook, installed before any project code loads, refuses the
introspection needed to reach that local (frames, tracing, gc, native calls,
further audit hooks) and records test-function execution only when the genuine
compiled function reports it. The verdict uses references taken before project
code runs, and the runner executes unittest suites itself.

Limit: code in the same process can still patch the test framework and restore
it before the next checkpoint. A pass is strong evidence, not a proof.
"""


def _main():
    import ast
    import builtins
    import os
    import sys
    import types
    import unittest

    import _imp
    import _signal
    import signal

    globals().pop("_main", None)

    # References taken before project code can rebind builtins or modules.
    len_, any_, isinstance_, issubclass_ = (
        builtins.len,
        builtins.any,
        builtins.isinstance,
        builtins.issubclass,
    )
    getattr_, hasattr_, id_, type_ = builtins.getattr, builtins.hasattr, builtins.id, builtins.type
    set_, dict_, list_, frozenset_ = builtins.set, builtins.dict, builtins.list, builtins.frozenset
    vars_, dir_, range_, str_, object_ = builtins.vars, builtins.dir, builtins.range, builtins.str, builtins.object
    Exit, ValueError_, RuntimeError_ = builtins.SystemExit, builtins.ValueError, builtins.RuntimeError
    AttributeError_, ImportError_ = builtins.AttributeError, builtins.ImportError
    PermissionError_, Exception_ = builtins.PermissionError, builtins.Exception
    with_traceback = builtins.BaseException.with_traceback
    ModuleNotFoundError_, SyntaxError_ = builtins.ModuleNotFoundError, builtins.SyntaxError
    write, exit_now, read = os.write, os._exit, os.read
    getframe, audit, add_hook = sys._getframe, sys.audit, sys.addaudithook
    excepthook, stdout, stderr = sys.__excepthook__, sys.stdout, sys.stderr
    FunctionType, ModuleType = types.FunctionType, types.ModuleType
    TestCase, TestSuite, TestResult = unittest.TestCase, unittest.TestSuite, unittest.TestResult
    loader = unittest.TestLoader()
    load_case = loader.loadTestsFromTestCase
    run_suite = TestSuite.run

    def fail(message, code):
        stdout.flush()
        stderr.flush()
        write(2, (message + "\n").encode())
        exit_now(code)

    def setup_error(message):
        fail(message, 78)

    def missing(error):
        setup_error(
            f"ModuleNotFoundError: {error}. Attach a local dependency with /with PATH or --with PATH. "
            "The isolated Python runner excludes site packages."
        )

    # ---- Audit hook -------------------------------------------------------
    EVENT = "totemcli.check.called"
    RESULT = "totemcli.check.result"
    BUILTIN = "totemcli.check.builtin"
    create_builtin = _imp.create_builtin
    frame_attrs = frozenset_({"tb_frame", "gi_frame", "cr_frame", "ag_frame"})
    refused = frozenset_(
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
    native = frozenset_(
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
    state = {
        "inside": False,
        "codes": {},
        "module": None,
        "note": None,
        "start": None,
        "run": TestCase.run.__code__,
        "tampered": False,
    }
    called, started = set_(), set_()
    # Outcomes only accumulate. Project code can add a failure, never remove one.
    failures, skipped, irregular = [], [], []

    def hook(event, args):
        if event == "sys._getframe":
            if state["inside"]:
                return
            raise ValueError_("Frame access is disabled during TotemCLI checks.")
        if event == EVENT:
            state["inside"] = True
            try:
                note, caller = getframe(1), getframe(2)
                name = args[0] if args else None
                if (
                    note.f_code is state["note"]
                    and caller.f_code is state["codes"].get(name)
                    and caller.f_globals is state["module"]
                ):
                    called.add(name)
                else:
                    state["tampered"] = True
            finally:
                state["inside"] = False
            return
        if event == RESULT:
            kind = args[0]
            if kind == "start":
                state["inside"] = True
                try:
                    if getframe(1).f_code is state["start"] and getframe(2).f_code is state["run"]:
                        started.add(args[1])
                    else:
                        state["tampered"] = True
                finally:
                    state["inside"] = False
            elif kind == "fail":
                failures.append(args[1])
            elif kind == "skip":
                skipped.append(args[1])
            else:
                irregular.append(args[1])
            return
        if event == BUILTIN:
            # A fresh _signal module would allow a handler that receives frames.
            spec, box = args
            if spec.name == "_signal":
                raise ImportError_("_signal is disabled during TotemCLI checks.")
            box.append(create_builtin(spec))
            return
        if event in refused or event.startswith("sys.monitoring") or event.startswith("ctypes."):
            raise RuntimeError_(f"{event} is disabled during TotemCLI checks.")
        if event == "object.__getattr__" and args[1] in frame_attrs:
            raise AttributeError_(f"{args[1]} is disabled during TotemCLI checks.")
        if event == "object.__setattr__" and args[1] == "__code__":
            raise RuntimeError_("Replacing function code is disabled during TotemCLI checks.")
        if event == "import":
            root = args[0].partition(".")[0]
            if root in native or root.startswith("_test"):
                raise ImportError_(f"{root} is disabled during TotemCLI checks.")

    add_hook(hook)
    del hook

    def refuse_signal(*args, **kwargs):
        raise PermissionError_("Signal handlers are disabled during TotemCLI checks.")

    signal.signal = refuse_signal
    _signal.signal = refuse_signal

    def guarded_builtin(spec):
        box = []
        audit(BUILTIN, spec, box)
        return box[0]

    _imp.create_builtin = guarded_builtin

    # ---- Challenge --------------------------------------------------------
    # Read directly from the descriptor so no buffered copy remains.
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

    sys.argv = sys.argv[1:]
    entry = sys.argv[0]
    with open(entry, "rb") as check_file:
        source = check_file.read()
    try:
        tree = ast.parse(source, filename=entry)
    except SyntaxError_ as error:
        setup_error(f"Fix the test syntax on line {error.lineno} before retrying.")

    # Count checks that actually ran. Definitions, log statements, empty loops
    # and assertions in unreachable branches provide no evidence.
    assertions = [0]

    def passed():
        assertions[0] += 1

    def note(name):
        audit(EVENT, name)

    state["note"] = note.__code__

    class Count(ast.NodeTransformer):
        def visit_Assert(self, node):
            return [node, ast.copy_location(ast.parse("__tc_passed__()").body[0], node)]

    functions = []
    case_methods = {}
    for node in tree.body:
        if isinstance_(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name.startswith(
            "test_"
        ):
            if node.name in functions or isinstance_(node, ast.AsyncFunctionDef):
                setup_error("Use unique synchronous test functions or unittest.TestCase.")
            functions.append(node.name)
            record = ast.parse(f"__tc_called__({node.name!r})").body[0]
            node.body.insert(0, ast.copy_location(record, node))
        elif isinstance_(node, ast.ClassDef):
            names = [
                item.name
                for item in node.body
                if isinstance_(item, (ast.FunctionDef, ast.AsyncFunctionDef))
                and item.name.startswith(loader.testMethodPrefix)
            ]
            if names:
                if node.name in case_methods:
                    setup_error("Use unique test class names.")
                case_methods[node.name] = names

    try:
        code = compile(Count().visit(tree), entry, "exec")
    except SyntaxError_ as error:
        setup_error(f"Fix the test syntax on line {error.lineno} before retrying.")

    # Every code object compiled from the test file. Project code cannot add to it.
    genuine = set_()
    keep = []
    pending = [code]
    while pending:
        item = pending.pop()
        keep.append(item)
        genuine.add(id_(item))
        pending.extend(c for c in item.co_consts if isinstance_(c, types.CodeType))
    top = {c.co_name: c for c in code.co_consts if isinstance_(c, types.CodeType)}
    state["codes"] = {name: top.get(name) for name in functions}

    def unwrap(fn):
        for _ in range_(8):
            if isinstance_(fn, FunctionType):
                return fn
            fn = getattr_(fn, "__wrapped__", None)
        return None

    def own(fn, name, scope):
        fn = unwrap(fn)
        return (
            fn is not None
            and id_(fn.__code__) in genuine
            and fn.__code__.co_name == name
            and fn.__globals__ is scope
        )

    module = ModuleType("__main__")
    module.__file__ = entry
    module.__tc_passed__ = passed
    module.__tc_called__ = note
    scope = module.__dict__
    state["module"] = scope
    sys.modules["__main__"] = module
    sys.path[:0] = [os.getcwd(), os.path.dirname(entry)]

    main_called = [False]

    def main_stub(*args, **kwargs):
        # TotemCLI runs the module's TestCase classes itself, once, after loading.
        main_called[0] = True

    unittest.main = main_stub

    # Framework state that a patched check could use to hide failures.
    if b"IsolatedAsyncioTestCase" in source:
        # Load the lazy async case before the snapshot, not inside a test.
        unittest.IsolatedAsyncioTestCase
    modules = [
        (name, mod)
        for name, mod in list_(sys.modules.items())
        if name == "unittest" or name.startswith("unittest.")
    ]
    framework_types = [
        value
        for _, mod in modules
        for value in list_(vars_(mod).values())
        if isinstance_(value, type_) and value.__module__.startswith("unittest")
    ]
    known = set_(id_(t) for t in framework_types) | {id_(object_)}

    def framework():
        snapshot = {}
        for name, mod in modules:
            snapshot[name] = dict_(vars_(mod))
        for index, cls in enumerate(framework_types):
            snapshot[index] = dict_(vars_(cls))
        return snapshot

    def same(left, right):
        if left.keys() != right.keys():
            return False
        for key, value in left.items():
            other = right[key]
            if isinstance_(value, dict_):
                if not isinstance_(other, dict_) or value.keys() != other.keys():
                    return False
                if any_(value[k] is not other[k] for k in value):
                    return False
            elif value is not other:
                return False
        return True

    pristine = framework()
    # TestCase behaviour an imported base class must not replace. Lifecycle
    # hooks and new helpers stay allowed; class bookkeeping dunders are ignored.
    protected = frozenset_(
        name
        for name in dir_(TestCase)
        if (not name.startswith("__") or name == "__call__")
        and name
        not in {
            "setUp",
            "tearDown",
            "setUpClass",
            "tearDownClass",
            "shortDescription",
            "maxDiff",
            "longMessage",
        }
    ) | {"__getattribute__", "__getattr__", "__init_subclass__"}

    try:
        exec(code, scope)
        for name in functions:
            fn = scope.get(name)
            if not own(fn, name, scope) or not isinstance_(fn, FunctionType):
                setup_error(f"The definition of {name} changed during the check.")
            if (
                fn.__code__.co_argcount
                or fn.__code__.co_kwonlyargcount
                or fn.__code__.co_flags & 0x20
            ):
                setup_error(
                    f"{name} requires a test runner. Use zero-argument functions or unittest.TestCase."
                )
            if name in called:
                continue
            fn()
            if name not in called:
                setup_error(f"Could not verify execution of {name}.")
    except ModuleNotFoundError_ as error:
        missing(error)
    except Exception_ as error:
        # Skip the runner's own frame; keep the project traceback.
        trace = error.__traceback__
        if trace is not None and trace.tb_next is not None:
            trace = trace.tb_next
            with_traceback(error, trace)
        excepthook(type_(error), error, trace)
        fail("", 1)

    # ---- unittest ---------------------------------------------------------
    classes = []
    for name, methods in case_methods.items():
        cls = scope.get(name)
        if not isinstance_(cls, type_):
            setup_error(f"The test class {name} changed during the check.")
        if not issubclass_(cls, TestCase):
            setup_error("Use --pytest for test classes outside unittest.TestCase.")
        if any_(type_(base) is not type_ for base in cls.__mro__):
            setup_error(f"{name} uses a custom metaclass. Verification refused.")
        for method in methods:
            if not own(cls.__dict__.get(method), method, scope):
                setup_error(f"Could not verify {name}.{method}. Define test methods directly.")
        for base in cls.__mro__[1:]:
            if id_(base) in known:
                continue
            if any_(key in protected for key in vars_(base)):
                setup_error(f"{base.__name__} overrides unittest internals. Verification refused.")
        classes.append(cls)

    expected = {(cls, m) for cls in classes for m in case_methods[cls.__name__]}
    shape = {cls: (cls.__mro__, {m: cls.__dict__.get(m) for m in case_methods[cls.__name__]}) for cls in classes}

    def intact():
        if state["tampered"] or not same(pristine, framework()):
            setup_error("The test framework was modified during the check. Verification refused.")
        for cls, (mro, methods) in shape.items():
            if cls.__mro__ != mro or any_(cls.__dict__.get(m) is not f for m, f in methods.items()):
                setup_error(f"The test class {cls.__name__} changed during the check.")

    def report(test, err):
        audit(RESULT, "fail", test)
        if isinstance_(err[1], ModuleNotFoundError_):
            missing(str_(err[1]))
        excepthook(*err)

    class Result(TestResult):
        def startTest(self, test):
            intact()
            audit(RESULT, "start", (type_(test), test._testMethodName))

        def stopTest(self, test):
            intact()

        def addSuccess(self, test):
            pass

        def addDuration(self, test, elapsed):
            pass

        def addFailure(self, test, err):
            report(test, err)

        def addError(self, test, err):
            report(test, err)

        def addSubTest(self, test, subtest, err):
            if err is not None:
                report(subtest, err)

        def addSkip(self, test, reason):
            audit(RESULT, "skip", test)

        def addExpectedFailure(self, test, err):
            audit(RESULT, "irregular", test)

        def addUnexpectedSuccess(self, test):
            audit(RESULT, "irregular", test)

        def _exc_info_to_string(self, err, test):
            return ""

    state["start"] = Result.startTest.__code__
    result = Result()
    if classes:
        suite = TestSuite([load_case(cls) for cls in classes])
        run_suite(suite, result)
    intact()

    if failures:
        fail("", 1)
    if expected - started:
        setup_error("Some unittest methods did not run. Check test filters or load_tests.")
    active = len_(started) - len_(skipped)
    if (classes or main_called[0]) and not active:
        setup_error("No active unittest cases. Include at least one test that runs.")
    if skipped or irregular:
        setup_error("Incomplete unittest suite. Resolve skipped or expected failures.")
    if not active and not assertions[0]:
        setup_error(
            "No assertions executed. Use assert, a zero-argument test_* function or unittest.TestCase."
        )
    stdout.flush()
    stderr.flush()
    write(1, f"{marker} {assertions[0]} {active} {len_(called)}".encode())
    exit_now(0)


_main()

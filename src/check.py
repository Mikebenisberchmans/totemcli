"""Trusted runner embedded in TotemCode. Executes only in the verifier sandbox."""

import ast
import os
import sys
import types


def setup_error(message):
    print(message, file=sys.stderr)
    raise SystemExit(78)


def missing(error):
    setup_error(
        f"ModuleNotFoundError: {error}. Attach a local dependency with /with PATH or --with PATH. "
        "The isolated Python runner excludes site packages."
    )


marker = sys.argv.pop()
sys.argv = sys.argv[1:]
entry = sys.argv[0]
with open(entry, "rb") as check_file:
    source = check_file.read()
try:
    tree = ast.parse(source, filename=entry)
except SyntaxError as error:
    setup_error(f"Fix the test syntax on line {error.lineno} before retrying.")

# Count checks that actually ran. Definitions, log statements, empty loops
# and assertions in unreachable branches provide no evidence.
assertions = 0
called = set()


def passed():
    global assertions
    assertions += 1


class Count(ast.NodeTransformer):
    def visit_Assert(self, node):
        return [node, ast.copy_location(ast.parse("__tc_passed__()").body[0], node)]


functions = []
for node in tree.body:
    if isinstance(
        node, (ast.FunctionDef, ast.AsyncFunctionDef)
    ) and node.name.startswith("test_"):
        if node.name in functions or isinstance(node, ast.AsyncFunctionDef):
            setup_error("Use unique synchronous test functions or unittest.TestCase.")
        functions.append(node.name)
        record = ast.parse(f"__tc_called__({node.name!r})").body[0]
        node.body.insert(0, ast.copy_location(record, node))

try:
    code = compile(Count().visit(tree), entry, "exec")
except SyntaxError as error:
    setup_error(f"Fix the test syntax on line {error.lineno} before retrying.")

suite = "unittest" in code.co_names
results = []
if suite:
    import unittest

    original_main = unittest.main

    def run_main(*args, **kwargs):
        kwargs["exit"] = False
        program = original_main(*args, **kwargs)
        results.append(program.result)
        return program

    unittest.main = run_main

module = types.ModuleType("__main__")
module.__file__ = entry
module.__tc_passed__ = passed
module.__tc_called__ = called.add
sys.modules["__main__"] = module
sys.path[:0] = [os.getcwd(), os.path.dirname(entry)]
try:
    exec(code, module.__dict__)
    for name in functions:
        if name in called:
            continue
        fn = getattr(module, name, None)
        if (
            not isinstance(fn, types.FunctionType)
            or fn.__code__.co_argcount
            or fn.__code__.co_kwonlyargcount
            or fn.__code__.co_flags & 0x20
        ):
            setup_error(
                f"{name} requires a test runner. Use zero-argument functions or unittest.TestCase."
            )
        fn()
        if name not in called:
            setup_error(f"Could not verify execution of {name}.")
    if suite and not results:
        tests = unittest.defaultTestLoader.loadTestsFromModule(module)
        results.append(unittest.TextTestRunner().run(tests))
except ModuleNotFoundError as error:
    missing(error)

for result in results:
    for _, trace in result.errors:
        if "ModuleNotFoundError:" in trace:
            missing(trace.split("ModuleNotFoundError:")[-1].splitlines()[0][:180])
if any(not result.wasSuccessful() for result in results):
    raise SystemExit(1)
active = sum(max(0, r.testsRun - len(r.skipped)) for r in results)
if results and not active:
    setup_error("No active unittest cases. Include at least one test that runs.")
if not active and not assertions:
    setup_error(
        "No assertions executed. Use assert, a zero-argument test_* function or unittest.TestCase."
    )

sys.stdout.flush()
os.write(1, f"{marker} {assertions} {active} {len(called)}".encode())

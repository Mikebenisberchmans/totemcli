"""Bundled entry point for the isolated python3 -I -S -B subprocess."""

import ast
import os
import sys
import types


def setup_error(message):
    print(message, file=sys.stderr)
    raise SystemExit(78)


marker = sys.argv.pop()
sys.argv = sys.argv[1:]
entry = sys.argv[0]
with open(entry, "rb") as check_file:
    source = check_file.read()
try:
    tree = ast.parse(source, filename=entry)
    code = compile(tree, entry, "exec")
except SyntaxError as error:
    setup_error(f"Fix the test syntax on line {error.lineno} before retrying.")

# Look at the compiled names so comments cannot opt a script into unittest.
suite = "unittest" in code.co_names
results = []
if suite:
    import unittest

    # Let the user's main() run once, retaining its result before it exits.
    original_main = unittest.main

    def run_main(*args, **kwargs):
        kwargs["exit"] = False
        program = original_main(*args, **kwargs)
        results.append(program.result)
        return program

    unittest.main = run_main

# Definitions alone do not execute. Permit scripts calling their own tests.
elif not any(
    isinstance(node, (ast.Assert, ast.If, ast.For, ast.While, ast.Try, ast.With))
    or isinstance(node, ast.Expr)
    and isinstance(node.value, ast.Call)
    for node in tree.body
):
    setup_error(
        "Use unittest.TestCase or top-level assertions. pytest discovery is unavailable."
    )

module = types.ModuleType("__main__")
module.__file__ = entry
sys.modules["__main__"] = module
sys.path[:0] = [os.getcwd(), os.path.dirname(entry)]
try:
    exec(code, module.__dict__)
except ModuleNotFoundError as error:
    frame = error.__traceback__
    while frame.tb_next:
        frame = frame.tb_next
    # Keep import failures inside the source eligible for repair.
    if frame.tb_frame.f_code.co_filename != entry:
        raise
    setup_error(
        f"{error}. Attach a local dependency with /with PATH or --with PATH. "
        "The isolated Python runner excludes site packages."
    )

if suite and not results:
    tests = unittest.defaultTestLoader.loadTestsFromModule(module)
    results.append(unittest.TextTestRunner().run(tests))

if any(not result.wasSuccessful() for result in results):
    raise SystemExit(1)
if results and not any(r.testsRun > len(r.skipped) for r in results):
    setup_error("No active unittest cases. Include at least one test that runs.")

sys.stdout.flush()
os.write(1, marker.encode())

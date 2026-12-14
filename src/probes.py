"""Bounded behavior comparison for simple, numeric Python assertions.

Only inputs for which the original already returned the visible expected
value contribute evidence. New inputs have no trusted oracle of their own.
"""

import ast
import importlib
import os
import sys

entry = sys.argv[1]
modules = set(sys.argv[2:])
sys.path[:0] = [os.getcwd(), os.path.dirname(entry)]
with open(entry, "rb") as check_file:
    body = ast.parse(check_file.read()).body

imports = {
    item.asname or item.name: (node.module, item.name)
    for node in body
    if isinstance(node, ast.ImportFrom) and not node.level and node.module in modules
    for item in node.names
}
probes = {}
for statement in body:
    if not isinstance(statement, ast.Assert):
        continue
    expr = statement.test
    if (
        not isinstance(expr, ast.Compare)
        or len(expr.ops) != 1
        or not isinstance(expr.ops[0], ast.Eq)
    ):
        continue
    call = expr.left
    if not (
        isinstance(call, ast.Call)
        and isinstance(call.func, ast.Name)
        and call.func.id in imports
        and 1 <= len(call.args) <= 3
        and not call.keywords
        and all(
            isinstance(arg, ast.Constant)
            and type(arg.value) is int
            and abs(arg.value) < 10000
            for arg in call.args
        )
        and isinstance(expr.comparators[0], ast.Constant)
    ):
        continue
    args = tuple(arg.value for arg in call.args)
    variants = [args[::-1]]
    for i, n in enumerate(args):
        variants.extend(
            args[:i] + (x,) + args[i + 1 :] for x in (0, 1, -1, n - 1, n + 1)
        )
    for variant in variants:
        if variant != args:
            probes[imports[call.func.id], variant] = expr.comparators[0].value
        if len(probes) >= 32:
            break
    if len(probes) >= 32:
        break

mask = 0
for index, (((module, name), args), expected) in enumerate(probes.items()):
    try:
        if getattr(importlib.import_module(module), name)(*args) == expected:
            mask |= 1 << index
    except Exception:
        pass
print(f"\nobservations={mask}", flush=True)

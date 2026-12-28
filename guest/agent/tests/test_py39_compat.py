"""AST regression checks ensuring tinsley-agent stays compatible with Python 3.9 (CentOS Stream 9)."""

from __future__ import annotations

import ast
from pathlib import Path

AGENT_PKG_DIR = Path(__file__).resolve().parent.parent / "tinsley_agent"
_TYPE_TOKENS = (
    "None",
    "str",
    "int",
    "float",
    "bool",
    "bytes",
    "dict",
    "list",
    "tuple",
    "set",
    "Path",
    "Any",
    "Callable",
    "Awaitable",
)
_EAGER_SYNC_PRIMITIVES = {"Lock", "Event", "Queue", "Semaphore"}


def _deferred_annotation_ids(tree: ast.AST) -> set[int]:
    ids: set[int] = set()
    for node in ast.walk(tree):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            if node.returns is not None:
                ids.add(id(node.returns))
            args = (
                list(node.args.posonlyargs)
                + list(node.args.args)
                + list(node.args.kwonlyargs)
            )
            if node.args.vararg is not None:
                args.append(node.args.vararg)
            if node.args.kwarg is not None:
                args.append(node.args.kwarg)
            for arg in args:
                if arg.annotation is not None:
                    ids.add(id(arg.annotation))
        elif isinstance(node, ast.AnnAssign) and node.annotation is not None:
            ids.add(id(node.annotation))
    return ids


def _is_asyncio_primitive_call(node: ast.AST) -> bool:
    return (
        isinstance(node, ast.Call)
        and isinstance(node.func, ast.Attribute)
        and isinstance(node.func.value, ast.Name)
        and node.func.value.id == "asyncio"
        and node.func.attr in _EAGER_SYNC_PRIMITIVES
    )


def test_agent_modules_are_python39_compatible() -> None:
    files = sorted(AGENT_PKG_DIR.glob("*.py"))
    assert files, "expected tinsley_agent Python modules"

    violations: list[str] = []
    for path in files:
        src = path.read_text(encoding="utf-8")
        tree = ast.parse(src, filename=str(path))
        has_future = any(
            isinstance(n, ast.ImportFrom)
            and n.module == "__future__"
            and any(a.name == "annotations" for a in n.names)
            for n in tree.body[:10]
        )
        if path.name != "__init__.py" and not has_future:
            violations.append(f"{path.name}: missing `from __future__ import annotations`")

        deferred = _deferred_annotation_ids(tree) if has_future else set()

        def walk_runtime(node: ast.AST) -> None:
            if id(node) in deferred:
                return
            if isinstance(node, ast.Match):
                violations.append(f"{path.name}:{node.lineno}: match/case requires Python 3.10+")
            if hasattr(ast, "TryStar") and isinstance(node, ast.TryStar):
                violations.append(f"{path.name}:{node.lineno}: except* requires Python 3.11+")
            if isinstance(node, ast.BinOp) and isinstance(node.op, ast.BitOr):
                seg = ast.get_source_segment(src, node) or ""
                if any(tok in seg for tok in _TYPE_TOKENS):
                    violations.append(
                        f"{path.name}:{node.lineno}: runtime PEP 604 union `{seg}` requires Python 3.10+"
                    )
            for child in ast.iter_child_nodes(node):
                walk_runtime(child)

        walk_runtime(tree)

        # Ensure asyncio sync primitives are not eagerly constructed outside a running loop.
        for stmt in tree.body:
            if isinstance(stmt, (ast.Assign, ast.AnnAssign)):
                val = stmt.value
                if val is not None:
                    for sub in ast.walk(val):
                        if _is_asyncio_primitive_call(sub):
                            violations.append(
                                f"{path.name}:{sub.lineno}: eager module-level asyncio primitive"
                            )
        for node in ast.walk(tree):
            if isinstance(node, ast.FunctionDef) and node.name in ("__init__", "create_app"):
                for sub in ast.walk(node):
                    if _is_asyncio_primitive_call(sub):
                        violations.append(
                            f"{path.name}:{sub.lineno}: eager asyncio primitive inside {node.name}()"
                        )

    assert not violations, "Python 3.9 compatibility violations:\n" + "\n".join(violations)

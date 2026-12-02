"""Check direct same-file Python calls; do not guess the type of arbitrary receivers."""
from __future__ import annotations
from collections.abc import Iterator
import ast
import os
from pathlib import Path
import subprocess
import symtable
import sys
import tokenize

from function_order import violations

Function = ast.FunctionDef | ast.AsyncFunctionDef


Definition = ast.FunctionDef | ast.AsyncFunctionDef | ast.ClassDef
FunctionIndex = dict[str, tuple[ast.FunctionDef | ast.AsyncFunctionDef, symtable.SymbolTable, str | None]]


def main() -> bool:
    paths = [Path(arg) for arg in sys.argv[1:]] or repository_files()
    count = 0
    for path in paths:
        try:
            with tokenize.open(path) as source:
                findings = violations(call_graph(source.read(), str(path)))
        except (SyntaxError, UnicodeError) as error:
            print(f'{path}: {error}', file=sys.stderr)
            count += 1
            continue
        for _, line, caller, target_line, callee in findings:
            print(f'{path}:{line}: place caller {caller} above {callee} (line {target_line})')
        count += len(findings)
    print(f'{count} Python order findings across {len(paths)} files')
    return bool(count)


def repository_files() -> list[Path]:
    paths = subprocess.check_output(['git', 'ls-files', '-z', '--cached', '--others',
                                     '--exclude-standard', '--', '*.py'])
    return sorted({p for raw in paths.split(b'\0') if raw and (p := Path(os.fsdecode(raw))).is_file()})


def call_graph(source: str, path: str) -> dict:
    tree = ast.parse(source, path)
    symbols = symtable.symtable(source, path, 'exec')
    functions = {}
    collect(tree, symbols, '', None, functions)
    classes = {stmt.name for stmt in tree.body if isinstance(stmt, ast.ClassDef)}
    edges = []
    nodes = []
    for name, (fn, scope, owner) in functions.items():
        nodes.append({'id': name, 'qualified_name': name, 'path': path, 'line': fn.lineno})
        for statement in fn.body:
            for call in direct_calls(statement):
                target = resolve(call.func, scope, name, owner, classes, functions)
                if target in functions:
                    edges.append({'from': name, 'to': target})
    return {'nodes': nodes, 'edges': edges}


def collect(parent: ast.AST, table: symtable.SymbolTable, prefix: str, owner: str | None, functions: FunctionIndex) -> None:
    for node in ast.iter_child_nodes(parent):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            name = prefix + node.name
            child = child_table(table, node)
            if isinstance(node, Function):
                functions[name] = (node, child, owner)
            collect(node, child, name + '.', name if isinstance(node, ast.ClassDef) else None, functions)
        elif not isinstance(node, ast.Lambda):
            collect(node, table, prefix, owner, functions)


def child_table(parent: symtable.SymbolTable, definition: Definition) -> symtable.SymbolTable:
    return next(t for t in parent.get_children()
                if t.get_name() == definition.name and t.get_lineno() == definition.lineno)


def direct_calls(node: ast.AST) -> Iterator[ast.Call]:
    # Don't attribute calls in a different lexical scope to this function.
    if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef, ast.Lambda)):
        return
    if isinstance(node, ast.Call):
        yield node
    for child in ast.iter_child_nodes(node):
        yield from direct_calls(child)


def resolve(expr: ast.expr, scope: symtable.SymbolTable, caller: str, owner: str | None, classes: set[str], functions: FunctionIndex) -> str | None:
    base = expr.value if isinstance(expr, ast.Attribute) else expr
    if not isinstance(base, ast.Name) or base.id not in scope.get_identifiers():
        return None
    binding = scope.lookup(base.id)
    if isinstance(expr, ast.Attribute):
        if owner and base.id in ('self', 'cls') and binding.is_parameter():
            return f'{owner}.{expr.attr}'
        if base.id in classes and binding.is_global():
            return f'{base.id}.{expr.attr}'
    elif binding.is_global():
        return base.id
    elif binding.is_namespace():
        return f'{caller}.{base.id}'
    elif binding.is_free():
        while '.' in caller:
            caller = caller.rsplit('.', 1)[0]
            candidate = f'{caller}.{base.id}'
            if candidate in functions:
                return candidate
            if caller in functions:
                table = functions[caller][1]
                if base.id in table.get_identifiers() and table.lookup(base.id).is_local():
                    break
    return None


if __name__ == '__main__':
    sys.exit(main())

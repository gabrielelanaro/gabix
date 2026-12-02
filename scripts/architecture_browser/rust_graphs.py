"""Extract Rust type and direct-call graphs for the Architecture Browser."""

from __future__ import annotations
from collections.abc import Callable, Collection, Iterable, Iterator
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from tree_sitter import Node
from collections import defaultdict, deque
from pathlib import Path
import re
import tomllib

from .symbols import rust_callable_shape, rust_parser, rust_use_items


PATH = re.compile(r"(?:r#)?\w+(?:::(?:r#)?\w+)*")
TYPE_LABELS = {"Struct", "Enum", "Union", "Trait", "Type alias"}


Parts = tuple[str, ...]
Aliases = dict[str, Parts]


def graph_inventory(inventory: dict, read: Callable[[str], bytes], *, resolve_syntax: bool=True) -> dict | None:
    """Build a graph payload using only files from the supplied inventory snapshot."""
    parser = rust_parser()
    if parser is None:
        return None
    try:
        manifest = tomllib.loads(read("Cargo.toml").decode())
    except FileNotFoundError:
        return None
    workspace = manifest.get("workspace", {})
    members = workspace.get("members", [])
    packages = {}
    package_names = {}
    for member in [".", *members]:
        if any(token in member for token in "*?["):
            continue
        directory = Path(member)
        try:
            package = tomllib.loads(read((directory / "Cargo.toml").as_posix()).decode()).get("package")
        except OSError:
            continue
        if package:
            crate = package["name"].replace("-", "_")
            packages[directory / "src"] = crate
            package_names[crate] = package["name"]

    types = {"nodes": [], "edges": []}
    calls = {"nodes": [], "edges": []}
    module_nodes = {}
    module_imports = []
    type_ids = defaultdict(list)
    callable_ids = defaultdict(list)
    known_types = set()
    call_sites = []
    type_references = []
    partial = []
    scanned = 0

    sources = []

    def visit_scope(scope: Node, module: Parts, path: str, owner: Parts=(), trait_impl: bool=False, imports: Aliases | None=None, entrypoints: Collection[str]=()) -> None:
        if not owner:
            record_module(module, path, scope.start_point[0] + 1)
        aliases = {**(imports or {}), **collect_imports(scope, module)}
        test_only = False
        for item in scope.named_children:
            if item.type == "attribute_item":
                test_only |= b"".join(item.text.split()) in {b"#[test]", b"#[cfg(test)]"}
                continue
            if item.type in {"line_comment", "block_comment"}:
                continue
            if test_only:
                test_only = False
                continue
            body = field(item, "body")
            name = text(field(item, "name")).removeprefix("r#")
            if item.type == "use_declaration" and field(item, "argument"):
                for _, _, value, line in rust_use_items(field(item, "argument")):
                    parts = path_parts(value.split(" as ", 1)[0].removesuffix("::self").removesuffix("::*"))
                    if parts:
                        target = absolute_path(parts, module, {}, ())
                        if not target:
                            target = parts if parts[0] in package_names else (module[0], *parts)
                        explicit_root = parts[0] in {"crate", "self", "super"} or parts[0] in package_names
                        module_imports.append((module, target, path, line, explicit_root))
            elif item.type == "mod_item" and name and body:
                visit_scope(body, (*module, name), path)
            elif item.type == "impl_item" and body:
                target = path_parts(text(nominal(field(item, "type"))))
                if not target:
                    continue
                trait = path_parts(text(nominal(field(item, "trait"))))
                identity = target_for(target, module, aliases, (), known_types) or (*module, *target)
                if trait:
                    type_references.append((identity, trait, module, aliases, path, item.start_point[0] + 1, "implements"))
                visit_scope(body, module, path, identity, bool(trait), aliases)
            elif item.type == "trait_item" and name:
                bounds = field(item, "bounds")
                for bound in bounds.named_children if bounds else ():
                    target = path_parts(text(nominal(bound)))
                    if target:
                        type_references.append(((*module, name), target, module, aliases, path,
                                                bound.start_point[0] + 1, "extends"))
            elif item.type == "function_item" and body and name:
                line = item.start_point[0] + 1
                qualified = (*(owner or module), name)
                # The declaration site keeps cfg variants and trait methods distinct.
                node_id = f"{path}:{line}:{name}"
                node = {"id": node_id, "name": "::".join(qualified[len(module):] or (name,))
                        if qualified[:len(module)] == module else "::".join(qualified),
                        "qualified_name": "::".join(qualified[1:]), "end_line": item.end_point[0] + 1,
                        "module": list(module[1:]),
                        "path": path, "line": line, "package": package_names[module[0]],
                        "kind": "Method" if owner else "Function", "compact": [rust_callable_shape(item)],
                        "signature": " ".join(item.text[:body.start_byte - item.start_byte].decode().split())}
                if name in entrypoints:
                    node["entrypoint"] = True
                calls["nodes"].append(node)
                if not trait_impl:
                    callable_ids[qualified].append(node_id)
                if not resolve_syntax:
                    continue
                body_aliases = {**aliases, **collect_imports(body, module)}
                call_sites.append((node, module, owner, local_bindings(item, body),
                                   list(calls_in(body, module, body_aliases))))

    def target_for(parts: Parts, module: Parts, aliases: Aliases, owner: Parts, candidates: Collection[Parts]) -> Parts:
        if not parts:
            return ()
        absolute = absolute_path(parts, module, aliases, owner)
        if absolute or parts[0] in aliases:
            return absolute
        local = (*module, *parts)
        return local if local in candidates else parts if parts[0] in packages.values() else ()

    def record_module(module: Parts, path: str, line: int) -> None:
        package = package_names[module[0]]
        name = "::".join((package, *module[1:]))
        module_nodes[module] = {"id": name, "name": name, "package": package,
                                "path": path, "line": line}

    def collect(node: dict) -> None:
        path = node["path"]
        if "children" in node:
            for child in node["children"].values():
                collect(child)
            return
        if not path.endswith(".rs") or node.get("kind") != "file" or not (module := module_for(path)):
            return
        sources.append((node, module))
        for entry in node.get("exports", []):
            if entry["label"] not in TYPE_LABELS:
                continue
            identity = (*module, *path_parts(entry["name"]))
            graph_id = f"{path}:{entry['line']}:{entry['name']}"
            type_ids[identity].append(graph_id)
            known_types.add(identity)
            members = [member for member in node["exports"] if member.get("owner") == entry["name"]]
            types["nodes"].append({
                "id": graph_id, "name": entry["name"], "kind": entry["label"], "path": path,
                "qualified_name": "::".join(identity[1:]),
                "module": list(identity[1:-1]),
                "line": entry["line"], "signature": entry["signature"], "package": package_names[module[0]],
                "members": [member["signature"] for member in members],
                "compact": [member.get("compact", member["name"].rsplit("::", 1)[-1]) for member in members],
            })

    def module_for(path: str) -> Parts:
        source = Path(path)
        for directory, package in packages.items():
            if source.is_relative_to(directory):
                parts = source.relative_to(directory).with_suffix("").parts
                if parts[-1] in {"main", "lib", "mod"}:
                    parts = parts[:-1]
                return (package, *parts)
        return ()

    collect(inventory["root"])
    for node, module in sources:
        path = node["path"]
        try:
            syntax = parser.parse(read(path)).root_node
        except OSError:
            partial.append(path)
            continue
        scanned += 1
        if syntax.has_error:
            partial.append(path)
        entrypoints = entrypoint_names(syntax) if len(module) == 1 and Path(path).name == "main.rs" else ()
        visit_scope(syntax, module, path, entrypoints=entrypoints)

    for owner, trait, module, aliases, path, line, relationship in type_references:
        target = target_for(trait, module, aliases, (), type_ids)
        if len(type_ids[owner]) == len(type_ids[target]) == 1 and owner != target:
            types["edges"].append({"from": type_ids[owner][0], "to": type_ids[target][0],
                                   "label": relationship, "path": path, "lines": [line]})

    for node, module, owner, bindings, sites in call_sites:
        resolved = defaultdict(set)
        skipped = 0
        for parts, aliases, line, column in sites:
            target = () if len(parts) == 1 and parts[0] in bindings else target_for(
                parts, module, aliases, owner, callable_ids)
            matches = callable_ids.get(target, ())
            if len(matches) == 1:
                resolved[matches[0]].add((line, column))
            else:
                skipped += 1
        for target, locations in sorted(resolved.items()):
            calls["edges"].append({"from": node["id"], "to": target, "label": "calls",
                                   "path": node["path"], "lines": sorted({line for line, _ in locations}),
                                   "first_column": min(locations)[1]})
        if skipped:
            node["unresolved_calls"] = skipped
    order_calls(calls)
    import_edges = []
    for source, requested, path, line, explicit_root in module_imports:
        target = requested
        while len(target) > 1 and target not in module_nodes:
            target = target[:-1]
        if len(target) == 1 and not explicit_root:
            continue
        if target in module_nodes and target != source:
            import_edges.append({"from": module_nodes[source]["id"], "to": module_nodes[target]["id"],
                                 "path": path, "lines": [line]})
    modules = {"nodes": list(module_nodes.values()), "edges": import_edges}
    return {"modules": modules, "types": types, "calls": calls, "scanned_files": scanned, "partial_files": partial}


def entrypoint_names(syntax: Node) -> set[str]:
    names = {"main", "_start"}
    for item in syntax.named_children:
        if item.type == "expression_statement" and item.named_child_count == 1:
            item = item.named_children[0]
        if item.type != "macro_invocation":
            continue
        macro = text(field(item, "macro")).split("::")[-1]
        if macro == "entry_point":
            match = re.search(r"!\s*\(\s*(\w+)\s*[,)]", text(item))
        elif macro == "global_asm":
            # Gabix's boot assembly names the Rust handoff separately from the interrupt handlers.
            match = re.search(r"\brust_entry\s*=\s*sym\s+(\w+)\b", text(item))
        else:
            continue
        if match:
            names.add(match[1])
    return names


def order_calls(graph: dict) -> None:
    """Visit callers outward from the executable entry points by shortest call distance."""
    outgoing = defaultdict(set)
    incoming = set()
    for edge in graph["edges"]:
        outgoing[edge["from"]].add(edge["to"])
        incoming.add(edge["to"])
    nodes = {node["id"]: node for node in graph["nodes"]}

    def key(node_id: str) -> tuple[str, str, str, int]:
        node = nodes[node_id]
        return node["package"], node["name"].casefold(), node["path"], node["line"]

    ordered = []
    visited = set()

    def traverse(roots: Iterable[str]) -> None:
        queue = deque(sorted(roots, key=key))
        visited.update(queue)
        while queue:
            node_id = queue.popleft()
            ordered.append(nodes[node_id])
            children = sorted(outgoing[node_id] - visited, key=key)
            visited.update(children)
            queue.extend(children)

    traverse(node_id for node_id, node in nodes.items() if node.get("entrypoint"))
    traverse(nodes.keys() - incoming - visited)
    ordered.extend(nodes[node_id] for node_id in sorted(nodes.keys() - visited, key=key))
    graph["nodes"] = ordered


def nominal(node: Node | None) -> Node | None:
    return field(node, "type") if node and node.type == "generic_type" else node


def calls_in(body: Node, module: Parts, aliases: Aliases) -> Iterator[tuple[Parts, Aliases, int, int]]:
    stack = [body]
    while stack:
        item = stack.pop()
        if item is not body:
            if item.type in {"function_item", "closure_expression", "async_block", "const_block", "macro_invocation"}:
                continue
            if item.type == "block":
                local = collect_imports(item, module)
                if local:
                    yield from calls_in(item, module, {**aliases, **local})
                    continue
        if item.type == "call_expression":
            function = field(item, "function")
            if function is not None and function.type == "generic_function":
                function = field(function, "function")
            parts = path_parts(text(function)) if function is not None and function.type in {
                "identifier", "scoped_identifier"
            } else ()
            row, column = item.start_point
            yield parts, aliases, row + 1, column + 1
        stack.extend(reversed(item.named_children))


def collect_imports(scope: Node, module: Parts) -> Aliases:
    choices = defaultdict(set)
    for item in scope.named_children:
        if item.type != "use_declaration":
            continue
        argument = field(item, "argument")
        if argument is not None:
            for alias, label, value, _ in rust_use_items(argument):
                if label == "Glob re-export":
                    continue
                parts = path_parts(value.split(" as ", 1)[0].removesuffix("::self"))
                if parts:
                    choices[alias.removeprefix("r#")].add(absolute_path(parts, module, {}, ()) or parts)
    return {alias: next(iter(paths)) if len(paths) == 1 else () for alias, paths in choices.items()}


def path_parts(value: str) -> Parts:
    value = "".join(value.split())
    if PATH.fullmatch(value):
        return tuple(part.removeprefix("r#") for part in value.split("::"))
    return ()


def absolute_path(parts: Parts, module: Parts, aliases: Aliases, owner: Parts) -> Parts:
    first, *rest = parts
    if first == "Self":
        return (*owner, *rest) if owner else ()
    if first == "crate":
        return (module[0], *rest)
    if first == "self":
        return (*module, *rest)
    if first == "super":
        hops = 1
        while hops - 1 < len(rest) and rest[hops - 1] == "super":
            hops += 1
        return (*module[:-hops], *rest[hops - 1:]) if hops < len(module) else ()
    if first in aliases:
        return (*aliases[first], *rest) if aliases[first] else ()
    return ()


def local_bindings(function: Node, body: Node) -> set[str]:
    """Conservatively exclude names that could be shadowed by local bindings."""
    names = set()
    stack = [field(function, "parameters"), body]
    while stack:
        item = stack.pop()
        if item is None:
            continue
        if item.type == "function_item":
            names.add(text(field(item, "name")))
            continue
        pattern = field(item, "pattern")
        if pattern:
            pending = [pattern]
            while pending:
                part = pending.pop()
                if part.type in {"identifier", "shorthand_field_identifier"}:
                    names.add(text(part).removeprefix("r#"))
                else:
                    pending.extend(part.named_children)
        stack.extend(item.named_children)
    return names


def text(node: Node | None) -> str:
    return node.text.decode() if node else ""


def field(node: Node, name: str) -> Node | None:
    return node.child_by_field_name(name)

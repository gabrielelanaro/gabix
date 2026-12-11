"""Flag Rust declarations whose workspace callers need less than public visibility."""

from collections.abc import Iterator
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from tree_sitter import Node, Parser
import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import subprocess
import tomllib
import warnings


ROOT = Path(__file__).resolve().parents[2]
DECLARATIONS = {
    "const_item", "enum_item", "field_declaration", "function_item", "mod_item",
    "static_item", "struct_item", "trait_item", "type_item", "union_item",
}
IDENTIFIERS = {"identifier", "field_identifier", "type_identifier"}
TYPE_DECLARATIONS = {"enum_item", "struct_item", "trait_item", "type_item", "union_item"}
EXPORTED_ATTRIBUTES = {"export_name", "linkage", "no_mangle"}


@dataclass(frozen=True)
class Module:
    path: Path
    inline: tuple[str, ...]
    package: Path | None

    def can_access_private(self, declaration: 'Module') -> bool:
        return (self.path == declaration.path
                and self.inline[:len(declaration.inline)] == declaration.inline)


def main() -> bool:
    cli = argparse.ArgumentParser(
        description=__doc__,
        epilog="Matches Rust identifiers conservatively across Git-visible source and tests. "
               "The report is workspace-scoped and does not measure downstream public compatibility.",
    )
    cli.add_argument("--root", type=Path, default=ROOT)
    cli.add_argument("--json", action="store_true", help="Report machine-readable findings.")
    args = cli.parse_args()
    try:
        from tree_sitter_languages import get_parser

        with warnings.catch_warnings():
            warnings.simplefilter("ignore", FutureWarning)
            parser = get_parser("rust")
        result = lint(args.root.resolve(), parser)
    except ImportError:
        cli.error("install tree-sitter==0.21.3 and tree-sitter-languages==1.10.2")
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        cli.error(str(error))
    findings = result["findings"]
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        for finding in findings:
            print("{path}:{line}: {name}: use {suggested_visibility}".format(**finding))
        counts = result["counts"]
        print(f"{len(findings)} findings across {result['rust_files']} Rust files "
              f"({counts.get('private', 0)} private, {counts.get('pub(crate)', 0)} pub(crate)).")
        for path in result["partial_files"]:
            print(f"{path}: declarations skipped after a parser error")
    return bool(findings)


def lint(root: Path, parser: 'Parser') -> dict:
    declarations, uses, public_types, reexports, parsed, partial = inventory(root, parser)
    findings = []
    for name, kind, module, line in declarations:
        if name in reexports or kind in TYPE_DECLARATIONS and name in public_types:
            continue
        references = uses[name]
        if any(scope.package != module.package for scope in references):
            continue
        visibility = "private" if all(scope.can_access_private(module) for scope in references) else "pub(crate)"
        findings.append({
            "path": module.path.as_posix(), "line": line, "name": "::".join((*module.inline, name)),
            "kind": kind, "suggested_visibility": visibility,
        })
    return {
        "rust_files": parsed, "public_declarations": len(declarations),
        "partial_files": partial,
        "counts": dict(Counter(item["suggested_visibility"] for item in findings)), "findings": findings,
    }


def inventory(root: Path, parser: 'Parser') -> tuple[list[tuple[str, str, Module, int]], dict[str, set[Module]], set[str], set[str], int, list[str]]:
    manifest = tomllib.loads((root / "Cargo.toml").read_text())
    packages = [
        path.relative_to(root) for member in manifest["workspace"]["members"]
        for path in root.glob(member) if (path / "Cargo.toml").is_file()
    ]
    files = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"], cwd=root
    )
    uses = defaultdict(set)
    public_types = set()
    reexports = set()
    declarations = []
    parsed = 0
    partial = []
    for path in sorted({Path(os.fsdecode(name)) for name in files.split(b"\0") if name.endswith(b".rs")}):
        source = root / path
        if not source.is_file() or source.is_symlink() or not source.resolve().is_relative_to(root):
            continue
        package = next((member for member in packages if path.is_relative_to(member / "src")), None)
        data = source.read_bytes()
        syntax = parser.parse(data).root_node
        if syntax.has_error:
            # Keep possible references anywhere in this file, while skipping
            # its declarations because module ownership may be incomplete.
            partial.append(path.as_posix())
            unknown = Module(path, (), None)
            for word in set(re.findall(r"\b\w+\b", data.decode("utf-8"))):
                uses[word].add(unknown)
            continue
        parsed += 1
        crate_name = package.name.replace("-", "_") if package is not None else None
        stack = [(syntax, Module(path, (), package))]
        while stack:
            node, module = stack.pop()
            if node.type == "macro_definition":
                # Expansion can refer to definition-site names from another
                # module or crate. Their reachability needs compiler analysis.
                unknown = Module(path, (), None)
                for token in identifiers(node):
                    uses[text(token)].add(unknown)
                continue
            if crate_name and node.type in {"scoped_identifier", "scoped_use_list"}:
                first = next(identifiers(node), None)
                if first is not None and text(first) == crate_name:
                    external = Module(path, (), None)
                    for token in identifiers(node):
                        uses[text(token)].add(external)
            if node.type in IDENTIFIERS:
                uses[text(node)].add(module)
            if node.type == "macro_invocation" and re.search(rb"\bpub\b", node.text):
                # Macros such as lazy_static! can expose types without a
                # normal Rust declaration node in the input syntax.
                public_types.update(text(token) for token in identifiers(node))
            name = node.child_by_field_name("name") if node.type in DECLARATIONS else None
            body = node.child_by_field_name("body") if name else None
            if node.type == "use_declaration" and any(
                child.type == "visibility_modifier" and child.text == b"pub"
                for child in node.named_children
            ):
                reexports.update(text(token) for token in identifiers(node))
            if name:
                visibility = next((child for child in node.named_children
                                   if child.type == "visibility_modifier"), None)
                if visibility and visibility.text == b"pub":
                    if package is not None and not exported(node):
                        declarations.append((text(name), node.type, module, name.start_point[0] + 1))
                    for identifier in identifiers(node):
                        if body and identifier.start_byte >= body.start_byte:
                            break
                        if node.type in TYPE_DECLARATIONS and identifier == name:
                            continue
                        public_types.add(text(identifier))
            for child in reversed(node.named_children):
                scope = module
                if node.type == "mod_item" and name and child == body:
                    scope = Module(path, (*module.inline, text(name)), package)
                stack.append((child, scope))
    return declarations, uses, public_types, reexports, parsed, partial


def text(node: 'Node') -> str:
    return node.text.decode("utf-8").removeprefix("r#")


def exported(node: 'Node') -> bool:
    sibling = node.prev_named_sibling
    while sibling and sibling.type in {"attribute_item", "line_comment", "block_comment"}:
        if sibling.type == "attribute_item":
            names = {text(child) for child in identifiers(sibling)}
            if names & EXPORTED_ATTRIBUTES:
                return True
        sibling = sibling.prev_named_sibling
    return False


def identifiers(node: 'Node') -> 'Iterator[Node]':
    if node.type in IDENTIFIERS:
        yield node
    for child in node.named_children:
        yield from identifiers(child)


if __name__ == "__main__":
    raise SystemExit(main())

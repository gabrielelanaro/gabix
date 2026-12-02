"""Check file-backed Rust modules in every workspace target."""
from __future__ import annotations
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from tree_sitter import Node, Parser
import argparse
import json
import re
import os
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from architecture_browser.symbols import rust_parser

SUBSYSTEMS = frozenset("debug display firmware gpu interrupt mmc net pci reset rng serial timer usb virtio watchdog wifi".split())


def main() -> None:
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--subsystems", action="store_true")
    options = args.parse_args()
    parser = rust_parser()
    if parser is None:
        sys.exit("Install tree-sitter==0.21.3 and tree-sitter-languages to check module layout.")
    root = Path(__file__).resolve().parents[2]
    os.chdir(root)
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--offline", "--no-deps", "--format-version=1"], cwd=root))
    errors = []
    source_roots = []
    cargo_targets = set()
    for package in metadata["packages"]:
        src = Path(package["manifest_path"]).parent.relative_to(root) / "src"
        targets = [Path(t["src_path"]).relative_to(root) for t in package["targets"]]
        source_roots.append(src)
        cargo_targets.update(targets)
        errors.extend(check(src, targets, parser, options.subsystems))
    # Standalone rustc fixtures and probes have no Cargo target declarations.
    files = subprocess.check_output(["git", "ls-files", "-z", "--cached", "--others",
                                     "--exclude-standard", "--", "*.rs"])
    standalone = [Path(os.fsdecode(name)) for name in files.split(b"\0") if name]
    standalone = [p for p in standalone if p.is_file() and p not in cargo_targets
                  and not any(p.is_relative_to(src) for src in source_roots)]
    errors.extend(check(Path("."), standalone, parser, False, scan_orphans=False))
    if errors:
        sys.exit("\n".join(dict.fromkeys(errors)))


def check(src: Path, targets: list[Path], parser: Parser, check_names: bool, *, scan_orphans: bool=True) -> list[str]:
    directory = src / "drivers"
    errors = []
    visited = set()
    contexts = set()

    def visit(path: Path, children: Path) -> None:
        path = Path(os.path.normpath(path))
        key = path, children
        if key in contexts:
            return
        contexts.add(key)
        directory_for_module = path.with_suffix("")
        if path not in visited and path.name != "mod.rs" and directory_for_module.is_dir():
            errors.append(f"{path}: module directory {directory_for_module}/ exists; "
                          f"move this file to {directory_for_module / 'mod.rs'}")
        visited.add(path)
        root = parser.parse(path.read_bytes()).root_node

        def scope(node: Node, folder: Path, attribute_base: Path) -> None:
            override = None
            for item in node.named_children:
                if item.type in {"line_comment", "block_comment"}:
                    continue
                if item.type == "attribute_item":
                    attr = re.fullmatch(rb'#\[\s*path\s*=\s*"([^"]+)"\s*\]', item.text)
                    if attr:
                        override = attr[1].decode()
                    continue
                explicit, override = override, None
                if item.type == "macro_invocation":
                    include = re.fullmatch(rb'include!\s*\(\s*"([^"]+\.rs)"\s*\)', item.text)
                    if include:
                        included = path.parent / include[1].decode()
                        if included.is_file():
                            visit(included, included.parent)
                        else:
                            errors.append(f"{path}:{item.start_point[0] + 1}: missing include {included}")
                    continue
                if item.type != "mod_item":
                    if item.named_child_count:
                        scope(item, folder, attribute_base)
                    continue
                identifier = item.child_by_field_name("name")
                if identifier is None:
                    errors.append(f"{path}:{item.start_point[0] + 1}: missing module name")
                    continue
                name = identifier.text.decode().removeprefix("r#")
                location = f"{path}:{item.start_point[0] + 1}"
                if check_names and folder == directory and name not in SUBSYSTEMS:
                    errors.append(f"{location}: drivers::{name} needs a subsystem. Select an existing "
                                  f"subsystem ({', '.join(sorted(SUBSYSTEMS))}) or add a new subsystem "
                                  "to SUBSYSTEMS in scripts/lint/lint-module-layout.py.")
                body = item.child_by_field_name("body")
                if body:
                    scope(body, folder / name, folder / name)
                    continue
                if explicit:
                    target = Path(os.path.normpath(attribute_base / explicit))
                    if target.is_file() and (target.stem == name or
                            (target.name == "mod.rs" and target.parent.name == name)):
                        visit(target, target.parent)
                    else:
                        errors.append(f"{location}: #[path] for mod {name} must name an existing {name}.rs or {name}/mod.rs: {target}")
                    continue
                candidates = [folder / f"{name}.rs", folder / name / "mod.rs"]
                found = [candidate for candidate in candidates if candidate.is_file()]
                if len(found) == 1:
                    visit(found[0], folder / name)
                else:
                    errors.append(f"{location}: mod {name} requires exactly one of "
                                  f"{candidates[0]} or {candidates[1]}")
        scope(root, children, path.parent)

    for target in targets:
        visit(target, target.parent)
    if scan_orphans:
        for path in sorted(set(src.rglob("*.rs")) - visited):
            errors.append(f"{path}: file has no matching module declaration in its parent")
    return errors


if __name__ == "__main__":
    main()

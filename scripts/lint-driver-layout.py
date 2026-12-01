"""Check Rust file modules below each workspace package's src/drivers."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

from architecture_browser.symbols import rust_parser

SUBSYSTEMS = frozenset("debug display firmware gpu interrupt mmc net pci reset rng serial timer usb virtio watchdog wifi".split())


def check(src, parser, check_names):
    directory = src / "drivers"
    roots = [p for p in (src / "drivers.rs", directory / "mod.rs") if p.is_file()]
    if not roots and not directory.exists():
        return []
    if len(roots) != 1:
        return [f"{directory}: expected exactly one module root: drivers.rs or drivers/mod.rs"]
    errors = []
    visited = set()

    def visit(path, children):
        visited.add(path)
        root = parser.parse(path.read_bytes()).root_node

        def scope(node, folder):
            for item in node.named_children:
                if item.type != "mod_item":
                    continue
                name = item.child_by_field_name("name").text.decode().removeprefix("r#")
                location = f"{path}:{item.start_point[0] + 1}"
                if check_names and folder == directory and name not in SUBSYSTEMS:
                    errors.append(f"{location}: drivers::{name} needs a subsystem. Select an existing "
                                  f"subsystem ({', '.join(sorted(SUBSYSTEMS))}) or add a new subsystem "
                                  "to SUBSYSTEMS in scripts/lint-driver-layout.py.")
                body = item.child_by_field_name("body")
                if body:
                    scope(body, folder / name)
                    continue
                candidates = [folder / f"{name}.rs", folder / name / "mod.rs"]
                found = [candidate for candidate in candidates if candidate.is_file()]
                if len(found) == 1:
                    visit(found[0], folder / name)
                else:
                    errors.append(f"{location}: mod {name} requires exactly one of "
                                  f"{candidates[0]} or {candidates[1]}")
        scope(root, children)

    visit(roots[0], directory)
    for path in sorted(set(directory.rglob("*.rs")) - visited):
        errors.append(f"{path}: file has no matching module declaration in its parent")
    return errors


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--subsystems", action="store_true")
    options = args.parse_args()
    parser = rust_parser()
    if parser is None:
        sys.exit("Install tree-sitter==0.21.3 and tree-sitter-languages to check driver layout.")
    root = Path(__file__).resolve().parents[1]
    os.chdir(root)
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--offline", "--no-deps", "--format-version=1"], cwd=root))
    errors = []
    for package in metadata["packages"]:
        src = Path(package["manifest_path"]).parent.relative_to(root) / "src"
        errors.extend(check(src, parser, options.subsystems))
    if errors:
        sys.exit("\n".join(errors))


if __name__ == "__main__":
    main()

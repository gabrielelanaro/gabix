"""Extract a reusable inventory of the Git-visible tree and public interfaces."""

import json
import tomllib

from .compiler_calls import compiled_calls
from pathlib import Path
from runpy import run_path

from .symbols import add_symbols
from .rust_graphs import graph_inventory


SCRIPTS = Path(__file__).resolve().parents[1]
ROOT = SCRIPTS.parent
SCHEMA_VERSION = 1
INVENTORY_NAME = "project-inventory.json"


def read_audit(root):
    return run_path(str(SCRIPTS / "audit-layout.py"))["build_audit"](root)


def assemble_tree(root, audit):
    """Give each inventory entry one parent and keep nested repos opaque."""
    directories = {
        Path(row["path"]): {**row, "name": Path(row["path"]).name or root.name, "children": {}}
        for row in audit["directories"]
    }
    for path, directory in directories.items():
        if path != Path("."):
            directories[path.parent]["children"][path.name] = directory

    for row in audit["files"]:
        path = Path(row["path"])
        if path in directories and row["kind"] == "repository":
            directories[path]["kind"] = "repository"
        else:
            directories[path.parent]["children"][path.name] = {**row, "name": path.name}
    return directories[Path(".")]


def extract_inventory(root):
    audit = read_audit(root)
    tree = assemble_tree(root, audit)
    inventory = {
        "schema_version": SCHEMA_VERSION,
        "directory_count": len(audit["directories"]),
        "root": tree,
        "rules": audit["rules"],
        "symbol_coverage": add_symbols(root, tree),
    }
    manifest_path = root / "Cargo.toml"
    manifest = tomllib.loads(manifest_path.read_text()) if manifest_path.exists() else {}
    metadata = manifest.get("workspace", {}).get("metadata", {})
    builds = metadata.get("architecture-browser", {}).get("builds", {})
    graphs = graph_inventory(inventory, lambda path: (root / path).read_bytes(),
                             resolve_syntax=not builds)
    if graphs is not None:
        if builds:
            graphs["calls"] = compiled_calls(root, graphs["calls"]["nodes"], builds)
        inventory["rust_graphs"] = graphs
    return inventory


def write_inventory(inventory, output):
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(inventory, indent=2) + "\n", encoding="utf-8")


def validate_inventory(inventory):
    if not isinstance(inventory, dict) or inventory.get("schema_version") != SCHEMA_VERSION:
        raise ValueError(f"expected project inventory schema version {SCHEMA_VERSION}")
    if not isinstance(inventory.get("root"), dict) or not isinstance(inventory["root"].get("children"), dict):
        raise ValueError("project inventory has no directory tree")
    coverage = inventory.get("symbol_coverage")
    if not isinstance(coverage, dict) or not isinstance(inventory.get("directory_count"), int):
        raise ValueError("project inventory is missing coverage or directory counts")
    if not all(isinstance(coverage.get(key), list) for key in ("languages", "incomplete_paths")):
        raise ValueError("project inventory is missing symbol coverage details")


def load_inventory(path):
    inventory = json.loads(path.read_text(encoding="utf-8"))
    validate_inventory(inventory)
    return inventory

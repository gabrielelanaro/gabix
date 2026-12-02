"""Extract a reusable inventory of the Git-visible tree and public interfaces."""

from __future__ import annotations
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


def extract_inventory(root: Path, *, cargo_cache: Path | None = None) -> dict:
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
            graphs["calls"] = compiled_calls(root, graphs["calls"]["nodes"], builds, cargo_cache)
        module_dependencies(graphs)
        inventory["rust_graphs"] = graphs
    return inventory


def read_audit(root: Path) -> dict:
    return run_path(str(Path(__file__).with_name("audit-layout.py")))["build_audit"](root)


def assemble_tree(root: Path, audit: dict) -> dict:
    """Give each inventory entry one parent and keep nested repos opaque."""
    directories: dict[Path, dict] = {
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


def module_dependencies(graphs: dict) -> None:
    modules = graphs["modules"]
    evidence = list(modules["edges"])
    known = {node["id"] for node in modules["nodes"]}
    for kind in ("calls", "types"):
        graph = graphs[kind]
        owners = {node["id"]: "::".join([node["package"], *node["module"]])
                  for node in graph["nodes"] if "module" in node}
        for edge in graph["edges"]:
            source, target = owners.get(edge["from"]), owners.get(edge["to"])
            if source in known and target in known and source != target:
                evidence.append({**edge, "from": source, "to": target})
    pairs = {}
    for edge in evidence:
        pair = edge["from"], edge["to"]
        dependency = pairs.setdefault(pair, {"from": pair[0], "to": pair[1], "label": "depends on",
                                            "path": edge["path"], "lines": set()})
        if dependency["path"] == edge["path"]:
            dependency["lines"].update(edge["lines"])
    modules["edges"] = [{**edge, "lines": sorted(edge["lines"])} for _, edge in sorted(pairs.items())]


def write_inventory(inventory: dict, output: Path) -> None:
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(inventory, indent=2) + "\n", encoding="utf-8")


def load_inventory(path: Path) -> dict:
    inventory = json.loads(path.read_text(encoding="utf-8"))
    validate_inventory(inventory)
    return inventory


def validate_inventory(inventory: dict) -> None:
    if not isinstance(inventory, dict) or inventory.get("schema_version") != SCHEMA_VERSION:
        raise ValueError(f"expected project inventory schema version {SCHEMA_VERSION}")
    if not isinstance(inventory.get("root"), dict) or not isinstance(inventory["root"].get("children"), dict):
        raise ValueError("project inventory has no directory tree")
    coverage = inventory.get("symbol_coverage")
    if not isinstance(coverage, dict) or not isinstance(inventory.get("directory_count"), int):
        raise ValueError("project inventory is missing coverage or directory counts")
    if not all(isinstance(coverage.get(key), list) for key in ("languages", "incomplete_paths")):
        raise ValueError("project inventory is missing symbol coverage details")

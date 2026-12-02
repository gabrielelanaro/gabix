"""Check every workspace dependency declaration reported by Cargo."""
from __future__ import annotations
import json
import os
from pathlib import Path
import subprocess
import sys


def main() -> None:
    root = Path(__file__).resolve().parents[2]
    command = [os.environ.get("CARGO", "cargo"), "metadata", "--offline",
               "--format-version", "1", "--no-deps"]
    workspace = json.loads(subprocess.check_output(command, cwd=root))
    allowed = workspace["metadata"]["allowed-dependencies"]
    packages = workspace["packages"]
    by_directory = {Path(p["manifest_path"]).parent.resolve(): p["name"] for p in packages}
    members = set(by_directory.values())
    errors = []
    for name in sorted(members.symmetric_difference(allowed)):
        errors.append(f"{name}: workspace members and dependency policy must match")
    for package in packages:
        name = package["name"]
        directory = Path(package["manifest_path"]).parent
        if directory != root / "crates" / name:
            errors.append(f"{name}: place this package in crates/{name}/")
        permitted = set(allowed.get(name, []))
        for unknown in sorted(permitted - members):
            errors.append(f"{name}: unknown package in dependency policy: {unknown}")
        for dependency in package["dependencies"]:
            if dependency.get("path"):
                target = by_directory.get(Path(dependency["path"]).resolve())
                if target and target not in permitted:
                    kind = dependency["kind"] or "normal"
                    errors.append(f"{name} -> {target}: forbidden {kind} dependency")
    if errors:
        sys.exit("\n".join(errors))
    if "--build-script" in sys.argv:
        for path in [root / "Cargo.toml", Path(__file__), *(p["manifest_path"] for p in packages)]:
            print(f"cargo::rerun-if-changed={path}")


if __name__ == "__main__":
    main()

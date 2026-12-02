"""Build the offline gabix architecture map from the current Git working tree."""
from __future__ import annotations
import argparse
import json
from pathlib import Path

import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from architecture_browser.inventory import (
    INVENTORY_NAME, assemble_tree, extract_inventory, load_inventory, read_audit, write_inventory,
)

from architecture_browser.render import write_html

ROOT = Path(__file__).resolve().parents[2]
TEMPLATE = ROOT / "scripts/architecture_browser/architecture-map.html"

# One count per reviewed design issue. All anchors must still match in order.
# Re-review the evidence when either implementation changes.
CHECKS = [
    ("TCP", "Accepted sends bypass flow control and retry tracking", "The x86 server advances its send sequence for each outgoing chunk. The Pi sender retains pending data and limits writes to the advertised window.", "crates/gabix-x86_64/src/net/tcp.rs",
     ["pub fn send(&self, payload:", "for chunk in payload.chunks(SEND_MSS)", "connection.send_next = connection.send_next.wrapping_add(chunk.len() as u32)"]),
    ("Descriptors", "Fixed descriptor numbers for Pi sockets", "The Pi listener and stream have global descriptor numbers. x86 resolves socket handles through the calling process’s table.", "crates/gabix-arm-pi2/src/board/socket_hooks.rs",
     ["const LISTENER: u32 = 3;", "const STREAM: u32 = 4;"]),
    ("Syscalls", "Socket availability depends on the Wi-Fi uploader", "The Pi socket syscall handler checks the uploader’s running flag. Process state should determine access to descriptors.", "crates/gabix-arm-pi2/src/board/socket_hooks.rs",
     ["pub fn syscall(", "if !super::wifi::running()"]),
    ("Networking", "A socket wait drives board management", "Waiting on a socket constructs a UART console and calls the board network loop. This couples socket blocking to board servicing.", "crates/gabix-arm-pi2/src/board/socket_hooks.rs",
     ["fn wait_for(", "crate::console::Pl011::new(", "crate::poll_ethernet_and_reply("]),
]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--canvas", action="store_true", help="Build the interactive directory canvas.")
    source = parser.add_mutually_exclusive_group()
    source.add_argument("--root", type=Path, default=ROOT, help="Git checkout to inspect.")
    source.add_argument("--inventory", type=Path, help="Render the canvas from a saved project inventory.")
    parser.add_argument("--output", type=Path, help="Destination for the standalone HTML file.")
    args = parser.parse_args()

    if args.inventory and not args.canvas:
        parser.error("--inventory requires --canvas")
    root_path = args.root.resolve()
    if args.canvas:
        inventory_path = args.inventory or root_path / "target" / INVENTORY_NAME
        output = args.output or inventory_path.with_name("layout-canvas.html")
        if output.resolve() == inventory_path.resolve():
            parser.error("the HTML output must use a different path from the JSON inventory")
        if args.inventory is None:
            write_inventory(extract_inventory(root_path), inventory_path)
        try:
            data = load_inventory(inventory_path)
        except (OSError, ValueError) as error:
            parser.error(f"{inventory_path}: {error}")
        write_html(data, output)
        root = data["root"]
        print(f"{output.resolve()}: {data['directory_count']:,} directories, {root['files']:,} files"
              f" · inventory {inventory_path.resolve()}")
    else:
        audit = read_audit(root_path)
        data = build_map(root_path, audit)
        output = args.output or root_path / "target" / "architecture-map.html"
        render_html(data, TEMPLATE, output)
        root = data["root"]
        print(f"{output.resolve()}: {len(audit['directories']):,} directories, {root['files']:,} files, "
              f"{root['findings']:,} layout findings, {root['behavior_count']} behavioral observations")


def build_map(root: Path, audit: dict) -> dict:
    """Add source-backed observations to the legacy architecture map."""
    tree = assemble_tree(root, audit)
    behavior_paths = {check[3] for check in CHECKS}

    def add_behavior(node: dict) -> int:
        if "children" in node:
            count = sum(add_behavior(child) for child in node["children"].values())
        else:
            path = node["path"]
            issues = []
            if node["kind"] == "file" and path in behavior_paths:
                issues = findings(path, (root / path).read_text(errors="replace").splitlines())
            node["behavior"] = issues
            count = len(issues)
        node["behavior_count"] = count
        return count

    add_behavior(tree)
    return {"root": tree, "rules": audit["rules"]}


def findings(path: str, lines: list[str]) -> list[dict]:
    result = []
    for category, title, reason, owner, anchors in CHECKS:
        if path != owner:
            continue
        evidence = []
        start = 0
        for anchor in anchors:
            index = next((i for i in range(start, len(lines)) if anchor in lines[i]), None)
            if index is None:
                break
            evidence.append([index + 1, lines[index].strip()])
            start = index + 1
        else:
            result.append(dict(category=category, title=title, reason=reason, evidence=evidence))
    return result


def render_html(data: dict, template: Path, output: Path) -> None:
    # Escaping '<' keeps data from ending the HTML script element.
    payload = json.dumps(data, ensure_ascii=True, separators=(",", ":")).replace("<", "\\u003c")
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(template.read_text().replace("<!-- AUDIT_JSON -->", payload, 1), encoding="utf-8")


if __name__ == "__main__":
    main()

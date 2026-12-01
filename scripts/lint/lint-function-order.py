"""Check caller-before-callee ordering using the architecture browser's rustc graph."""
from collections import defaultdict
import sys

from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from architecture_browser.inventory import ROOT, extract_inventory


def violations(graph):
    nodes = {node["id"]: node for node in graph["nodes"] if "line" in node}
    calls = defaultdict(set)
    for edge in graph["edges"]:
        caller, callee = edge["from"], edge["to"]
        if caller in nodes and callee in nodes and nodes[caller]["path"] == nodes[callee]["path"]:
            calls[caller].add(callee)

    def reaches(start, goal):
        pending = [start]
        seen = set()
        while pending:
            current = pending.pop()
            if current == goal:
                return True
            if current not in seen:
                seen.add(current)
                pending.extend(calls.get(current, ()))
        return False

    findings = []
    for caller, targets in calls.items():
        for callee in targets:
            source, target = nodes[caller], nodes[callee]
            if source["line"] > target["line"] and not reaches(callee, caller):
                findings.append((source["path"], source["line"], source["qualified_name"],
                                 target["line"], target["qualified_name"]))
    return sorted(findings)


def main():
    graph = extract_inventory(ROOT).get("rust_graphs", {}).get("calls", {})
    if graph.get("resolver") != "rustc":
        sys.exit("Function-order lint requires the Rust parser and configured rustc builds.")
    findings = violations(graph)
    for path, line, caller, target_line, callee in findings:
        print(f"{path}:{line}: place caller {caller} above {callee} (line {target_line})")
    print(f"{len(findings)} reversed call pairs in {len({item[0] for item in findings})} files")
    return bool(findings)


if __name__ == "__main__":
    sys.exit(main())

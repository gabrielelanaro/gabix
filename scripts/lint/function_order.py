"""Shared caller-before-callee rule for same-file Rust and Python calls."""
from __future__ import annotations
from collections import defaultdict


def violations(graph: dict) -> list[tuple[str, int, str, int, str]]:
    nodes = {node['id']: node for node in graph['nodes'] if 'line' in node}
    calls = defaultdict(set)
    for edge in graph['edges']:
        caller, callee = edge['from'], edge['to']
        if caller in nodes and callee in nodes and nodes[caller]['path'] == nodes[callee]['path']:
            calls[caller].add(callee)

    findings = []
    for caller, targets in calls.items():
        for callee in targets:
            source, target = nodes[caller], nodes[callee]
            if source['line'] > target['line'] and not reaches(calls, callee, caller):
                findings.append((source['path'], source['line'], source['qualified_name'],
                                 target['line'], target['qualified_name']))
    return sorted(findings)


def reaches(calls: dict[str, set[str]], start: str, goal: str) -> bool:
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

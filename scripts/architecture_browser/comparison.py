"""Validate plans against the inventory endpoints they reference."""

from __future__ import annotations
from collections.abc import Iterator
import re


from .inventory import validate_inventory


def validate_comparison(comparison: dict) -> None:
    def paths(node: dict) -> Iterator[str]:
        yield node["path"]
        for symbol in (*node.get("exports", []), *node.get("implementations", [])):
            yield f'{node["path"]}/@{symbol["category"]}/{symbol["name"]}'
        for child in node.get("children", {}).values():
            yield from paths(child)

    try:
        title = comparison["title"]
        changes = comparison["changes"]
        if not isinstance(title, str) or not title.strip() or not isinstance(changes, list):
            raise ValueError("expected a title and an ordered list of changes")
        snapshots = {}
        for side in ("before", "after"):
            inventory = comparison[side]
            validate_inventory(inventory)
            snapshots[side] = set(paths(inventory["root"]))
        for change in changes:
            if not isinstance(change.get("note", ""), str) or not (change.get("before") or change.get("after")):
                raise ValueError("each change needs an endpoint and may include a note")
            if "operation" in change:
                symbol = change.get("before")
                if (change["operation"] != "make-private" or not isinstance(symbol, str)
                        or not re.fullmatch(r".+/@[^/]+/.+", symbol) or change.get("after") is not None
                        or symbol in snapshots["after"]):
                    raise ValueError("make-private requires a symbol absent from the proposed public interface")
            for side, available in snapshots.items():
                path = change.get(side)
                if side == "after" and isinstance(path, list):
                    if not change.get("before") or len(path) < 2 or len(set(path)) != len(path):
                        raise ValueError("a split needs one source and at least two distinct destinations")
                    candidates = path
                else:
                    candidates = [] if path is None else [path]
                for candidate in candidates:
                    if candidate not in available:
                        raise ValueError(f"{side} path is missing from its inventory: {candidate}")
    except (AttributeError, KeyError, TypeError, RecursionError) as error:
        raise ValueError("invalid comparison structure") from error

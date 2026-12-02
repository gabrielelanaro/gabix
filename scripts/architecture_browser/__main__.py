"""Extract, compare, and preview Git project architecture."""

from __future__ import annotations
import argparse
import asyncio
import json
from pathlib import Path

from .comparison import validate_comparison
from .inventory import INVENTORY_NAME, ROOT, extract_inventory, load_inventory, validate_inventory, write_inventory
from .preview import publish, serve_canvas
from .render import write_html


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    extract = commands.add_parser("extract", help="Extract the Git-visible tree and Rust graphs as JSON.")
    extract.add_argument("--root", type=Path, default=ROOT, help="Git checkout to inspect.")
    extract.add_argument("--output", type=Path, help=f"JSON file (default: target/{INVENTORY_NAME}).")

    compose = commands.add_parser("compose", help="Validate a plan against two extracted inventories.")
    for name in ("before", "after", "plan", "output"):
        compose.add_argument(name, type=Path)

    render = commands.add_parser("render", help="Write a standalone HTML page.")
    render.add_argument("snapshot", type=Path)
    render.add_argument("output", type=Path)

    for name, description in (
        ("serve", "Serve an inventory or comparison on loopback."),
        ("publish", "Send a comparison to a running preview."),
    ):
        command = commands.add_parser(name, help=description)
        command.add_argument("snapshot", type=Path)
        command.add_argument("--port", type=int, default=8766)

    args = parser.parse_args()
    try:
        if args.command == "extract":
            root = args.root.resolve()
            output = args.output or root / "target" / INVENTORY_NAME
            write_inventory(extract_inventory(root), output)
            print(output.resolve())
            return
        if args.command == "compose":
            plan = json.loads(args.plan.read_text(encoding="utf-8"))
            if not isinstance(plan, dict):
                raise ValueError("expected a plan with a title and changes")
            comparison = {**plan, "before": load_inventory(args.before), "after": load_inventory(args.after)}
            validate_comparison(comparison)
            write_inventory(comparison, args.output)
            print(args.output.resolve())
            return

        snapshot = json.loads(args.snapshot.read_text(encoding="utf-8"))
        if isinstance(snapshot, dict) and "root" in snapshot and args.command != "publish":
            validate_inventory(snapshot)
        else:
            validate_comparison(snapshot)
        if args.command == "render":
            if args.snapshot.resolve() == args.output.resolve():
                raise ValueError("HTML output must use a different path from the input JSON")
            write_html(snapshot, args.output)
            print(args.output.resolve())
        elif args.command == "serve":
            asyncio.run(serve_canvas(snapshot, args.port))
        else:
            asyncio.run(publish(snapshot, args.port))
    except ModuleNotFoundError as error:
        if error.name and error.name.startswith("websockets"):
            parser.error("live mode requires websockets 15.0.1")
        raise
    except (OSError, ValueError) as error:
        parser.error(str(error))
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()

"""Reject try_ on Rust function names chosen by this project."""

from collections.abc import Iterator
import os
from pathlib import Path
import subprocess
import warnings

from tree_sitter import Node
from tree_sitter_languages import get_parser


ROOT = Path(__file__).resolve().parents[2]


def main() -> int:
    with warnings.catch_warnings():
        warnings.simplefilter("ignore", FutureWarning)
        parser = get_parser("rust")
    paths = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", "*.rs"], cwd=ROOT
    )
    count = 0
    for raw in sorted(set(paths.split(b"\0")) - {b""}):
        relative = Path(os.fsdecode(raw))
        path = ROOT / relative
        if path.is_symlink() or not path.is_file():
            continue
        for line, name in findings(parser.parse(path.read_bytes()).root_node):
            print(f"{relative}:{line}: {name}: name the operation without try_; "
                  "use Result for failure or Option for ordinary absence")
            count += 1
    print(f"{count} Rust function naming findings")
    return int(count != 0)


def findings(node: Node) -> Iterator[tuple[int, str]]:
    if node.type in {"function_item", "function_signature_item"}:
        body = node.parent
        owner = body.parent if body and body.type == "declaration_list" else None
        inherited = owner and (owner.type == "foreign_mod_item" or
                               owner.type == "impl_item" and owner.child_by_field_name("trait"))
        name = node.child_by_field_name("name")
        if name and not inherited:
            identifier = name.text.decode().removeprefix("r#")
            if identifier.startswith("try_"):
                yield name.start_point[0] + 1, identifier
    for child in node.named_children:
        yield from findings(child)


if __name__ == "__main__":
    raise SystemExit(main())

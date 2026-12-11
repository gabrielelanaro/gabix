"""Check that stateful Rust types are reduced to typestate normal form."""

from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from architecture_browser.inventory import ROOT
from architecture_browser.typestate.__main__ import check_workspace


def main() -> int:
    target = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / 'crates'
    return check_workspace(target, root=ROOT)


if __name__ == '__main__':
    raise SystemExit(main())

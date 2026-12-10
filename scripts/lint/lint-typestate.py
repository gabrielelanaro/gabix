"""Check that stateful Rust types are reduced to typestate normal form."""

from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from architecture_browser.inventory import ROOT
from architecture_browser.typestate.__main__ import normal_form_violations, scan_entries


def main() -> int:
    target = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / 'crates'
    _, entries = scan_entries(target)
    count = 0
    for entry in entries:
        rel = (
            entry.path.relative_to(ROOT).as_posix()
            if entry.path.is_relative_to(ROOT)
            else entry.path.as_posix()
        )
        for reason in normal_form_violations(entry):
            print(f'{rel}:{entry.line}: {entry.struct_name}: {reason}')
            count += 1
    print(f'{count} typestate normal-form findings across {len(entries)} targets')
    return int(bool(count))


if __name__ == '__main__':
    raise SystemExit(main())

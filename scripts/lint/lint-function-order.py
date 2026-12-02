"""Check caller-before-callee ordering using the architecture browser's rustc graph."""
from pathlib import Path
import sys

from function_order import violations

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from architecture_browser.inventory import ROOT, extract_inventory


def main():
    graph = extract_inventory(ROOT).get('rust_graphs', {}).get('calls', {})
    if graph.get('resolver') != 'rustc':
        sys.exit('Function-order lint requires the Rust parser and configured rustc builds.')
    findings = violations(graph)
    for path, line, caller, target_line, callee in findings:
        print(f'{path}:{line}: place caller {caller} above {callee} (line {target_line})')
    print(f'{len(findings)} reversed Rust call pairs in {len({item[0] for item in findings})} files')
    return bool(findings)


if __name__ == '__main__':
    sys.exit(main())

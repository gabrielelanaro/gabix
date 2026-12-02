"""Check caller-before-callee ordering using the architecture browser's rustc graph."""
from __future__ import annotations

import fcntl
import hashlib
from importlib.metadata import version
import json
import os
import shlex
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib

from function_order import violations

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from architecture_browser.inventory import ROOT, extract_inventory

Finding = tuple[str, int, str, int, str]


def main() -> bool:
    cache = ROOT / 'target/rust-function-order'
    cache.mkdir(parents=True, exist_ok=True)
    # Cargo locks individual builds, not the subsequent scan of their LLVM files.
    with (cache / 'lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        findings, hit = check(ROOT, cache)
    for path, line, caller, target_line, callee in findings:
        print(f'{path}:{line}: place caller {caller} above {callee} (line {target_line})')
    print(f'{len(findings)} reversed Rust call pairs in {len({item[0] for item in findings})} files'
          + (' (cached)' if hit else ''))
    return bool(findings)


def check(root: Path, cache: Path) -> tuple[list[Finding], bool]:
    key = fingerprint(root)
    result = cache / 'findings.json'
    # Cargo tracks the wrapper path but not changes to the wrapper's implementation.
    wrapper_hash = hashlib.sha256((root / 'scripts/architecture_browser/rustc_ir.py').read_bytes()).hexdigest()
    cargo_cache = cache / 'cargo' / wrapper_hash
    findings = read_findings(result, key, cargo_inputs(root, cargo_cache))
    if findings is not None:
        return findings, True
    graph = extract_inventory(root, cargo_cache=cargo_cache).get('rust_graphs', {}).get('calls', {})
    if graph.get('resolver') != 'rustc':
        sys.exit('Function-order lint requires the Rust parser and configured rustc builds.')
    findings = violations(graph)
    if fingerprint(root) != key:
        sys.exit('Rust analysis inputs changed during lint; rerun before trusting these results.')
    deps = cargo_inputs(root, cargo_cache)
    if deps is None:
        return findings, False  # No complete dependency manifest: do not claim a cache hit.
    with tempfile.NamedTemporaryFile(mode='w', dir=cache, delete=False) as temp:
        json.dump({'key': key, 'deps': deps, 'findings': findings}, temp)
    os.replace(temp.name, result)
    return findings, False


def fingerprint(root: Path) -> str:
    """Hash working-tree contents, not HEAD or mtimes. Never persist environment values."""
    digest = hashlib.sha256()

    def add(data: bytes) -> None:
        digest.update(len(data).to_bytes(8, 'big'))
        digest.update(data)

    cargo_home = Path(os.environ.get('CARGO_HOME', Path.home() / '.cargo'))
    dirs = (cargo_home, *((p / '.cargo') for p in (root, *root.parents)))
    files = {d / name for d in dirs for name in ('config', 'config.toml')}
    files.update(root / name for name in ('Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'rust-toolchain',
                                          'scripts/lint/lint-function-order.py', 'scripts/lint/function_order.py',
                                          'scripts/lint/requirements.txt'))
    files.update((root / 'scripts/architecture_browser').glob('*.py'))
    manifest = tomllib.loads((root / 'Cargo.toml').read_text())
    for member in manifest['workspace']['members']:
        for directory in root.glob(member):
            files.update(p for p in directory.rglob('*') if p.is_file())
    for build in manifest['workspace']['metadata']['architecture-browser']['builds'].values():
        target = build if isinstance(build, str) else build['target']
        if target.endswith('.json'):
            files.add(root / target)
    # The syntax inventory is based on git-visible files; staging a previously ignored
    # source or removing an untracked source can change which declarations are mapped.
    add(subprocess.check_output(['git', 'ls-files', '-co', '--exclude-standard', '-z', '--', '*.rs'], cwd=root))
    for path in sorted(files):
        add(os.fsencode(path))
        add(b'present' + path.read_bytes() if path.is_file() else b'absent')
    for command in (['rustc', '-vV'], ['rustc', '--print', 'sysroot'], ['cargo', '-V']):
        add(subprocess.check_output(command, cwd=root))
    add(str(sys.version_info).encode())
    for package in ('tree-sitter', 'tree-sitter-languages'):
        add(version(package).encode())
    for name, value in sorted(os.environ.items()):
        if name.startswith(('CARGO', 'RUST', 'GABIX_', 'CC_', 'CFLAGS_', 'LD_')) or name in ('PATH', 'CC', 'CFLAGS', 'LD', 'LDFLAGS', 'SDKROOT'):
            add(os.fsencode(name))
            add(os.fsencode(value))
    return digest.hexdigest()


def cargo_inputs(root: Path, cache: Path) -> str | None:
    """Cover include_bytes!, linker scripts and transitive paths outside member directories."""
    manifest = tomllib.loads((root / 'Cargo.toml').read_text())
    builds = manifest['workspace']['metadata']['architecture-browser']['builds']
    files: set[Path] = set()
    digest = hashlib.sha256()
    try:
        for build, config in builds.items():
            target = config if isinstance(config, str) else config['target']
            binary = build if isinstance(config, str) else config.get('bin', build)
            depfile = cache / build / Path(target).stem / 'debug' / f'{binary}.d'
            _, inputs = depfile.read_text().split(': ', 1)
            for name in shlex.split(inputs):
                files.add((root / name).resolve())
        for path in sorted(files):
            digest.update(os.fsencode(path) + b'\0')
            digest.update(hashlib.sha256(path.read_bytes()).digest())
    except (OSError, ValueError):
        return None
    return digest.hexdigest()


def read_findings(path: Path, key: str, deps: str | None) -> list[Finding] | None:
    if deps is None:
        return None
    try:
        data = json.loads(path.read_bytes())
        if (not isinstance(data, dict) or data.get('key') != key or data.get('deps') != deps
                or not isinstance(data.get('findings'), list)):
            return None
        rows = []
        for row in data['findings']:
            if not isinstance(row, list) or len(row) != 5:
                return None
            source, line, caller, target_line, callee = row
            if not (isinstance(source, str) and type(line) is int and isinstance(caller, str)
                    and type(target_line) is int and isinstance(callee, str)):
                return None
            rows.append((source, line, caller, target_line, callee))
        return rows
    except (OSError, ValueError):
        return None


if __name__ == '__main__':
    sys.exit(main())

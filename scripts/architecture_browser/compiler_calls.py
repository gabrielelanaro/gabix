"""Resolve direct calls by joining rustc LLVM symbols to Rust declaration sites."""
from __future__ import annotations
from collections import defaultdict
from contextlib import nullcontext
import filecmp
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

from .linked_calls import inspect_image, llvm_tools

WRAPPER = Path(__file__).with_name("rustc_ir.py").resolve()
SYMBOL = r'@("[^"]+"|[-a-zA-Z$._0-9]+)\('
DEFINITION = re.compile(r'^define .*?' + SYMBOL + r'.*!dbg !(\d+)')
CALL = re.compile(r'\b(?:call|invoke)\b[^@]*?' + SYMBOL)
DEBUG = re.compile(r'!dbg !(\d+)')
FILE = re.compile(r'^!(\d+) = !DIFile\(filename: "([^"]+)", directory: "([^"]*)"')
FUNCTION = re.compile(r'^!(\d+) = distinct !DISubprogram\(name: "([^"]+)", .*?file: !(\d+), line: (\d+)')
LOCATION = re.compile(r'^!(\d+) = !DILocation\(line: (\d+), column: (\d+)')


Site = tuple[str, str, tuple[int, int] | None]


class MissingCompilerOutput(ValueError):
    """The saved Cargo units cannot be paired unambiguously with their LLVM IR."""


def compiled_calls(root: Path, nodes: list[dict], builds: dict, cargo_cache: Path | None = None) -> dict:
    try:
        return collect_calls(root, nodes, builds, cargo_cache)
    except MissingCompilerOutput:
        if cargo_cache is None:
            raise
        # IR is an extra wrapper output, not something Cargo repairs on a fresh unit.
        # Never silently skip it or consume an older sibling. Rebuild in isolation.
        return collect_calls(root, nodes, builds, None)


def collect_calls(root: Path, nodes: list[dict], builds: dict, cargo_cache: Path | None) -> dict:
    declarations = {(n["path"], n["line"], n["id"].rsplit(":", 1)[1]): n["id"] for n in nodes}
    owners = {(n["path"], line): n["id"] for n in nodes
              for line in range(n["line"], n["end_line"] + 1)}
    external, references = defaultdict(set), defaultdict(set)
    other_references = defaultdict(set)
    entries = []
    tools = llvm_tools()
    emitted = set()
    edges = defaultdict(set)
    (root / "target").mkdir(exist_ok=True)
    if cargo_cache is not None:
        cargo_cache.mkdir(parents=True, exist_ok=True)
    with (nullcontext(cargo_cache) if cargo_cache else tempfile.TemporaryDirectory(dir=root / "target")) as scratch:
        placeholder = Path(scratch) / "analysis-input.bin"
        if not placeholder.is_file() or placeholder.read_bytes() != bytes(32):
            placeholder.write_bytes(bytes(32))
        for build, config in builds.items():
            settings = {"target": config} if isinstance(config, str) else config
            binary = settings.get("bin", build)
            output = Path(scratch) / build
            args = ["cargo", "build", "--locked", "--bin", binary, "--package",
                    settings.get("package", binary), "--target", settings["target"],
                    "--target-dir", str(output)]
            if cargo_cache is not None:
                # Match the content-based result key even when tools preserve source mtimes.
                args.extend(['-Z', 'checksum-freshness'])
            if "features" in settings:
                args.extend(["--no-default-features", "--features", ",".join(settings["features"])])
            env = {**os.environ, "RUSTC_WORKSPACE_WRAPPER": str(WRAPPER), **settings.get("env", {})}
            env.update({key: str(placeholder) for key in settings.get("placeholder-files", [])})
            if "rustflags" in settings:
                env["RUSTFLAGS"] = settings["rustflags"]
            modules, image = build_artifacts(root, args, env, binary)
            symbols, closure_owners, sites, refs, other_refs = {}, {}, [], [], []
            for module in modules:
                names, closures, calls, addresses, other = read_module(module, root, declarations, owners)
                closure_owners.update(closures)
                refs.extend(addresses)
                other_refs.extend(other)
                symbols.update(names)
                sites.extend(calls)
            if not symbols:
                raise ValueError(f"No workspace functions mapped from {binary} compiler output")
            with image.open("rb") as stream:
                if stream.read(4) == b"\x7fELF":
                    entries.append(inspect_image(image, tools, symbols, closure_owners, nodes,
                                                 build, edges, external))
            for name, target in other_refs:
                if target in symbols:
                    other_references[symbols[target]].add(name)
            for caller, target, location in refs:
                if target in symbols:
                    references[symbols[target]].add((caller, (location or (0, 0))[0]))
            emitted.update(symbols.values())
            for caller, target, location in sites:
                if target in symbols:
                    edges[caller, symbols[target]].add(location or (0, 0))

    indexed = [n for n in nodes if n["id"] in emitted]
    for node in indexed:
        node["entrypoint"] = any(entry["function"] == node["id"] for entry in entries)
        node["other_callers"] = sorted(external[node["id"]])
        node["references"] = sorted(references[node["id"]])
        node["other_references"] = sorted(other_references[node["id"]])
    return {"entries": entries, "nodes": indexed, "edges": [
        {"from": caller, "to": target, "label": "calls", "path": caller.rsplit(":", 2)[0],
         "lines": sorted({line for line, _ in sites if line}), "first_column": min(sites)[1]}
        for (caller, target), sites in sorted(edges.items())],
        "source_functions": len(nodes), "resolver": "rustc", "builds": list(builds)}


def build_artifacts(root: Path, args: list[str], env: dict[str, str], binary: str) -> tuple[list[Path], Path]:
    """Use Cargo's current artifact set, not old LLVM files left in deps/."""
    result = subprocess.run([*args, '--message-format=json-render-diagnostics'], cwd=root,
                            env=env, stdout=subprocess.PIPE, text=True, check=True)
    modules: set[Path] = set()
    image = None
    for line in result.stdout.splitlines():
        artifact = json.loads(line)
        if artifact['reason'] != 'compiler-artifact' or not Path(artifact['manifest_path']).is_relative_to(root):
            continue
        if artifact['executable'] and artifact['target']['name'] == binary:
            image = Path(artifact['executable'])
            # Cargo reports the public executable, not its hashed deps/ filename.
            # Resolve the current one by content (Cargo may copy rather than hardlink it).
            stem = binary.replace('-', '_')
            siblings = [p for p in (image.parent / 'deps').glob(f'{stem}-*')
                        if re.fullmatch(r'[0-9a-f]+', p.name[len(stem) + 1:])
                        and filecmp.cmp(image, p, shallow=False)]
            if len(siblings) != 1:
                raise MissingCompilerOutput(f'Cannot identify unique compiler output for {image}')
            modules.add(siblings[0].with_suffix('.ll'))
        else:
            for filename in artifact['filenames']:
                lib = Path(filename)
                if lib.suffix == '.rlib':
                    modules.add(lib.with_name(lib.stem.removeprefix('lib') + '.ll'))
    if image is None:
        raise ValueError(f'Cargo did not produce executable {binary}')
    for module in modules:
        if not module.is_file():
            raise MissingCompilerOutput(f'Missing LLVM IR: {module}')
    return sorted(modules), image


def read_module(path: Path, root: Path, declarations: dict[tuple[str, int, str], str], owners: dict[tuple[str, int], str]) -> tuple[dict[str, str], dict[str, str], list[Site], list[Site], list[tuple[str, str]]]:
    files, functions, locations, definitions = {}, {}, {}, {}
    sites = []
    references = []
    tables = {}
    caller = None
    with path.open() as stream:
        for line in stream:
            if line.startswith("define "):
                match = DEFINITION.match(line)
                caller = match[1] if match else None
                if match and caller:
                    definitions[caller] = match[2]
            elif line.startswith("}"):
                caller = None
            elif line.startswith("@") and " = " in line:
                table, definition = line.split(" = ", 1)
                pointers = re.findall(r'\bptr @([-\w.$]+)', definition)
                if pointers:
                    tables[table[1:]] = pointers
            elif caller and not line.lstrip().startswith(";") and "@" in line:
                debug = DEBUG.search(line)
                references.extend((caller, target, debug[1] if debug else None)
                                  for target in re.findall(r'@([-\w.$]+)(?![-\w.$(])', line))
                match = CALL.search(line)
                if not match:
                    continue
                # Indirect calls can pass a direct function as an argument.
                # Only a symbol in the callee position is a direct call.
                prefix = line[:match.start(1)-1]
                if re.search(r'(?:%[-\w.]+|\basm\b).*?\(', prefix):
                    continue
                debug = DEBUG.search(line)
                sites.append((caller, match[1], debug[1] if debug else None))
            elif line.startswith("!"):
                if match := FILE.match(line):
                    file = Path(match[3]) / match[2]
                    if file.is_relative_to(root):
                        files[match[1]] = file.relative_to(root).as_posix()
                elif match := FUNCTION.match(line):
                    functions[match[1]] = (match[3], int(match[4]), match[2])
                elif match := LOCATION.match(line):
                    locations[match[1]] = (int(match[2]), int(match[3]))
    symbols, closure_owners = {}, {}
    for symbol, debug in definitions.items():
        if debug in functions:
            file, line, name = functions[debug]
            node = declarations.get((files.get(file), line, name.split("<")[0]))
            if not node and name.startswith("{closure"):
                owner = owners.get((files.get(file), line))
                if owner:
                    closure_owners[symbol] = owner
            if node:
                symbols[symbol] = node
    origins = {**symbols, **closure_owners}
    def located(records: list[tuple[str, str, str | None]]) -> list[Site]:
        return [(origins[caller], target, locations.get(debug)) for caller, target, debug in records
                if caller in origins]
    # Constant hook tables and vtables are private to each LLVM module.
    # Record who takes the table address separately from proven calls.
    table_refs = [(caller, member, debug) for caller, table, debug in references
                  for member in tables.get(table, ())]
    other_refs = []
    for caller, target, _ in references + table_refs:
        if caller not in origins and definitions.get(caller) in functions:
            _, _, name = functions[definitions[caller]]
            other_refs.append((name, target))
    return symbols, closure_owners, located(sites), located(references + table_refs), other_refs

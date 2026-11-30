"""Resolve direct calls by joining rustc LLVM symbols to Rust declaration sites."""
from collections import defaultdict
import os
from pathlib import Path
import re
import subprocess
import tempfile

WRAPPER = Path(__file__).with_name("rustc_ir.py").resolve()
SYMBOL = r'@("[^"]+"|[-a-zA-Z$._0-9]+)\('
DEFINITION = re.compile(r'^define .*?' + SYMBOL + r'.*!dbg !(\d+)')
CALL = re.compile(r'\b(?:call|invoke)\b[^@]*?' + SYMBOL)
DEBUG = re.compile(r'!dbg !(\d+)')
FILE = re.compile(r'^!(\d+) = !DIFile\(filename: "([^"]+)", directory: "([^"]*)"')
FUNCTION = re.compile(r'^!(\d+) = distinct !DISubprogram\(name: "([^"]+)", .*?file: !(\d+), line: (\d+)')
LOCATION = re.compile(r'^!(\d+) = !DILocation\(line: (\d+), column: (\d+)')


def read_module(path, root, declarations):
    files, functions, locations, definitions = {}, {}, {}, {}
    sites = []
    caller = None
    with path.open() as stream:
        for line in stream:
            if line.startswith("define "):
                match = DEFINITION.match(line)
                caller = match[1] if match else None
                if caller:
                    definitions[caller] = match[2]
            elif line.startswith("}"):
                caller = None
            elif caller and (match := CALL.search(line)):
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
                    functions[match[1]] = (match[3], int(match[4]), match[2].split("<")[0])
                elif match := LOCATION.match(line):
                    locations[match[1]] = (int(match[2]), int(match[3]))
    symbols = {}
    for symbol, debug in definitions.items():
        if debug in functions:
            file, line, name = functions[debug]
            node = declarations.get((files.get(file), line, name))
            if node:
                symbols[symbol] = node
    return symbols, [(caller, target, locations.get(debug)) for caller, target, debug in sites
                     if caller in symbols]


def compiled_calls(root, nodes, builds):
    declarations = {(n["path"], n["line"], n["id"].rsplit(":", 1)[1]): n["id"] for n in nodes}
    emitted = set()
    edges = defaultdict(set)
    (root / "target").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=root / "target") as scratch:
        for binary, target in builds.items():
            output = Path(scratch) / binary
            subprocess.run(["cargo", "build", "--locked", "--bin", binary, "--package", binary,
                            "--target", target, "--target-dir", str(output)], cwd=root, check=True,
                           env={**os.environ, "RUSTC_WORKSPACE_WRAPPER": str(WRAPPER)})
            symbols, sites = {}, []
            for module in output.glob("*/debug/deps/*.ll"):
                names, calls = read_module(module, root, declarations)
                symbols.update(names)
                sites.extend(calls)
            if not symbols:
                raise ValueError(f"No workspace functions mapped from {binary} compiler output")
            emitted.update(symbols.values())
            for caller, target, location in sites:
                if target in symbols:
                    edges[symbols[caller], symbols[target]].add(location or (0, 0))

    indexed = [n for n in nodes if n["id"] in emitted]
    return {"nodes": indexed, "edges": [
        {"from": caller, "to": target, "label": "calls", "path": caller.rsplit(":", 2)[0],
         "lines": sorted({line for line, _ in sites if line}), "first_column": min(sites)[1]}
        for (caller, target), sites in sorted(edges.items())],
        "source_functions": len(nodes), "resolver": "rustc", "builds": list(builds)}

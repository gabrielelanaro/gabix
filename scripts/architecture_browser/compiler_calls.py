"""Resolve direct calls by joining rustc LLVM symbols to Rust declaration sites."""
from collections import defaultdict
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


def read_module(path, root, declarations, owners):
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
                if caller:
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
    def located(records):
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


def compiled_calls(root, nodes, builds):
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
    with tempfile.TemporaryDirectory(dir=root / "target") as scratch:
        placeholder = Path(scratch) / "analysis-input.bin"
        placeholder.write_bytes(bytes(32))
        for build, config in builds.items():
            settings = {"target": config} if isinstance(config, str) else config
            binary = settings.get("bin", build)
            output = Path(scratch) / build
            args = ["cargo", "build", "--locked", "--bin", binary, "--package",
                    settings.get("package", binary), "--target", settings["target"],
                    "--target-dir", str(output)]
            if "features" in settings:
                args.extend(["--no-default-features", "--features", ",".join(settings["features"])])
            env = {**os.environ, "RUSTC_WORKSPACE_WRAPPER": str(WRAPPER), **settings.get("env", {})}
            env.update({key: str(placeholder) for key in settings.get("placeholder-files", [])})
            if "rustflags" in settings:
                env["RUSTFLAGS"] = settings["rustflags"]
            subprocess.run(args, cwd=root, check=True, env=env)
            symbols, closure_owners, sites, refs, other_refs = {}, {}, [], [], []
            for module in output.glob("*/debug/deps/*.ll"):
                names, closures, calls, addresses, other = read_module(module, root, declarations, owners)
                closure_owners.update(closures)
                refs.extend(addresses)
                other_refs.extend(other)
                symbols.update(names)
                sites.extend(calls)
            if not symbols:
                raise ValueError(f"No workspace functions mapped from {binary} compiler output")
            image = next(output.glob(f"*/debug/{binary}"))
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

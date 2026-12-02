"""Read entry addresses and direct control transfers from linked kernel images."""
from __future__ import annotations
from collections import defaultdict
from pathlib import Path
import re
import subprocess


def llvm_tools() -> Path:
    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
    version = subprocess.check_output(["rustc", "-vV"], text=True)
    match = re.search(r"^host: (.+)$", version, re.M)
    if not match:
        raise ValueError("rustc did not report a host triple")
    host = match[1]
    return Path(sysroot) / "lib/rustlib" / host / "bin"


def inspect_image(image: Path, tools: Path, symbols: dict[str, str], closure_owners: dict[str, str], nodes: list[dict], binary: str, edges: dict[tuple[str, str], set[tuple[int, int]]], external: dict[str, set[str]]) -> dict:
    def run(tool: str, *args: str) -> str:
        return subprocess.check_output([tools / tool, *args, image], text=True)

    header = run("llvm-objdump", "-f")
    entry = re.search(r"start address: (0x[\da-fA-F]+)", header)
    entry_address = int(entry[1], 16) if entry else None
    names = {}
    for line in run("llvm-nm", "--defined-only", "--demangle").splitlines():
        match = re.match(r"^([\da-fA-F]+) [tT] (.+)$", line)
        if match:
            names[int(match[1], 16)] = match[2]

    # Naked assembly definitions can lack a DISubprogram. Match a complete
    # demangled Cargo path only when it identifies a single declaration.
    by_name = defaultdict(list)
    for node in nodes:
        path = node["package"].replace("-", "_") + "::" + node["qualified_name"]
        by_name[path].append(node["id"])

    lines = run("llvm-objdump", "-d", "--no-show-raw-insn").splitlines()
    label = re.compile(r"^([\da-fA-F]+) <(.+)>:$")
    branch = re.compile(r"^\s*([\da-f]+):\s+(callq?|blx?|jmpq?|b)\s+0x([\da-f]+) <([^>]+)>")
    for line in lines:
        if match := label.match(line):
            found = by_name.get(names.get(int(match[1], 16)), [])
            if len(found) == 1:
                symbols.setdefault(match[2], found[0])

    start = None
    owner = ""
    entry_name = None
    entry_node = None
    for line in lines:
        if match := label.match(line):
            start, owner = int(match[1], 16), match[2]
            if start == entry_address:
                entry_name, entry_node = owner, symbols.get(owner)
            continue
        match = branch.match(line)
        if not match or match[4] not in symbols:
            continue
        target = symbols[match[4]]
        caller = symbols.get(owner) or closure_owners.get(owner)
        if caller == target and match[2] in {"b", "jmp", "jmpq"}:
            continue
        if caller:
            edges[caller, target].add((0, 0))
        else:
            origin = names.get(start, owner)
            external[target].add(f"{origin} ({binary} + instruction 0x{match[1]})")
        if start == entry_address and entry_node is None and match[2] in {"bl", "blx", "call", "callq"}:
            entry_node = target
    return {"build": binary, "symbol": entry_name, "address": hex(entry_address)
            if entry_address is not None else None, "function": entry_node}

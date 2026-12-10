"""CLI entry point for the GS-CFG typestate analyzer."""

import argparse
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING

from .ir import (
    AndExpr,
    AssignLocal,
    AxisSet,
    Branch,
    Call,
    ConstVal,
    CtorVal,
    EqExpr,
    Expr,
    Goto,
    LocalRef,
    NotExpr,
    OrExpr,
    PathRef,
    Program,
    ReadPath,
    Return,
    Switch,
    UnknownVal,
    WritePath,
)
from .quotient import QuotientResult, TypestateNode, analyze_program
from .rust_lower import (
    find_free_functions,
    find_static_bindings,
    fn_mentions_any,
    is_test_mod,
    lower_rust_file,
    lower_rust_source,
    node_text,
    rust_parser,
    strip_type_name,
)

if TYPE_CHECKING:
    from tree_sitter import Node


@dataclass(frozen=True)
class ScanEntry:
    path: Path
    line: int
    struct_name: str
    method_count: int
    result: QuotientResult


def main() -> int:
    parser = argparse.ArgumentParser(description="Analyze typestate splitting opportunities via GS-CFG IR")
    parser.add_argument("path", type=Path, help="Rust file or directory to analyze (e.g. tcp_socket.rs or crates/)")
    parser.add_argument("--type", dest="target_type", help="Target struct/type name (required unless --scan or --check)")
    parser.add_argument("--scan", action="store_true", help="Scan all Rust files under path for refactoring candidates")
    parser.add_argument("--check", action="store_true", help="Fail with exit code 1 if any typestate normal-form violations exist")
    parser.add_argument("--dump-ir", action="store_true", help="Print lowered GS-CFG IR blocks")
    parser.add_argument("--mermaid", action="store_true", help="Print Mermaid diagram of contracted types")
    args = parser.parse_args()

    if args.check:
        return check_workspace(args.path)

    if args.scan:
        return scan_workspace(args.path)

    if not args.target_type:
        parser.error("--type is required unless --scan or --check is specified")

    program = lower_rust_file(args.path, args.target_type)
    result = analyze_program(program)

    if args.dump_ir:
        print_ir(program)
    print_report(result)
    if args.mermaid:
        print_mermaid(result)
    return 0


def check_workspace(target: Path) -> int:
    _, entries = scan_entries(target)
    count = 0
    for entry in entries:
        reasons = normal_form_violations(entry)
        for reason in reasons:
            print(f"{entry.path.as_posix()}:{entry.line}: {entry.struct_name}: {reason}")
            count += 1
    print(f"{count} typestate normal-form findings across {len(entries)} targets")
    return int(bool(count))


def scan_workspace(target: Path) -> int:
    file_count, entries = scan_entries(target)
    public_splits: list[ScanEntry] = []
    sumtype_narrowing: list[ScanEntry] = []
    other_fsms: list[ScanEntry] = []
    complement_only: list[ScanEntry] = []

    for entry in entries:
        res = entry.result
        if len(res.types) > 1:
            if len(res.public_sccs) > 1:
                public_splits.append(entry)
            elif has_narrowed_fields(res):
                sumtype_narrowing.append(entry)
            else:
                other_fsms.append(entry)
        elif has_narrowed_fields(res):
            sumtype_narrowing.append(entry)
        elif is_internal_fsm(res):
            if has_enum_and_parallel_options(res):
                sumtype_narrowing.append(entry)
            else:
                other_fsms.append(entry)
        elif res.complements:
            complement_only.append(entry)

    print(f"=== Workspace Typestate Scan: {len(entries)} stateful targets across {file_count} Rust files ===\n")

    print(f"1. Public Typestate Splits (|Q(T)| > 1, multiple SCCs): {len(public_splits)}")
    for e in sorted(public_splits, key=lambda x: (-len(x.result.types), -x.method_count, str(x.path))):
        print_typestate_entry(e)

    print(f"\n2. Internal Sum-Type / Field Narrowing Candidates: {len(sumtype_narrowing)}")
    for e in sorted(sumtype_narrowing, key=lambda x: (-len(x.result.types), -x.method_count, str(x.path))):
        if len(e.result.types) > 1:
            print_typestate_entry(e)
        else:
            print_single_fsm_entry(e)

    print(f"\n3. Other Internal FSMs (Already Narrowed / No Parallel Option Split): {len(other_fsms)}")
    for e in sorted(other_fsms, key=lambda x: (-len(x.result.types), -x.method_count, str(x.path))):
        if len(e.result.types) > 1:
            print_typestate_entry(e)
        else:
            print_single_fsm_entry(e)

    if complement_only:
        print(f"\n4. Guard-Only Disjoint Pairs: {len(complement_only)}")
        for e in complement_only:
            c_strs = [f"{c.left}⊥{c.right}" for c in e.result.complements]
            print(f"  - {e.path}:{e.line} {e.struct_name}: {c_strs}")
    return 0


def scan_entries(target: Path) -> tuple[int, list[ScanEntry]]:
    parser = rust_parser()
    if parser is None:
        raise RuntimeError("tree_sitter_languages with 'rust' parser is required")

    files = (
        [target]
        if target.is_file()
        else sorted(p for p in target.rglob("*.rs") if "/tests/" not in p.as_posix())
    )
    entries: list[ScanEntry] = []
    for path in files:
        source = path.read_bytes()
        tree = parser.parse(source)
        for sname, line, mcount in find_scan_targets(tree.root_node):
            prog = lower_rust_source(source, sname)
            res = analyze_program(prog)
            entries.append(ScanEntry(path=path, line=line, struct_name=sname, method_count=mcount, result=res))
    return len(files), entries


def normal_form_violations(entry: ScanEntry) -> list[str]:
    res = entry.result
    prog = res.program
    reasons: list[str] = []
    narrowed = [
        f"Type{t.id}.{fp.name}: {fp.status} -> {fp.projected_type}"
        for t in res.types
        for fp in t.fields
        if fp.status in {"dropped", "narrowed"}
    ]
    if narrowed:
        reasons.append("field narrowing: " + ", ".join(narrowed))
    strict_m = [
        ms.name for ms in res.method_summaries.values()
        if ms.actor == "caller" and ms.visibility == "public" and ms.strict_transition
    ]
    if len(res.types) > 1 and len(res.public_sccs) > 1 and strict_m:
        reasons.append(f"public typestate split ({len(res.types)} types, {len(res.public_sccs)} SCCs): strict={strict_m}")
    if len(res.types) > 1:
        bad_axes = [
            a for a in res.strict_axes
            if prog.axis_domains.get(a) in {"Option", "bool"}
        ]
        if len(res.strict_axes) > 1 or bad_axes:
            reasons.append(f"uncollapsed strict axes: {list(res.strict_axes)}")
    if len(res.types) == 1 and is_internal_fsm(res) and has_enum_and_parallel_options(res):
        opts = [
            f"{fp.name}: {fp.type_name}"
            for fs in prog.variant_fields.values()
            for fp in fs
            if fp.option_inner is not None and not fp.is_public
        ]
        reasons.append(f"parallel Option fields alongside state enum: {opts}")
    return reasons


def print_typestate_entry(e: ScanEntry) -> None:
    res = e.result
    pub_count = sum(1 for m in res.program.methods if m.actor == "caller" and m.visibility == "public")
    strict_m = [ms.name for ms in res.method_summaries.values() if ms.actor == "caller" and ms.strict_transition]
    scc_tag = "1 cyclic SCC" if len(res.public_sccs) == 1 else f"{len(res.public_sccs)} SCCs"
    print(
        f"  * {e.path}:{e.line} {e.struct_name} ({pub_count}/{e.method_count} pub/total methods -> "
        f"{len(res.types)} types, {scc_tag})"
    )
    print(f"      strict axes: {list(res.strict_axes)}, strict transitions: {strict_m}")
    for t in res.types:
        trans = [f"{m}->T{dst[0]}" if len(dst) == 1 else f"{m}->{list(dst)}" for m, dst in t.transitions]
        dn = [f"{fp.name}:{fp.status}({fp.projected_type})" for fp in t.fields if fp.status in {"dropped", "narrowed"}]
        print(f"      Type{t.id}: ctors={list(t.ctors)} trans={trans} methods={list(t.methods)} {dn}")
    if res.complements:
        exact = [f"{c.left} ⊥ {c.right}" for c in res.complements if c.exhaustive]
        if exact:
            print(f"      exact complements: {exact}")


def print_single_fsm_entry(e: ScanEntry) -> None:
    res = e.result
    prog = res.program
    pub_count = sum(1 for m in prog.methods if m.actor == "caller" and m.visibility == "public")
    strict_m = [ms.name for ms in res.method_summaries.values() if ms.actor == "caller" and ms.strict_transition]
    all_fields = [fp for fs in prog.variant_fields.values() for fp in fs]
    parallel_opts = [
        f"{fp.name}: {fp.type_name}"
        for fp in all_fields
        if fp.option_inner is not None and not fp.is_public
    ]
    enum_axes = [
        f"{a} ({prog.axis_domains[a]})"
        for a in sorted(set(res.lifecycle_axes) | set(res.guard_only_axes))
        if prog.axis_domains.get(a) not in {None, "Option", "bool"}
    ]
    print(
        f"  - {e.path}:{e.line} {e.struct_name} ({pub_count}/{e.method_count} pub/total methods): "
        f"strict_axes={list(res.strict_axes)}, strict_transitions={strict_m}, ext_edges={len(res.external_edges)}"
    )
    if res.types:
        dn = [
            f"{fp.name}:{fp.status}({fp.projected_type})"
            for fp in res.types[0].fields
            if fp.status in {"dropped", "narrowed"}
        ]
        if dn:
            print(f"      field narrowing: {dn}")
    if enum_axes:
        print(f"      enum axes: {enum_axes}")
    if res.lifecycle_axes or res.guard_only_axes:
        print(f"      lifecycle={list(res.lifecycle_axes)}, guard_only={list(res.guard_only_axes)}")
    if parallel_opts and prog.state_type not in prog.domains:
        print(f"      parallel Option fields: {parallel_opts}")
    if res.complements:
        c_strs = [
            f"{c.left}⊥{c.right}({'exact' if c.exhaustive else 'disjoint'})"
            for c in res.complements
        ]
        print(f"      guard pairs: {c_strs}")


def find_scan_targets(root: 'Node') -> list[tuple[str, int, int]]:
    structs: list[tuple[str, int]] = []
    method_counts: dict[str, int] = {}

    def visit(node: 'Node') -> None:
        if node.type == "struct_item":
            nm = node.child_by_field_name("name")
            if nm is not None:
                structs.append((node_text(nm), node.start_point[0] + 1))
        elif node.type == "impl_item":
            ty = node.child_by_field_name("type")
            body = node.child_by_field_name("body")
            if ty is not None and body is not None:
                tname = strip_type_name(node_text(ty))
                fns = [c for c in body.named_children if c.type == "function_item"]
                method_counts[tname] = method_counts.get(tname, 0) + len(fns)
        for ch in node.named_children:
            if ch.type == "mod_item" and not is_test_mod(ch):
                body = ch.child_by_field_name("body")
                if body is not None:
                    visit(body)

    for top in root.named_children:
        visit(top)

    struct_names = {sname for sname, _ in structs}
    static_bindings = find_static_bindings(root, struct_names)
    free_fns = find_free_functions(root) if static_bindings else []

    out: list[tuple[str, int, int]] = []
    seen: set[str] = set()
    for sname, line in structs:
        if sname in seen:
            continue
        count = method_counts.get(sname, 0)
        if count >= 2:
            seen.add(sname)
            out.append((sname, line, count))
            continue
        if count == 0 and sname in static_bindings:
            snames = {st for st, _ in static_bindings[sname]}
            touch_count = sum(1 for fn in free_fns if fn_mentions_any(fn, snames))
            if touch_count >= 2:
                seen.add(sname)
                out.append((sname, line, touch_count))
    return out


def has_narrowed_fields(res: QuotientResult) -> bool:
    return any(fp.status in {"dropped", "narrowed"} for t in res.types for fp in t.fields)


def has_enum_and_parallel_options(res: QuotientResult) -> bool:
    prog = res.program
    if prog.state_type in prog.domains:
        return False
    has_enum_axis = any(
        prog.axis_domains.get(a) not in {None, "Option", "bool"}
        for a in set(res.lifecycle_axes) | set(res.guard_only_axes)
    )
    has_parallel_opt = any(
        fp.option_inner is not None and not fp.is_public
        for fs in prog.variant_fields.values()
        for fp in fs
    )
    return has_enum_axis and has_parallel_opt


def is_internal_fsm(res: QuotientResult) -> bool:
    if res.strict_axes:
        return True
    prog = res.program
    if prog.state_type in prog.domains:
        return bool(res.lifecycle_axes or res.guard_only_axes)
    for axis in set(res.lifecycle_axes) | set(res.guard_only_axes):
        dname = prog.axis_domains.get(axis)
        if dname is not None and dname not in {"Option", "bool"}:
            return True
    return False


def print_ir(program: Program) -> None:
    print(f"=== Lowered GS-CFG IR: {program.target} (state={program.state_type}) ===")
    for m in program.methods:
        params_str = ", ".join(m.params)
        print(f"fn {m.owner}::{m.name}({params_str}) [actor={m.actor}, vis={m.visibility}, ctor={m.is_ctor}]")
        for label, bb in m.blocks.items():
            print(f"  {label}:")
            for st in bb.stmts:
                if isinstance(st, ReadPath):
                    print(f"    read {st.path}")
                elif isinstance(st, AssignLocal):
                    print(f"    {st.local} = {fmt_expr(st.expr)}")
                elif isinstance(st, WritePath):
                    print(f"    {st.path} <- {fmt_expr(st.expr)}")
            term = bb.term
            if isinstance(term, Goto):
                print(f"    goto {term.target}")
            elif isinstance(term, Branch):
                print(f"    if {fmt_expr(term.cond)} then {term.true_bb} else {term.false_bb}")
            elif isinstance(term, Switch):
                print(f"    switch {fmt_expr(term.scrutinee)}")
            elif isinstance(term, Call):
                args_str = ", ".join(fmt_expr(a) for a in term.args)
                print(f"    call {term.callee}({args_str}) -> ok:{term.ok_bb} err:{term.err_bb}")
            elif isinstance(term, Return):
                extra = f" ({fmt_expr(term.expr)})" if term.expr is not None else ""
                print(f"    return {term.kind}{extra}")
    print()


def print_report(res: QuotientResult) -> None:
    prog = res.program
    print(f"=== Target: {prog.target} -> State: {prog.state_type} ===")

    print("\n1. Caller Methods (GS-CFG Path Conditions P_m -> Post-States Q_m)")
    for ms in res.method_summaries.values():
        if ms.actor != "caller":
            continue
        if ms.is_ctor:
            q_str = fmt_cube(ms.paths[0][1], prog) if ms.paths else "⊤"
            print(f"  [ctor]             | {ms.name:24s} | Q: {q_str}")
            continue
        tag = "TRANSITION (P∩Q=∅)" if ms.strict_transition else "local             "
        if len(ms.paths) == 1:
            c, w = ms.paths[0]
            print(f"  {tag} | {ms.name:24s} | P: {fmt_cube(c, prog)}")
            if w:
                print(f"  {'':18s} | {'':24s} | Q: {fmt_cube(w, prog)}")
        else:
            print(f"  {tag} | {ms.name:24s} ({len(ms.paths)} paths):")
            for idx, (c, w) in enumerate(ms.paths):
                q_part = f" => Q: {fmt_cube(w, prog)}" if w else ""
                print(f"      path {idx}: P: {fmt_cube(c, prog)}{q_part}")
    inlined = [m.name for m in prog.methods if m.actor == "caller" and m.visibility == "private"]
    if inlined:
        print(f"\n  (inlined private helpers: {inlined})")

    print("\n2. Automatic 3-Way Axis Classification")
    print(f"  Lifecycle  (guarded ∩ mutated): {list(res.lifecycle_axes)}")
    print(f"  Guard-only (guarded \\ mutated): {list(res.guard_only_axes)}")
    print(f"  Write-only (mutated \\ guarded): {list(res.write_only_axes)}")
    print(f"  Strict-transition axes:         {list(res.strict_axes)}")

    print(f"\n3. Disjoint Venn Atoms ({len(res.atoms)} atoms)")
    for idx, atom in enumerate(res.atoms):
        print(f"  A{idx}: {fmt_cube(atom, prog)}")

    print(f"\n4. External / Async Transitions ({len(res.external_edges)} atom edges)")
    for edge in res.external_edges:
        print(f"  A{edge.src_atom} --[{edge.label}]--> A{edge.dst_atom}")
    for ms in res.method_summaries.values():
        if ms.actor == "external" and ms.is_ctor:
            q_str = fmt_cube(ms.paths[0][1], prog) if ms.paths else "⊤"
            print(f"  [ext ctor] {ms.name}: Q = {q_str}")

    if len(res.types) > 1:
        scc_note = ", cyclic internal FSM, 1 SCC" if len(res.public_sccs) == 1 else f", {len(res.public_sccs)} SCCs"
    else:
        scc_note = ""
    print(f"\n5. Contracted Public Typestate Types ({len(res.types)} types{scc_note})")
    for node in res.types:
        print(f"\n  Type{node.id} ({fmt_type_label(node, res)}):")
        if node.ctors:
            print(f"    ctors:          {list(node.ctors)}")
        if node.external_ctors:
            print(f"    external ctors: {list(node.external_ctors)}")
        if node.transitions:
            t_strs = [f"{name} -> {[f'Type{t}' for t in targets]}" for name, targets in node.transitions]
            print(f"    transitions:    {t_strs}")
        if node.methods:
            print(f"    methods:        {list(node.methods)}")
        print("    projected fields:")
        if not node.fields:
            print("      (zero-sized state)")
        for fp in node.fields:
            if fp.status == "dropped":
                print(f"      - [DROPPED]  {fp.name}: {fp.type_name} -> ()")
            elif fp.status == "narrowed":
                print(f"      - [NARROWED] {fp.name}: {fp.type_name} -> {fp.projected_type}")
            elif fp.status == "internal_state":
                print(f"      - [INTERNAL] {fp.name}: {fp.type_name}")
            elif fp.status == "live":
                print(f"      - [LIVE]     {fp.name}: {fp.type_name}")
            else:
                print(f"      - [UNUSED]   {fp.name}: {fp.type_name}")

    print(f"\n6. Disjoint & Complement Pairs ({len(res.complements)} pairs)")
    for cp in res.complements:
        kind = "EXACT COMPLEMENT" if cp.exhaustive else "disjoint        "
        print(f"  [{kind}] within {cp.root_variant}: {cp.left} ⊥ {cp.right} (on {list(cp.axes)})")


def print_mermaid(res: QuotientResult) -> None:
    print("\n7. Mermaid Diagram")
    print("```mermaid")
    print("flowchart LR")
    for node in res.types:
        variants = "/".join(node.root_variants) if node.root_variants else res.program.state_type
        kept = [f"{fp.name}: {fp.projected_type}" for fp in node.fields if fp.status in {"live", "narrowed", "internal_state"}]
        fields_line = ", ".join(kept[:3]) + (", ..." if len(kept) > 3 else "")
        methods_line = ", ".join(node.methods) if node.methods else "(none)"
        print(f'    T{node.id}["Type{node.id}: {variants}<br/>fields: {{{fields_line}}}<br/>methods: {methods_line}"]')
    for node in res.types:
        for mname, targets in node.transitions:
            for dst in targets:
                print(f'    T{node.id} -- "{mname}" --> T{dst}')
    print("```")


def fmt_type_label(node: TypestateNode, res: QuotientResult) -> str:
    if len(node.atoms) == 1:
        return f"A{node.atoms[0]}: {fmt_cube(res.atoms[node.atoms[0]], res.program)}"
    variants = "/".join(node.root_variants) if node.root_variants else res.program.state_type
    atom_list = ", ".join(f"A{a}" for a in node.atoms)
    return f"{variants} [{len(node.atoms)} contracted atoms: {atom_list}]"


def fmt_cube(cube: dict[str, AxisSet], program: Program) -> str:
    parts: list[str] = []
    for axis in sorted(cube):
        dname = program.axis_domains.get(axis)
        dom = program.domains.get(dname) if dname is not None else None
        if cube[axis].is_top(dom):
            continue
        parts.append(f"{axis}={cube[axis].fmt(dom)}")
    return " ∧ ".join(parts) if parts else "⊤"


def fmt_expr(expr: Expr) -> str:
    if isinstance(expr, PathRef):
        return expr.path
    if isinstance(expr, LocalRef):
        return f"${expr.name}"
    if isinstance(expr, ConstVal):
        return f"{expr.domain}::{expr.value}" if expr.domain else expr.value
    if isinstance(expr, CtorVal):
        head = f"{expr.domain}::{expr.tag}" if expr.domain and expr.tag else (expr.tag or "Struct")
        fstr = ", ".join(f"{k}:{fmt_expr(v)}" for k, v in expr.fields)
        return f"{head}({fstr})"
    if isinstance(expr, EqExpr):
        return f"({fmt_expr(expr.lhs)} == {fmt_expr(expr.rhs)})"
    if isinstance(expr, NotExpr):
        return f"!{fmt_expr(expr.inner)}"
    if isinstance(expr, AndExpr):
        return f"({fmt_expr(expr.lhs)} && {fmt_expr(expr.rhs)})"
    if isinstance(expr, OrExpr):
        return f"({fmt_expr(expr.lhs)} || {fmt_expr(expr.rhs)})"
    if isinstance(expr, UnknownVal):
        return "?"
    return repr(expr)


if __name__ == "__main__":
    raise SystemExit(main())

"""CLI entry point for the GS-CFG typestate analyzer."""

import argparse
from pathlib import Path

from .ir import (
    AndExpr,
    AssignLocal,
    AxisSet,
    Branch,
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
from .rust_lower import lower_rust_file


def main() -> int:
    parser = argparse.ArgumentParser(description="Analyze typestate splitting opportunities via GS-CFG IR")
    parser.add_argument("path", type=Path, help="Source file path (e.g. tcp_socket.rs)")
    parser.add_argument("--type", required=True, dest="target_type", help="Target struct/type name")
    parser.add_argument("--dump-ir", action="store_true", help="Print lowered GS-CFG IR blocks")
    parser.add_argument("--mermaid", action="store_true", help="Print Mermaid diagram of contracted types")
    args = parser.parse_args()

    program = lower_rust_file(args.path, args.target_type)
    result = analyze_program(program)

    if args.dump_ir:
        print_ir(program)
    print_report(result)
    if args.mermaid:
        print_mermaid(result)
    return 0


def print_ir(program: Program) -> None:
    print(f"=== Lowered GS-CFG IR: {program.target} (state={program.state_type}) ===")
    for m in program.methods:
        print(f"fn {m.owner}::{m.name} [actor={m.actor}, ctor={m.is_ctor}]")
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

    print(f"\n5. Contracted Public Typestate Types ({len(res.types)} types)")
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

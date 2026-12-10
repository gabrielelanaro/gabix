"""Language-independent symbolic executor and typestate quotient analyzer on GS-CFG IR."""

from collections import defaultdict, deque
from dataclasses import dataclass

from .ir import (
    AndExpr,
    AssignLocal,
    AxisSet,
    Branch,
    Call,
    ConstVal,
    CtorVal,
    Domain,
    EqExpr,
    Expr,
    FieldSpec,
    Goto,
    LocalRef,
    MethodIR,
    NotExpr,
    OrExpr,
    PathRef,
    Program,
    ReadPath,
    Return,
    TOP,
    UnknownVal,
    WritePath,
)


@dataclass(frozen=True)
class MethodSummary:
    name: str
    owner: str
    actor: str
    visibility: str
    is_ctor: bool
    paths: tuple[tuple[dict[str, AxisSet], dict[str, AxisSet]], ...]
    reads: frozenset[str]
    writes: frozenset[str]
    strict_transition: bool


@dataclass(frozen=True)
class ExternalEdge:
    src_atom: int
    dst_atom: int
    label: str


@dataclass(frozen=True)
class FieldProjection:
    name: str
    type_name: str
    status: str  # "live" | "dropped" | "narrowed" | "internal_state" | "unused"
    projected_type: str


@dataclass(frozen=True)
class TypestateNode:
    id: int
    atoms: tuple[int, ...]
    root_variants: tuple[str, ...]
    ctors: tuple[str, ...]
    external_ctors: tuple[str, ...]
    transitions: tuple[tuple[str, tuple[int, ...]], ...]
    methods: tuple[str, ...]
    fields: tuple[FieldProjection, ...]


@dataclass(frozen=True)
class ComplementPair:
    root_variant: str
    left: str
    right: str
    axes: tuple[str, ...]
    exhaustive: bool


@dataclass(frozen=True)
class QuotientResult:
    program: Program
    method_summaries: dict[str, MethodSummary]
    lifecycle_axes: tuple[str, ...]
    guard_only_axes: tuple[str, ...]
    write_only_axes: tuple[str, ...]
    strict_axes: tuple[str, ...]
    atoms: tuple[dict[str, AxisSet], ...]
    external_edges: tuple[ExternalEdge, ...]
    types: tuple[TypestateNode, ...]
    complements: tuple[ComplementPair, ...]
    public_sccs: tuple[tuple[int, ...], ...]


MAX_CALL_DEPTH = 6


def analyze_program(program: Program) -> QuotientResult:
    axis_domains = dict(program.axis_domains)
    caller_methods = {m.name: m for m in program.methods if m.actor == "caller"}
    memo: dict[
        tuple[str, frozenset[tuple[str, AxisSet]], frozenset[tuple[str, AxisSet]], frozenset[tuple[str, Expr]]],
        tuple[
            list[tuple[dict[str, AxisSet], dict[str, AxisSet]]],
            list[tuple[dict[str, AxisSet], dict[str, AxisSet]]],
            frozenset[str],
            frozenset[str],
        ],
    ] = {}
    raw_exec: dict[str, tuple[MethodIR, list[tuple[dict[str, AxisSet], dict[str, AxisSet]]], frozenset[str], frozenset[str]]] = {}
    for method in program.methods:
        if method.actor == "caller" and method.visibility != "public":
            continue
        paths, reads, write_paths = execute_method(method, program, axis_domains, caller_methods, memo)
        raw_exec[method.name] = (method, paths, reads, write_paths)

    # Update axis_domains copy in memory cleanly.
    prog = Program(
        target=program.target,
        state_type=program.state_type,
        domains=program.domains,
        axis_domains=axis_domains,
        variant_fields=program.variant_fields,
        methods=program.methods,
    )

    guarded_axes: set[str] = set()
    mutated_axes: set[str] = set()
    strict_axes_set: set[str] = set()
    method_summaries: dict[str, MethodSummary] = {}

    for mname, (method, paths, reads, write_paths) in raw_exec.items():
        clean_paths: list[tuple[dict[str, AxisSet], dict[str, AxisSet]]] = []
        seen_clean: set[tuple[frozenset[tuple[str, AxisSet]], frozenset[tuple[str, AxisSet]]]] = set()
        for cond, writes in paths:
            clean_c = {a: s for a, s in cond.items() if not s.is_top(domain_of(a, prog))}
            clean_w = dict(writes)
            ck = (frozenset(clean_c.items()), frozenset(clean_w.items()))
            if ck not in seen_clean:
                seen_clean.add(ck)
                clean_paths.append((clean_c, clean_w))
            if method.actor == "caller" and method.visibility == "public" and not method.is_ctor:
                for a in clean_c:
                    guarded_axes.add(a)
                for a in writes:
                    mutated_axes.add(a)
                for a in write_paths:
                    if not a.endswith("@tag") and f"{a}.@tag" not in writes:
                        mutated_axes.add(a)

        strict = False
        if method.actor == "caller" and method.visibility == "public" and not method.is_ctor and clean_paths:
            strict = True
            for cond, clean_w in clean_paths:
                moved = False
                for a, wset in clean_w.items():
                    if a in cond and (cond[a] & wset).is_empty(domain_of(a, prog)):
                        strict_axes_set.add(a)
                        moved = True
                if not moved:
                    strict = False

        method_summaries[mname] = MethodSummary(
            name=mname,
            owner=method.owner,
            actor=method.actor,
            visibility=method.visibility,
            is_ctor=method.is_ctor,
            paths=tuple(clean_paths),
            reads=reads,
            writes=write_paths,
            strict_transition=strict,
        )

    lifecycle = tuple(sorted(guarded_axes & mutated_axes))
    guard_only = tuple(sorted(guarded_axes - mutated_axes))
    write_only = tuple(sorted(mutated_axes - guarded_axes))
    strict_axes = tuple(sorted(strict_axes_set))

    atoms = build_atoms(strict_axes, method_summaries, prog)
    ext_edges, atom_to_type, components = contract_external_edges(
        atoms, strict_axes, method_summaries, prog
    )
    types = build_typestates(components, atom_to_type, atoms, strict_axes, method_summaries, prog)
    types, atom_to_type = prune_unreachable(types, atom_to_type)
    opt_env = propagate_option_tags(types, atom_to_type, atoms, strict_axes, method_summaries, prog)
    types = refine_option_projections(types, opt_env, prog)
    public_sccs = compute_sccs(types)
    complements = detect_complements(method_summaries, prog)

    return QuotientResult(
        program=prog,
        method_summaries=method_summaries,
        lifecycle_axes=lifecycle,
        guard_only_axes=guard_only,
        write_only_axes=write_only,
        strict_axes=strict_axes,
        atoms=tuple(atoms),
        external_edges=tuple(ext_edges),
        types=tuple(types),
        complements=tuple(complements),
        public_sccs=public_sccs,
    )


def execute_method(
    method: MethodIR,
    program: Program,
    axis_domains: dict[str, str],
    caller_methods: dict[str, MethodIR],
    memo: dict[
        tuple[str, frozenset[tuple[str, AxisSet]], frozenset[tuple[str, AxisSet]], frozenset[tuple[str, Expr]]],
        tuple[
            list[tuple[dict[str, AxisSet], dict[str, AxisSet]]],
            list[tuple[dict[str, AxisSet], dict[str, AxisSet]]],
            frozenset[str],
            frozenset[str],
        ],
    ],
) -> tuple[list[tuple[dict[str, AxisSet], dict[str, AxisSet]]], frozenset[str], frozenset[str]]:
    ok_outcomes, _, all_reads, all_writes, _ = execute_cfg(
        method,
        program,
        axis_domains,
        caller_methods,
        memo,
        init_cond={},
        init_writes={},
        init_locals={},
        call_stack=frozenset(),
        max_steps=20000,
    )
    return ok_outcomes, all_reads, all_writes


def execute_cfg(
    method: MethodIR,
    program: Program,
    axis_domains: dict[str, str],
    caller_methods: dict[str, MethodIR],
    memo: dict[
        tuple[str, frozenset[tuple[str, AxisSet]], frozenset[tuple[str, AxisSet]], frozenset[tuple[str, Expr]]],
        tuple[
            list[tuple[dict[str, AxisSet], dict[str, AxisSet]]],
            list[tuple[dict[str, AxisSet], dict[str, AxisSet]]],
            frozenset[str],
            frozenset[str],
        ],
    ],
    init_cond: dict[str, AxisSet],
    init_writes: dict[str, AxisSet],
    init_locals: dict[str, Expr],
    call_stack: frozenset[str],
    max_steps: int,
) -> tuple[
    list[tuple[dict[str, AxisSet], dict[str, AxisSet]]],
    list[tuple[dict[str, AxisSet], dict[str, AxisSet]]],
    frozenset[str],
    frozenset[str],
    bool,
]:
    visited: set[
        tuple[
            str,
            frozenset[tuple[str, AxisSet]],
            frozenset[tuple[str, AxisSet]],
            frozenset[tuple[str, Expr]],
        ]
    ] = set()
    queue: deque[tuple[str, dict[str, AxisSet], dict[str, AxisSet], dict[str, Expr], set[str], set[str]]] = deque()
    queue.append((method.entry, dict(init_cond), dict(init_writes), dict(init_locals), set(), set()))

    ok_outcomes: list[tuple[dict[str, AxisSet], dict[str, AxisSet]]] = []
    err_outcomes: list[tuple[dict[str, AxisSet], dict[str, AxisSet]]] = []
    seen_ok: set[tuple[frozenset[tuple[str, AxisSet]], frozenset[tuple[str, AxisSet]]]] = set()
    seen_err: set[tuple[frozenset[tuple[str, AxisSet]], frozenset[tuple[str, AxisSet]]]] = set()
    all_reads: set[str] = set()
    all_writes: set[str] = set()
    steps = 0
    hit_cycle = False

    def record_ok(cond: dict[str, AxisSet], writes: dict[str, AxisSet]) -> None:
        key = (frozenset(cond.items()), frozenset(writes.items()))
        if key not in seen_ok:
            seen_ok.add(key)
            ok_outcomes.append((cond, writes))

    def record_err(cond: dict[str, AxisSet], writes: dict[str, AxisSet]) -> None:
        key = (frozenset(cond.items()), frozenset(writes.items()))
        if key not in seen_err:
            seen_err.add(key)
            err_outcomes.append((cond, writes))

    while queue and steps < max_steps:
        steps += 1
        bb_label, cond, writes, locals_map, reads, write_paths = queue.popleft()
        const_locals = frozenset(
            (k, v) for k, v in locals_map.items() if isinstance(v, (ConstVal, PathRef))
        )
        visit_key = (bb_label, frozenset(cond.items()), frozenset(writes.items()), const_locals)
        if visit_key in visited:
            continue
        visited.add(visit_key)

        bb = method.blocks.get(bb_label)
        if bb is None:
            continue

        cond = dict(cond)
        writes = dict(writes)
        locals_map = dict(locals_map)
        reads = set(reads)
        write_paths = set(write_paths)

        for stmt in bb.stmts:
            if isinstance(stmt, ReadPath):
                reads.add(stmt.path)
                all_reads.add(stmt.path)
            elif isinstance(stmt, AssignLocal):
                locals_map[stmt.local] = eval_expr(stmt.expr, writes, locals_map)
            elif isinstance(stmt, WritePath):
                apply_write(
                    stmt.path,
                    stmt.expr,
                    writes,
                    locals_map,
                    program,
                    axis_domains,
                    write_paths,
                    all_writes,
                )

        term = bb.term
        if isinstance(term, Goto):
            queue.append((term.target, cond, writes, locals_map, reads, write_paths))
        elif isinstance(term, Branch):
            for c_true in refine_expr(cond, writes, locals_map, term.cond, True, program, axis_domains):
                queue.append((term.true_bb, c_true, writes, locals_map, reads, write_paths))
            for c_false in refine_expr(cond, writes, locals_map, term.cond, False, program, axis_domains):
                queue.append((term.false_bb, c_false, writes, locals_map, reads, write_paths))
        elif isinstance(term, Call):
            arg_vals = tuple(eval_expr(a, writes, locals_map) for a in term.args)
            callee = caller_methods.get(term.callee)
            if callee is None or term.callee in call_stack or len(call_stack) >= MAX_CALL_DEPTH:
                hit_cycle = True
                queue.append((term.ok_bb, cond, writes, locals_map, reads, write_paths))
                if term.err_bb != term.ok_bb:
                    queue.append((term.err_bb, cond, writes, locals_map, reads, write_paths))
                continue

            callee_locals = {p: arg_vals[i] for i, p in enumerate(callee.params) if i < len(arg_vals)}
            cache_key = (
                callee.name,
                frozenset(cond.items()),
                frozenset(writes.items()),
                frozenset(callee_locals.items()),
            )
            cached = memo.get(cache_key)
            if cached is not None:
                ok_out, err_out, c_reads, c_writes = cached
            else:
                ok_out, err_out, c_reads, c_writes, c_cycle = execute_cfg(
                    callee,
                    program,
                    axis_domains,
                    caller_methods,
                    memo,
                    init_cond=cond,
                    init_writes=writes,
                    init_locals=callee_locals,
                    call_stack=call_stack | {callee.name},
                    max_steps=4000,
                )
                if c_cycle:
                    hit_cycle = True
                else:
                    memo[cache_key] = (ok_out, err_out, c_reads, c_writes)

            next_reads = reads | c_reads
            next_write_paths = write_paths | c_writes
            all_reads.update(c_reads)
            all_writes.update(c_writes)
            if term.ok_bb == term.err_bb:
                combined: list[tuple[dict[str, AxisSet], dict[str, AxisSet]]] = []
                seen_comb: set[tuple[frozenset[tuple[str, AxisSet]], frozenset[tuple[str, AxisSet]]]] = set()
                for oc, ow in ok_out + err_out:
                    ck = (frozenset(oc.items()), frozenset(ow.items()))
                    if ck not in seen_comb:
                        seen_comb.add(ck)
                        combined.append((oc, ow))
                if not combined:
                    combined = [(cond, writes)]
                for oc, ow in combined:
                    queue.append((term.ok_bb, oc, ow, locals_map, next_reads, next_write_paths))
            else:
                for oc, ow in ok_out:
                    queue.append((term.ok_bb, oc, ow, locals_map, next_reads, next_write_paths))
                for ec, ew in err_out:
                    queue.append((term.err_bb, ec, ew, locals_map, next_reads, next_write_paths))
        elif isinstance(term, Return):
            if method.is_ctor:
                if term.kind == "reject":
                    record_err(cond, writes)
                elif writes or call_stack:
                    record_ok({} if not call_stack else cond, writes)
                continue
            if method.actor == "external":
                if term.kind != "reject" and (writes or write_paths):
                    record_ok(cond, writes)
                continue
            if term.kind == "accept":
                record_ok(cond, writes)
            elif term.kind == "reject":
                record_err(cond, writes)
            elif term.kind == "bool_expr" and term.expr is not None:
                for c_true in refine_expr(cond, writes, locals_map, term.expr, True, program, axis_domains):
                    record_ok(c_true, writes)
                for c_false in refine_expr(cond, writes, locals_map, term.expr, False, program, axis_domains):
                    record_err(c_false, writes)

    return ok_outcomes, err_outcomes, frozenset(all_reads), frozenset(all_writes), hit_cycle


def apply_write(
    path: str,
    expr: Expr,
    writes: dict[str, AxisSet],
    locals_map: dict[str, Expr],
    program: Program,
    axis_domains: dict[str, str],
    write_paths: set[str],
    all_writes: set[str],
) -> None:
    write_paths.add(path)
    all_writes.add(path)
    val = eval_expr(expr, writes, locals_map)
    if isinstance(val, PathRef):
        if val.path == path or val.path == path.removesuffix(".@tag"):
            return
        # Copying unknown value from another path acts like opaque write.
        val = UnknownVal()

    if isinstance(val, ConstVal):
        if val.domain is not None and val.domain != "bool" and not path.endswith(".@tag"):
            axis = f"{path}.@tag"
            axis_domains.setdefault(axis, val.domain)
        else:
            axis = path
            if val.domain is not None and axis not in axis_domains:
                axis_domains[axis] = val.domain
        writes[axis] = AxisSet(False, frozenset([val.value]))
        return

    if isinstance(val, CtorVal):
        if val.domain is not None and val.tag is not None:
            tag_axis = f"{path}.@tag"
            axis_domains.setdefault(tag_axis, val.domain)
            writes[tag_axis] = AxisSet(False, frozenset([val.tag]))
            sub_base = f"{path}@{val.tag}"
        else:
            sub_base = path
        for fname, fval in val.fields:
            apply_write(
                f"{sub_base}.{fname}",
                fval,
                writes,
                locals_map,
                program,
                axis_domains,
                write_paths,
                all_writes,
            )
        return

    # UnknownVal write
    tag_axis = f"{path}.@tag"
    target = tag_axis if tag_axis in axis_domains else path
    writes[target] = TOP


def refine_expr(
    cond: dict[str, AxisSet],
    writes: dict[str, AxisSet],
    locals_map: dict[str, Expr],
    expr: Expr,
    truth: bool,
    program: Program,
    axis_domains: dict[str, str],
) -> list[dict[str, AxisSet]]:
    if isinstance(expr, NotExpr):
        return refine_expr(cond, writes, locals_map, expr.inner, not truth, program, axis_domains)

    if isinstance(expr, AndExpr):
        if truth:
            res: list[dict[str, AxisSet]] = []
            for c1 in refine_expr(cond, writes, locals_map, expr.lhs, True, program, axis_domains):
                res.extend(refine_expr(c1, writes, locals_map, expr.rhs, True, program, axis_domains))
            return res
        # !A || (A && !B) keeps disjuncts disjoint cleanly.
        res = refine_expr(cond, writes, locals_map, expr.lhs, False, program, axis_domains)
        for c1 in refine_expr(cond, writes, locals_map, expr.lhs, True, program, axis_domains):
            res.extend(refine_expr(c1, writes, locals_map, expr.rhs, False, program, axis_domains))
        return res

    if isinstance(expr, OrExpr):
        if truth:
            res = refine_expr(cond, writes, locals_map, expr.lhs, True, program, axis_domains)
            for c1 in refine_expr(cond, writes, locals_map, expr.lhs, False, program, axis_domains):
                res.extend(refine_expr(c1, writes, locals_map, expr.rhs, True, program, axis_domains))
            return res
        res = []
        for c1 in refine_expr(cond, writes, locals_map, expr.lhs, False, program, axis_domains):
            res.extend(refine_expr(c1, writes, locals_map, expr.rhs, False, program, axis_domains))
        return res

    if isinstance(expr, EqExpr):
        lhs = eval_expr(expr.lhs, writes, locals_map)
        rhs = eval_expr(expr.rhs, writes, locals_map)
        if isinstance(rhs, ConstVal) and isinstance(lhs, PathRef):
            return refine_path_const(cond, writes, lhs.path, rhs, truth, program, axis_domains)
        if isinstance(lhs, ConstVal) and isinstance(rhs, PathRef):
            return refine_path_const(cond, writes, rhs.path, lhs, truth, program, axis_domains)
        if isinstance(lhs, ConstVal) and isinstance(rhs, ConstVal):
            # Already evaluated against a written concrete value!
            if rhs.domain is not None and rhs.domain != "bool":
                eq = (lhs.value == rhs.value)
            elif lhs.domain is not None and lhs.domain != "bool":
                eq = (lhs.value == rhs.value)
            else:
                eq = (lhs.value == rhs.value)
            return [cond] if (eq == truth) else []
        return [cond]

    if isinstance(expr, PathRef):
        val = eval_expr(expr, writes, locals_map)
        if isinstance(val, ConstVal):
            matches = (val.value == "true")
            return [cond] if (matches == truth) else []
        if isinstance(val, PathRef):
            return refine_path_const(
                cond, writes, val.path, ConstVal("true", "bool"), truth, program, axis_domains
            )
        return [cond]

    if isinstance(expr, ConstVal) and expr.domain == "bool":
        matches = (expr.value == "true")
        return [cond] if (matches == truth) else []

    if isinstance(expr, LocalRef):
        val = eval_expr(expr, writes, locals_map)
        if not isinstance(val, LocalRef):
            return refine_expr(cond, writes, locals_map, val, truth, program, axis_domains)
        return [cond]

    return [cond]


def refine_path_const(
    cond: dict[str, AxisSet],
    writes: dict[str, AxisSet],
    path: str,
    const: ConstVal,
    truth: bool,
    program: Program,
    axis_domains: dict[str, str],
) -> list[dict[str, AxisSet]]:
    if const.domain is not None and const.domain != "bool" and not path.endswith(".@tag"):
        axis = f"{path}.@tag"
    else:
        axis = path
    if const.domain is not None and axis not in axis_domains:
        axis_domains[axis] = const.domain
    dom = program.domains.get(axis_domains.get(axis, ""))

    if axis in writes:
        w = writes[axis]
        if w.is_top(dom):
            return [cond]
        if not w.negated and len(w.values) == 1:
            w_val = next(iter(w.values))
            matches = (w_val == const.value)
            return [cond] if (matches == truth) else []

    constraint = AxisSet(False, frozenset([const.value])) if truth else AxisSet(True, frozenset([const.value]))
    cur = cond.get(axis, TOP)
    nxt = (cur & constraint).normalize(dom)
    if nxt.is_empty(dom):
        return []
    out = dict(cond)
    out[axis] = nxt
    return [out]


def eval_expr(expr: Expr, writes: dict[str, AxisSet], locals_map: dict[str, Expr]) -> Expr:
    if isinstance(expr, LocalRef):
        return locals_map.get(expr.name, UnknownVal())
    if isinstance(expr, PathRef):
        # Substitute singleton writes (read-your-own-writes), preserving PathRef otherwise.
        tag_axis = expr.path if expr.path.endswith(".@tag") else f"{expr.path}.@tag"
        if tag_axis in writes:
            w = writes[tag_axis]
            if not w.negated and len(w.values) == 1:
                return ConstVal(next(iter(w.values)), None)
        if expr.path in writes:
            w = writes[expr.path]
            if not w.negated and len(w.values) == 1:
                return ConstVal(next(iter(w.values)), None)
        return expr
    if isinstance(expr, CtorVal):
        new_fields = tuple((k, eval_expr(v, writes, locals_map)) for k, v in expr.fields)
        return CtorVal(expr.domain, expr.tag, new_fields)
    if isinstance(expr, NotExpr):
        return NotExpr(eval_expr(expr.inner, writes, locals_map))
    if isinstance(expr, EqExpr):
        return EqExpr(eval_expr(expr.lhs, writes, locals_map), eval_expr(expr.rhs, writes, locals_map))
    if isinstance(expr, AndExpr):
        return AndExpr(eval_expr(expr.lhs, writes, locals_map), eval_expr(expr.rhs, writes, locals_map))
    if isinstance(expr, OrExpr):
        return OrExpr(eval_expr(expr.lhs, writes, locals_map), eval_expr(expr.rhs, writes, locals_map))
    return expr


def build_atoms(
    strict_axes: tuple[str, ...],
    method_summaries: dict[str, MethodSummary],
    program: Program,
) -> list[dict[str, AxisSet]]:
    if not strict_axes:
        return [{}]

    axis_constraints: dict[str, list[AxisSet]] = defaultdict(list)
    for ms in method_summaries.values():
        for cond, writes in ms.paths:
            for a in strict_axes:
                if a in cond:
                    axis_constraints[a].append(cond[a])
                if a in writes:
                    axis_constraints[a].append(writes[a])

    axis_pieces: dict[str, list[AxisSet]] = {}
    for a in strict_axes:
        dom = domain_of(a, program)
        pieces: list[AxisSet] = [TOP.normalize(dom)]
        for cset in axis_constraints[a]:
            nxt: list[AxisSet] = []
            for p in pieces:
                p_in = (p & cset).normalize(dom)
                p_out = (p & (~cset)).normalize(dom)
                if not p_in.is_empty(dom):
                    nxt.append(p_in)
                if not p_out.is_empty(dom):
                    nxt.append(p_out)
            pieces = nxt
        order_map = {v: i for i, v in enumerate(dom.values)} if dom is not None else {}

        def piece_key(s: AxisSet) -> tuple[bool, int, list[str]]:
            if not s.negated and s.values:
                first_idx = min(order_map.get(v, 999) for v in s.values)
            else:
                first_idx = 999
            return (s.negated, first_idx, sorted(s.values))

        axis_pieces[a] = sorted(pieces, key=piece_key)

    # Respect variant-scoped axes (self@Variant.* active only when self.@tag includes Variant).
    root_axis = "self.@tag"
    if root_axis in strict_axes:
        atoms: list[dict[str, AxisSet]] = []
        sub_axes = [a for a in strict_axes if a != root_axis]
        for rset in axis_pieces[root_axis]:
            rvals = rset.values if not rset.negated else set()
            relevant = [a for a in sub_axes if any(f"@{v}." in a for v in rvals)]
            combos: list[dict[str, AxisSet]] = [{root_axis: rset}]
            for sa in relevant:
                combos = [{**c, sa: sp} for c in combos for sp in axis_pieces[sa]]
            atoms.extend(combos)
        return atoms

    combos = [{}]
    for a in strict_axes:
        combos = [{**c, a: sp} for c in combos for sp in axis_pieces[a]]
    return combos


def contract_external_edges(
    atoms: list[dict[str, AxisSet]],
    strict_axes: tuple[str, ...],
    method_summaries: dict[str, MethodSummary],
    program: Program,
) -> tuple[list[ExternalEdge], dict[int, int], list[tuple[int, ...]]]:
    parent = list(range(len(atoms)))

    def union(x: int, y: int) -> None:
        rx, ry = find(x), find(y)
        if rx != ry:
            parent[ry] = rx

    def find(x: int) -> int:
        while parent[x] != x:
            parent[x] = parent[parent[x]]
            x = parent[x]
        return x

    ext_edges: list[ExternalEdge] = []
    seen_edges: set[tuple[int, int, str]] = set()
    for ms in method_summaries.values():
        if ms.actor != "external" or ms.is_ctor:
            continue
        for cond, writes in ms.paths:
            if not any(a in writes for a in strict_axes):
                continue
            for i, atom in enumerate(atoms):
                if not cube_matches_atom(cond, atom, strict_axes, program):
                    continue
                for j in apply_writes_to_atoms(atom, writes, atoms, strict_axes, program):
                    if i != j:
                        ek = (i, j, ms.name)
                        if ek not in seen_edges:
                            seen_edges.add(ek)
                            ext_edges.append(ExternalEdge(i, j, ms.name))
                            union(i, j)

    groups: dict[int, list[int]] = defaultdict(list)
    for i in range(len(atoms)):
        groups[find(i)].append(i)
    components = [tuple(sorted(comp)) for comp in sorted(groups.values(), key=lambda c: c[0])]
    atom_to_type = {a: tid for tid, comp in enumerate(components) for a in comp}
    return sorted(ext_edges, key=lambda e: (e.src_atom, e.dst_atom, e.label)), atom_to_type, components


def build_typestates(
    components: list[tuple[int, ...]],
    atom_to_type: dict[int, int],
    atoms: list[dict[str, AxisSet]],
    strict_axes: tuple[str, ...],
    method_summaries: dict[str, MethodSummary],
    program: Program,
) -> list[TypestateNode]:
    nodes: list[TypestateNode] = []
    for tid, comp in enumerate(components):
        ctors: list[str] = []
        ext_ctors: list[str] = []
        transitions: list[tuple[str, tuple[int, ...]]] = []
        methods: list[str] = []
        active_method_names: set[str] = set()

        for ms in method_summaries.values():
            if ms.is_ctor:
                matched = any(
                    cube_matches_atom(w, atoms[a], strict_axes, program)
                    for _, w in ms.paths
                    for a in comp
                )
                if matched:
                    if ms.actor == "caller":
                        ctors.append(ms.name)
                    else:
                        ext_ctors.append(ms.name)
                    active_method_names.add(ms.name)
                continue

            if ms.actor != "caller":
                # Check if external mutator operates on any atom in this component (for field liveness).
                if any(cube_matches_atom(c, atoms[a], strict_axes, program) for c, _ in ms.paths for a in comp):
                    active_method_names.add(ms.name)
                continue

            matched_here = False
            targets: set[int] = set()
            for cond, writes in ms.paths:
                for a in comp:
                    if cube_matches_atom(cond, atoms[a], strict_axes, program):
                        matched_here = True
                        for dst_atom in apply_writes_to_atoms(atoms[a], writes, atoms, strict_axes, program):
                            targets.add(atom_to_type[dst_atom])
            if matched_here:
                active_method_names.add(ms.name)
                if targets == {tid}:
                    methods.append(ms.name)
                else:
                    transitions.append((ms.name, tuple(sorted(targets))))

        root_variants = collect_root_variants(comp, atoms, program)
        fields = project_fields(
            comp, atoms, root_variants, strict_axes, active_method_names, method_summaries, program
        )
        nodes.append(TypestateNode(
            id=tid,
            atoms=comp,
            root_variants=root_variants,
            ctors=tuple(ctors),
            external_ctors=tuple(ext_ctors),
            transitions=tuple(transitions),
            methods=tuple(methods),
            fields=tuple(fields),
        ))
    return nodes


def prune_unreachable(
    nodes: list[TypestateNode],
    atom_to_type: dict[int, int],
) -> tuple[list[TypestateNode], dict[int, int]]:
    roots = [node.id for node in nodes if node.ctors or node.external_ctors]
    if not roots:
        return nodes, atom_to_type

    visited_tids: set[int] = set(roots)
    queue: deque[int] = deque(roots)
    while queue:
        tid = queue.popleft()
        for _, targets in nodes[tid].transitions:
            for dst in targets:
                if dst not in visited_tids:
                    visited_tids.add(dst)
                    queue.append(dst)

    if len(visited_tids) == len(nodes):
        return nodes, atom_to_type

    remap = {old_tid: new_tid for new_tid, old_tid in enumerate(sorted(visited_tids))}
    new_nodes: list[TypestateNode] = []
    for old_tid in sorted(visited_tids):
        node = nodes[old_tid]
        new_id = remap[old_tid]
        new_transitions: list[tuple[str, tuple[int, ...]]] = []
        new_methods = list(node.methods)
        for mname, targets in node.transitions:
            remapped = tuple(sorted({remap[d] for d in targets if d in remap}))
            if not remapped:
                continue
            if remapped == (new_id,):
                new_methods.append(mname)
            else:
                new_transitions.append((mname, remapped))
        new_nodes.append(TypestateNode(
            id=new_id,
            atoms=node.atoms,
            root_variants=node.root_variants,
            ctors=node.ctors,
            external_ctors=node.external_ctors,
            transitions=tuple(new_transitions),
            methods=tuple(new_methods),
            fields=node.fields,
        ))

    new_atom_to_type = {a: remap[tid] for a, tid in atom_to_type.items() if tid in remap}
    return new_nodes, new_atom_to_type


def propagate_option_tags(
    nodes: list[TypestateNode],
    atom_to_type: dict[int, int],
    atoms: list[dict[str, AxisSet]],
    strict_axes: tuple[str, ...],
    method_summaries: dict[str, MethodSummary],
    program: Program,
) -> dict[int, dict[str, set[str]]]:
    if not any(node.ctors or node.external_ctors for node in nodes):
        return {}
    opt_dom = program.domains.get("Option")
    if opt_dom is None:
        return {}

    node_opt_axes: dict[int, tuple[str, ...]] = {
        node.id: tuple(f"{fs.path}.@tag" for fs in option_specs_for_node(node, program))
        for node in nodes
    }
    env: dict[int, dict[str, set[str]]] = {
        node.id: {tax: set() for tax in node_opt_axes[node.id]}
        for node in nodes
    }
    reached: set[int] = set()

    for node in nodes:
        for cname in (*node.ctors, *node.external_ctors):
            ms = method_summaries[cname]
            for _, w in ms.paths:
                if not any(cube_matches_atom(w, atoms[a], strict_axes, program) for a in node.atoms):
                    continue
                reached.add(node.id)
                for tax in node_opt_axes[node.id]:
                    if tax in w:
                        env[node.id][tax].update(w[tax].normalize(opt_dom).values)
                    else:
                        env[node.id][tax].update(("None", "Some"))

    changed = True
    while changed:
        changed = False
        for ms in method_summaries.values():
            if ms.is_ctor or (ms.actor == "caller" and ms.visibility != "public"):
                continue
            for cond, writes in ms.paths:
                for src_node in nodes:
                    if src_node.id not in reached:
                        continue
                    contradicted = False
                    for tax, cset in cond.items():
                        cur = env[src_node.id].get(tax)
                        if cur is not None and not (cur & cset.normalize(opt_dom).values):
                            contradicted = True
                            break
                    if contradicted:
                        continue
                    for a in src_node.atoms:
                        if not cube_matches_atom(cond, atoms[a], strict_axes, program):
                            continue
                        for dst_atom in apply_writes_to_atoms(atoms[a], writes, atoms, strict_axes, program):
                            dst_tid = atom_to_type.get(dst_atom)
                            if dst_tid is None:
                                continue
                            if dst_tid not in reached:
                                reached.add(dst_tid)
                                changed = True
                            for tax in node_opt_axes[dst_tid]:
                                if tax in writes:
                                    nxt = set(writes[tax].normalize(opt_dom).values)
                                elif path_valid_for_node(tax, src_node) and env[src_node.id].get(tax):
                                    nxt = set(env[src_node.id][tax])
                                    if tax in cond:
                                        nxt &= cond[tax].normalize(opt_dom).values
                                else:
                                    nxt = {"None", "Some"}
                                target_set = env[dst_tid][tax]
                                if not nxt.issubset(target_set):
                                    target_set.update(nxt)
                                    changed = True

    return env


def refine_option_projections(
    nodes: list[TypestateNode],
    opt_env: dict[int, dict[str, set[str]]],
    program: Program,
) -> list[TypestateNode]:
    if not opt_env:
        return nodes
    out: list[TypestateNode] = []
    for node in nodes:
        env_here = opt_env.get(node.id, {})
        specs = option_specs_for_node(node, program)
        new_fields: list[FieldProjection] = []
        for fp in node.fields:
            matching = [fs for fs in specs if fs.name == fp.name and fs.type_name == fp.type_name]
            if matching and not any(fs.is_public for fs in matching):
                vals: set[str] = set()
                for fs in matching:
                    vals.update(env_here.get(f"{fs.path}.@tag", set()))
                if vals == {"None"}:
                    new_fields.append(FieldProjection(fp.name, fp.type_name, "dropped", "()"))
                    continue
                if vals == {"Some"} and matching[0].option_inner is not None:
                    new_fields.append(
                        FieldProjection(fp.name, fp.type_name, "narrowed", matching[0].option_inner)
                    )
                    continue
            new_fields.append(fp)
        out.append(TypestateNode(
            id=node.id,
            atoms=node.atoms,
            root_variants=node.root_variants,
            ctors=node.ctors,
            external_ctors=node.external_ctors,
            transitions=node.transitions,
            methods=node.methods,
            fields=tuple(new_fields),
        ))
    return out


def compute_sccs(nodes: list[TypestateNode]) -> tuple[tuple[int, ...], ...]:
    if not nodes:
        return ()
    adj: dict[int, list[int]] = {n.id: [] for n in nodes}
    for n in nodes:
        seen_dst: set[int] = set()
        for _, targets in n.transitions:
            for dst in targets:
                if dst not in seen_dst:
                    seen_dst.add(dst)
                    adj[n.id].append(dst)

    index = 0
    indices: dict[int, int] = {}
    lowlink: dict[int, int] = {}
    stack: list[int] = []
    on_stack: set[int] = set()
    sccs: list[tuple[int, ...]] = []

    def strongconnect(v: int) -> None:
        nonlocal index
        indices[v] = index
        lowlink[v] = index
        index += 1
        stack.append(v)
        on_stack.add(v)
        for w in adj[v]:
            if w not in indices:
                strongconnect(w)
                lowlink[v] = min(lowlink[v], lowlink[w])
            elif w in on_stack:
                lowlink[v] = min(lowlink[v], indices[w])
        if lowlink[v] == indices[v]:
            comp: list[int] = []
            while True:
                w = stack.pop()
                on_stack.remove(w)
                comp.append(w)
                if w == v:
                    break
            sccs.append(tuple(sorted(comp)))

    for n in nodes:
        if n.id not in indices:
            strongconnect(n.id)
    return tuple(sorted(sccs, key=lambda c: c[0]))


def option_specs_for_node(node: TypestateNode, program: Program) -> list[FieldSpec]:
    variants = node.root_variants if node.root_variants else ("",)
    return [
        fs
        for var in variants
        for fs in program.variant_fields.get(var, ())
        if fs.option_inner is not None
    ]


def path_valid_for_node(tag_axis: str, node: TypestateNode) -> bool:
    if not node.root_variants:
        return True
    return any(tag_axis.startswith(f"self@{v}.") for v in node.root_variants)


def project_fields(
    comp: tuple[int, ...],
    atoms: list[dict[str, AxisSet]],
    root_variants: tuple[str, ...],
    strict_axes: tuple[str, ...],
    active_methods: set[str],
    method_summaries: dict[str, MethodSummary],
    program: Program,
) -> list[FieldProjection]:
    used_paths: set[str] = set()
    for mname in active_methods:
        ms = method_summaries[mname]
        used_paths.update(ms.reads)
        used_paths.update(ms.writes)

    variants = root_variants if root_variants else ("",)
    projections: list[FieldProjection] = []
    for var in variants:
        for fspec in program.variant_fields.get(var, ()):
            tag_axis = f"{fspec.path}.@tag"
            if fspec.option_inner is not None and not fspec.is_public and tag_axis in strict_axes:
                vals: set[str] = set()
                for a in comp:
                    aset = atoms[a].get(tag_axis)
                    if aset is not None:
                        vals.update(aset.normalize(domain_of(tag_axis, program)).values)
                if vals == {"None"}:
                    projections.append(FieldProjection(fspec.name, fspec.type_name, "dropped", "()"))
                    continue
                if vals == {"Some"}:
                    projections.append(FieldProjection(fspec.name, fspec.type_name, "narrowed", fspec.option_inner))
                    continue

            if tag_axis in strict_axes or fspec.path in strict_axes:
                axis_key = tag_axis if tag_axis in strict_axes else fspec.path
                distinct_vals = {
                    atoms[a][axis_key]
                    for a in comp
                    if axis_key in atoms[a]
                }
                if len(distinct_vals) > 1:
                    projections.append(
                        FieldProjection(fspec.name, fspec.type_name, "internal_state", fspec.type_name)
                    )
                    continue

            is_used = any(
                up == fspec.path or up.startswith(fspec.path + ".") or up.startswith(fspec.path + "@")
                for up in used_paths
            )
            status = "live" if is_used else "unused"
            projections.append(FieldProjection(fspec.name, fspec.type_name, status, fspec.type_name))
    return projections


def detect_complements(
    method_summaries: dict[str, MethodSummary],
    program: Program,
) -> list[ComplementPair]:
    caller_dnfs: dict[str, list[dict[str, AxisSet]]] = {}
    for name, ms in method_summaries.items():
        if ms.actor == "caller" and not ms.is_ctor and ms.paths:
            caller_dnfs[name] = [c for c, _ in ms.paths]

    names = sorted(caller_dnfs)
    pairs: list[ComplementPair] = []
    for i in range(len(names)):
        for j in range(i + 1, len(names)):
            n1, n2 = names[i], names[j]
            d1, d2 = caller_dnfs[n1], caller_dnfs[n2]
            r1 = {c["self.@tag"] for c in d1 if "self.@tag" in c}
            r2 = {c["self.@tag"] for c in d2 if "self.@tag" in c}
            if r1 and r1 == r2 and len(r1) == 1:
                root_set = next(iter(r1))
                root_dom = domain_of("self.@tag", program)
                root_str = root_set.fmt(root_dom)
            elif "self.@tag" not in program.axis_domains:
                root_str = program.state_type
            else:
                continue

            if not dnf_disjoint(d1, d2, program):
                continue

            sub_axes = tuple(sorted((set().union(*(c.keys() for c in d1 + d2))) - {"self.@tag"}))
            if not sub_axes:
                continue

            exhaustive = dnf_exhaustive_over(d1 + d2, sub_axes, program)
            pairs.append(ComplementPair(
                root_variant=root_str,
                left=n1,
                right=n2,
                axes=sub_axes,
                exhaustive=exhaustive,
            ))
    return pairs


def collect_root_variants(
    comp: tuple[int, ...],
    atoms: list[dict[str, AxisSet]],
    program: Program,
) -> tuple[str, ...]:
    dom = domain_of("self.@tag", program)
    if dom is None:
        return ()
    variants: set[str] = set()
    for a in comp:
        rset = atoms[a].get("self.@tag")
        if rset is not None:
            variants.update(rset.normalize(dom).values)
    return tuple(v for v in dom.values if v in variants)


def apply_writes_to_atoms(
    atom: dict[str, AxisSet],
    writes: dict[str, AxisSet],
    atoms: list[dict[str, AxisSet]],
    strict_axes: tuple[str, ...],
    program: Program,
) -> list[int]:
    root_axis = "self.@tag"
    root_changed = (root_axis in writes) and (writes[root_axis] != atom.get(root_axis))
    post: dict[str, AxisSet] = {} if root_changed else dict(atom)
    for a in strict_axes:
        if a in writes:
            post[a] = writes[a]
    return [j for j, a2 in enumerate(atoms) if cube_matches_atom(post, a2, strict_axes, program)]


def cube_matches_atom(
    cube: dict[str, AxisSet],
    atom: dict[str, AxisSet],
    strict_axes: tuple[str, ...],
    program: Program,
) -> bool:
    for a in strict_axes:
        if a not in cube:
            continue
        if a not in atom:
            return False
        if (cube[a] & atom[a]).is_empty(domain_of(a, program)):
            return False
    return True


def dnf_disjoint(
    dnf1: list[dict[str, AxisSet]],
    dnf2: list[dict[str, AxisSet]],
    program: Program,
) -> bool:
    return all(not cubes_compatible(c1, c2, program) for c1 in dnf1 for c2 in dnf2)


def dnf_exhaustive_over(
    dnf: list[dict[str, AxisSet]],
    axes: tuple[str, ...],
    program: Program,
) -> bool:
    axis_pieces: dict[str, list[AxisSet]] = {}
    for a in axes:
        dom = domain_of(a, program)
        pieces: list[AxisSet] = [TOP.normalize(dom)]
        for c in dnf:
            if a in c:
                nxt: list[AxisSet] = []
                for p in pieces:
                    p_in = (p & c[a]).normalize(dom)
                    p_out = (p & (~c[a])).normalize(dom)
                    if not p_in.is_empty(dom):
                        nxt.append(p_in)
                    if not p_out.is_empty(dom):
                        nxt.append(p_out)
                pieces = nxt
        axis_pieces[a] = pieces

    cells: list[dict[str, AxisSet]] = [{}]
    for a in axes:
        cells = [{**cell, a: p} for cell in cells for p in axis_pieces[a]]

    return all(any(cubes_compatible(cell, c, program) for c in dnf) for cell in cells)


def cubes_compatible(
    c1: dict[str, AxisSet],
    c2: dict[str, AxisSet],
    program: Program,
) -> bool:
    for a in set(c1) | set(c2):
        v1 = c1.get(a, TOP)
        v2 = c2.get(a, TOP)
        if (v1 & v2).is_empty(domain_of(a, program)):
            return False
    return True


def domain_of(axis: str, program: Program) -> Domain | None:
    dname = program.axis_domains.get(axis)
    return program.domains.get(dname) if dname is not None else None

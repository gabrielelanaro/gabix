"""Thin mechanical Tree-sitter Rust -> GS-CFG IR lowerer."""

from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING
import warnings

from .ir import (
    AndExpr,
    AssignLocal,
    BUILTIN_DOMAINS,
    BasicBlock,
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
    Stmt,
    Term,
    UnknownVal,
    WritePath,
)

if TYPE_CHECKING:
    from collections.abc import Callable
    from tree_sitter import Node, Parser


WRAPPER_TYPES = frozenset({"Mutex", "IrqMutex", "SpinMutex", "RwLock", "RefCell", "Cell"})


@dataclass
class Schema:
    domains: dict[str, Domain]
    enum_variants: dict[str, dict[str, list[tuple[str, str]]]]
    struct_fields: dict[str, list[tuple[str, str]]]
    public_fields: dict[str, set[str]]
    target_type: str
    state_type: str
    wrapper_field: str | None
    axis_domains: dict[str, str]
    variant_fields: dict[str, tuple[FieldSpec, ...]]


def lower_rust_file(path: Path, target_type: str) -> Program:
    return lower_rust_source(path.read_bytes(), target_type)


def lower_rust_source(source: bytes, target_type: str) -> Program:
    parser = rust_parser()
    if parser is None:
        raise RuntimeError("tree_sitter_languages with 'rust' parser is required")
    tree = parser.parse(source)
    schema = collect_schema(tree.root_node, target_type)
    methods = collect_methods(tree.root_node, schema, parser)
    return Program(
        target=target_type,
        state_type=schema.state_type,
        domains=schema.domains,
        axis_domains=schema.axis_domains,
        variant_fields=schema.variant_fields,
        methods=tuple(methods),
    )


def collect_schema(root: 'Node', target_type: str) -> Schema:
    domains: dict[str, Domain] = dict(BUILTIN_DOMAINS)
    enum_variants: dict[str, dict[str, list[tuple[str, str]]]] = {}
    struct_fields: dict[str, list[tuple[str, str]]] = {}
    public_fields: dict[str, set[str]] = {}

    for node in iter_items(root):
        if node.type == "enum_item":
            ename_node = node.child_by_field_name("name")
            body = node.child_by_field_name("body")
            if ename_node is None or body is None:
                continue
            ename = node_text(ename_node)
            variants: dict[str, list[tuple[str, str]]] = {}
            for vnode in body.named_children:
                if vnode.type != "enum_variant":
                    continue
                vname_node = vnode.child_by_field_name("name")
                if vname_node is None:
                    continue
                vname = node_text(vname_node)
                variants[vname] = parse_variant_fields(vnode)
            domains[ename] = Domain(ename, tuple(variants.keys()))
            enum_variants[ename] = variants
        elif node.type == "struct_item":
            sname_node = node.child_by_field_name("name")
            body = node.child_by_field_name("body")
            if sname_node is None:
                continue
            sname = node_text(sname_node)
            struct_fields[sname] = parse_field_list(body) if body is not None else []
            public_fields[sname] = parse_public_field_names(body) if body is not None else set()

    state_type, wrapper_field = discover_state_type(target_type, struct_fields)
    axis_domains, variant_fields = build_layout(
        state_type, domains, enum_variants, struct_fields, public_fields
    )
    return Schema(
        domains=domains,
        enum_variants=enum_variants,
        struct_fields=struct_fields,
        public_fields=public_fields,
        target_type=target_type,
        state_type=state_type,
        wrapper_field=wrapper_field,
        axis_domains=axis_domains,
        variant_fields=variant_fields,
    )


def build_layout(
    state_type: str,
    domains: dict[str, Domain],
    enum_variants: dict[str, dict[str, list[tuple[str, str]]]],
    struct_fields: dict[str, list[tuple[str, str]]],
    public_fields: dict[str, set[str]],
) -> tuple[dict[str, str], dict[str, tuple[FieldSpec, ...]]]:
    axis_domains: dict[str, str] = {}
    variant_fields: dict[str, tuple[FieldSpec, ...]] = {}

    def register_field(fname: str, fty: str, path: str, is_public: bool = False) -> FieldSpec:
        opt_inner = extract_option_inner(fty)
        base_ty = strip_type_name(fty)
        if opt_inner is not None:
            axis_domains[f"{path}.@tag"] = "Option"
        elif base_ty in domains:
            if base_ty == "bool":
                axis_domains[path] = "bool"
            else:
                axis_domains[f"{path}.@tag"] = base_ty
        return FieldSpec(
            name=fname,
            type_name=fty,
            path=path,
            option_inner=opt_inner,
            is_public=is_public,
        )

    if state_type in enum_variants:
        axis_domains["self.@tag"] = state_type
        for vname, raw_fields in enum_variants[state_type].items():
            specs: list[FieldSpec] = []
            # Flatten single tuple-struct wrapper (e.g. Connection(Connection<G, W>))
            if len(raw_fields) == 1 and raw_fields[0][0] == "0":
                inner_struct = strip_type_name(raw_fields[0][1])
                if inner_struct in struct_fields:
                    pub_set = public_fields.get(inner_struct, set())
                    for fname, fty in struct_fields[inner_struct]:
                        specs.append(
                            register_field(fname, fty, f"self@{vname}.0.{fname}", fname in pub_set)
                        )
                else:
                    specs.append(register_field("0", raw_fields[0][1], f"self@{vname}.0"))
            else:
                for fname, fty in raw_fields:
                    specs.append(register_field(fname, fty, f"self@{vname}.{fname}"))
            variant_fields[vname] = tuple(specs)
    elif state_type in struct_fields:
        pub_set = public_fields.get(state_type, set())
        specs = [
            register_field(fname, fty, f"self.{fname}", fname in pub_set)
            for fname, fty in struct_fields[state_type]
        ]
        variant_fields[""] = tuple(specs)

    return axis_domains, variant_fields


def collect_methods(root: 'Node', schema: Schema, parser: 'Parser') -> list[MethodIR]:
    impls: list['Node'] = [node for node in non_test_items(root) if node.type == "impl_item"]
    const_inits = collect_const_inits(root, schema.target_type)
    target_methods: dict[str, tuple[str, bool]] = {}
    has_public_api = False

    for node in impls:
        ty_node = node.child_by_field_name("type")
        body = node.child_by_field_name("body")
        if ty_node is None or body is None:
            continue
        if strip_type_name(node_text(ty_node)) != schema.target_type:
            continue
        is_trait_impl = node.child_by_field_name("trait") is not None
        for item in body.named_children:
            if item.type != "function_item":
                continue
            fn_name_node = item.child_by_field_name("name")
            if fn_name_node is None:
                continue
            fn_name = node_text(fn_name_node)
            ret_kind = classify_return_kind(item, schema.target_type)
            is_ctor = (not has_self_receiver(item)) and returns_target(item, schema.target_type)
            target_methods[fn_name] = (ret_kind, is_ctor)
            if is_trait_impl or has_visibility(item):
                has_public_api = True

    methods: list[MethodIR] = []
    for node in impls:
        ty_node = node.child_by_field_name("type")
        body = node.child_by_field_name("body")
        if ty_node is None or body is None:
            continue
        owner = strip_type_name(node_text(ty_node))
        is_trait_impl = node.child_by_field_name("trait") is not None
        for item in body.named_children:
            if item.type != "function_item":
                continue
            fn_name_node = item.child_by_field_name("name")
            if fn_name_node is None:
                continue
            fn_name = node_text(fn_name_node)
            if owner == schema.target_type:
                ret_kind = classify_return_kind(item, schema.target_type)
                is_ctor = (not has_self_receiver(item)) and returns_target(item, schema.target_type)
                visibility = (
                    "public" if (not has_public_api) or is_trait_impl or has_visibility(item) else "private"
                )
                params = extract_param_names(item)
                builder = CfgBuilder(
                    schema,
                    parser,
                    root_var="self",
                    is_ctor=is_ctor,
                    ret_kind=ret_kind,
                    target_methods=target_methods,
                    const_inits=const_inits,
                )
                blocks = builder.lower_function(item)
                methods.append(MethodIR(
                    name=fn_name,
                    owner=owner,
                    actor="caller",
                    is_ctor=is_ctor,
                    blocks=blocks,
                    visibility=visibility,
                    params=params,
                ))
            else:
                locked_roots = find_locked_roots(item, schema.wrapper_field)
                for rvar in locked_roots:
                    ret_kind = classify_return_kind(item, schema.target_type)
                    builder = CfgBuilder(
                        schema,
                        parser,
                        root_var=rvar,
                        is_ctor=False,
                        ret_kind=ret_kind,
                        target_methods={},
                        const_inits=const_inits,
                    )
                    blocks = builder.lower_function(item)
                    label = fn_name if len(locked_roots) == 1 else f"{fn_name}[{rvar}]"
                    methods.append(MethodIR(
                        name=label,
                        owner=owner,
                        actor="external",
                        is_ctor=False,
                        blocks=blocks,
                    ))
                if constructs_target(item, schema.target_type):
                    builder = CfgBuilder(
                        schema,
                        parser,
                        root_var="__new__",
                        is_ctor=True,
                        ret_kind="ctor",
                        target_methods={},
                        const_inits=const_inits,
                    )
                    blocks = builder.lower_function(item)
                    methods.append(MethodIR(
                        name=f"{fn_name}[new]",
                        owner=owner,
                        actor="external",
                        is_ctor=True,
                        blocks=blocks,
                    ))

    if not target_methods:
        methods.extend(collect_static_methods(root, schema, parser, const_inits))
    return methods


def collect_static_methods(
    root: 'Node',
    schema: Schema,
    parser: 'Parser',
    const_inits: dict[str, 'Node'],
) -> list[MethodIR]:
    bindings = find_static_bindings(root, {schema.target_type}).get(schema.target_type, [])
    if not bindings:
        return []
    static_names = {sname for sname, _ in bindings}
    free_fns = find_free_functions(root)

    relevant: list['Node'] = [fn for fn in free_fns if fn_mentions_any(fn, static_names)]
    relevant_ids = {id(fn) for fn in relevant}
    changed = True
    while changed:
        changed = False
        priv_names: set[str] = set()
        for fn in relevant:
            if not has_visibility(fn) and not has_extern_qualifier(fn):
                nm = fn.child_by_field_name("name")
                if nm is not None:
                    priv_names.add(node_text(nm))
        if not priv_names:
            break
        for fn in free_fns:
            if id(fn) not in relevant_ids and fn_mentions_any(fn, priv_names):
                relevant.append(fn)
                relevant_ids.add(id(fn))
                changed = True

    if not relevant:
        return []

    free_call_targets: dict[str, tuple[str, bool]] = {}
    has_public_free = False
    for fn in relevant:
        nm = fn.child_by_field_name("name")
        if nm is None:
            continue
        fname = node_text(nm)
        free_call_targets[fname] = (classify_return_kind(fn, schema.target_type), False)
        if has_visibility(fn) or has_extern_qualifier(fn):
            has_public_free = True

    methods: list[MethodIR] = []
    for sname, init_node in bindings:
        builder = CfgBuilder(
            schema,
            parser,
            root_var="self",
            is_ctor=True,
            ret_kind="ctor",
            target_methods={},
            static_names=static_names,
            const_inits=const_inits,
            free_call_targets=free_call_targets,
        )
        blocks = builder.lower_static_init(init_node)
        methods.append(MethodIR(
            name=f"static:{sname}",
            owner=schema.target_type,
            actor="caller",
            is_ctor=True,
            blocks=blocks,
            visibility="public",
            params=(),
        ))

    for fn in relevant:
        nm = fn.child_by_field_name("name")
        if nm is None:
            continue
        fname = node_text(nm)
        visibility = (
            "public"
            if (not has_public_free) or has_visibility(fn) or has_extern_qualifier(fn)
            else "private"
        )
        builder = CfgBuilder(
            schema,
            parser,
            root_var="self",
            is_ctor=False,
            ret_kind=classify_return_kind(fn, schema.target_type),
            target_methods={},
            static_names=static_names,
            const_inits=const_inits,
            free_call_targets=free_call_targets,
        )
        blocks = builder.lower_function(fn)
        methods.append(MethodIR(
            name=fname,
            owner=schema.target_type,
            actor="caller",
            is_ctor=False,
            blocks=blocks,
            visibility=visibility,
            params=extract_param_names(fn),
        ))
    return methods


def find_static_bindings(
    root: 'Node',
    struct_names: set[str],
) -> dict[str, list[tuple[str, 'Node | None']]]:
    bindings: dict[str, list[tuple[str, 'Node | None']]] = {}
    for node in non_test_items(root):
        if node.type != "static_item":
            continue
        name_node = node.child_by_field_name("name")
        type_node = node.child_by_field_name("type")
        value_node = node.child_by_field_name("value")
        if name_node is None or type_node is None:
            continue
        target = unwrap_static_target(node_text(type_node))
        if target in struct_names:
            bindings.setdefault(target, []).append((node_text(name_node), value_node))
    return bindings


def collect_const_inits(root: 'Node', target_type: str) -> dict[str, 'Node']:
    inits: dict[str, 'Node'] = {}
    for node in non_test_items(root):
        if node.type != "impl_item":
            continue
        ty_node = node.child_by_field_name("type")
        body = node.child_by_field_name("body")
        if ty_node is None or body is None or node.child_by_field_name("trait") is not None:
            continue
        if strip_type_name(node_text(ty_node)) != target_type:
            continue
        for item in body.named_children:
            if item.type != "const_item":
                continue
            cname_node = item.child_by_field_name("name")
            cval_node = item.child_by_field_name("value")
            if cname_node is None or cval_node is None:
                continue
            cname = node_text(cname_node)
            inits[f"Self::{cname}"] = cval_node
            inits[f"{target_type}::{cname}"] = cval_node
    return inits


def find_free_functions(root: 'Node') -> list['Node']:
    return [node for node in non_test_items(root) if node.type == "function_item"]


def fn_mentions_any(fn_node: 'Node', names: set[str]) -> bool:
    body = fn_node.child_by_field_name("body")
    if body is None:
        return False
    return bool(collect_identifiers(body) & names)


def non_test_items(root: 'Node') -> list['Node']:
    items: list['Node'] = []
    for ch in root.named_children:
        if ch.type == "mod_item":
            if is_test_mod(ch):
                continue
            items.append(ch)
            body = ch.child_by_field_name("body")
            if body is not None:
                items.extend(non_test_items(body))
        else:
            items.append(ch)
    return items


def is_test_mod(mod_node: 'Node') -> bool:
    name_node = mod_node.child_by_field_name("name")
    if name_node is not None and node_text(name_node) == "tests":
        return True
    prev = mod_node.prev_named_sibling
    while prev is not None and prev.type in {"attribute_item", "line_comment", "block_comment"}:
        if prev.type == "attribute_item" and "cfg(test)" in node_text(prev):
            return True
        prev = prev.prev_named_sibling
    return False


def unwrap_static_target(ty: str) -> str:
    clean = ty.strip().lstrip("&").removeprefix("mut ").strip()
    if clean.startswith("[") and clean.endswith("]") and ";" in clean:
        elem = clean[1:-1].rsplit(";", 1)[0].strip()
        return unwrap_static_target(elem)
    base = strip_type_name(clean)
    if base in WRAPPER_TYPES:
        arg = first_type_arg(clean)
        if arg is not None:
            return unwrap_static_target(arg)
    return base


def has_extern_qualifier(fn_node: 'Node') -> bool:
    for ch in fn_node.named_children:
        if ch.type == "function_modifiers" and any(m.type == "extern_modifier" for m in ch.named_children):
            return True
    return False


def find_locked_roots(fn_node: 'Node', wrapper_field: str | None) -> list[str]:
    roots: list[str] = []
    seen: set[str] = set()
    body = fn_node.child_by_field_name("body")
    if body is None:
        return roots

    def walk(node: 'Node') -> None:
        if node.type == "call_expression":
            fn_expr = node.child_by_field_name("function")
            if fn_expr is not None and fn_expr.type == "field_expression":
                m_node = fn_expr.child_by_field_name("field")
                recv = fn_expr.child_by_field_name("value")
                if m_node is not None and recv is not None and node_text(m_node) in {"lock", "borrow", "borrow_mut"}:
                    root_name = extract_root_var(recv, wrapper_field)
                    if root_name is not None and root_name not in seen:
                        seen.add(root_name)
                        roots.append(root_name)
        for ch in node.children:
            if ch.is_named:
                walk(ch)

    walk(body)
    return roots


def constructs_target(fn_node: 'Node', target_type: str) -> bool:
    body = fn_node.child_by_field_name("body")
    if body is None:
        return False

    found = False

    def walk(node: 'Node') -> None:
        nonlocal found
        if found:
            return
        if node.type == "struct_expression":
            name_node = node.child_by_field_name("name")
            if name_node is not None and strip_type_name(node_text(name_node)) == target_type:
                found = True
                return
        for ch in node.children:
            if ch.is_named:
                walk(ch)

    walk(body)
    return found


class CfgBuilder:
    """Lowers a single Rust function into GS-CFG BasicBlocks."""

    def __init__(
        self,
        schema: Schema,
        parser: 'Parser',
        root_var: str,
        is_ctor: bool,
        ret_kind: str,
        target_methods: dict[str, tuple[str, bool]],
        static_names: set[str] | None = None,
        const_inits: dict[str, 'Node'] | None = None,
        free_call_targets: dict[str, tuple[str, bool]] | None = None,
    ) -> None:
        self.schema = schema
        self.parser = parser
        self.root_var = root_var
        self.is_ctor = is_ctor
        self.ret_kind = ret_kind
        self.target_methods = target_methods
        self.static_names = static_names or set()
        self.const_inits = const_inits or {}
        self.free_call_targets = free_call_targets or {}
        self._expanding_consts: set[str] = set()
        self.blocks: dict[str, BasicBlock] = {}
        self.cur_label = "bb0"
        self.cur_stmts: list[Stmt] = []
        self.bb_counter = 0
        self.tmp_counter = 0
        self.terminated = False
        self.aliases: dict[str, str] = {}
        self.path_types: dict[str, str] = {}
        self.loop_stack: list[tuple[str, str]] = []
        if root_var == "self":
            self.path_types["self"] = schema.state_type
            for vfields in schema.variant_fields.values():
                for fs in vfields:
                    self.path_types[fs.path] = fs.type_name

    def lower_static_init(self, init_node: 'Node | None') -> dict[str, BasicBlock]:
        if init_node is not None:
            node = init_node
            if node.type == "array_expression" and any(ch.type == ";" for ch in node.children):
                first = first_named_child(node)
                if first is not None:
                    node = first
            expr = self.lower_expr(node)
            if isinstance(expr, CtorVal) and (
                expr.domain == self.schema.state_type
                or (expr.domain is None and self.schema.state_type not in self.schema.domains)
            ):
                self.emit(WritePath("self", expr))
        self.finish_block(Return("ctor"))
        return self.blocks

    def lower_function(self, fn_node: 'Node') -> dict[str, BasicBlock]:
        body = fn_node.child_by_field_name("body")
        if body is None:
            self.finish_block(Return("reject" if self.ret_kind in {"bool", "Option", "Result"} else "accept"))
            return self.blocks
        self.lower_block_into(body, self.emit_return_expr)
        if not self.terminated:
            self.finish_block(Return("ctor" if self.is_ctor else "accept"))
        return self.blocks

    def emit_return_expr(self, node: 'Node') -> None:
        if node.type == "return_expression":
            inner = first_named_child(node)
            if inner is None:
                self.finish_block(Return("ctor" if self.is_ctor else "accept"))
                return
            node = inner

        if node.type == "try_expression":
            self.lower_expr(node)
            self.finish_block(Return("ctor" if self.is_ctor else "accept"))
            return

        if node.type == "call_expression":
            recv_method = self.split_method_call(node)
            if recv_method is not None:
                recv, mname, _ = recv_method
                if mname in {"pop_front", "pop"}:
                    rpath = self.resolve_path(recv)
                    if rpath is not None and not self.is_ctor and self.ret_kind == "Option":
                        ok_bb = self.fresh_bb()
                        err_bb = self.fresh_bb()
                        empty_cond = EqExpr(PathRef(f"{rpath}.len"), ConstVal("0"))
                        self.emit(ReadPath(f"{rpath}.len"))
                        self.finish_block(Branch(NotExpr(empty_cond), ok_bb, err_bb))
                        self.start_bb(ok_bb)
                        self.emit(WritePath(f"{rpath}.len", UnknownVal()))
                        self.finish_block(Return("accept"))
                        self.start_bb(err_bb)
                        self.finish_block(Return("reject"))
                        return

        expr = self.lower_expr(node)
        if self.is_ctor:
            if (
                (isinstance(expr, CtorVal) and expr.domain == "Result" and expr.tag == "Err")
                or (isinstance(expr, ConstVal) and expr.domain == "Result" and expr.value == "Err")
            ):
                self.finish_block(Return("reject"))
                return
            if isinstance(expr, ConstVal) and expr.domain == "Option" and expr.value == "None":
                self.finish_block(Return("reject"))
                return
            if isinstance(expr, CtorVal) and expr.domain == "Option" and expr.tag == "None":
                self.finish_block(Return("reject"))
                return
            if isinstance(expr, LocalRef) and self.ret_kind in {"Result", "Option"}:
                bad_const = ConstVal("Err", "Result") if self.ret_kind == "Result" else ConstVal("None", "Option")
                ok_bb = self.fresh_bb()
                err_bb = self.fresh_bb()
                self.finish_block(Branch(NotExpr(EqExpr(expr, bad_const)), ok_bb, err_bb))
                self.start_bb(ok_bb)
                self.finish_block(Return("ctor"))
                self.start_bb(err_bb)
                self.finish_block(Return("reject"))
                return
            if isinstance(expr, CtorVal) and expr.domain == self.schema.state_type:
                self.emit(WritePath("self", expr))
            self.finish_block(Return("ctor"))
            return

        if self.ret_kind == "bool":
            if isinstance(expr, ConstVal) and expr.domain == "bool":
                self.finish_block(Return("accept" if expr.value == "true" else "reject"))
            else:
                self.finish_block(Return("bool_expr", expr))
            return

        if self.ret_kind == "Option":
            if isinstance(expr, ConstVal) and expr.domain == "Option" and expr.value == "None":
                self.finish_block(Return("reject"))
            elif isinstance(expr, CtorVal) and expr.domain == "Option" and expr.tag == "None":
                self.finish_block(Return("reject"))
            elif isinstance(expr, CtorVal) and expr.domain == "Option" and expr.tag == "Some":
                self.finish_block(Return("accept"))
            elif isinstance(expr, LocalRef):
                ok_bb = self.fresh_bb()
                err_bb = self.fresh_bb()
                self.finish_block(Branch(NotExpr(EqExpr(expr, ConstVal("None", "Option"))), ok_bb, err_bb))
                self.start_bb(ok_bb)
                self.finish_block(Return("accept"))
                self.start_bb(err_bb)
                self.finish_block(Return("reject"))
            else:
                self.finish_block(Return("accept"))
            return

        if self.ret_kind == "Result":
            if (
                (isinstance(expr, CtorVal) and expr.domain == "Result" and expr.tag == "Err")
                or (isinstance(expr, ConstVal) and expr.domain == "Result" and expr.value == "Err")
            ):
                self.finish_block(Return("reject"))
            elif isinstance(expr, LocalRef):
                ok_bb = self.fresh_bb()
                err_bb = self.fresh_bb()
                self.finish_block(Branch(NotExpr(EqExpr(expr, ConstVal("Err", "Result"))), ok_bb, err_bb))
                self.start_bb(ok_bb)
                self.finish_block(Return("accept"))
                self.start_bb(err_bb)
                self.finish_block(Return("reject"))
            else:
                self.finish_block(Return("accept"))
            return

        self.finish_block(Return("accept"))

    def lower_block_into(self, block_node: 'Node', tail_cb: 'Callable[[Node], None] | None') -> None:
        saved_aliases = dict(self.aliases)
        saved_types = dict(self.path_types)
        children = [ch for ch in block_node.named_children if ch.type != "line_comment"]
        for i, ch in enumerate(children):
            if self.terminated:
                break
            is_last = (i == len(children) - 1)
            if is_last and tail_cb is not None and ch.type != "let_declaration":
                inner = ch
                if ch.type == "expression_statement":
                    sub = first_named_child(ch)
                    if sub is not None and sub.type in {"return_expression", "if_expression", "match_expression"}:
                        # Tail control flow or explicit return statement.
                        self.lower_value_expr(sub, tail_cb)
                        continue
                    self.lower_stmt(ch)
                    continue
                self.lower_value_expr(inner, tail_cb)
            else:
                self.lower_stmt(ch)
        self.aliases = saved_aliases
        self.path_types = saved_types

    def lower_value_expr(self, node: 'Node', sink: 'Callable[[Node], None]') -> None:
        if self.terminated:
            return
        if node.type == "unsafe_block":
            blk = next((ch for ch in node.named_children if ch.type == "block"), None)
            if blk is not None:
                self.lower_block_into(blk, sink)
            return
        if node.type == "block":
            self.lower_block_into(node, sink)
            return
        if node.type == "return_expression":
            inner = first_named_child(node)
            if inner is None:
                self.emit_return_expr(node)
            else:
                self.lower_value_expr(inner, self.emit_return_expr)
            return
        if node.type == "match_expression":
            self.lower_match(node, sink)
            return
        if node.type == "if_expression":
            self.lower_if(node, sink)
            return
        sink(node)

    def lower_stmt(self, node: 'Node') -> None:
        if self.terminated:
            return
        if node.type == "let_declaration":
            self.lower_let(node)
            return
        if node.type == "expression_statement":
            sub = first_named_child(node)
            if sub is not None:
                self.lower_stmt(sub)
            return
        if node.type == "return_expression":
            self.lower_value_expr(node, self.emit_return_expr)
            return
        if node.type == "continue_expression":
            if self.loop_stack:
                self.finish_block(Goto(self.loop_stack[-1][0]))
            return
        if node.type == "break_expression":
            if self.loop_stack:
                self.finish_block(Goto(self.loop_stack[-1][1]))
            return
        if node.type == "if_expression":
            self.lower_if(node, None)
            return
        if node.type == "match_expression":
            self.lower_match(node, None)
            return
        if node.type == "for_expression":
            self.lower_for(node)
            return
        if node.type == "while_expression" or node.type == "loop_expression":
            body = node.child_by_field_name("body")
            if body is not None:
                exit_bb = self.fresh_bb()
                self.loop_stack.append((exit_bb, exit_bb))
                self.lower_block_into(body, None)
                self.loop_stack.pop()
                if not self.terminated:
                    self.finish_block(Goto(exit_bb))
                self.start_bb(exit_bb)
            return
        if node.type == "unsafe_block":
            blk = next((ch for ch in node.named_children if ch.type == "block"), None)
            if blk is not None:
                self.lower_block_into(blk, None)
            return
        if node.type == "block":
            self.lower_block_into(node, None)
            return
        if node.type == "call_expression" and self.root_var == "self":
            recv_method = self.split_method_call(node)
            if recv_method is not None:
                recv_node, mname, arg_nodes = recv_method
                if (recv_node.type == "self" or self.resolve_path(recv_node) == "self") and mname in self.target_methods:
                    arg_exprs = [self.lower_expr(a) for a in arg_nodes]
                    self.emit_self_call(mname, arg_exprs, self.target_methods[mname][0], as_stmt=True)
                    return
            fn_node = node.child_by_field_name("function")
            if fn_node is not None and fn_node.type == "identifier":
                fname = node_text(fn_node)
                if fname in self.free_call_targets:
                    args_node = node.child_by_field_name("arguments")
                    arg_nodes = [ch for ch in args_node.named_children] if args_node is not None else []
                    arg_exprs = [self.lower_expr(a) for a in arg_nodes]
                    self.emit_self_call(fname, arg_exprs, self.free_call_targets[fname][0], as_stmt=True)
                    return
        self.lower_expr(node)

    def lower_let(self, node: 'Node') -> None:
        pat = node.child_by_field_name("pattern")
        val = node.child_by_field_name("value")
        alt = node.child_by_field_name("alternative")
        if pat is None or val is None:
            return

        if alt is not None:
            scrut_expr = self.lower_expr(val)
            scrut_path = self.resolve_path(val)
            scrut_ty = self.infer_path_type(scrut_path, val)
            cond, bindings, btypes = self.lower_pattern(pat, scrut_path, scrut_ty, scrut_expr)
            ok_bb = self.fresh_bb()
            alt_bb = self.fresh_bb()
            self.finish_block(Branch(cond, ok_bb, alt_bb))

            saved_aliases = dict(self.aliases)
            saved_types = dict(self.path_types)
            self.start_bb(alt_bb)
            self.lower_block_into(alt, None)
            if not self.terminated:
                self.finish_block(Goto(ok_bb))
            self.aliases = saved_aliases
            self.path_types = saved_types

            self.start_bb(ok_bb)
            self.aliases.update(bindings)
            self.path_types.update(btypes)
            return

        # Lock binding: `let mut state = socket.inner.lock();`
        locked = self.match_lock_expr(val)
        if locked is not None and pat.type == "identifier":
            self.aliases[node_text(pat)] = "self"
            self.path_types["self"] = self.schema.state_type
            return

        # Direct path alias (e.g. `let header = ...;` doesn't alias self, `let r = &mut conn;` might)
        if val.type in {"match_expression", "if_expression"} and pat.type == "identifier":
            local_name = node_text(pat)
            join_bb = self.fresh_bb()

            def assign_sink(vnode: 'Node') -> None:
                vexpr = self.lower_expr(vnode)
                self.emit(AssignLocal(local_name, vexpr))
                if not self.terminated:
                    self.finish_block(Goto(join_bb))

            self.lower_value_expr(val, assign_sink)
            self.start_bb(join_bb)
            return

        val_expr = self.lower_expr(val)
        if pat.type == "identifier":
            local_name = node_text(pat)
            vpath = self.resolve_path(val)
            if vpath is not None and val.type in {
                "reference_expression", "unsafe_block", "block",
                "call_expression", "macro_invocation", "index_expression",
            }:
                self.aliases[local_name] = vpath
                vty = self.infer_path_type(vpath, val)
                if vty is not None:
                    self.path_types[vpath] = vty
            elif self.is_ctor and self.constructs_self_expr(val, val_expr):
                self.aliases[local_name] = "self"
                self.path_types["self"] = self.schema.state_type
                if val.type != "struct_expression":
                    self.emit(WritePath("self", val_expr))
            elif isinstance(val_expr, CtorVal) and val_expr.domain == self.schema.state_type and self.is_ctor:
                self.emit(WritePath("self", val_expr))
                self.emit(AssignLocal(local_name, val_expr))
            else:
                self.emit(AssignLocal(local_name, val_expr))
        else:
            vpath = self.resolve_path(val)
            vty = self.infer_path_type(vpath, val)
            _, bindings, btypes = self.lower_pattern(pat, vpath, vty, val_expr)
            self.aliases.update(bindings)
            self.path_types.update(btypes)

    def constructs_self_expr(self, val_node: 'Node', val_expr: Expr) -> bool:
        if val_node.type == "struct_expression":
            name_node = val_node.child_by_field_name("name")
            if name_node is not None and strip_type_name(node_text(name_node)) in {
                self.schema.target_type,
                self.schema.state_type,
                "Self",
            }:
                return True
        if isinstance(val_expr, CtorVal) and val_expr.domain == self.schema.state_type:
            return True
        if val_node.type == "call_expression":
            fn_node = val_node.child_by_field_name("function")
            if fn_node is not None:
                fn_txt = node_text(fn_node)
                if "::" in fn_txt:
                    prefix, mname = fn_txt.rsplit("::", 1)
                    if (
                        strip_type_name(prefix) in {"Self", self.schema.target_type}
                        and mname in self.target_methods
                        and self.target_methods[mname][1]
                    ):
                        return True
        return False

    def lower_for(self, node: 'Node') -> None:
        val = node.child_by_field_name("value")
        body = node.child_by_field_name("body")
        if val is not None:
            self.lower_expr(val)
        if body is None:
            return
        body_bb = self.fresh_bb()
        exit_bb = self.fresh_bb()
        self.finish_block(Goto(body_bb))
        self.loop_stack.append((exit_bb, exit_bb))
        self.start_bb(body_bb)
        self.lower_block_into(body, None)
        self.loop_stack.pop()
        if not self.terminated:
            self.finish_block(Goto(exit_bb))
        self.start_bb(exit_bb)

    def lower_if(self, node: 'Node', sink: 'Callable[[Node], None] | None') -> None:
        cond_node = node.child_by_field_name("condition")
        cons_node = node.child_by_field_name("consequence")
        alt_node = node.child_by_field_name("alternative")
        if cond_node is None or cons_node is None:
            return

        join_bb = self.fresh_bb()
        then_bb = self.fresh_bb()
        else_bb = self.fresh_bb() if alt_node is not None else join_bb

        let_bindings: dict[str, str] = {}
        let_types: dict[str, str] = {}
        if cond_node.type == "let_condition":
            lpat = cond_node.child_by_field_name("pattern")
            lval = cond_node.child_by_field_name("value")
            if lpat is not None and lval is not None:
                scrut_expr = self.lower_expr(lval)
                scrut_path = self.resolve_path(lval)
                scrut_ty = self.infer_path_type(scrut_path, lval)
                cond_expr, let_bindings, let_types = self.lower_pattern(
                    lpat, scrut_path, scrut_ty, scrut_expr
                )
            else:
                cond_expr = UnknownVal()
        else:
            cond_expr = self.lower_expr(cond_node)

        self.finish_block(Branch(cond_expr, then_bb, else_bb))

        saved_aliases = dict(self.aliases)
        saved_types = dict(self.path_types)
        self.start_bb(then_bb)
        self.aliases.update(let_bindings)
        self.path_types.update(let_types)
        if sink is not None:
            self.lower_value_expr(cons_node, sink)
        else:
            self.lower_block_into(cons_node, None)
        if not self.terminated:
            self.finish_block(Goto(join_bb))
        self.aliases = saved_aliases
        self.path_types = saved_types

        if alt_node is not None:
            self.start_bb(else_bb)
            sub_alt = first_named_child(alt_node)
            if sub_alt is not None and sub_alt.type == "if_expression":
                self.lower_if(sub_alt, sink)
                if not self.terminated:
                    self.finish_block(Goto(join_bb))
            elif sub_alt is not None and sub_alt.type == "block":
                if sink is not None:
                    self.lower_value_expr(sub_alt, sink)
                else:
                    self.lower_block_into(sub_alt, None)
                if not self.terminated:
                    self.finish_block(Goto(join_bb))
            else:
                self.finish_block(Goto(join_bb))

        # Keep continuation open only if join_bb has incoming edges or control might fall through.
        self.start_bb(join_bb)

    def lower_match(self, node: 'Node', sink: 'Callable[[Node], None] | None') -> None:
        val_node = node.child_by_field_name("value")
        body_node = node.child_by_field_name("body")
        if val_node is None or body_node is None:
            return

        scrut_expr = self.lower_expr(val_node)
        scrut_path = self.resolve_path(val_node)
        scrut_ty = self.infer_path_type(scrut_path, val_node)
        arms = [ch for ch in body_node.named_children if ch.type == "match_arm"]
        if not arms:
            return

        join_bb = self.fresh_bb()
        saved_aliases = dict(self.aliases)
        saved_types = dict(self.path_types)

        for idx, arm in enumerate(arms):
            if self.terminated:
                break
            pat_wrap = arm.child_by_field_name("pattern")
            val_arm = arm.child_by_field_name("value")
            if pat_wrap is None or val_arm is None:
                continue

            guard_node = pat_wrap.child_by_field_name("condition")
            inner_pat = next(
                (ch for ch in pat_wrap.named_children if ch != guard_node),
                pat_wrap,
            )
            pat_cond, arm_bindings, arm_types = self.lower_pattern(
                inner_pat, scrut_path, scrut_ty, scrut_expr
            )

            self.aliases = dict(saved_aliases)
            self.path_types = dict(saved_types)
            self.aliases.update(arm_bindings)
            self.path_types.update(arm_types)

            if guard_node is not None:
                guard_expr = self.lower_expr(guard_node)
                if is_always_true(pat_cond):
                    full_cond: Expr = guard_expr
                else:
                    full_cond = AndExpr(pat_cond, guard_expr)
            else:
                full_cond = pat_cond

            is_last = (idx == len(arms) - 1)
            arm_bb = self.fresh_bb()

            if is_always_true(full_cond):
                self.finish_block(Goto(arm_bb))
                next_bb = join_bb
            elif is_last:
                dead_bb = self.fresh_bb()
                self.finish_block(Branch(full_cond, arm_bb, dead_bb))
                self.start_bb(dead_bb)
                self.finish_block(Return("reject"))
                next_bb = join_bb
            else:
                next_bb = self.fresh_bb()
                self.finish_block(Branch(full_cond, arm_bb, next_bb))

            self.start_bb(arm_bb)
            if sink is not None:
                self.lower_value_expr(val_arm, sink)
            else:
                self.lower_value_expr(val_arm, lambda n: self.lower_stmt(n))
            if not self.terminated:
                self.finish_block(Goto(join_bb))

            if not is_last and not is_always_true(full_cond):
                self.start_bb(next_bb)

        self.aliases = saved_aliases
        self.path_types = saved_types
        self.start_bb(join_bb)

    def lower_macro(self, node: 'Node') -> Expr:
        mnode = node.child_by_field_name("macro")
        tt = next((ch for ch in node.named_children if ch.type == "token_tree"), None)
        if mnode is None or tt is None or node_text(mnode) != "matches":
            return UnknownVal()
        raw = node_text(tt).strip()
        if raw.startswith("(") and raw.endswith(")"):
            raw = raw[1:-1]
        parts = split_top_level_comma(raw)
        if len(parts) < 2:
            return UnknownVal()
        expr_src = parts[0].strip()
        pat_src = parts[1].strip().rstrip(",").strip()
        snippet = f"fn __m() {{ let _ = {expr_src}; match __v {{ {pat_src} => {{}} }} }}".encode("utf-8")
        stree = self.parser.parse(snippet)
        sfn = next((ch for ch in stree.root_node.named_children if ch.type == "function_item"), None)
        if sfn is None or sfn.child_by_field_name("body") is None:
            return UnknownVal()
        sbody = sfn.child_by_field_name("body")
        if sbody is None:
            return UnknownVal()
        stmts = [c for c in sbody.named_children]
        if len(stmts) < 2:
            return UnknownVal()
        scrut_node = stmts[0].child_by_field_name("value")
        match_expr = stmts[1].named_children[0] if stmts[1].type == "expression_statement" else stmts[1]
        match_body = match_expr.child_by_field_name("body")
        if scrut_node is None or match_body is None:
            return UnknownVal()
        arm = next((c for c in match_body.named_children if c.type == "match_arm"), None)
        if arm is None:
            return UnknownVal()
        pat_node = arm.child_by_field_name("pattern")
        if pat_node is None:
            return UnknownVal()
        scrut_expr = self.lower_expr(scrut_node)
        scrut_path = self.resolve_path(scrut_node)
        scrut_ty = self.infer_path_type(scrut_path, scrut_node)
        cond, _, _ = self.lower_pattern(pat_node, scrut_path, scrut_ty, scrut_expr)
        return cond

    def lower_pattern(
        self,
        pat: 'Node',
        scrut_path: str | None,
        scrut_ty: str | None,
        scrut_expr: Expr,
    ) -> tuple[Expr, dict[str, str], dict[str, str]]:
        if pat.type == "match_pattern":
            inner = first_named_child(pat)
            if inner is not None:
                return self.lower_pattern(inner, scrut_path, scrut_ty, scrut_expr)

        if pat.type == "or_pattern":
            parts: list[Expr] = []
            bindings: dict[str, str] = {}
            btypes: dict[str, str] = {}
            for sub in pat.named_children:
                c, ab, at = self.lower_pattern(sub, scrut_path, scrut_ty, scrut_expr)
                parts.append(c)
                bindings.update(ab)
                btypes.update(at)
            if not parts:
                return ConstVal("true", "bool"), bindings, btypes
            acc = parts[0]
            for p in parts[1:]:
                acc = OrExpr(acc, p)
            return acc, bindings, btypes

        if pat.type == "wildcard_pattern" or node_text(pat) == "_":
            return ConstVal("true", "bool"), {}, {}

        if pat.type == "boolean_literal":
            lhs = PathRef(scrut_path) if scrut_path is not None else scrut_expr
            return EqExpr(lhs, ConstVal(node_text(pat), "bool")), {}, {}

        if pat.type in {"scoped_identifier", "scoped_type_identifier"}:
            dom, var = split_enum_variant(node_text(pat), self.schema.domains)
            if dom is not None and var is not None:
                lhs = PathRef(f"{scrut_path}.@tag") if scrut_path is not None else scrut_expr
                return EqExpr(lhs, ConstVal(var, dom)), {}, {}
            return UnknownVal(), {}, {}

        if pat.type == "identifier":
            txt = node_text(pat)
            if txt == "None":
                lhs = PathRef(f"{scrut_path}.@tag") if scrut_path is not None else scrut_expr
                return EqExpr(lhs, ConstVal("None", "Option")), {}, {}
            if txt == "Some":
                lhs = PathRef(f"{scrut_path}.@tag") if scrut_path is not None else scrut_expr
                return EqExpr(lhs, ConstVal("Some", "Option")), {}, {}
            if scrut_ty is not None:
                base_ty = strip_type_name(scrut_ty)
                if base_ty in self.schema.domains and txt in self.schema.domains[base_ty].members():
                    lhs = PathRef(f"{scrut_path}.@tag") if scrut_path is not None else scrut_expr
                    return EqExpr(lhs, ConstVal(txt, base_ty)), {}, {}
            if txt and txt[0].isupper():
                lhs = PathRef(scrut_path) if scrut_path is not None else scrut_expr
                return EqExpr(lhs, LocalRef(txt)), {}, {}
            bindings = {}
            btypes = {}
            if scrut_path is not None:
                bindings[txt] = scrut_path
                if scrut_ty is not None:
                    btypes[scrut_path] = scrut_ty
            return ConstVal("true", "bool"), bindings, btypes

        if pat.type in {"mut_pattern", "reference_pattern"}:
            sub = first_named_child(pat)
            if sub is not None:
                return self.lower_pattern(sub, scrut_path, scrut_ty, scrut_expr)

        if pat.type == "tuple_struct_pattern":
            ty_node = pat.child_by_field_name("type")
            if ty_node is None:
                return UnknownVal(), {}, {}
            raw_ty = node_text(ty_node)
            dom, var = split_enum_variant(raw_ty, self.schema.domains)
            clauses: list[Expr] = []
            bindings = {}
            btypes = {}
            if dom is not None and var is not None and scrut_path is not None:
                clauses.append(EqExpr(PathRef(f"{scrut_path}.@tag"), ConstVal(var, dom)))
                sub_prefix = f"{scrut_path}@{var}"
                vfields = self.schema.enum_variants.get(dom, {}).get(var, [])
            else:
                if dom is not None and var is not None:
                    if not isinstance(scrut_expr, UnknownVal):
                        clauses.append(EqExpr(scrut_expr, ConstVal(var, dom)))
                    else:
                        clauses.append(UnknownVal())
                elif "::" in raw_ty or strip_type_name(raw_ty) not in self.schema.struct_fields:
                    clauses.append(UnknownVal())
                sub_prefix = scrut_path or ""
                vfields = []
            sub_pats = [ch for ch in pat.named_children if ch != ty_node]
            for idx, sp in enumerate(sub_pats):
                sub_path = f"{sub_prefix}.{idx}" if sub_prefix else None
                sub_ty = vfields[idx][1] if idx < len(vfields) else None
                if sub_path is not None and sub_ty is not None:
                    btypes[sub_path] = sub_ty
                c, sb, st = self.lower_pattern(sp, sub_path, sub_ty, UnknownVal())
                if not is_always_true(c):
                    clauses.append(c)
                bindings.update(sb)
                btypes.update(st)
            return conjoin(clauses), bindings, btypes

        if pat.type == "struct_pattern":
            ty_node = pat.child_by_field_name("type")
            if ty_node is None:
                return UnknownVal(), {}, {}
            raw_ty = node_text(ty_node)
            dom, var = split_enum_variant(raw_ty, self.schema.domains)
            clauses = []
            bindings = {}
            btypes = {}
            if dom is not None and var is not None and scrut_path is not None:
                clauses.append(EqExpr(PathRef(f"{scrut_path}.@tag"), ConstVal(var, dom)))
                sub_prefix = f"{scrut_path}@{var}"
                fmap = dict(self.schema.enum_variants.get(dom, {}).get(var, []))
            else:
                if dom is not None and var is not None:
                    if not isinstance(scrut_expr, UnknownVal):
                        clauses.append(EqExpr(scrut_expr, ConstVal(var, dom)))
                    else:
                        clauses.append(UnknownVal())
                elif "::" in raw_ty:
                    clauses.append(UnknownVal())
                sname = strip_type_name(raw_ty)
                sub_prefix = scrut_path or ""
                fmap = dict(self.schema.struct_fields.get(sname, []))
            for ch in pat.named_children:
                if ch.type != "field_pattern":
                    continue
                sh = next((c for c in ch.named_children if c.type == "shorthand_field_identifier"), None)
                if sh is not None:
                    fname = node_text(sh)
                    if sub_prefix:
                        fpath = f"{sub_prefix}.{fname}"
                        bindings[fname] = fpath
                        if fname in fmap:
                            btypes[fpath] = fmap[fname]
                    continue
                fn_node = ch.child_by_field_name("name")
                fp_node = ch.child_by_field_name("pattern")
                if fn_node is None or fp_node is None:
                    continue
                fname = node_text(fn_node)
                fpath = f"{sub_prefix}.{fname}" if sub_prefix else None
                fty = fmap.get(fname)
                if fpath is not None and fty is not None:
                    btypes[fpath] = fty
                c, sb, st = self.lower_pattern(fp_node, fpath, fty, UnknownVal())
                if not is_always_true(c):
                    clauses.append(c)
                bindings.update(sb)
                btypes.update(st)
            return conjoin(clauses), bindings, btypes

        return UnknownVal(), {}, {}

    def lower_expr(self, node: 'Node') -> Expr:
        if node.type == "parenthesized_expression":
            inner = first_named_child(node)
            return self.lower_expr(inner) if inner is not None else UnknownVal()

        if node.type == "try_expression":
            inner = first_named_child(node)
            inner_expr = self.lower_expr(inner) if inner is not None else UnknownVal()
            cond_expr: Expr = UnknownVal()
            if isinstance(inner_expr, LocalRef):
                cond_expr = AndExpr(
                    NotExpr(EqExpr(inner_expr, ConstVal("Err", "Result"))),
                    NotExpr(EqExpr(inner_expr, ConstVal("None", "Option"))),
                )
            ok_bb = self.fresh_bb()
            err_bb = self.fresh_bb()
            self.finish_block(Branch(cond_expr, ok_bb, err_bb))
            self.start_bb(err_bb)
            self.finish_block(Return("reject"))
            self.start_bb(ok_bb)
            return UnknownVal()

        if node.type == "assignment_expression":
            lhs_node = node.child_by_field_name("left")
            rhs_node = node.child_by_field_name("right")
            if lhs_node is not None and rhs_node is not None:
                lhs_path = self.resolve_path(lhs_node)
                if rhs_node.type in {"match_expression", "if_expression"}:
                    tmp = self.fresh_tmp()
                    join_bb = self.fresh_bb()

                    def assign_arm(vnode: 'Node') -> None:
                        vexpr = self.lower_expr(vnode)
                        self.emit(AssignLocal(tmp, vexpr))
                        if not self.terminated:
                            self.finish_block(Goto(join_bb))

                    self.lower_value_expr(rhs_node, assign_arm)
                    self.start_bb(join_bb)
                    if lhs_path is not None:
                        self.emit(WritePath(lhs_path, LocalRef(tmp)))
                    return LocalRef(tmp)
                rhs_expr = self.lower_expr(rhs_node)
                if lhs_path is not None:
                    self.emit(WritePath(lhs_path, rhs_expr))
                return rhs_expr
            return UnknownVal()

        if node.type == "compound_assignment_expr":
            lhs_node = node.child_by_field_name("left")
            rhs_node = node.child_by_field_name("right")
            if rhs_node is not None:
                self.lower_expr(rhs_node)
            if lhs_node is not None:
                lhs_path = self.resolve_path(lhs_node)
                if lhs_path is not None:
                    self.emit(WritePath(lhs_path, UnknownVal()))
            return UnknownVal()

        if node.type == "boolean_literal":
            return ConstVal(node_text(node), "bool")

        if node.type == "integer_literal":
            return ConstVal(node_text(node))

        if node.type in {"identifier", "self", "field_expression", "unary_expression", "reference_expression"}:
            if node.type == "unary_expression" and node_text(node).startswith("!"):
                sub = first_named_child(node)
                return NotExpr(self.lower_expr(sub)) if sub is not None else UnknownVal()
            if node.type == "identifier":
                txt = node_text(node)
                if txt == "None":
                    return ConstVal("None", "Option")
                if txt in self.aliases:
                    p = self.aliases[txt]
                    self.emit(ReadPath(p))
                    return PathRef(p)
                if txt in self.static_names:
                    self.emit(ReadPath("self"))
                    return PathRef("self")
                if txt in self.const_inits and txt not in self._expanding_consts:
                    self._expanding_consts.add(txt)
                    try:
                        return self.lower_expr(self.const_inits[txt])
                    finally:
                        self._expanding_consts.discard(txt)
                return LocalRef(txt)
            if node.type in {"scoped_identifier", "scoped_type_identifier"}:
                txt = node_text(node)
                if txt in self.const_inits and txt not in self._expanding_consts:
                    self._expanding_consts.add(txt)
                    try:
                        return self.lower_expr(self.const_inits[txt])
                    finally:
                        self._expanding_consts.discard(txt)
                dom, var = split_enum_variant(txt, self.schema.domains)
                if dom is not None and var is not None:
                    return ConstVal(var, dom)
                return UnknownVal()
            p = self.resolve_path(node)
            if p is not None:
                self.emit(ReadPath(p))
                return PathRef(p)
            for ch in node.named_children:
                if ch.type not in {"field_identifier", "mutable_specifier"}:
                    self.lower_expr(ch)
            return UnknownVal()

        if node.type in {"scoped_identifier", "scoped_type_identifier"}:
            txt = node_text(node)
            if txt in self.const_inits and txt not in self._expanding_consts:
                self._expanding_consts.add(txt)
                try:
                    return self.lower_expr(self.const_inits[txt])
                finally:
                    self._expanding_consts.discard(txt)
            dom, var = split_enum_variant(txt, self.schema.domains)
            if dom is not None and var is not None:
                return ConstVal(var, dom)
            return UnknownVal()

        if node.type == "unary_expression":
            sub = first_named_child(node)
            if node_text(node).startswith("!"):
                return NotExpr(self.lower_expr(sub)) if sub is not None else UnknownVal()
            return self.lower_expr(sub) if sub is not None else UnknownVal()

        if node.type == "binary_expression":
            return self.lower_binary_expr(node)

        if node.type == "macro_invocation":
            return self.lower_macro(node)

        if node.type == "struct_expression":
            return self.lower_struct_expr(node)

        if node.type == "call_expression":
            return self.lower_call_expr(node)

        if node.type == "array_expression" and any(ch.type == ";" for ch in node.children):
            first = first_named_child(node)
            if first is not None:
                res = self.lower_expr(first)
                if isinstance(res, CtorVal):
                    return res
            return UnknownVal()

        if node.type in {"array_expression", "tuple_expression"}:
            for ch in node.named_children:
                self.lower_expr(ch)
            return UnknownVal()

        if node.type == "unsafe_block":
            blk = next((ch for ch in node.named_children if ch.type == "block"), None)
            return self.lower_expr(blk) if blk is not None else UnknownVal()

        if node.type == "block":
            children = [ch for ch in node.named_children if ch.type != "line_comment"]
            if not children:
                return UnknownVal()
            saved_aliases = dict(self.aliases)
            saved_types = dict(self.path_types)
            for ch in children[:-1]:
                if self.terminated:
                    break
                self.lower_stmt(ch)
            last = children[-1]
            result: Expr = UnknownVal()
            if not self.terminated:
                if last.type in {"let_declaration", "expression_statement"}:
                    self.lower_stmt(last)
                else:
                    result = self.lower_expr(last)
            self.aliases = saved_aliases
            self.path_types = saved_types
            return result

        return UnknownVal()

    def lower_binary_expr(self, node: 'Node') -> Expr:
        lhs_node = node.child_by_field_name("left")
        rhs_node = node.child_by_field_name("right")
        op_node = node.child_by_field_name("operator")
        if lhs_node is None or rhs_node is None or op_node is None:
            return UnknownVal()
        op = node_text(op_node)
        lhs = self.lower_expr(lhs_node)
        rhs = self.lower_expr(rhs_node)
        if op == "&&":
            return AndExpr(lhs, rhs)
        if op == "||":
            return OrExpr(lhs, rhs)
        if op in {"==", "!="}:
            lhs_norm, rhs_norm = normalize_eq_operands(lhs, rhs)
            eq = EqExpr(lhs_norm, rhs_norm)
            return eq if op == "==" else NotExpr(eq)
        return UnknownVal()

    def lower_struct_expr(self, node: 'Node') -> Expr:
        name_node = node.child_by_field_name("name")
        body_node = node.child_by_field_name("body")
        if name_node is None or body_node is None:
            return UnknownVal()
        raw_name = node_text(name_node)
        dom, tag = split_enum_variant(raw_name, self.schema.domains)
        fields: list[tuple[str, Expr]] = []
        for ch in body_node.named_children:
            if ch.type == "shorthand_field_initializer":
                fname = node_text(ch)
                fields.append((fname, self.lower_expr(ch)))
            elif ch.type == "field_initializer":
                f_node = ch.child_by_field_name("name") or ch.child_by_field_name("field")
                v_node = ch.child_by_field_name("value")
                if f_node is not None and v_node is not None:
                    fields.append((node_text(f_node), self.lower_expr(v_node)))
        if strip_type_name(raw_name) in {self.schema.target_type, "Self"}:
            if self.schema.wrapper_field is not None:
                for fname, fexpr in fields:
                    if fname == self.schema.wrapper_field:
                        if self.is_ctor:
                            self.emit(WritePath("self", fexpr))
                        return fexpr
            elif self.is_ctor:
                ctor = CtorVal(None, None, tuple(fields))
                self.emit(WritePath("self", ctor))
                return ctor
        if dom is not None and tag is not None:
            return CtorVal(dom, tag, tuple(fields))
        return CtorVal(None, None, tuple(fields))

    def lower_call_expr(self, node: 'Node') -> Expr:
        fn_node = node.child_by_field_name("function")
        args_node = node.child_by_field_name("arguments")
        arg_nodes = [ch for ch in args_node.named_children] if args_node is not None else []
        arg_exprs = [self.lower_expr(a) for a in arg_nodes]

        recv_method = self.split_method_call(node)
        if recv_method is not None:
            recv_node, mname, _ = recv_method
            if (
                self.root_var == "self"
                and (recv_node.type == "self" or self.resolve_path(recv_node) == "self")
                and mname in self.target_methods
            ):
                return self.emit_self_call(mname, arg_exprs, self.target_methods[mname][0], as_stmt=False)
            rpath = self.resolve_path(recv_node)
            if rpath is not None:
                if mname == "is_none":
                    self.emit(ReadPath(f"{rpath}.@tag"))
                    return EqExpr(PathRef(f"{rpath}.@tag"), ConstVal("None", "Option"))
                if mname == "is_some":
                    self.emit(ReadPath(f"{rpath}.@tag"))
                    return EqExpr(PathRef(f"{rpath}.@tag"), ConstVal("Some", "Option"))
                if mname == "is_empty":
                    self.emit(ReadPath(f"{rpath}.len"))
                    return EqExpr(PathRef(f"{rpath}.len"), ConstVal("0"))
                if mname == "len":
                    self.emit(ReadPath(f"{rpath}.len"))
                    return PathRef(f"{rpath}.len")
                if mname == "take":
                    self.emit(ReadPath(f"{rpath}.@tag"))
                    self.emit(WritePath(f"{rpath}.@tag", ConstVal("None", "Option")))
                    return UnknownVal()
                if mname == "clear":
                    self.emit(WritePath(f"{rpath}.len", ConstVal("0")))
                    return UnknownVal()
                if mname in {"push", "push_back", "push_front", "extend", "pop_front", "pop"}:
                    self.emit(WritePath(f"{rpath}.len", UnknownVal()))
                    return UnknownVal()
                if mname in {"ok_or", "ok_or_else"}:
                    self.emit(ReadPath(f"{rpath}.@tag"))
                    ok_bb = self.fresh_bb()
                    err_bb = self.fresh_bb()
                    join_bb = self.fresh_bb()
                    tmp = self.fresh_tmp()
                    self.finish_block(
                        Branch(EqExpr(PathRef(f"{rpath}.@tag"), ConstVal("Some", "Option")), ok_bb, err_bb)
                    )
                    self.start_bb(ok_bb)
                    self.emit(AssignLocal(tmp, ConstVal("Ok", "Result")))
                    self.finish_block(Goto(join_bb))
                    self.start_bb(err_bb)
                    self.emit(AssignLocal(tmp, ConstVal("Err", "Result")))
                    self.finish_block(Goto(join_bb))
                    self.start_bb(join_bb)
                    return LocalRef(tmp)
            # Record field reads on chained/helper method receivers (e.g. connection.listener.as_ref()).
            self.lower_expr(recv_node)
            return UnknownVal()

        if fn_node is not None:
            fn_txt = node_text(fn_node)
            if fn_node.type == "identifier" and fn_txt in self.free_call_targets:
                return self.emit_self_call(fn_txt, arg_exprs, self.free_call_targets[fn_txt][0], as_stmt=False)
            dom, var = split_enum_variant(fn_txt, self.schema.domains)
            if dom is not None and var is not None:
                fields = tuple((str(i), ex) for i, ex in enumerate(arg_exprs))
                return CtorVal(dom, var, fields)
            if "::" in fn_txt and self.is_ctor:
                prefix, mname = fn_txt.rsplit("::", 1)
                if (
                    strip_type_name(prefix) in {"Self", self.schema.target_type}
                    and mname in self.target_methods
                    and self.target_methods[mname][1]
                ):
                    return self.emit_self_call(mname, arg_exprs, self.target_methods[mname][0], as_stmt=False)
            if fn_txt in {"Vec::new", "VecDeque::new"}:
                return CtorVal(None, None, (("len", ConstVal("0")),))
            if fn_txt in {"Arc::new", "IrqMutex::new", "Mutex::new"} and arg_exprs:
                if self.is_ctor and isinstance(arg_exprs[0], CtorVal) and (
                    arg_exprs[0].domain == self.schema.state_type
                    or (arg_exprs[0].domain is None and self.schema.state_type not in self.schema.domains)
                ):
                    self.emit(WritePath("self", arg_exprs[0]))
                return arg_exprs[0]

        return UnknownVal()

    def emit_self_call(self, mname: str, arg_exprs: list[Expr], callee_ret_kind: str, as_stmt: bool) -> Expr:
        if as_stmt or callee_ret_kind not in {"bool", "Result", "Option"}:
            join_bb = self.fresh_bb()
            self.finish_block(Call(mname, tuple(arg_exprs), join_bb, join_bb))
            self.start_bb(join_bb)
            return UnknownVal()

        if callee_ret_kind == "bool":
            ok_val = ConstVal("true", "bool")
            err_val = ConstVal("false", "bool")
        elif callee_ret_kind == "Result":
            ok_val = ConstVal("Ok", "Result")
            err_val = ConstVal("Err", "Result")
        else:
            ok_val = ConstVal("Some", "Option")
            err_val = ConstVal("None", "Option")

        ok_bb = self.fresh_bb()
        err_bb = self.fresh_bb()
        join_bb = self.fresh_bb()
        tmp = self.fresh_tmp()
        self.finish_block(Call(mname, tuple(arg_exprs), ok_bb, err_bb))
        self.start_bb(ok_bb)
        self.emit(AssignLocal(tmp, ok_val))
        self.finish_block(Goto(join_bb))
        self.start_bb(err_bb)
        self.emit(AssignLocal(tmp, err_val))
        self.finish_block(Goto(join_bb))
        self.start_bb(join_bb)
        return LocalRef(tmp)

    def resolve_path(self, node: 'Node') -> str | None:
        if node.type in {"parenthesized_expression", "reference_expression"}:
            sub = first_named_child(node)
            if node.type == "reference_expression":
                sub = node.child_by_field_name("value")
            return self.resolve_path(sub) if sub is not None else None
        if node.type == "unsafe_block":
            blk = next((ch for ch in node.named_children if ch.type == "block"), None)
            return self.resolve_path(blk) if blk is not None else None
        if node.type == "block":
            children = [ch for ch in node.named_children if ch.type != "line_comment"]
            if len(children) == 1 and children[0].type not in {"let_declaration", "expression_statement"}:
                return self.resolve_path(children[0])
            return None
        if node.type == "index_expression":
            base = first_named_child(node)
            return self.resolve_path(base) if base is not None else None
        if node.type == "unary_expression":
            txt = node_text(node)
            if txt.startswith("*"):
                sub = first_named_child(node)
                return self.resolve_path(sub) if sub is not None else None
            return None
        if node.type == "macro_invocation":
            mnode = node.child_by_field_name("macro")
            tt = next((ch for ch in node.named_children if ch.type == "token_tree"), None)
            if mnode is not None and tt is not None:
                mtxt = node_text(mnode)
                if (mtxt.endswith("addr_of_mut") or mtxt.endswith("addr_of")) and (
                    collect_identifiers(tt) & self.static_names
                ):
                    return "self"
            return None
        if node.type == "call_expression":
            if self.match_lock_expr(node) is not None:
                return "self"
            rm = self.split_method_call(node)
            if rm is not None:
                if rm[1] in {"as_ref", "as_mut", "as_deref", "as_deref_mut"} and not rm[2]:
                    return self.resolve_path(rm[0])
                if rm[1] in {"cast", "add", "sub", "offset", "wrapping_add"}:
                    return self.resolve_path(rm[0])
            return None
        if node.type == "self" and self.schema.wrapper_field is None and self.root_var == "self":
            return "self"
        if node.type == "identifier":
            txt = node_text(node)
            if txt in self.aliases:
                return self.aliases[txt]
            if txt in self.static_names:
                return "self"
            return None
        if node.type == "field_expression":
            base = node.child_by_field_name("value")
            fld = node.child_by_field_name("field")
            if base is None or fld is None:
                return None
            fname = node_text(fld)
            if fname == self.schema.wrapper_field and self.resolve_root_match(base):
                return "self"
            bpath = self.resolve_path(base)
            return f"{bpath}.{fname}" if bpath is not None else None
        return None

    def match_lock_expr(self, node: 'Node') -> str | None:
        rm = self.split_method_call(node)
        if rm is None:
            return None
        recv, mname, _ = rm
        if mname not in {"lock", "borrow", "borrow_mut"}:
            return None
        rvar = extract_root_var(recv, self.schema.wrapper_field)
        return rvar if rvar == self.root_var else None

    def split_method_call(self, node: 'Node') -> tuple['Node', str, list['Node']] | None:
        if node.type != "call_expression":
            return None
        fn_node = node.child_by_field_name("function")
        if fn_node is not None and fn_node.type == "generic_function":
            fn_node = fn_node.child_by_field_name("function")
        if fn_node is None or fn_node.type != "field_expression":
            return None
        recv = fn_node.child_by_field_name("value")
        fld = fn_node.child_by_field_name("field")
        args_node = node.child_by_field_name("arguments")
        if recv is None or fld is None:
            return None
        args = [c for c in args_node.named_children] if args_node is not None else []
        return recv, node_text(fld), args

    def resolve_root_match(self, node: 'Node') -> bool:
        if node.type == "self" and self.root_var == "self":
            return True
        if node.type == "identifier" and node_text(node) == self.root_var:
            return True
        return False

    def infer_path_type(self, path: str | None, node: 'Node') -> str | None:
        if path is None:
            return None
        if path in self.path_types:
            return self.path_types[path]
        if path == "self":
            return self.schema.state_type
        return None

    def emit(self, stmt: Stmt) -> None:
        if not self.terminated:
            self.cur_stmts.append(stmt)

    def finish_block(self, term: Term) -> None:
        if self.terminated:
            return
        self.blocks[self.cur_label] = BasicBlock(self.cur_label, tuple(self.cur_stmts), term)
        self.terminated = True

    def start_bb(self, label: str) -> None:
        self.cur_label = label
        self.cur_stmts = []
        self.terminated = False

    def fresh_bb(self) -> str:
        self.bb_counter += 1
        return f"bb{self.bb_counter}"

    def fresh_tmp(self) -> str:
        self.tmp_counter += 1
        return f"__tmp{self.tmp_counter}"


def rust_parser() -> 'Parser | None':
    try:
        from tree_sitter_languages import get_parser
    except ImportError:
        return None
    with warnings.catch_warnings():
        warnings.simplefilter("ignore", FutureWarning)
        return get_parser("rust")


def iter_items(root: 'Node') -> list['Node']:
    items: list['Node'] = []
    for ch in root.named_children:
        items.append(ch)
        if ch.type == "mod_item":
            body = ch.child_by_field_name("body")
            if body is not None:
                items.extend(iter_items(body))
    return items


def discover_state_type(target: str, struct_fields: dict[str, list[tuple[str, str]]]) -> tuple[str, str | None]:
    fields = struct_fields.get(target, [])
    if len(fields) == 1:
        fname, fty = fields[0]
        base = strip_type_name(fty)
        if base in WRAPPER_TYPES:
            inner = first_type_arg(fty)
            if inner is not None:
                return strip_type_name(inner), fname
    return target, None


def parse_variant_fields(vnode: 'Node') -> list[tuple[str, str]]:
    for ch in vnode.named_children:
        if ch.type in {"field_declaration_list", "ordered_field_declaration_list"}:
            return parse_field_list(ch)
    return []


def parse_field_list(body: 'Node') -> list[tuple[str, str]]:
    fields: list[tuple[str, str]] = []
    if body.type == "field_declaration_list":
        for ch in body.named_children:
            if ch.type == "field_declaration":
                fn = ch.child_by_field_name("name")
                ft = ch.child_by_field_name("type")
                if fn is not None and ft is not None:
                    fields.append((node_text(fn), node_text(ft)))
    elif body.type == "ordered_field_declaration_list":
        idx = 0
        for ch in body.named_children:
            fields.append((str(idx), node_text(ch)))
            idx += 1
    return fields


def parse_public_field_names(body: 'Node') -> set[str]:
    names: set[str] = set()
    if body.type == "field_declaration_list":
        for ch in body.named_children:
            if ch.type == "field_declaration":
                fn = ch.child_by_field_name("name")
                if fn is not None and has_pub_visibility(ch):
                    names.add(node_text(fn))
    return names


def classify_return_kind(fn_node: 'Node', target_type: str) -> str:
    ret_node = fn_node.child_by_field_name("return_type")
    if ret_node is None:
        return "unit"
    ret = node_text(ret_node)
    base = strip_type_name(ret)
    if base == "bool":
        return "bool"
    if base == "Option":
        return "Option"
    if base == "Result":
        return "Result"
    if base == target_type or base == "Self" or f"<{target_type}" in ret or "<Self" in ret:
        return "ctor"
    return "value"


def returns_target(fn_node: 'Node', target_type: str) -> bool:
    ret_node = fn_node.child_by_field_name("return_type")
    if ret_node is None:
        return False
    ret = node_text(ret_node)
    base = strip_type_name(ret)
    return base == target_type or base == "Self" or f"<{target_type}" in ret or "<Self" in ret


def has_self_receiver(fn_node: 'Node') -> bool:
    params = fn_node.child_by_field_name("parameters")
    if params is None:
        return False
    for ch in params.named_children:
        if ch.type == "self_parameter":
            return True
        if ch.type == "parameter":
            pat = ch.child_by_field_name("pattern")
            if pat is not None and node_text(pat) == "self":
                return True
        break
    return False


def has_visibility(fn_node: 'Node') -> bool:
    return any(ch.type == "visibility_modifier" for ch in fn_node.named_children)


def has_pub_visibility(node: 'Node') -> bool:
    return any(
        ch.type == "visibility_modifier" and node_text(ch).strip() == "pub"
        for ch in node.named_children
    )


def extract_param_names(fn_node: 'Node') -> tuple[str, ...]:
    params = fn_node.child_by_field_name("parameters")
    if params is None:
        return ()
    out: list[str] = []
    idx = 0
    for ch in params.named_children:
        if ch.type == "self_parameter":
            continue
        if ch.type != "parameter":
            continue
        pat = ch.child_by_field_name("pattern")
        if pat is not None and node_text(pat) == "self":
            continue
        if pat is not None and pat.type == "identifier":
            out.append(node_text(pat))
        else:
            out.append(f"__arg{idx}")
        idx += 1
    return tuple(out)


def extract_root_var(recv: 'Node', wrapper_field: str | None) -> str | None:
    if wrapper_field is None or recv.type != "field_expression":
        return None
    fld = recv.child_by_field_name("field")
    base = recv.child_by_field_name("value")
    if fld is None or base is None or node_text(fld) != wrapper_field:
        return None
    if base.type in {"self", "identifier"}:
        return node_text(base)
    return None


def split_enum_variant(text: str, domains: dict[str, Domain]) -> tuple[str | None, str | None]:
    clean = strip_generics_keep_colons(text)
    if clean == "Some" or clean == "Option::Some" or clean == "core::option::Option::Some":
        return "Option", "Some"
    if clean == "None" or clean == "Option::None" or clean == "core::option::Option::None":
        return "Option", "None"
    if clean == "Ok" or clean == "Result::Ok" or clean == "core::result::Result::Ok":
        return "Result", "Ok"
    if clean == "Err" or clean == "Result::Err" or clean == "core::result::Result::Err":
        return "Result", "Err"
    if "::" in clean:
        prefix, var = clean.rsplit("::", 1)
        ty = prefix.rsplit("::", 1)[-1]
        if ty in domains and var in domains[ty].members():
            return ty, var
    return None, None


def normalize_eq_operands(lhs: Expr, rhs: Expr) -> tuple[Expr, Expr]:
    if isinstance(lhs, PathRef) and isinstance(rhs, ConstVal) and rhs.domain is not None and rhs.domain != "bool":
        if not lhs.path.endswith(".@tag"):
            return PathRef(f"{lhs.path}.@tag"), rhs
    if isinstance(rhs, PathRef) and isinstance(lhs, ConstVal) and lhs.domain is not None and lhs.domain != "bool":
        if not rhs.path.endswith(".@tag"):
            return lhs, PathRef(f"{rhs.path}.@tag")
    return lhs, rhs


def split_top_level_comma(raw: str) -> list[str]:
    parts: list[str] = []
    cur: list[str] = []
    depth = 0
    brace = 0
    bracket = 0
    for ch in raw:
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
        elif ch == "{":
            brace += 1
        elif ch == "}":
            brace -= 1
        elif ch == "[":
            bracket += 1
        elif ch == "]":
            bracket -= 1
        elif ch == "," and depth == 0 and brace == 0 and bracket == 0:
            parts.append("".join(cur))
            cur = []
            continue
        cur.append(ch)
    tail = "".join(cur).strip()
    if tail:
        parts.append(tail)
    return parts


def conjoin(clauses: list[Expr]) -> Expr:
    if not clauses:
        return ConstVal("true", "bool")
    acc = clauses[0]
    for c in clauses[1:]:
        acc = AndExpr(acc, c)
    return acc


def is_always_true(expr: Expr) -> bool:
    return isinstance(expr, ConstVal) and expr.domain == "bool" and expr.value == "true"


def extract_option_inner(fty: str) -> str | None:
    if strip_type_name(fty) == "Option":
        return first_type_arg(fty)
    return None


def first_type_arg(fty: str) -> str | None:
    start = fty.find("<")
    if start == -1:
        return None
    depth = 0
    cur: list[str] = []
    for ch in fty[start + 1 :]:
        if ch == "<":
            depth += 1
        elif ch == ">":
            if depth == 0:
                break
            depth -= 1
        elif ch == "," and depth == 0:
            break
        cur.append(ch)
    res = "".join(cur).strip()
    return res or None


def strip_type_name(ty: str) -> str:
    clean = strip_generics_keep_colons(ty).lstrip("&").removeprefix("mut ").strip()
    return clean.rsplit("::", 1)[-1]


def strip_generics_keep_colons(ty: str) -> str:
    out: list[str] = []
    depth = 0
    for ch in ty:
        if ch == "<":
            depth += 1
        elif ch == ">":
            depth -= 1
        elif depth == 0:
            out.append(ch)
    return "".join(out).replace(" ", "").strip()


def collect_identifiers(node: 'Node') -> set[str]:
    names: set[str] = set()
    stack: list['Node'] = [node]
    while stack:
        cur = stack.pop()
        if cur.type == "identifier":
            names.add(node_text(cur))
        stack.extend(cur.named_children)
    return names


def first_named_child(node: 'Node') -> 'Node | None':
    for ch in node.named_children:
        if ch.type != "line_comment":
            return ch
    return None


def node_text(node: 'Node') -> str:
    return node.text.decode("utf-8") if node.text is not None else ""

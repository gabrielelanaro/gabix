"""Language-independent Guarded State-CFG (GS-CFG) IR and finite-cofinite Boolean algebra."""

from dataclasses import dataclass


@dataclass(frozen=True)
class Domain:
    name: str
    values: tuple[str, ...]

    def members(self) -> frozenset[str]:
        return frozenset(self.values)


BUILTIN_DOMAINS: dict[str, Domain] = {
    "Option": Domain("Option", ("None", "Some")),
    "Result": Domain("Result", ("Ok", "Err")),
    "bool": Domain("bool", ("false", "true")),
}


@dataclass(frozen=True)
class AxisSet:
    """Finite-cofinite set over string values: negated=False => in values; True => not in values."""

    negated: bool
    values: frozenset[str]

    def fmt(self, domain: Domain | None = None) -> str:
        s = self.normalize(domain)
        if not s.negated:
            if not s.values:
                return "∅"
            if len(s.values) == 1:
                return next(iter(s.values))
            return "{" + ", ".join(sorted(s.values)) + "}"
        if not s.values:
            return "⊤"
        return "¬{" + ", ".join(sorted(s.values)) + "}"

    def is_top(self, domain: Domain | None = None) -> bool:
        return (~self).is_empty(domain)

    def normalize(self, domain: Domain | None = None) -> 'AxisSet':
        if domain is None:
            return self
        members = domain.members()
        if not self.negated:
            return AxisSet(False, self.values & members)
        return AxisSet(False, members - self.values)

    def is_empty(self, domain: Domain | None = None) -> bool:
        if not self.negated:
            if domain is not None:
                return len(self.values & domain.members()) == 0
            return len(self.values) == 0
        if domain is not None:
            return domain.members().issubset(self.values)
        return False

    def __and__(self, other: 'AxisSet') -> 'AxisSet':
        if not self.negated and not other.negated:
            return AxisSet(False, self.values & other.values)
        if not self.negated and other.negated:
            return AxisSet(False, self.values - other.values)
        if self.negated and not other.negated:
            return AxisSet(False, other.values - self.values)
        return AxisSet(True, self.values | other.values)

    def __or__(self, other: 'AxisSet') -> 'AxisSet':
        return ~((~self) & (~other))

    def __invert__(self) -> 'AxisSet':
        return AxisSet(not self.negated, self.values)


TOP = AxisSet(True, frozenset())
BOT = AxisSet(False, frozenset())


@dataclass(frozen=True)
class PathRef:
    path: str


@dataclass(frozen=True)
class LocalRef:
    name: str


@dataclass(frozen=True)
class ConstVal:
    value: str
    domain: str | None = None


@dataclass(frozen=True)
class CtorVal:
    domain: str | None
    tag: str | None
    fields: tuple[tuple[str, 'Expr'], ...] = ()


@dataclass(frozen=True)
class EqExpr:
    lhs: 'Expr'
    rhs: 'Expr'


@dataclass(frozen=True)
class NotExpr:
    inner: 'Expr'


@dataclass(frozen=True)
class AndExpr:
    lhs: 'Expr'
    rhs: 'Expr'


@dataclass(frozen=True)
class OrExpr:
    lhs: 'Expr'
    rhs: 'Expr'


@dataclass(frozen=True)
class UnknownVal:
    pass


Expr = PathRef | LocalRef | ConstVal | CtorVal | EqExpr | NotExpr | AndExpr | OrExpr | UnknownVal


@dataclass(frozen=True)
class AssignLocal:
    local: str
    expr: Expr


@dataclass(frozen=True)
class WritePath:
    path: str
    expr: Expr


@dataclass(frozen=True)
class ReadPath:
    path: str


Stmt = AssignLocal | WritePath | ReadPath


@dataclass(frozen=True)
class Goto:
    target: str


@dataclass(frozen=True)
class Branch:
    cond: Expr
    true_bb: str
    false_bb: str


@dataclass(frozen=True)
class Switch:
    scrutinee: Expr
    cases: tuple[tuple[tuple[str, ...], str], ...]
    default_bb: str | None


@dataclass(frozen=True)
class Call:
    callee: str
    args: tuple[Expr, ...]
    ok_bb: str
    err_bb: str


@dataclass(frozen=True)
class Return:
    kind: str  # "accept", "reject", "bool_expr", "ctor"
    expr: Expr | None = None


Term = Goto | Branch | Switch | Call | Return


@dataclass(frozen=True)
class BasicBlock:
    label: str
    stmts: tuple[Stmt, ...]
    term: Term


@dataclass(frozen=True)
class FieldSpec:
    name: str
    type_name: str
    path: str
    option_inner: str | None = None
    is_public: bool = False


@dataclass(frozen=True)
class MethodIR:
    name: str
    owner: str
    actor: str  # "caller" or "external"
    is_ctor: bool
    blocks: dict[str, BasicBlock]
    entry: str = "bb0"
    visibility: str = "public"
    params: tuple[str, ...] = ()


@dataclass(frozen=True)
class Program:
    target: str
    state_type: str
    domains: dict[str, Domain]
    axis_domains: dict[str, str]
    variant_fields: dict[str, tuple[FieldSpec, ...]]
    methods: tuple[MethodIR, ...]

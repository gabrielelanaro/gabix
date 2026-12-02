"""Inventory the statically visible interface of each source file."""

from __future__ import annotations
from collections.abc import Iterator
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from tree_sitter import Node, Parser
import ast
from collections import Counter
from pathlib import Path
from posixpath import normpath
import warnings


RUST_DECLARATIONS = {
    "function_item": ("functions", "Function"),
    "function_signature_item": ("functions", "Function"),
    "struct_item": ("types", "Struct"),
    "enum_item": ("types", "Enum"),
    "union_item": ("types", "Union"),
    "trait_item": ("types", "Trait"),
    "type_item": ("types", "Type alias"),
    "associated_type": ("types", "Associated type"),
    "const_item": ("constants", "Constant"),
    "static_item": ("constants", "Static"),
    "mod_item": ("modules", "Module"),
    "macro_definition": ("macros", "Macro"),
    "field_declaration": ("members", "Field"),
    "enum_variant": ("members", "Variant"),
}
PYTHON_FUNCTIONS = (ast.FunctionDef, ast.AsyncFunctionDef)


def add_symbols(root: Path, tree: dict) -> dict:
    """Attach the interface entries and derive every count from those entries."""
    parser = rust_parser()
    languages = ["Rust", "Python"] if parser else ["Python"]
    complete = Counter()
    incomplete = []
    indexed = {}

    def visit(node: dict) -> dict[str, int]:
        if "children" in node:
            counts = Counter()
            for child in node["children"].values():
                counts.update(visit(child))
        elif node["kind"] == "file":
            path = root / node["path"]
            suffix = path.suffix
            if suffix != ".py" and (suffix != ".rs" or not parser):
                return {}
            try:
                source = path.read_bytes()
                if suffix == ".rs" and parser is not None:
                    exports, implementations, recovered = rust_exports(source, parser, Path(node["path"]))
                    if implementations:
                        node["implementations"] = list({item["name"]: item for item in implementations}.values())
                else:
                    exports, recovered = python_exports(source)
            except (OSError, SyntaxError):
                incomplete.append(node["path"])
                return {}
            if recovered:
                incomplete.append(node["path"])
            else:
                complete["Rust" if suffix == ".rs" else "Python"] += 1
            # A name may appear in several cfg variants or Python declarations.
            # Count the exported name once per category and file.
            items = {(item["category"], item["name"]): item for item in exports}
            node["exports"] = sorted(items.values(), key=lambda item: item["line"])
            indexed[node["path"]] = node["exports"]
            counts = Counter(item["category"] for item in node["exports"])
        else:
            return {}
        node["symbols"] = dict(counts)
        return counts

    visit(tree)
    for exports in indexed.values():
        for item in exports:
            candidates = item.pop("module_candidates", [])
            for path in candidates:
                if path in indexed:
                    item["module_file"] = path
                    break
    return {
        "languages": languages,
        "scanned_files": dict(complete),
        "incomplete_paths": incomplete,
    }


def rust_parser() -> Parser | None:
    try:
        from tree_sitter_languages import get_parser
    except ImportError:
        return None

    with warnings.catch_warnings():
        warnings.simplefilter("ignore", FutureWarning)
        return get_parser("rust")


def rust_exports(source: bytes, parser: Parser, source_path: Path | None=None) -> tuple[list[dict], list[dict], bool]:
    root = parser.parse(source).root_node
    exports = []
    implementations = []
    module_dir = None
    if source_path is not None:
        module_dir = (source_path.parent if source_path.name in {"lib.rs", "main.rs", "mod.rs"}
                      else source_path.with_suffix(""))

    def visit(scope: Node, directory: Path | None, prefix: str="", visible: bool=True) -> None:
        public_types = {
            name.text for node in scope.named_children
            if node.type in {"struct_item", "enum_item", "union_item", "type_item"}
            and rust_public(node) and (name := node.child_by_field_name("name"))
        }
        for node in scope.named_children:
            body = node.child_by_field_name("body")
            if node.type == "macro_definition":
                if rust_exported_macro(node):
                    add(node, "")
            elif node.type == "mod_item":
                public = visible and rust_public(node)
                name = node.child_by_field_name("name")
                if not name or name.is_missing:
                    continue
                short_name = name.text.decode()
                child_dir = directory / short_name.removeprefix("r#") if directory is not None else None
                if public:
                    item = add(node, prefix)
                    if body is None and item is not None and directory is not None and source_path is not None:
                        item["module_candidates"] = rust_module_files(node, directory, source_path, bool(prefix))
                if body:
                    visit(body, child_dir, prefix + short_name + "::", public)
            elif not visible:
                continue
            elif node.type == "foreign_mod_item" and body:
                visit(body, directory, prefix)
            elif node.type == "impl_item" and body:
                target_type = node.child_by_field_name("type")
                target = target_type
                if target_type and target_type.type == "generic_type":
                    target = target_type.child_by_field_name("type")
                # Local public types have a statically known owner. Qualified
                # implementation targets require crate-wide name resolution.
                if target and target.text in public_types:
                    trait = node.child_by_field_name("trait")
                    if trait:
                        trait_name = " ".join(trait.text.decode().split())
                        owner = prefix + target.text.decode()
                        signature = source[node.start_byte:body.start_byte].decode()
                        implementation = entry(f"{trait_name} for {owner}", "implementations", "Implements",
                                               node.start_point[0] + 1, signature, owner)
                        implementation["trait"] = trait_name
                        implementations.append(implementation)
                        continue
                    for member in body.named_children:
                        if member.type in RUST_DECLARATIONS and rust_public(member):
                            label = "Method" if RUST_DECLARATIONS[member.type][0] == "functions" else None
                            add(member, prefix + target.text.decode() + "::", label)
            elif node.type == "use_declaration" and rust_public(node):
                argument = node.child_by_field_name("argument")
                if argument:
                    for name, label, path, line in rust_use_items(argument):
                        exports.append(entry(prefix + name, "reexports", label, line, "pub use " + path,
                                             prefix.removesuffix("::")))
            elif node.type in RUST_DECLARATIONS and rust_public(node):
                add(node, prefix)
                name = node.child_by_field_name("name")
                if body and name and node.type in {"trait_item", "enum_item", "struct_item", "union_item"}:
                    for member in body.named_children:
                        if member.type not in RUST_DECLARATIONS:
                            continue
                        if node.type in {"trait_item", "enum_item"} or rust_public(member):
                            label = "Method" if RUST_DECLARATIONS[member.type][0] == "functions" else None
                            add(member, prefix + name.text.decode() + "::", label)

    def add(node: Node, prefix: str, label: str | None=None) -> dict | None:
        name = node.child_by_field_name("name")
        if not name or name.is_missing:
            return
        category, kind = RUST_DECLARATIONS[node.type]
        body = node.child_by_field_name("body") or node.child_by_field_name("value")
        signature = source[node.start_byte:body.start_byte] if body else node.text
        if node.type == "macro_definition":
            signature = b"macro_rules! " + name.text
        item = entry(prefix + name.text.decode(), category, label or kind,
                     name.start_point[0] + 1, signature.decode().rstrip(" =;"), prefix.removesuffix("::"))
        if prefix and category in {"functions", "members", "constants", "types"}:
            item["compact"] = rust_member_shape(node, name.text.decode(), category)
        exports.append(item)
        return item

    visit(root, module_dir)
    return exports, implementations, root.has_error


def rust_member_shape(node: Node, name: str, category: str) -> str:
    if category == "functions":
        return name + rust_callable_shape(node)
    annotation = rust_type_text(node.child_by_field_name("type"))
    if annotation:
        return name + ": " + annotation
    if node.type == "enum_variant" and (body := node.child_by_field_name("body")):
        if body.type == "ordered_field_declaration_list":
            return name + "(" + ", ".join(rust_type_text(item) for item in body.children_by_field_name("type")) + ")"
        fields = [
            rust_type_text(field.child_by_field_name("type")) for field in body.named_children
            if field.type == "field_declaration"
        ]
        if fields:
            return name + " { " + ", ".join(fields) + " }"
    return name


def rust_callable_shape(node: Node) -> str:
    parameters = node.child_by_field_name("parameters")
    types = []
    for parameter in parameters.named_children if parameters else ():
        if parameter.type == "self_parameter":
            receiver = rust_type_text(parameter)
            if receiver.endswith("self"):
                # A by-value receiver stays Self regardless of its local binding mutability.
                types.append(receiver[:-4] + "Self" if receiver.startswith("&") else "Self")
        elif parameter.type == "variadic_parameter":
            types.append("...")
        elif annotation := parameter.child_by_field_name("type"):
            types.append(rust_type_text(annotation))
        elif parameter.type not in {"attribute_item", "line_comment", "block_comment", "parameter"}:
            # Trait declarations can contain a bare type in the parameter list.
            types.append(rust_type_text(parameter))
    result = rust_type_text(node.child_by_field_name("return_type"))
    return "(" + ", ".join(types) + ")" + (" → " + result if result else "")


def rust_type_text(node: Node | None) -> str:
    return " ".join(node.text.decode().split()) if node is not None else ""


def rust_public(node: Node) -> bool:
    return any(child.type == "visibility_modifier" and child.text == b"pub"
               for child in node.named_children)


def rust_exported_macro(node: Node) -> bool:
    sibling = node.prev_named_sibling
    while sibling and sibling.type in {"attribute_item", "line_comment", "block_comment"}:
        if sibling.type == "attribute_item":
            attributes = sibling.named_children
            if (attributes and attributes[0].named_children
                    and attributes[0].named_children[0].text == b"macro_export"):
                return True
        sibling = sibling.prev_named_sibling
    return False


def rust_module_files(node: Node, directory: Path, source_path: Path, in_inline_module: bool) -> list[str]:
    identifier = node.child_by_field_name("name")
    if identifier is None:
        return []
    name = identifier.text.decode().removeprefix("r#")
    sibling = node.prev_named_sibling
    while sibling and sibling.type in {"attribute_item", "line_comment", "block_comment"}:
        if sibling.type == "attribute_item" and sibling.named_children:
            attribute = sibling.named_children[0]
            if attribute.named_children and attribute.named_children[0].text == b"path":
                value = attribute.child_by_field_name("value")
                if not value or value.type != "string_literal" or not value.text.startswith(b'"'):
                    return []
                path = value.text.decode()[1:-1]
                base = directory if in_inline_module else source_path.parent
                return [normpath((base / path).as_posix())]
        sibling = sibling.prev_named_sibling
    return [(directory / (name + ".rs")).as_posix(), (directory / name / "mod.rs").as_posix()]


def rust_use_items(node: Node | None, prefix: str="") -> Iterator[tuple[str, str, str, int]]:
    if node is None:
        return
    if node.type == "scoped_use_list":
        path = node.child_by_field_name("path")
        group = node.child_by_field_name("list")
        base = prefix + path.text.decode() + "::" if path else prefix
        if group:
            yield from rust_use_items(group, base)
    elif node.type == "use_list":
        for child in node.named_children:
            if child.type not in {"line_comment", "block_comment"}:
                yield from rust_use_items(child, prefix)
    elif node.type == "use_as_clause":
        alias = node.child_by_field_name("alias")
        if alias and alias.text != b"_":
            yield alias.text.decode(), "Re-export", prefix + node.text.decode(), node.start_point[0] + 1
    else:
        path = prefix + node.text.decode()
        if node.type == "use_wildcard":
            yield path, "Glob re-export", path, node.start_point[0] + 1
        elif node.type == "self" and prefix:
            target = prefix.removesuffix("::")
            yield target.split("::")[-1], "Re-export", path, node.start_point[0] + 1
        else:
            yield path.split("::")[-1], "Re-export", path, node.start_point[0] + 1


def python_exports(source: bytes) -> tuple[list[dict], bool]:
    statements = ast.parse(source).body
    declared, unresolved = python_export_list(statements)
    if unresolved:
        return [], True
    exports = []

    def public(name: str) -> bool:
        return name in declared if declared is not None else not name.startswith("_")

    def add_function(node: ast.FunctionDef | ast.AsyncFunctionDef, prefix: str="") -> None:
        keyword = "async def " if isinstance(node, ast.AsyncFunctionDef) else "def "
        annotation = " -> " + ast.unparse(node.returns) if node.returns else ""
        signature = keyword + node.name + "(" + ast.unparse(node.args) + ")" + annotation
        exports.append(entry(prefix + node.name, "functions", "Method" if prefix else "Function",
                             node.lineno, signature, prefix.removesuffix(".")))

    for node in statements:
        if isinstance(node, PYTHON_FUNCTIONS) and public(node.name):
            add_function(node)
        elif isinstance(node, ast.ClassDef) and public(node.name):
            bases = ", ".join(ast.unparse(base) for base in (*node.bases, *node.keywords))
            signature = "class " + node.name + ("(" + bases + ")" if bases else "")
            exports.append(entry(node.name, "types", "Class", node.lineno, signature))
            for member in node.body:
                if isinstance(member, PYTHON_FUNCTIONS) and not member.name.startswith("_"):
                    add_function(member, node.name + ".")
        elif isinstance(node, (ast.Import, ast.ImportFrom)) and declared is not None:
            for alias in node.names:
                name = alias.asname or alias.name.split(".")[0]
                if name in declared:
                    exports.append(entry(name, "reexports", "Re-export", alias.lineno, ast.unparse(node)))
        elif not isinstance(node, ast.AugAssign):
            for name in python_targets(node):
                if public(name) and (declared is not None or name.isupper()):
                    exports.append(entry(name, "constants", "Binding", node.lineno, name))
    return exports, False


def entry(name: str, category: str, label: str, line: int, signature: str, owner: str="") -> dict:
    item = {"name": name, "category": category, "label": label,
            "line": line, "signature": " ".join(signature.split())}
    if owner:
        item["owner"] = owner
    return item


def python_export_list(statements: list[ast.stmt]) -> tuple[set[str] | None, bool]:
    """Return None for the naming convention, or a statically known __all__."""
    declared = None
    for statement in statements:
        if isinstance(statement, ast.Expr) and isinstance(statement.value, ast.Call):
            func = statement.value.func
            if isinstance(func, ast.Attribute) and isinstance(func.value, ast.Name) and func.value.id == "__all__":
                return set(), True
        if "__all__" not in python_targets(statement):
            continue
        if not isinstance(statement, (ast.Assign, ast.AnnAssign, ast.AugAssign)) or statement.value is None:
            return set(), True
        try:
            names = ast.literal_eval(statement.value)
        except (TypeError, ValueError):
            return set(), True
        if not isinstance(names, (list, tuple)) or any(not isinstance(name, str) for name in names):
            return set(), True
        if isinstance(statement, ast.AugAssign):
            if declared is None or not isinstance(statement.op, ast.Add):
                return set(), True
            declared.update(names)
        else:
            declared = set(names)
    return declared, False


def python_targets(statement: ast.stmt) -> list[str]:
    if isinstance(statement, ast.Assign):
        return [target.id for target in statement.targets if isinstance(target, ast.Name)]
    if isinstance(statement, (ast.AnnAssign, ast.AugAssign)) and isinstance(statement.target, ast.Name):
        return [statement.target.id]
    return []

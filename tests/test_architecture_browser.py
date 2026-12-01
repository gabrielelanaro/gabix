"""Exercise the browser's inventory and standalone HTML commands."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]


class ArchitectureBrowserTests(unittest.TestCase):
    def test_extract_and_render_embed_the_snapshot(self):
        with tempfile.TemporaryDirectory() as directory:
            scratch = Path(directory)
            project = scratch / "example"
            project.mkdir()
            subprocess.run(["git", "init", "--quiet", str(project)], check=True)
            (project / "example.py").write_text("def public_api():\n    pass\n", encoding="utf-8")
            inventory = scratch / "inventory.json"
            page = scratch / "canvas.html"

            self.browser("extract", "--root", str(project), "--output", str(inventory))
            data = json.loads(inventory.read_text(encoding="utf-8"))
            file = data["root"]["children"]["example.py"]
            self.assertEqual(file["lines"], 2)
            self.assertEqual(file["exports"][0]["name"], "public_api")
            data["root"]["name"] = "</script><script>unexpected</script>"
            inventory.write_text(json.dumps(data), encoding="utf-8")

            self.browser("render", str(inventory), str(page))
            html = page.read_text(encoding="utf-8")
            payload = html.split('id="inventory">', 1)[1].split("</script>", 1)[0]
            self.assertEqual(json.loads(payload), data)
            self.assertNotIn(data["root"]["name"], html)
            self.assertIn("function createCanvas(", html)
            self.assertIn("function createGraphView(", html)
            self.assertIn("function showComparison(", html)

    def test_modules_show_direct_dependencies_once(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            subprocess.run(["git", "init", "-q", directory], check=True)
            (root / "src").mkdir()
            (root / "Cargo.toml").write_text('[package]\nname="sample"\nversion="0.1.0"\n')
            (root / "src/lib.rs").write_text(
                "mod disk { pub struct Block; pub fn read() {} }\n"
                "mod fs { use crate::disk::Block; fn load() { crate::disk::read(); } }\n"
                "mod idle {}\n#[cfg(test)] mod tests { use crate::disk::*; }")
            self.browser("extract", "--root", directory)
            modules = json.loads((root / "target/project-inventory.json").read_text())["rust_graphs"]["modules"]
            self.assertEqual({node["id"] for node in modules["nodes"]},
                             {"sample", "sample::fs", "sample::disk", "sample::idle"})
            self.assertEqual([(edge["from"], edge["to"]) for edge in modules["edges"]],
                             [("sample::fs", "sample::disk")])

    def test_compiler_resolves_receiver_and_excludes_test_functions(self):
        host = next(line.split(": ", 1)[1] for line in
                    subprocess.check_output(["rustc", "-vV"], text=True).splitlines()
                    if line.startswith("host:"))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            subprocess.run(["git", "init", "-q", directory], check=True)
            (root / "src").mkdir()
            (root / "Cargo.toml").write_text(
                '[package]\nname="sample"\nversion="0.1.0"\nedition="2021"\n'
                '[workspace]\n[workspace.metadata.architecture-browser.builds]\n'
                f'sample="{host}"\n')
            (root / "src/main.rs").write_text("""
struct A;
struct B;
impl A { fn value(&self) -> u32 { 1 } }
impl B { fn value(&self) -> u32 { 2 } }
fn first(a: A) -> u32 { Some(a).map(|receiver| receiver.value()).unwrap() }
fn second(b: B) -> u32 { b.value() }
fn callback() -> u32 { 3 }
fn main() { std::hint::black_box(first(A) + second(B)); std::hint::black_box(callback as fn() -> u32); }
#[cfg(test)]
mod tests { #[test] fn only_test() { super::main(); } }
""")
            subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=root, check=True)
            self.browser("extract", "--root", directory)
            graph = json.loads((root / "target/project-inventory.json").read_text())["rust_graphs"]["calls"]
            names = {node["id"]: node["name"] for node in graph["nodes"]}
            pairs = {(names[edge["from"]], names[edge["to"]]) for edge in graph["edges"]}
            self.assertIn(("first", "A::value"), pairs)
            self.assertIn(("second", "B::value"), pairs)
            self.assertNotIn(("first", "B::value"), pairs)
            self.assertNotIn("only_test", names.values())
            callback = next(n for n in graph["nodes"] if n["name"] == "callback")
            self.assertTrue(any(names[caller] == "main" for caller, _ in callback["references"]))
            self.assertNotIn(("main", "callback"), pairs)
            self.assertEqual(graph["source_functions"], 6)

    def test_linked_entry_and_assembly_caller_use_image_symbols(self):
        from collections import defaultdict
        from unittest.mock import patch
        from scripts.architecture_browser.linked_calls import inspect_image

        nodes = [{"id": name, "package": "example", "qualified_name": name}
                 for name in ("boot", "interrupt", "handler")]
        symbols = {"rust_boot": "boot", "rust_handler": "handler"}
        edges, external = defaultdict(set), defaultdict(set)
        disassembly = """
1000 <reset_vector>:
  1000: bl 0x2000 <rust_boot>
2000 <rust_boot>:
3000 <naked_wrapper>:
  3000: bl 0x4000 <rust_handler>
4000 <rust_handler>:
"""
        with patch("scripts.architecture_browser.linked_calls.subprocess.check_output",
                   side_effect=["start address: 0x1000", "3000 t example::interrupt", disassembly]):
            entry = inspect_image(Path("image"), Path("tools"), symbols, {}, nodes, "board",
                                  edges, external)
        self.assertEqual((entry["symbol"], entry["function"]), ("reset_vector", "boot"))
        self.assertIn(("interrupt", "handler"), edges)
        self.assertNotIn(("boot", "handler"), edges)

    def browser(self, *args):
        return subprocess.run(
            [sys.executable, "-m", "scripts.architecture_browser", *args],
            cwd=ROOT, check=True, capture_output=True, text=True,
        )

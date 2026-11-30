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
fn first(a: A) -> u32 { a.value() }
fn second(b: B) -> u32 { b.value() }
fn main() { std::hint::black_box(first(A) + second(B)); }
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
            self.assertEqual(graph["source_functions"], 5)

    def browser(self, *args):
        return subprocess.run(
            [sys.executable, "-m", "scripts.architecture_browser", *args],
            cwd=ROOT, check=True, capture_output=True, text=True,
        )

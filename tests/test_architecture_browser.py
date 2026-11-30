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

    def browser(self, *args):
        return subprocess.run(
            [sys.executable, "-m", "scripts.architecture_browser", *args],
            cwd=ROOT, check=True, capture_output=True, text=True,
        )

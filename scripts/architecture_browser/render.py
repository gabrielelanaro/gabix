"""Bundle the browser and its inventory into a standalone HTML file."""

from __future__ import annotations
import json
from pathlib import Path
import re


WEB = Path(__file__).resolve().parent / "web"
ASSETS = {
    "CANVAS_CSS": "canvas.css",
    "MODEL_JS": "model.js",
    "MINIMAP_JS": "minimap.js",
    "CAMERA_JS": "camera.js",
    "EDITOR_JS": "editor.js",
    "GRAPH_LAYOUT_JS": "graph-layout.js",
    "GRAPHS_JS": "graphs.js",
    "NAVIGATION_JS": "navigation.js",
    "PICKER_JS": "picker.js",
    "APP_JS": "app.js",
}
PLACEHOLDER = re.compile(r"<!-- ([A-Z_]+) -->")


def write_html(snapshot: dict, output: Path) -> None:
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(render(snapshot), encoding="utf-8")


def render(snapshot: dict) -> str:
    values = {key: (WEB / asset).read_text(encoding="utf-8") for key, asset in ASSETS.items()}
    # A source path or symbol can contain text that would close the JSON script.
    values["AUDIT_JSON"] = json.dumps(snapshot, separators=(",", ":")).replace("<", "\\u003c")
    page = (WEB / "index.html").read_text(encoding="utf-8")
    return PLACEHOLDER.sub(lambda match: values[match[1]], page)

# Architecture Browser

Run from the repository root with Python 3.11 or newer.

```sh
python3 -m pip install tree-sitter==0.21.3 tree-sitter-languages==1.10.2
python3 -m scripts.architecture_browser extract
python3 -m scripts.architecture_browser render target/project-inventory.json target/layout-canvas.html
```

Open `target/layout-canvas.html` for the tree, type relationships, and call graph. The HTML contains its own assets and data, so it also works offline. The Git layout and Python interface index work with the standard library. The Rust parser adds Rust interfaces and graphs.

Use the header arrows to go back and forward through the current session. Click or drag the minimap to pan that canvas.

To compare two inventories, create a plan JSON with a title and a list of changes. Each change has a `before` path, an `after` path, or both. Use an array of destination paths for a split. Use `<file>/@<category>/<qualified name>` for symbol endpoints and `"operation": "make-private"` for a symbol that leaves the public interface.

```sh
python3 -m scripts.architecture_browser compose before.json after.json plan.json target/comparison.json
python3 -m scripts.architecture_browser render target/comparison.json target/layout-diff.html
```

For live preview, install `websockets==15.0.1` and run `python3 -m scripts.architecture_browser serve target/comparison.json`. The optional `publish` command updates the comparison on the same port.

`inventory.py` builds the snapshot from the layout audit and the source extractors. `comparison.py` validates change endpoints against that snapshot. `render.py` bundles the JSON and the files in `web/`. The web code draws the stored relationships. The Rust call extractor matches direct calls syntactically and reports unresolved sites. It covers conventional Cargo source paths, and compiler-dependent dispatch and macro expansion are outside its coverage.

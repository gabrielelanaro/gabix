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

`inventory.py` builds the snapshot from the layout audit and the source extractors. `comparison.py` validates change endpoints against that snapshot. `render.py` bundles the JSON and the files in `web/`. The web code draws the stored relationships.

In **Call graph**, select a function to see its incoming callers. Selecting a
caller opens that function. A dashed **uses address** edge connects code that takes
the function's address or uses a constant table containing it to the selected function. These sites
include callback registration and trait-object construction. The call count
requires evidence of an actual call instruction or a direct tail branch.

**Entry points** lists the linked ELF start symbol and address for each build.
For an assembly start routine, the picker follows the first direct Rust call
in its disassembly. On x86 the ELF start symbol is itself a Rust function.

Extraction combines rustc LLVM IR with linked ELF disassembly from the pinned
toolchain's llvm-tools component. Source ranges attribute calls inside closures
to the enclosing Rust function. Linked symbols also expose assembly wrappers
and compiler-generated callers. Counts merge source declarations across the
configured production builds and exclude tests. Runtime indirect targets and
unindexed source can leave a function without a known caller.

The workspace manifest selects the three kernels and the Pi A/B bootloader under `workspace.metadata.architecture-browser.builds`.
The analysis build uses temporary placeholder bytes for embedded firmware and
key files. Workspaces without configured builds use the syntax-based graph.

The Modules tab shows direct workspace dependencies. An arrow from A to B means A uses B. The extractor combines module-level Rust imports with indexed type relationships and resolved calls. Select a module to see both its dependencies and the modules that use it.

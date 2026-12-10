#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
[ "$#" -eq 0 ] || { echo 'Usage: sh scripts/lint/run.sh' >&2; exit 2; }

# Keep the optional parser and its compatible Python interpreter out of the host environment.
venv="$PWD/target/lint-venv"
[ -x "$venv/bin/python" ] || uv venv --python 3.11 "$venv"
uv pip install --quiet --python "$venv/bin/python" -r scripts/lint/requirements.txt
export PATH="$venv/bin:$PATH"
status=0
docs_paths=$(git ls-files --cached --others --exclude-standard -- ':(top,literal)docs')
if [ -n "$docs_paths" ]; then
    printf '%s\n' 'Do not create files under docs/.' "$docs_paths" >&2
    status=1
fi
python scripts/lint/check-cargo-dependencies.py || status=1
sh scripts/lint/clippy.sh || status=1
python scripts/lint/lint-module-layout.py --subsystems || status=1
python scripts/lint/lint-rust-visibility.py || status=1
python scripts/lint/lint-rust-function-names.py || status=1
python scripts/lint/lint-function-order.py || status=1
python scripts/lint/lint-typestate.py || status=1
ruff check . || status=1
ty check --python "$venv" . || status=1
python scripts/lint/lint-python-order.py || status=1
exit "$status"

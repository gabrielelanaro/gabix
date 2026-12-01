#!/bin/sh
set -eu

repo_root=$(CDPATH= cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"
if [ "${1:-}" = "--driver-subsystems" ]; then
    exec python3 scripts/lint-module-layout.py --subsystems
fi
if [ "${1:-}" = "--function-order" ]; then
    exec python3 scripts/lint-function-order.py
fi
if [ "${1:-}" = "--visibility" ]; then
    shift
    exec python3 "$repo_root/scripts/lint-rust-visibility.py" "$@"
fi

docs_paths=$(git -C "$repo_root" ls-files --cached --others --exclude-standard -- ':(top,literal)docs')

if [ -n "$docs_paths" ]; then
    printf '%s\n' 'Do not create files under docs/. Agent-generated docs are not useful. They go stale and mislead agents.' "$docs_paths" >&2
    exit 1
fi

python3 "$repo_root/scripts/check-cargo-dependencies.py"
exec python3 scripts/lint-module-layout.py --subsystems

#!/bin/sh
set -eu

repo_root=$(CDPATH= cd "$(dirname "$0")/../.." && pwd)
cd "$repo_root"
if [ "${1:-}" = "--driver-subsystems" ]; then
    exec python3 scripts/lint/lint-module-layout.py --subsystems
fi
if [ "${1:-}" = "--function-order" ]; then
    exec python3 scripts/lint/lint-function-order.py
fi
if [ "${1:-}" = "--visibility" ]; then
    shift
    exec python3 "$repo_root/scripts/lint/lint-rust-visibility.py" "$@"
fi

status=0
docs_paths=$(git -C "$repo_root" ls-files --cached --others --exclude-standard -- ':(top,literal)docs')

if [ -n "$docs_paths" ]; then
    printf '%s\n' 'Do not create files under docs/. Agent-generated docs are not useful. They go stale and mislead agents.' "$docs_paths" >&2
    status=1
fi

python3 scripts/lint/check-cargo-dependencies.py || status=1
python3 scripts/lint/lint-module-layout.py --subsystems || status=1
python3 scripts/lint/lint-rust-visibility.py || status=1
python3 scripts/lint/lint-function-order.py || status=1
exit "$status"

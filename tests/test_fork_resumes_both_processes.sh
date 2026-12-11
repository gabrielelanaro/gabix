#!/bin/sh

. "$(dirname "$0")/common.sh"

run_x86_fixture_test "fork resumes both processes" tests/fixtures/fork_smoke.rs fork-processes hostfwd \
    "[fork_smoke] parent" \
    "[fork_smoke] child"

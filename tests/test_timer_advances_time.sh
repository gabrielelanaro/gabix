#!/bin/sh

. "$(dirname "$0")/common.sh"

run_x86_fixture_test "timer advances time" tests/fixtures/timer.rs timer no_hostfwd \
    "[timer] monotonic time advanced"

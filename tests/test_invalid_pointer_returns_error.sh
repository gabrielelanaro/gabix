#!/bin/sh

. "$(dirname "$0")/common.sh"

run_x86_fixture_test "invalid pointer returns error" tests/fixtures/invalid_pointer.rs invalid-pointer hostfwd \
    "[invalid-pointer] error returned"

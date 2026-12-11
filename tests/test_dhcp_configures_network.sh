#!/bin/sh

. "$(dirname "$0")/common.sh"

run_x86_fixture_test "DHCP configures network" tests/fixtures/dhcp.rs dhcp no_hostfwd

#!/bin/sh

. "$(dirname "$0")/common.sh"
. "$REPO_ROOT/tests/support/arm_file_syscalls.sh"

run_arm_file_syscalls raspi2b

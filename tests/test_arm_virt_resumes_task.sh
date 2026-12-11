#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_serial_test virt "ARM virt resumes task" arm-virt-task \
    "gabix arm timer preempted two non-yielding tasks" \
    "gabix arm virt task resumed"

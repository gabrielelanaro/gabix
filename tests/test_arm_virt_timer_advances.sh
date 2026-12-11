#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_serial_test virt "ARM virt timer advances" arm-virt-timer \
    "gabix arm virt timer advanced"

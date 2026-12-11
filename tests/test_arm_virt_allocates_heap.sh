#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_serial_test virt "ARM virt allocates heap" arm-virt-heap \
    "gabix arm virt heap allocated"

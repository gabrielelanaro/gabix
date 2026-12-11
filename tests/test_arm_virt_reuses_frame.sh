#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_serial_test virt "ARM virt reuses frame" arm-virt-frame \
    "gabix arm virt frame reused"

#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_serial_test raspi2b "Raspberry Pi 2B allocates heap" raspi2b-heap \
    "gabix raspi2b heap allocated"

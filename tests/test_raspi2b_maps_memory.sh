#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_serial_test raspi2b "Raspberry Pi 2B maps memory" raspi2b-memory \
    "gabix raspi2b memory mapped"

#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_serial_test raspi2b "Raspberry Pi 2B timer advances" raspi2b-timer \
    "gabix raspi2b timer advanced"

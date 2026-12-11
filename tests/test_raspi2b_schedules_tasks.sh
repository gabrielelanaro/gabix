#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_serial_test raspi2b "Raspberry Pi 2B schedules tasks" raspi2b-scheduler \
    "gabix arm timer preempted two non-yielding tasks" \
    "gabix arm scheduler tasks finished" \
    "gabix arm scheduler trace 10 20 11 21 12 22"

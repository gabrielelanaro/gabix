#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_net_peer_test raspi2b "Raspberry Pi 2B echoes UDP" raspi2b-udp raspi2b_udp_peer.py

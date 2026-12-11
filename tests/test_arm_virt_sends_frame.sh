#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_net_peer_test virt "ARM virt sends frame" arm-virt-frame-tx \
    arm_frame_peer.py "" "[peer] ARM Ethernet frame received"

#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_net_peer_test virt "ARM virt receives frame" arm-virt-frame-rx \
    arm_receive_peer.py "gabix arm virt frame received"

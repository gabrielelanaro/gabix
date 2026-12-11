#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_net_peer_test virt "ARM virt echoes UDP" arm-virt-udp arm_udp_peer.py

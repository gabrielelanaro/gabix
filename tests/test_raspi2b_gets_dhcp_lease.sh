#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_net_peer_test raspi2b "Raspberry Pi 2B gets DHCP lease" raspi2b-dhcp \
    arm_dhcp_peer.py "gabix raspi2b dhcp configured"

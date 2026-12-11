#!/bin/sh

. "$(dirname "$0")/common.sh"

run_arm_net_peer_test virt "ARM virt gets DHCP lease" arm-virt-dhcp \
    arm_dhcp_peer.py "gabix arm virt dhcp configured"

#!/usr/bin/env python3

from pathlib import Path
import socket
import struct
import sys

from arm_dhcp_peer import complete_dhcp
from eth_peer import (
    build_udp_ipv4_frame,
    checksum,
    receive_frame,
    send_frame,
    serve_one,
)

GUEST_MAC = bytes.fromhex("525400123456")
HOST_MAC = bytes.fromhex("525400123499")
GUEST_IP = bytes([10, 0, 2, 15])
HOST_IP = bytes([10, 0, 2, 2])
PAYLOAD = b"gabix-arm-udp"


def run(socket_path: Path) -> None:
    serve_one(socket_path, lambda conn: run_udp_echo(conn, drain_initial=True))


def run_udp_echo(connection: socket.socket, *, drain_initial: bool) -> None:
    if drain_initial:
        receive_frame(connection)
    complete_dhcp(connection)
    send_frame(connection, udp_frame())
    while True:
        reply = receive_frame(connection)
        if reply[:6] == HOST_MAC and reply[12:14] == b"\x08\x00":
            verify_reply(reply)
            break


def udp_frame() -> bytes:
    return build_udp_ipv4_frame(
        HOST_MAC, GUEST_MAC, HOST_IP, GUEST_IP, 4444, 5555, PAYLOAD, min_len=60
    )


def verify_reply(frame: bytes) -> None:
    if frame[:6] != HOST_MAC or frame[6:12] != GUEST_MAC or frame[12:14] != b"\x08\x00":
        raise RuntimeError(f"unexpected Ethernet reply: {frame[:32].hex()}")
    ip = frame[14:34]
    if checksum(ip) != 0 or ip[12:16] != GUEST_IP or ip[16:20] != HOST_IP or ip[9] != 17:
        raise RuntimeError(f"invalid IPv4 reply: {ip.hex()}")
    ip_length = struct.unpack("!H", ip[2:4])[0]
    udp = frame[34 : 14 + ip_length]
    if udp[:4] != struct.pack("!HH", 5555, 4444) or udp[8:] != PAYLOAD:
        raise RuntimeError(f"unexpected UDP reply: {udp.hex()}")
    pseudo = GUEST_IP + HOST_IP + bytes([0, 17]) + struct.pack("!H", len(udp))
    if checksum(pseudo + udp) != 0:
        raise RuntimeError("invalid UDP checksum")


if __name__ == "__main__":
    run(Path(sys.argv[1]))

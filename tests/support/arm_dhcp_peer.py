#!/usr/bin/env python3

from pathlib import Path
import socket
import struct
import sys

from eth_peer import build_udp_ipv4_frame, receive_frame, send_frame, serve_one

GUEST_MAC = bytes.fromhex("525400123456")
SERVER_MAC = bytes.fromhex("525400123499")
BROADCAST_MAC = bytes([255] * 6)
BROADCAST_IP = bytes([255, 255, 255, 255])
SERVER_IP = bytes([10, 0, 2, 2])
LEASE_IP = bytes([10, 0, 2, 15])


def run(socket_path: Path) -> None:
    def handle(connection: socket.socket) -> None:
        complete_dhcp(connection)
        while connection.recv(4096):
            pass

    serve_one(socket_path, handle)


def complete_dhcp(connection: socket.socket) -> None:
    discover = receive_dhcp(connection, 1)
    send_frame(connection, udp_frame(reply_payload(discover, 2)))
    request = receive_dhcp(connection, 3)
    send_frame(connection, udp_frame(reply_payload(request, 5)))


def receive_dhcp(connection: socket.socket, expected_type: int) -> bytes:
    while True:
        frame = receive_frame(connection)
        if len(frame) < 42 or frame[12:14] != b"\x08\x00" or frame[23] != 17:
            continue
        ip_length = struct.unpack("!H", frame[16:18])[0]
        udp = frame[34 : 14 + ip_length]
        if len(udp) < 8 or udp[:4] != struct.pack("!HH", 68, 67):
            continue
        payload = udp[8:]
        if dhcp_message_type(payload) == expected_type:
            return payload


def dhcp_message_type(payload: bytes) -> int | None:
    if len(payload) < 241 or payload[236:240] != bytes([99, 130, 83, 99]):
        return None
    offset = 240
    while offset < len(payload):
        code = payload[offset]
        offset += 1
        if code == 255:
            return None
        if code == 0:
            continue
        if offset >= len(payload):
            return None
        length = payload[offset]
        offset += 1
        value = payload[offset : offset + length]
        offset += length
        if code == 53 and length == 1:
            return value[0]
    return None


def reply_payload(request: bytes, message_type: int) -> bytes:
    payload = bytearray(300)
    payload[0:4] = bytes([2, 1, 6, 0])
    payload[4:8] = request[4:8]
    payload[16:20] = LEASE_IP
    payload[20:24] = SERVER_IP
    payload[28:34] = request[28:34]
    payload[236:240] = bytes([99, 130, 83, 99])
    options = bytearray()
    for code, value in (
        (53, bytes([message_type])),
        (54, SERVER_IP),
        (1, bytes([255, 255, 255, 0])),
        (3, SERVER_IP),
        (6, SERVER_IP),
        (51, struct.pack("!I", 3600)),
    ):
        options += bytes([code, len(value)]) + value
    options += b"\xff"
    payload[240 : 240 + len(options)] = options
    return bytes(payload[: 240 + len(options)])


def udp_frame(payload: bytes) -> bytes:
    return build_udp_ipv4_frame(
        SERVER_MAC, BROADCAST_MAC, SERVER_IP, BROADCAST_IP, 67, 68, payload
    )


if __name__ == "__main__":
    run(Path(sys.argv[1]))

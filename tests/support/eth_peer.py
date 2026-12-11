"""Shared UNIX-stream Ethernet peer framing and checksum helpers for QEMU tests."""

from collections.abc import Callable
from pathlib import Path
import socket
import struct


def serve_one(socket_path: Path, handler: Callable[[socket.socket], None]) -> None:
    socket_path.unlink(missing_ok=True)
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
        listener.bind(str(socket_path))
        listener.listen(1)
        with listener.accept()[0] as connection:
            handler(connection)


def send_frame(connection: socket.socket, frame: bytes) -> None:
    connection.sendall(struct.pack("!I", len(frame)) + frame)


def receive_frame(
    connection: socket.socket, max_length: int | None = None
) -> bytes:
    length = struct.unpack("!I", receive_exact(connection, 4))[0]
    if max_length is not None and length > max_length:
        raise RuntimeError(f"invalid Ethernet frame length {length}")
    return receive_exact(connection, length)


def receive_exact(connection: socket.socket, length: int) -> bytes:
    data = bytearray()
    while len(data) < length:
        chunk = connection.recv(length - len(data))
        if not chunk:
            raise ConnectionError("QEMU disconnected before sending a frame")
        data.extend(chunk)
    return bytes(data)


def build_udp_ipv4_frame(
    src_mac: bytes,
    dst_mac: bytes,
    src_ip: bytes,
    dst_ip: bytes,
    src_port: int,
    dst_port: int,
    payload: bytes,
    *,
    min_len: int = 0,
) -> bytes:
    udp_length = 8 + len(payload)
    udp = bytearray(struct.pack("!HHHH", src_port, dst_port, udp_length, 0) + payload)
    pseudo = src_ip + dst_ip + bytes([0, 17]) + struct.pack("!H", udp_length)
    udp[6:8] = struct.pack("!H", checksum(pseudo + udp))
    ip_length = 20 + udp_length
    ip = bytearray(
        struct.pack(
            "!BBHHHBBH4s4s",
            0x45,
            0,
            ip_length,
            1,
            0x4000,
            64,
            17,
            0,
            src_ip,
            dst_ip,
        )
    )
    ip[10:12] = struct.pack("!H", checksum(ip))
    frame = dst_mac + src_mac + b"\x08\x00" + bytes(ip) + bytes(udp)
    return frame.ljust(min_len, b"\0") if min_len else frame


def checksum(data: bytes | bytearray) -> int:
    if len(data) % 2:
        data = bytes(data) + b"\0"
    total = sum(struct.unpack(f"!{len(data) // 2}H", data))
    while total >> 16:
        total = (total & 0xFFFF) + (total >> 16)
    return (~total) & 0xFFFF

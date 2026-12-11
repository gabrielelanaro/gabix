#!/usr/bin/env python3
"""Upload a file to the Pi's reserved SD region, then read it back byte for byte.

For the opt-in pi2-sd-transfer kernel on the private direct Ethernet link.
Default uploads store a staging file. --kernel writes the inactive kernel copy
and marks it for a trial boot after whole-image verification.
"""

from collections.abc import Callable
from pathlib import Path
import argparse
import binascii
import hmac
import os
import secrets
import socket
import struct
import time
import weakref

HEADER = struct.Struct("<4sIIII")
MAGIC = b"GBSD"
MAX_BYTES = 4095 * 512

_AUTH: weakref.WeakKeyDictionary[socket.socket, tuple[bytes, int, int]] = (
    weakref.WeakKeyDictionary()
)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("file", type=Path)
    parser.add_argument("--address", default="10.0.2.15")
    parser.add_argument(
        "--verify-only",
        action="store_true",
        help="Read the stored file without writing; also works after a reboot",
    )
    parser.add_argument(
        "--kernel",
        action="store_true",
        help="Write the inactive kernel copy and mark it for trial boot",
    )
    args = parser.parse_args()
    if args.kernel and args.verify_only:
        parser.error("--verify-only applies to the staging file")
    upload(args.file, args.address, args.verify_only, args.kernel)


def upload(
    path: Path, address: str, verify_only: bool = False, kernel: bool = False
) -> None:
    data = path.read_bytes()
    limit = 16 * 1024 * 1024 if kernel else MAX_BYTES
    if not 0 < len(data) <= limit:
        raise ValueError(f"File must contain 1..{limit} bytes")
    checksum = binascii.crc32(data)
    session = secrets.randbelow(0xFFFFFFFF) + 1
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as connection:
        connection.connect((address, 5556))
        started = time.monotonic()
        if verify_only:
            metadata = exchange(connection, session, 5)
            if metadata != struct.pack("<II", len(data), checksum):
                raise RuntimeError("Stored file metadata differs from the local file")
        else:
            exchange(connection, session, 9 if kernel else 1, len(data), checksum)
            for offset in range(0, len(data), 512):
                chunk = data[offset : offset + 512]
                exchange(connection, session, 2, offset, binascii.crc32(chunk), chunk)
            exchange(connection, session, 3)
        for offset in range(0, len(data), 512):
            received = exchange(connection, session, 4, offset)
            if received != data[offset : offset + 512]:
                raise RuntimeError(f"SD read-back differs at offset {offset}")
        print(
            f"PASS: {len(data)} bytes stored on SD and read back exactly; CRC32 {checksum:08x}; {time.monotonic() - started:.2f}s"
        )


def exchange(
    connection: socket.socket,
    session: int,
    operation: int,
    argument: int = 0,
    value: int = 0,
    payload: bytes = b"",
    timeout: float = 2,
) -> bytes:
    if os.environ.get("GABIX_PI_LEGACY") == "1":
        return _exchange_plain(
            connection, session, operation, argument, value, payload, timeout
        )
    state = _AUTH.get(connection)
    if state is None:
        path = Path(
            os.environ.get(
                "GABIX_PI_MANAGEMENT_KEY",
                Path.home() / ".config/gabix/pi2-management.key",
            )
        )
        key = path.read_bytes()
        if len(key) != 32:
            raise ValueError("Management key must contain exactly 32 bytes")
        boot, sequence = struct.unpack("<QQ", _exchange_plain(connection, session, 10))
        state = (key, boot, sequence)
        _AUTH[connection] = state
    key, boot, sequence = state
    sequence += 1
    prefix = struct.pack("<4sQQ", b"GBAU", boot, sequence)
    inner = HEADER.pack(MAGIC, operation, session, argument, value) + payload
    signed = prefix + inner
    packet = signed + hmac.digest(key, b"request" + signed, "sha256")

    def unwrap_auth(reply: bytes) -> bytes | None:
        if len(reply) < 72 or reply[:20] != prefix:
            return None
        if not hmac.compare_digest(
            reply[-32:], hmac.digest(key, b"response" + reply[:-32], "sha256")
        ):
            return None
        return reply[20:-32]

    try:
        body = _send_and_receive(
            connection,
            packet,
            operation,
            session,
            argument,
            timeout,
            unwrap_auth,
            f"No authenticated acknowledgement for operation {operation}; check address/key/link",
        )
    except TimeoutError:
        # Another authorized client may have advanced the counter; the next
        # command obtains a new challenge. Never fall back to unsigned requests.
        _AUTH.pop(connection, None)
        raise
    _AUTH[connection] = (key, boot, sequence)
    return body


def _exchange_plain(
    connection: socket.socket,
    session: int,
    operation: int,
    argument: int = 0,
    value: int = 0,
    payload: bytes = b"",
    timeout: float = 2,
) -> bytes:
    packet = HEADER.pack(MAGIC, operation, session, argument, value) + payload
    return _send_and_receive(
        connection,
        packet,
        operation,
        session,
        argument,
        timeout,
        lambda reply: reply if len(reply) >= HEADER.size else None,
        f"No acknowledgement for operation {operation}, offset {argument}",
    )


def _send_and_receive(
    connection: socket.socket,
    packet: bytes,
    operation: int,
    session: int,
    argument: int,
    timeout: float,
    unwrap: Callable[[bytes], bytes | None],
    timeout_message: str,
) -> bytes:
    expected = (MAGIC, operation | 0x80000000, session, argument)
    for _ in range(8):
        connection.send(packet)
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            connection.settimeout(max(0.001, deadline - time.monotonic()))
            try:
                reply = connection.recv(1024)
            except TimeoutError:
                break
            response = unwrap(reply)
            if response is None or len(response) < HEADER.size:
                continue
            magic, reply_op, reply_session, reply_argument, status = (
                HEADER.unpack_from(response)
            )
            if (magic, reply_op, reply_session, reply_argument) != expected:
                continue
            if status:
                raise RuntimeError(
                    f"Pi rejected operation {operation}, offset {argument}: status {status}"
                )
            return response[HEADER.size :]
    raise TimeoutError(timeout_message)


if __name__ == "__main__":
    main()

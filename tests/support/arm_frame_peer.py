#!/usr/bin/env python3

from pathlib import Path
import socket
import sys

from eth_peer import receive_frame, serve_one


def run(socket_path: Path) -> None:
    def handle(connection: socket.socket) -> None:
        frame = receive_frame(connection)
        if (
            frame[:6] != b"\xff" * 6
            or frame[12:14] != b"\x88\xb5"
            or frame[14:29] != b"gabix-arm-frame"
        ):
            raise RuntimeError(f"unexpected Ethernet frame: {frame[:32].hex()}")
        print("[peer] ARM Ethernet frame received")

    serve_one(socket_path, handle)


if __name__ == "__main__":
    run(Path(sys.argv[1]))

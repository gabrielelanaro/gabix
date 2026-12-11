#!/usr/bin/env python3

from pathlib import Path
import socket
import sys

from eth_peer import receive_frame, send_frame, serve_one


def run(socket_path: Path) -> None:
    frame = (
        bytes.fromhex("525400123456")
        + bytes.fromhex("525400123499")
        + b"\x88\xb5"
        + b"gabix-host-frame"
    )

    def handle(connection: socket.socket) -> None:
        receive_frame(connection)
        send_frame(connection, frame)
        while connection.recv(4096):
            pass

    serve_one(socket_path, handle)


if __name__ == "__main__":
    run(Path(sys.argv[1]))

#!/usr/bin/env python3

from pathlib import Path
import sys

from arm_udp_peer import run_udp_echo
from eth_peer import serve_one


def run(socket_path: Path) -> None:
    serve_one(socket_path, lambda conn: run_udp_echo(conn, drain_initial=False))


if __name__ == "__main__":
    run(Path(sys.argv[1]))

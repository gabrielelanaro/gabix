"""Stop a persistent QEMU Pi kernel once its foreground ELF has returned."""
from __future__ import annotations
from pathlib import Path
import subprocess
import sys
import time


def main() -> int:
    timeout, qemu, *args = sys.argv[1:]
    serial = Path(args[args.index("-serial") + 1].removeprefix("file:"))
    with subprocess.Popen([qemu, *args]) as guest:
        try:
            deadline = time.monotonic() + float(timeout)
            while time.monotonic() < deadline:
                if serial.exists() and b"GABIX USER READY" in serial.read_bytes().splitlines():
                    return 0
                if guest.poll() is not None:
                    return 1
                time.sleep(0.02)
            return 124
        finally:
            if guest.poll() is None:
                guest.terminate()


if __name__ == "__main__":
    sys.exit(main())

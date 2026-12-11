#!/usr/bin/env python3
"""Upload one userspace ELF to a running Gabix Pi 2 development kernel."""

from pathlib import Path
from types import ModuleType
import argparse
import importlib.util
import sys

MAX_USER_ELF_SIZE = 512 * 1024
USER_READY = b"GABIX USER READY"
LOADER_READY = b"GABIX LOADER READY"
USER_UPLOAD_OK = b"USER UPLOAD OK"
USER_UPLOAD_FAILED = b"USER UPLOAD FAILED"


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("uart", help="serial device, for example /dev/cu.usbserial-0001")
    parser.add_argument("user_elf", type=Path)
    parser.add_argument("--ready-timeout", type=float, default=30.0)
    parser.add_argument("--result-timeout", type=float, default=10.0)
    parser.add_argument("--exit-timeout", type=float, default=30.0)
    parser.add_argument("--chunk-size", type=int, default=4096)
    parser.add_argument("--inter-byte-delay-us", type=int, default=500)
    parser.add_argument("--retries", type=int, default=3)
    parser.add_argument("--wait-ready", action="store_true")
    completion = parser.add_mutually_exclusive_group()
    completion.add_argument("--wait-for-exit", action="store_true")
    completion.add_argument("--wait-for-reboot", action="store_true")
    parser.add_argument("--reboot-timeout", type=float, default=15.0)
    args = parser.parse_args()

    image = args.user_elf.read_bytes()
    if not image or len(image) > MAX_USER_ELF_SIZE:
        raise ValueError(f"user ELF size must be 1..{MAX_USER_ELF_SIZE} bytes")

    post_wait: tuple[bytes, float, str] | None = None
    if args.wait_for_exit:
        post_wait = (USER_READY, args.exit_timeout, "timed out waiting for userspace exit")
    elif args.wait_for_reboot:
        post_wait = (
            LOADER_READY,
            args.reboot_timeout,
            "timed out waiting for loader after reboot",
        )

    transport = load_transport()
    return transport.run_upload(
        uart=args.uart,
        payload=image,
        label="user ELF",
        chunk_size=args.chunk_size,
        retries=args.retries,
        inter_byte_delay_us=args.inter_byte_delay_us,
        wait_ready=args.wait_ready,
        ready_marker=USER_READY,
        ready_timeout=args.ready_timeout,
        result_timeout=args.result_timeout,
        success_marker=USER_UPLOAD_OK,
        failure_marker=USER_UPLOAD_FAILED,
        post_wait=post_wait,
    )


def load_transport() -> ModuleType:
    path = Path(__file__).with_name("upload-pi2-kernel.py")
    spec = importlib.util.spec_from_file_location("pi2_uart_transport", path)
    if spec is None or spec.loader is None:
        raise ImportError("Cannot load the Pi management helper")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (OSError, TimeoutError, ValueError) as error:
        print(f"user upload failed: {error}", file=sys.stderr)
        raise SystemExit(1)

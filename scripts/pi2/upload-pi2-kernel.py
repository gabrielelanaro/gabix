#!/usr/bin/env python3
"""Upload a development kernel to the Gabix Raspberry Pi 2 UART loader."""

from collections.abc import Sequence
import argparse
import binascii
import os
import select
import struct
import subprocess
import sys
import termios
import time
import tty

MARKER = b"GABIXLOAD"
VERSION = 1
MAX_KERNEL_SIZE = 16 * 1024 * 1024
READY = b"GABIX LOADER READY"


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("uart", help="serial device, for example /dev/cu.usbserial-0001")
    parser.add_argument("kernel")
    parser.add_argument("--ready-timeout", type=float, default=30.0)
    parser.add_argument("--result-timeout", type=float, default=10.0)
    parser.add_argument("--chunk-size", type=int, default=4096)
    parser.add_argument(
        "--inter-byte-delay-us",
        type=int,
        default=0,
        help="microseconds to wait between bytes; 500 is proven for the current Pi 2 debug loader",
    )
    parser.add_argument("--retries", type=int, default=3)
    parser.add_argument("--wait-ready", action="store_true")
    completion = parser.add_mutually_exclusive_group()
    completion.add_argument(
        "--wait-for-reboot",
        action="store_true",
        help="keep the UART open after UPLOAD OK and require a new loader-ready line",
    )
    completion.add_argument(
        "--wait-for-user-ready",
        action="store_true",
        help="keep the UART open after UPLOAD OK and require the kernel user loader",
    )
    parser.add_argument("--reboot-timeout", type=float, default=15.0)
    parser.add_argument("--user-ready-timeout", type=float, default=30.0)
    args = parser.parse_args()

    kernel = open(args.kernel, "rb").read()
    post_wait: tuple[bytes, float, str] | None = None
    if args.wait_for_reboot:
        post_wait = (READY, args.reboot_timeout, "timed out waiting for loader after reboot")
    elif args.wait_for_user_ready:
        post_wait = (
            b"GABIX USER READY",
            args.user_ready_timeout,
            "timed out waiting for kernel user loader",
        )
    return run_upload(
        uart=args.uart,
        payload=kernel,
        label="kernel",
        chunk_size=args.chunk_size,
        retries=args.retries,
        inter_byte_delay_us=args.inter_byte_delay_us,
        wait_ready=args.wait_ready,
        ready_marker=READY,
        ready_timeout=args.ready_timeout,
        result_timeout=args.result_timeout,
        post_wait=post_wait,
    )


def run_upload(
    *,
    uart: str,
    payload: bytes,
    label: str,
    chunk_size: int,
    retries: int,
    inter_byte_delay_us: int,
    wait_ready: bool,
    ready_marker: bytes,
    ready_timeout: float,
    result_timeout: float,
    success_marker: bytes = b"UPLOAD OK",
    failure_marker: bytes = b"UPLOAD FAILED",
    post_wait: tuple[bytes, float, str] | None = None,
) -> int:
    validate_transfer_options(chunk_size, retries, inter_byte_delay_us)
    upload = build_upload(payload)
    fd = open_uart(uart)
    try:
        if wait_ready:
            print(f"waiting for {label} loader on {uart}...", file=sys.stderr)
            wait_for(fd, ready_marker, ready_timeout)
        for attempt in range(1, retries + 1):
            print(
                f"sending {len(payload)}-byte {label} (attempt {attempt}/{retries})",
                file=sys.stderr,
            )
            write_all(fd, upload, chunk_size, inter_byte_delay_us)
            uploaded, result = wait_for_result(
                fd,
                result_timeout,
                success_marker=success_marker,
                failure_marker=failure_marker,
            )
            if uploaded:
                if post_wait is not None:
                    marker, timeout, error_message = post_wait
                    if not wait_for_marker_after(
                        fd,
                        result,
                        after_marker=success_marker,
                        marker=marker,
                        timeout=timeout,
                    ):
                        raise TimeoutError(error_message)
                return 0
            print(f"loader rejected the {label}; retrying", file=sys.stderr)
        return 1
    finally:
        os.close(fd)


def build_upload(kernel: bytes) -> bytes:
    if not kernel or len(kernel) > MAX_KERNEL_SIZE:
        raise ValueError(f"kernel size must be 1..{MAX_KERNEL_SIZE} bytes")
    header = struct.pack("<III", VERSION, len(kernel), binascii.crc32(kernel))
    return MARKER + header + kernel


def validate_transfer_options(
    chunk_size: int, retries: int, inter_byte_delay_us: int
) -> None:
    if chunk_size <= 0:
        raise ValueError("chunk size must be positive")
    if retries <= 0:
        raise ValueError("retries must be positive")
    if inter_byte_delay_us < 0:
        raise ValueError("inter-byte delay must not be negative")


def open_uart(path: str) -> int:
    owners = subprocess.run(
        ["lsof", "-t", path], capture_output=True, text=True, check=False
    ).stdout.strip()
    if owners:
        raise OSError(f"serial device is already open by process(es): {owners}")
    fd = os.open(path, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
    tty.setraw(fd)
    attrs = termios.tcgetattr(fd)
    attrs[4] = termios.B115200
    attrs[5] = termios.B115200
    termios.tcsetattr(fd, termios.TCSANOW, attrs)
    return fd


def wait_for(fd: int, marker: bytes, timeout: float, echo: bool = True) -> bytes:
    matched, received = poll_markers(fd, (marker,), timeout, echo=echo, trim=True)
    if matched is None:
        raise TimeoutError(f"timed out waiting for {marker.decode(errors='replace')}")
    return received


def wait_for_result(
    fd: int,
    timeout: float,
    success_marker: bytes = b"UPLOAD OK",
    failure_marker: bytes = b"UPLOAD FAILED",
) -> tuple[bool, bytes]:
    matched, received = poll_markers(
        fd, (success_marker, failure_marker), timeout, echo=True, trim=False
    )
    if matched is None:
        raise TimeoutError("timed out waiting for upload result")
    return matched == success_marker, received


def wait_for_marker_after(
    fd: int,
    initial: bytes,
    after_marker: bytes,
    marker: bytes,
    timeout: float,
) -> bool:
    tail = initial.split(after_marker, 1)[-1]
    matched, _ = poll_markers(fd, (marker,), timeout, initial=tail, echo=True, trim=True)
    return matched is not None


def poll_markers(
    fd: int,
    markers: Sequence[bytes],
    timeout: float,
    initial: bytes = b"",
    echo: bool = True,
    trim: bool = True,
) -> tuple[bytes | None, bytes]:
    received = bytearray(initial)
    for marker in markers:
        if marker in received:
            return marker, bytes(received)
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        readable, _, _ = select.select(
            [fd], [], [], min(0.2, deadline - time.monotonic())
        )
        if not readable:
            continue
        chunk = os.read(fd, 4096)
        if not chunk:
            continue
        if echo:
            sys.stdout.buffer.write(chunk)
            sys.stdout.buffer.flush()
        received.extend(chunk)
        for marker in markers:
            if marker in received:
                return marker, bytes(received)
        if trim and len(received) > 8192:
            del received[:-4096]
    return None, bytes(received)


def write_all(
    fd: int, data: bytes, chunk_size: int, inter_byte_delay_us: int = 0
) -> None:
    started = time.monotonic()
    next_progress = started
    sent = 0
    total = len(data)
    paced = inter_byte_delay_us > 0
    write_size = 1 if paced else chunk_size
    delay_seconds = inter_byte_delay_us / 1_000_000
    while sent < total:
        _, writable, _ = select.select([], [fd], [], 1.0)
        if not writable:
            continue
        count = os.write(fd, data[sent : sent + write_size])
        sent += count
        if paced and sent < total:
            time.sleep(delay_seconds)
        now = time.monotonic()
        if sent == total or now >= next_progress:
            elapsed = max(now - started, 0.001)
            rate = sent / elapsed
            eta = (total - sent) / rate
            print(
                f"\rupload {sent}/{total} bytes ({sent * 100 / total:5.1f}%) "
                f"{rate / 1024:6.1f} KiB/s ETA {eta:5.1f}s",
                end="",
                file=sys.stderr,
                flush=True,
            )
            next_progress = now + 0.25
    print(file=sys.stderr)
    # A paced upload writes more slowly than the UART can transmit, so no
    # device-side backlog remains. Some macOS USB-serial drivers can block in
    # tcdrain indefinitely after a large paced transfer.
    if not paced:
        termios.tcdrain(fd)


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (OSError, TimeoutError, ValueError) as error:
        print(f"upload failed: {error}", file=sys.stderr)
        raise SystemExit(1)

"""Build the Pi A/B kernel partition for an SD image."""

import argparse
import binascii
from collections.abc import Sequence
from pathlib import Path
import struct

COUNT = 262144
NONE = 0xFFFFFFFF
MAX_KERNEL = 16 * 1024 * 1024


def create_partition(kernel_path: Path, output_path: Path) -> None:
    kernel = kernel_path.read_bytes()
    record = boot_record(kernel)
    with output_path.open("xb") as output:
        output.truncate(COUNT * 512)
        output.write(record)
        for field in (16, 40):
            sector = struct.unpack_from("<Q", record, field)[0]
            output.seek(sector * 512)
            output.write(kernel)


def boot_record(kernel: bytes, active: int = 0, pending: int = NONE,
                copies: Sequence[tuple[int, int, int, int]] | None = None) -> bytes:
    if not 0 < len(kernel) <= MAX_KERNEL:
        raise ValueError("Kernel exceeds the current executable-size limit")
    record = bytearray(512)
    record[:8] = b"GABIXBT1"
    struct.pack_into("<II", record, 8, 1, active)
    if copies is None:
        copies = [
            (2048, 65536, len(kernel), binascii.crc32(kernel)),
            (67584, 65536, len(kernel), binascii.crc32(kernel)),
        ]
    for offset, copy in zip((16, 40), copies):
        struct.pack_into("<QQII", record, offset, *copy)
    struct.pack_into("<III", record, 64, pending, 0, NONE)
    struct.pack_into("<I", record, 508, binascii.crc32(record[:508]))
    return bytes(record)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kernel", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    create_partition(args.kernel, args.output)

#!/usr/bin/env python3

import binascii
import struct
import subprocess
import sys
from pathlib import Path

SECTOR_SIZE = 512
REQUIRED_BOOT_FILES = {
    "bootcode.bin", "start.elf", "fixup.dat", "start_cd.elf", "fixup_cd.dat",
    "kernel7.img", "config.txt",
}


def verify(image: Path) -> None:
    with image.open("rb") as disk:
        mbr = disk.read(SECTOR_SIZE)
        if mbr[510:512] != b"\x55\xaa":
            raise ValueError("missing MBR signature")
        boot_type, boot_start, boot_count = partition(mbr, 0)
        root_type, root_start, root_count = partition(mbr, 1)
        if (boot_type, boot_start, boot_count) != (0x0C, 16384, 131072) or (root_type, root_start, root_count) != (0x83, 147456, 2048):
            raise ValueError("unexpected boot or root partition")

        disk.seek(boot_start * SECTOR_SIZE)
        boot = disk.read(SECTOR_SIZE)
        if boot[82:90] != b"FAT32   " or boot[510:512] != b"\x55\xaa":
            raise ValueError("missing FAT32 boot sector")
        volume = f"{image}@@{boot_start * SECTOR_SIZE}"
        for name in REQUIRED_BOOT_FILES:
            if not subprocess.check_output(["mtype", "-i", volume, f"::{name}"]):
                raise ValueError(f"empty boot file: {name}")

        kind, start, count = partition(mbr, 2)
        if (kind, start, count) != (0xda, 4882432, 262144):
            raise ValueError("missing A/B kernel partition")
        disk.seek(start * SECTOR_SIZE)
        record = disk.read(SECTOR_SIZE)
        if record[:8] != b"GABIXBT1" or binascii.crc32(record[:508]) != int.from_bytes(record[508:], "little"):
            raise ValueError("invalid boot record")
        for field in (16, 40):
            sector, capacity, size, crc = struct.unpack_from("<QQII", record, field)
            if sector + capacity > count or not 0 < size <= min(capacity * SECTOR_SIZE, 16 << 20):
                raise ValueError("invalid kernel slot bounds")
            disk.seek((start + sector) * SECTOR_SIZE)
            payload = disk.read(size)
            if len(payload) != size or binascii.crc32(payload) != crc:
                raise ValueError("invalid kernel slot contents")

        disk.seek(root_start * SECTOR_SIZE + 1080)
        if disk.read(2) != b"\x53\xef":
            raise ValueError("missing ext2 root filesystem")


def partition(mbr: bytes, index: int) -> tuple[int, int, int]:
    entry = 446 + index * 16
    return (
        mbr[entry + 4],
        struct.unpack_from("<I", mbr, entry + 8)[0],
        struct.unpack_from("<I", mbr, entry + 12)[0],
    )


if __name__ == "__main__":
    verify(Path(sys.argv[1]))
    print(sys.argv[1])

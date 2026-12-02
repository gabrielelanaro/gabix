"""Read files from a FAT32 recovery image."""

import mmap
import struct

SECTOR_SIZE = 512
FAT32_EOF = 0x0FFFFFF8


def read_file(image: mmap.mmap, short_name: bytes) -> bytes:
    _, data_offset, cluster_size, size, clusters = locate_file(image, short_name)
    contents = bytearray()
    for cluster in clusters:
        start = data_offset + (cluster - 2) * cluster_size
        contents.extend(image[start : start + cluster_size])
        if len(contents) >= size:
            break
    if len(contents) < size:
        raise ValueError(
            f"{short_name.decode('ascii', errors='replace')} is truncated"
        )
    return bytes(contents[:size])


def locate_file(
    image: mmap.mmap, short_name: bytes
) -> tuple[int, int, int, int, list[int]]:
    if len(short_name) != 11:
        raise ValueError("FAT short name must be exactly 11 bytes")
    mbr = image[:SECTOR_SIZE]
    if mbr[510:512] != b"\x55\xaa":
        raise ValueError("missing MBR signature")
    partition = mbr[446:462]
    if partition[4] not in (0x0B, 0x0C, 0x0E):
        raise ValueError("expected FAT partition")

    partition_start = struct.unpack_from("<I", partition, 8)[0]
    boot_offset = partition_start * SECTOR_SIZE
    boot = image[boot_offset : boot_offset + SECTOR_SIZE]
    if boot[82:90] != b"FAT32   ":
        raise ValueError("boot partition is not FAT32")

    bytes_per_sector = struct.unpack_from("<H", boot, 11)[0]
    sectors_per_cluster = boot[13]
    reserved = struct.unpack_from("<H", boot, 14)[0]
    fat_count = boot[16]
    fat_sectors = struct.unpack_from("<I", boot, 36)[0]
    root_cluster = struct.unpack_from("<I", boot, 44)[0]
    if bytes_per_sector != SECTOR_SIZE or sectors_per_cluster == 0:
        raise ValueError("invalid FAT32 geometry")

    cluster_size = bytes_per_sector * sectors_per_cluster
    fat_offset = (partition_start + reserved) * bytes_per_sector
    fat_size = fat_sectors * bytes_per_sector
    fat = bytes(image[fat_offset : fat_offset + fat_size])
    data_offset = (
        partition_start + reserved + fat_count * fat_sectors
    ) * bytes_per_sector

    for directory_cluster in fat_chain(fat, root_cluster):
        directory_offset = data_offset + (directory_cluster - 2) * cluster_size
        directory = image[directory_offset : directory_offset + cluster_size]
        for entry_offset in range(0, len(directory), 32):
            entry = directory[entry_offset : entry_offset + 32]
            if entry[0] in (0x00, 0xE5) or entry[11] == 0x0F:
                continue
            if entry[:11] != short_name:
                continue
            first_cluster = (
                struct.unpack_from("<H", entry, 20)[0] << 16
            ) | struct.unpack_from("<H", entry, 26)[0]
            size = struct.unpack_from("<I", entry, 28)[0]
            return (
                directory_offset + entry_offset,
                data_offset,
                cluster_size,
                size,
                fat_chain(fat, first_cluster),
            )
    raise ValueError(
        f"{short_name.decode('ascii', errors='replace')} not found in FAT32 root directory"
    )


def fat_chain(fat: bytes, start: int) -> list[int]:
    clusters: list[int] = []
    cluster = start
    while 2 <= cluster < FAT32_EOF and cluster not in clusters:
        clusters.append(cluster)
        next_cluster = struct.unpack_from("<I", fat, cluster * 4)[0] & 0x0FFFFFFF
        if next_cluster >= FAT32_EOF:
            return clusters
        cluster = next_cluster
    raise ValueError("broken FAT32 cluster chain")

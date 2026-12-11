"""Read and locate files in a FAT32 partition through a sector-reader callback."""

from collections.abc import Callable
import mmap
import struct

SECTOR_SIZE = 512
FAT32_EOF = 0x0FFFFFF8
MAX_ROOT_CLUSTERS = 64


def read_file(image: mmap.mmap, short_name: bytes) -> bytes:
    def read_sector(lba: int) -> bytes:
        start = lba * SECTOR_SIZE
        return bytes(image[start : start + SECTOR_SIZE])

    _, _, size, sectors = locate_file_sectors(read_sector, short_name)
    contents = bytearray()
    for lba in sectors:
        contents.extend(read_sector(lba))
        if len(contents) >= size:
            break
    if len(contents) < size:
        raise ValueError(
            f"{short_name.decode('ascii', errors='replace')} is truncated"
        )
    return bytes(contents[:size])


def locate_file_sectors(
    read_sector: Callable[[int], bytes],
    short_name: bytes,
    max_sectors: int | None = None,
) -> tuple[int, int, int, list[int]]:
    """Return `(directory_lba, entry_offset, file_size, data_sectors)` for an 8.3 root file."""
    if len(short_name) != 11:
        raise ValueError("FAT short name must be exactly 11 bytes")
    mbr = read_sector(0)
    if mbr[510:512] != b"\x55\xaa":
        raise ValueError("missing MBR signature")
    partition = mbr[446:462]
    if partition[4] not in (0x0B, 0x0C, 0x0E):
        raise ValueError("expected FAT partition")

    partition_start, partition_sectors = struct.unpack_from("<II", partition, 8)
    boot = read_sector(partition_start)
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

    fat_start = partition_start + reserved
    data_start = fat_start + fat_count * fat_sectors
    partition_end = partition_start + partition_sectors
    fat_cache: dict[int, bytes] = {}

    def next_cluster(cluster: int) -> int:
        byte_offset = cluster * 4
        fat_lba = fat_start + byte_offset // SECTOR_SIZE
        sector = fat_cache.get(fat_lba)
        if sector is None:
            sector = read_sector(fat_lba)
            fat_cache[fat_lba] = sector
        return struct.unpack_from("<I", sector, byte_offset % SECTOR_SIZE)[0] & 0x0FFFFFFF

    def cluster_sectors(cluster: int) -> range:
        start = data_start + (cluster - 2) * sectors_per_cluster
        if cluster < 2 or start + sectors_per_cluster > partition_end:
            raise ValueError("invalid FAT32 cluster")
        return range(start, start + sectors_per_cluster)

    seen_root: set[int] = set()
    directory_cluster = root_cluster
    for _ in range(MAX_ROOT_CLUSTERS):
        if directory_cluster in seen_root or not (2 <= directory_cluster < FAT32_EOF):
            break
        seen_root.add(directory_cluster)
        for lba in cluster_sectors(directory_cluster):
            directory = read_sector(lba)
            for entry_offset in range(0, SECTOR_SIZE, 32):
                entry = directory[entry_offset : entry_offset + 32]
                if entry[0] == 0x00:
                    raise ValueError(
                        f"{short_name.decode('ascii', errors='replace')} not found in FAT32 root directory"
                    )
                if entry[0] == 0xE5 or entry[11] == 0x0F or entry[:11] != short_name:
                    continue
                first_cluster = (
                    struct.unpack_from("<H", entry, 20)[0] << 16
                ) | struct.unpack_from("<H", entry, 26)[0]
                size = struct.unpack_from("<I", entry, 28)[0]
                sectors: list[int] = []
                seen: set[int] = set()
                cluster = first_cluster
                while 2 <= cluster < FAT32_EOF and (
                    max_sectors is None or len(sectors) < max_sectors
                ):
                    if cluster in seen:
                        raise ValueError("broken FAT32 cluster chain")
                    seen.add(cluster)
                    sectors.extend(cluster_sectors(cluster))
                    cluster = next_cluster(cluster)
                if max_sectors is None and cluster < FAT32_EOF:
                    raise ValueError("broken FAT32 cluster chain")
                if max_sectors is not None:
                    sectors = sectors[:max_sectors]
                return lba, entry_offset, size, sectors
        directory_cluster = next_cluster(directory_cluster)
    raise ValueError(
        f"{short_name.decode('ascii', errors='replace')} not found in FAT32 root directory"
    )

#!/usr/bin/env python3
"""Build a clean Gabix Pi 2 SD image. Never mount or write a device."""

import argparse
import binascii
import hashlib
import json
import os
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / 'target'
BOARD = ROOT / 'crates/gabix-arm-pi2'
FIRMWARE_REV = '8881141ab778862ce3750d5854c43f0ebb567494'
ARM = 'armv7a-none-eabihf'
SECTOR_SIZE = 512
BOOT_START = 16384
ROOT_START = 147456
KERNEL_START = 4882432
KERNEL_SECTORS = 262144
NO_SLOT = 0xFFFFFFFF
MAX_KERNEL = 16 * 1024 * 1024
REQUIRED_BOOT_FILES = {
    "bootcode.bin", "start.elf", "fixup.dat", "start_cd.elf", "fixup_cd.dat",
    "kernel7.img", "config.txt",
}
# Resolve user-supplied paths relative to the invocation, not the scratch directory.
INVOCATION = Path.cwd()


@dataclass(frozen=True)
class WifiConfiguration:
    ssid: str
    pmk: bytes = field(repr=False)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', nargs='?', type=Path, default=TARGET / 'gabix-arm-pi2.img')
    output = parser.parse_args().output.absolute()
    if output.is_symlink() or (output.exists() and not output.is_file()):
        parser.error('output must be a regular image file')
    os.umask(0o077)
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent, prefix='.pi-build-') as scratch:
        os.chdir(scratch)
        try:
            image = build()
            verify_image(image)
            image.replace(output)
        finally:
            os.chdir(INVOCATION)
    print(output)


def build() -> Path:
    wifi_config = load_wifi_configuration()
    management_key = load_management_key()
    boot_config = check_file(BOARD / 'boot/config.txt')
    bootcode_bin = download_bootcode_bin()
    start_elf = download_start_elf()
    fixup_dat = download_fixup_dat()
    start_cd_elf = download_pi_firmware('start_cd.elf')  # gpu_mem=16
    fixup_cd_dat = download_pi_firmware('fixup_cd.dat')
    wifi_firmware = download_wifi_firmware()

    bootloader = build_pi_bootloader()
    kernel = build_pi_kernel(wifi_firmware, wifi_config, management_key)

    boot_fs = create_boot_fs(bootloader, boot_config, bootcode_bin, start_elf, fixup_dat, start_cd_elf, fixup_cd_dat)
    root_fs = create_root_fs()
    kernel_slots = create_kernel_slots(kernel)

    return create_sd_image(boot_fs, root_fs, kernel_slots)


def load_wifi_configuration() -> WifiConfiguration:
    if os.environ.get('GABIX_WIFI_PMK_FILE'):
        pmk = configured_path('GABIX_WIFI_PMK_FILE', '.').read_bytes()
        ssid = os.environ.get('GABIX_WIFI_SSID', '')
    else:
        config: object = json.loads((Path.home() / '.config/gabix/pi2-wifi.json').read_text())
        if not isinstance(config, dict):
            raise ValueError('Wi-Fi configuration must be a JSON object')
        ssid, pmk_hex = config.get('ssid'), config.get('pmk_hex')
        if not isinstance(ssid, str) or not isinstance(pmk_hex, str):
            raise ValueError('Wi-Fi configuration requires string ssid and pmk_hex fields')
        if os.environ.get('GABIX_WIFI_SSID', ssid) != ssid:
            raise ValueError('GABIX_WIFI_SSID does not match Wi-Fi configuration')
        pmk = bytes.fromhex(pmk_hex)
    if not 1 <= len(ssid.encode()) <= 32 or '\n' in ssid:
        raise ValueError('Invalid Wi-Fi SSID')
    if len(pmk) != 32:
        raise ValueError('Wi-Fi PMK must be 32 bytes')
    return WifiConfiguration(ssid, pmk)


def load_management_key() -> Path:
    key = configured_path('GABIX_PI_MANAGEMENT_KEY', Path.home() / '.config/gabix/pi2-management.key')
    if key.stat().st_size != 32:
        raise ValueError('Management key must be 32 bytes')
    return key


def download_bootcode_bin() -> Path:
    return download_pi_firmware('bootcode.bin')


def download_start_elf() -> Path:
    return download_pi_firmware('start.elf')


def download_fixup_dat() -> Path:
    return download_pi_firmware('fixup.dat')


def download_pi_firmware(name: str) -> Path:
    if os.environ.get('PI_FIRMWARE_DIR'):
        return check_file(configured_path('PI_FIRMWARE_DIR', '.') / name)
    return download(f'https://raw.githubusercontent.com/raspberrypi/firmware/{FIRMWARE_REV}/boot/{name}',
                    TARGET / f'pi-firmware-{FIRMWARE_REV}' / name)


def download_wifi_firmware() -> Path:
    if os.environ.get('GABIX_WIFI_FIRMWARE'):
        return check_file(configured_path('GABIX_WIFI_FIRMWARE', '.'))
    name = 'rtl8192cufw_TMSC.bin'
    return download(f'https://gitlab.com/kernel-firmware/linux-firmware/-/raw/20240909/rtlwifi/{name}',
                    TARGET / 'linux-firmware-20240909' / name,
                    'c083f2db36ef33d0ffffc979aba1d40f55fa9dc38dce50f26e0108a21c080286')


def download(url: str, destination: Path, sha256: str | None = None) -> Path:
    def validate(path: Path) -> None:
        check_file(path)
        if sha256 and hashlib.sha256(path.read_bytes()).hexdigest() != sha256:
            raise ValueError(f'Firmware checksum mismatch: {path}')

    if destination.exists():
        validate(destination)
    else:
        destination.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(dir=destination.parent, delete=False) as tmp:
            partial = Path(tmp.name)
        try:
            subprocess.run(['curl', '-fLsS', '--retry', '3', '-o', partial, url], check=True)
            validate(partial)
            partial.replace(destination)
        finally:
            partial.unlink(missing_ok=True)
    return destination


def build_pi_bootloader() -> Path:
    return compile_pi('pi2-ab-bootloader', configured_path('CARGO_TARGET_DIR', TARGET / 'arm-legacy'), os.environ)


def build_pi_kernel(wifi_firmware: Path, wifi_config: WifiConfiguration, management_key: Path) -> Path:
    private = configured_path('GABIX_PRIVATE_BUILD_DIR', TARGET / 'private-wifi')
    private.mkdir(parents=True, exist_ok=True, mode=0o700)
    private.chmod(0o700)
    pmk = Path.cwd() / 'pmk.bin'
    pmk.write_bytes(wifi_config.pmk)
    env = dict(os.environ, GABIX_WIFI_FIRMWARE=str(wifi_firmware), GABIX_WIFI_SSID=wifi_config.ssid,
               GABIX_WIFI_PMK_FILE=str(pmk), GABIX_PI_MANAGEMENT_KEY=str(management_key))
    return compile_pi('gabix-arm-pi2', private / 'build', env)


def compile_pi(binary: str, build_dir: Path, env: Mapping[str, str]) -> Path:
    profile = env.get('GABIX_ARM_PROFILE') or 'debug'
    if profile not in ('debug', 'release'):
        raise ValueError('GABIX_ARM_PROFILE must be debug or release')
    command = ['cargo', 'build', '--manifest-path', BOARD / 'Cargo.toml', '--target', ARM,
               '--bin', binary, '--target-dir', build_dir]
    if profile == 'release':
        command.append('--release')
    subprocess.run(command, cwd=ROOT, env=dict(env, RUSTFLAGS='-C relocation-model=static'), check=True)
    sysroot = subprocess.check_output(['rustc', '--print', 'sysroot'], cwd=ROOT, text=True).strip()
    version = subprocess.check_output(['rustc', '-vV'], cwd=ROOT, text=True)
    host = next(line.split(': ', 1)[1] for line in version.splitlines() if line.startswith('host: '))
    objcopy = Path(sysroot) / 'lib/rustlib' / host / 'bin/llvm-objcopy'
    image = Path(f'{binary}.img')
    subprocess.run([objcopy, '-O', 'binary', build_dir / ARM / profile / binary, image], check=True)
    return image


def create_boot_fs(bootloader: Path, boot_config: Path, *firmware_files: Path) -> Path:
    boot = Path('boot.fat32')
    with boot.open('xb') as f:
        f.truncate(64 * 1024**2)
    subprocess.run(['mformat', '-i', boot, '-F', '-c', '1', '-H', str(BOOT_START), '-v', 'BOOTFS', '::'], check=True)
    subprocess.run(['mcopy', '-i', boot, *firmware_files, '::'], check=True)
    subprocess.run(['mcopy', '-i', boot, bootloader, '::kernel7.img'], check=True)
    subprocess.run(['mcopy', '-i', boot, boot_config, '::config.txt'], check=True)
    return boot


def create_root_fs() -> Path:
    root = Path('root.ext2')
    with root.open('xb') as f:
        f.truncate(1024**2)
    mkfs = shutil.which('mkfs.ext2') or '/usr/sbin/mkfs.ext2'
    if not Path(mkfs).is_file() and shutil.which('brew'):
        prefix = subprocess.check_output(['brew', '--prefix', 'e2fsprogs'], text=True).strip()
        mkfs = str(Path(prefix) / 'sbin/mkfs.ext2')
    subprocess.run([mkfs, '-q', '-F', root], check=True)
    return root


def create_kernel_slots(kernel: Path, slots: Path = Path('slots.img')) -> Path:
    payload = kernel.read_bytes()
    record = boot_record(payload)
    with slots.open('xb') as output:
        output.truncate(KERNEL_SECTORS * SECTOR_SIZE)
        output.write(record)
        for field in (16, 40):
            sector = struct.unpack_from('<Q', record, field)[0]
            output.seek(sector * SECTOR_SIZE)
            output.write(payload)
    return slots


def boot_record(kernel: bytes, active: int = 0, pending: int = NO_SLOT,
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
    struct.pack_into("<III", record, 64, pending, 0, NO_SLOT)
    struct.pack_into("<I", record, 508, binascii.crc32(record[:508]))
    return bytes(record)


def create_sd_image(boot_fs: Path, root_fs: Path, kernel_slots: Path) -> Path:
    image = Path('sd.img')
    partitions = [(0x0c, BOOT_START, boot_fs), (0x83, ROOT_START, root_fs), (0xda, KERNEL_START, kernel_slots)]
    mbr = create_mbr([(kind, start, payload.stat().st_size) for kind, start, payload in partitions])
    with image.open('xb') as disk:
        disk.write(mbr)
        for _, start, payload in partitions:
            disk.seek(start * SECTOR_SIZE)
            with payload.open('rb') as source:
                shutil.copyfileobj(source, disk, 1024 * 1024)
        disk.flush()
        os.fsync(disk.fileno())
    return image


def create_mbr(partitions: Sequence[tuple[int, int, int]]) -> bytes:
    """Encode (partition type, first sector, size in bytes) entries into one MBR sector."""
    if not 1 <= len(partitions) <= 4:
        raise ValueError('An MBR needs one to four partition entries')
    mbr = bytearray(SECTOR_SIZE)
    for index, (kind, start, size) in enumerate(partitions):
        entry = 446 + index * 16
        mbr[entry] = 0x80 if index == 0 else 0
        mbr[entry + 4] = kind
        sectors = (size + SECTOR_SIZE - 1) // SECTOR_SIZE
        struct.pack_into('<II', mbr, entry + 8, start, sectors)
    mbr[510:512] = b'\x55\xaa'
    return bytes(mbr)


def verify_image(image: Path) -> None:
    with image.open("rb") as disk:
        mbr = disk.read(SECTOR_SIZE)
        if mbr[510:512] != b"\x55\xaa":
            raise ValueError("missing MBR signature")
        boot_type, boot_start, boot_count = partition(mbr, 0)
        root_type, root_start, root_count = partition(mbr, 1)
        if (boot_type, boot_start, boot_count) != (0x0C, BOOT_START, 131072) or (root_type, root_start, root_count) != (0x83, ROOT_START, 2048):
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
        if (kind, start, count) != (0xda, KERNEL_START, KERNEL_SECTORS):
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


def configured_path(name: str, default: str | Path) -> Path:
    return INVOCATION / Path(os.environ.get(name) or default).expanduser()


def check_file(path: Path) -> Path:
    if not path.is_file() or not path.stat().st_size:
        raise ValueError(f'Missing or empty input: {path}')
    return path


if __name__ == '__main__':
    main()

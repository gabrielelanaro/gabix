"""Boot the same Pi ELF against a factory layout and an unmanaged card."""

import binascii
import os
import runpy
import struct
import subprocess
import sys
import time
from pathlib import Path


def main() -> None:
    tmp, elf = map(Path, sys.argv[1:])
    disk = tmp / 'sd.img'
    builder = runpy.run_path('scripts/build/build-pi-image.py')
    start = builder['KERNEL_START']
    boot_record = builder['boot_record'](b'fixture')
    with disk.open('xb') as f:
        f.truncate(4 * 1024**3)  # sparse; QEMU requires a power-of-two card size
        f.seek(0)
        f.write(builder['create_mbr']([(0x0c, builder['BOOT_START'], 64 * 1024**2),
                                       (0x83, builder['ROOT_START'], 1024**2),
                                       (0xda, start, builder['KERNEL_SECTORS'] * 512)]))
        f.seek(start * 512)
        f.write(boot_record)
    boot(elf, disk, tmp / 'managed.uart', b'gabix SD transfer region ready')
    with disk.open('rb') as f:
        f.seek((start + 133120) * 512)  # journal follows the two kernel slots
        journal = f.read(512)
        assert journal[:8] == b'GBXLOG01' and b'boot started\n' in journal
        assert struct.unpack_from('<QQ', journal, 8) == (1, 1)
        assert struct.unpack_from('<I', journal, 508)[0] == binascii.crc32(journal[:508])
        f.seek(start * 512)
        assert f.read(512) == boot_record  # direct boot did not confirm an SD slot
    other = tmp / 'other.img'
    contents = b'unmanaged card'.ljust(1024**2, b'\x00')
    other.write_bytes(contents)
    boot(elf, other, tmp / 'unmanaged.uart', b'gabix SD transfer unavailable')
    assert other.read_bytes() == contents
    print('[pi2-managed-sd] PASS: journal persisted; unmanaged card unchanged')


def boot(elf: Path, disk: Path, uart: Path, marker: bytes) -> None:
    cmd = [os.getenv('QEMU_SYSTEM_ARM', 'qemu-system-arm'), '-M', 'raspi2b', '-kernel', str(elf),
           '-drive', f'if=sd,format=raw,file={disk}', '-display', 'none', '-audio', 'none',
           '-no-reboot', '-serial', f'file:{uart}']
    with subprocess.Popen(cmd) as qemu:
        try:
            deadline = time.monotonic() + 90
            while qemu.poll() is None and time.monotonic() < deadline:
                if uart.exists() and b'GABIX USER READY' in uart.read_bytes():
                    break
                time.sleep(.1)
            log = uart.read_bytes() if uart.exists() else b''
            if marker not in log or b'GABIX USER READY' not in log or b'GABIX SD BOOT CONFIRMED' in log:
                raise RuntimeError(f'unexpected direct boot: {log[-750:]!r}')
        finally:
            if qemu.poll() is None:
                qemu.terminate()


if __name__ == '__main__':
    main()

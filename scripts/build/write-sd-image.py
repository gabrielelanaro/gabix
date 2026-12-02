#!/usr/bin/env python3
"""Write an image to a macOS external disk, verify the written bytes, then eject."""

import argparse
import hashlib
import os
from pathlib import Path
import plistlib
import re
import stat
import subprocess
import sys

BLOCK = 4 * 1024 * 1024


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--image', required=True, type=Path)
    parser.add_argument('--device', required=True, help='whole disk, e.g. /dev/disk10')
    parser.add_argument('--media-name', required=True, help='exact Device / Media Name from diskutil info')
    args = parser.parse_args()
    if sys.platform != 'darwin' or not re.fullmatch(r'/dev/disk[0-9]+', args.device):
        parser.error('expected a macOS whole disk such as /dev/disk10')
    device = Path(args.device)
    raw = device.with_name('r' + device.name)
    if not args.image.is_file():
        parser.error('image must be a regular file')
    with args.image.open('rb') as image:
        info = os.fstat(image.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_size <= 0:
            parser.error('image must be a nonempty regular file')
        size = info.st_size
        identity = check_device(device, args.media_name, size)
        print(f'Writing {args.image} ({size:,} bytes) to {device} '
              f'({args.media_name}, {identity[0]:,} bytes). Existing partitions will be overwritten.', flush=True)
        subprocess.run(['/usr/bin/sudo', '-v'], check=True)
        expected = hashlib.file_digest(image, 'sha256').digest()
        image.seek(0)
        subprocess.run(['/usr/sbin/diskutil', 'unmountDisk', device], check=True)
        if check_device(device, args.media_name, size) != identity:
            raise ValueError('Device changed; refusing to write')
        print('Writing image. Press Ctrl-T in this tab for progress.', flush=True)
        subprocess.run(['/usr/bin/sudo', '/bin/dd', f'of={raw}', 'bs=4m'], stdin=image, check=True)
        subprocess.run(['/bin/sync'], check=True)
        print('Verifying the written bytes…', flush=True)
        if readback_digest(raw, size) != expected:
            raise ValueError('Read-back checksum mismatch; do not boot this card')
    subprocess.run(['/usr/sbin/diskutil', 'eject', device], check=True)
    print(f'VERIFIED AND EJECTED — SHA-256 {expected.hex()}')


def check_device(device: Path, media_name: str, size: int) -> tuple[int, str]:
    info = plistlib.loads(subprocess.check_output(['/usr/sbin/diskutil', 'info', '-plist', device]))
    if not (info.get('WholeDisk') is True and info.get('Internal') is False
            and info.get('VirtualOrPhysical') == 'Physical' and info.get('Writable') is True
            and info.get('MediaName') == media_name and info.get('DeviceNode') == str(device)):
        raise ValueError(f'{device} is not a writable external whole disk named {media_name!r}')
    capacity = info['TotalSize']
    if size > capacity or size % info['DeviceBlockSize']:
        raise ValueError('Image exceeds device capacity or is not sector-aligned')
    return capacity, info['DeviceTreePath']


def readback_digest(raw: Path, size: int) -> bytes:
    digest = hashlib.sha256()
    blocks = (size + BLOCK - 1) // BLOCK
    with subprocess.Popen(['/usr/bin/sudo', '/bin/dd', f'if={raw}', 'bs=4m', f'count={blocks}'],
                          stdout=subprocess.PIPE) as reader:
        assert reader.stdout is not None
        remaining = size
        while chunk := reader.stdout.read(BLOCK):
            used = min(remaining, len(chunk))
            digest.update(memoryview(chunk)[:used])
            remaining -= used
        if reader.wait() or remaining:
            raise OSError('Incomplete read-back; do not boot this card')
    return digest.digest()


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f'Flash failed: {error}')

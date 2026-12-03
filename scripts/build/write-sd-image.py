#!/usr/bin/env python3
"""Flash an image to a macOS external disk with live write telemetry, then sync and eject."""

import argparse
import colorsys
import math
import os
from pathlib import Path
import plistlib
import re
import select
import shutil
import stat
import subprocess
import sys
import time
from collections import deque
from typing import BinaryIO, IO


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
        print(f'Image:  {args.image}  ({size / 2**30:.2f} GiB)\n'
              f'Target: {device}  ·  {args.media_name}  ({identity[0] / 2**30:.2f} GiB card)\n'
              'Existing partitions will be overwritten.', flush=True)
        subprocess.run(['/usr/bin/sudo', '-v'], check=True)
        subprocess.run(['/usr/sbin/diskutil', 'unmountDisk', device], check=True)
        if check_device(device, args.media_name, size) != identity:
            raise ValueError('Device changed; refusing to write')
        print('\n  ✦  GABIX SD FLASHER  ✦\n  Writing image  ·  Please keep the card connected\n', flush=True)
        write_image(image, raw, size)
        print('  ◇  Syncing writes before eject…', flush=True)
        subprocess.run(['/bin/sync'], check=True)
    subprocess.run(['/usr/sbin/diskutil', 'eject', device], check=True)
    print('WRITTEN AND EJECTED')


def write_image(image: BinaryIO, raw: Path, size: int) -> None:
    command = ['/usr/bin/sudo', '/bin/dd', f'of={raw}', 'bs=4m', 'status=progress']
    # Parse a stable dd report format regardless of the invoking terminal's locale.
    with subprocess.Popen(command, stdin=image, stderr=subprocess.PIPE, env={**os.environ, 'LC_ALL': 'C'}) as process:
        assert process.stderr is not None
        display_transfer(process.stderr, size)
        if process.wait():
            raise subprocess.CalledProcessError(process.returncode, command)


def display_transfer(stderr: IO[bytes], size: int) -> None:
    # Use dd's transfer clock, not the intervals at which the terminal gets scheduled.
    report = re.compile(rb'\s*(\d+) bytes (?:\([^)]*\) )?transferred (?:in )?([\d.]+)\s*s')
    previous_bytes, previous_time = 0, 0.0
    rates: deque[float] = deque(maxlen=32)
    pending = b''
    interactive = sys.stdout.isatty() and os.environ.get('TERM') != 'dumb'
    rows = 0
    started = time.monotonic()
    sample_at, bar_from, visible = started, 0.0, 0.0
    try:
        while True:
            if interactive:
                now = time.monotonic()
                # Ease *toward* the last confirmed byte count; never extrapolate a write.
                blend = min((now - sample_at) / .45, 1.0)
                visible = previous_bytes if previous_bytes == size else bar_from + (previous_bytes - bar_from) * blend
                frame = progress_bar(previous_bytes, size, previous_time, rates, now - started, visible)
                rewind = f'\033[{rows - 1}A' if rows > 1 else ''
                # Overwrite in one flush; don't clear the screen between frames.
                print(f'\r{rewind}' + frame.replace('\n', '\033[K\n') + '\033[K', end='', flush=True)
                rows = frame.count('\n') + 1
                if not select.select([stderr], [], [], 1 / 24)[0]:
                    continue
            chunk = os.read(stderr.fileno(), 4096)
            if not chunk:
                break
            pending += chunk
            lines = re.split(rb'[\r\n]', pending)
            pending = lines.pop()
            for line in lines:
                match = report.match(line)
                if match:
                    written, elapsed = int(match[1]), float(match[2])
                    # dd may repeat its last update as a final summary.
                    if written == previous_bytes == size:
                        continue
                    if elapsed > previous_time:
                        rates.append((written - previous_bytes) / (elapsed - previous_time))
                    bar_from, sample_at = visible, time.monotonic()
                    previous_bytes, previous_time = written, elapsed
                    if not interactive:
                        print(progress_bar(written, size, elapsed, rates), flush=True)
                elif line and not re.fullmatch(rb'\d+\+\d+ records (in|out)', line):
                    if rows:
                        print(flush=True)
                        rows = 0
                    print(line.decode(errors='replace'), file=sys.stderr, flush=True)
    finally:
        if rows:
            print(flush=True)
        if pending:
            print(pending.decode(errors='replace'), file=sys.stderr, flush=True)


def progress_bar(written: int, total: int, elapsed: float, rates: deque[float], flight_time: float | None = None, visible: float = 0.0) -> str:
    fraction = min(written / total, 1.0)
    speed = written / elapsed if elapsed > 0 else 0
    remaining = max(total - written, 0) / speed if speed > 0 else None
    eta = f'{int(remaining // 60):02d}:{int(remaining % 60):02d}' if remaining is not None else '--:--'
    gib = 1024 ** 3
    percent = f'{fraction:6.1%}'
    latest = f'{rates[-1] / 2**20:.1f} MiB/s' if rates else 'measuring…'
    details = f'{written / gib:.2f} / {total / gib:.2f} GiB   •   {latest}'
    if flight_time is None:
        return f'{percent}   {details}   ETA {eta}'
    columns = max(1, shutil.get_terminal_size().columns - 1)
    if columns < 16:
        return percent.strip()[:columns]
    width = min(columns - 11, 88)
    eighths = int(min(visible / total, fraction) * width * 8)
    full, partial = divmod(eighths, 8)
    ink = '█' * full + (' ▏▎▍▌▋▊▉'[partial] if partial else '')
    track = '░' * (width - len(ink))
    ink = ''.join(neon(cell, .82 - .31 * i / width + .05 * math.sin(i / 9 - flight_time * 2))
                  for i, cell in enumerate(ink))
    track = neon(track, .61, .38)
    percent = neon(percent, .51)
    stats = f'  ETA {eta}   │   {details}'[:columns]
    peak = max(rates, default=0.0)
    trace = ''.join('▁▂▃▄▅▆▇█'[round(7 * rate / peak) if peak else 0] for rate in rates)
    telemetry = f'  WRITE SPEED  {trace:<32}   peak {peak / 2**20:.1f} MiB/s'[:columns]
    sky = flight_scene(width, flight_time)
    return f'{sky}\n  {ink}{track}  {percent}\n{stats}\n{neon(telemetry, .83)}'


def flight_scene(width: int, t: float) -> str:
    # Decorative only: stars use the animation clock, never the transfer counters.
    height = 5
    sky = [[' '] * width for _ in range(height)]
    for i in range(90):
        z = (.618034 * i - .10 * t) % 1 + .045
        x = int(width * (.5 + .31 * math.sin(i * 83.1) / z))
        y = int(height * (.5 + .31 * math.sin(i * 47.7) / z))
        if 0 <= x < width and 0 <= y < height:
            sky[y][x] = neon('·' if z > .54 else '✧' if z > .25 else '✦', .50 + .32 * z, min(1, .30 + .35 / z))
    ship = '◁═◆═▷'
    for i, cell in enumerate(ship):
        sky[height // 2][(width - len(ship)) // 2 + i] = neon(cell, .65 + .16 * math.sin(t * 3 + i))
    return '\n'.join('  ' + ''.join(row) for row in sky)


def neon(text: str, hue: float, brightness: float = 1.0) -> str:
    if 'NO_COLOR' in os.environ or not text:
        return text
    r, g, b = (round(255 * channel) for channel in colorsys.hsv_to_rgb(hue % 1, .70, brightness))
    return f'\033[38;2;{r};{g};{b}m{text}\033[0m'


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


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f'Flash failed: {error}')

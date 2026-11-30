# Gabix

Gabix is a small Linux-like operating system written in Rust. The repository
contains the x86-64 kernel, shared kernel services, ARMv7 adapters, QEMU
behavioral tests, and the Raspberry Pi 2B SD-card image builder.

Start with the [course map](learn/reference/modules.html) or the
[learning roadmap](learn/LEARNING.md).

Run `python3 scripts/build-architecture-map.py` to explore
the current directory tree and its placement findings in `target/architecture-map.html`.

## Build on macOS

Install the host tools:

```sh
brew install qemu coreutils e2fsprogs python
```

Install Rust with `rustup`, then enter the repository. The
`rust-toolchain.toml` file selects the pinned nightly compiler and requests the
`rust-src` and `llvm-tools-preview` components:

```sh
rustup target add x86_64-unknown-none --toolchain nightly-2026-04-30
```

Build a kernel from the repository root:

```sh
cargo build-x86       # x86-64
cargo build-arm-virt  # QEMU ARM virt
cargo build-pi2       # Raspberry Pi 2B direct boot
```

Add `--release` for an optimized build. These commands produce kernel ELF
files under `target/x86/`, `target/arm-virt/`, and `target/pi2b/`. The
ARM builds select separate board packages, `gabix-arm-virt` and `gabix-pi2`.
Both use the reset code and PL011 driver from `gabix-armv7`.

To assemble a bootable Raspberry Pi 2B SD image, run:

```sh
sh scripts/make-pi2-sd-image.sh
python3 scripts/verify-pi2-image.py target/gabix-pi2.img
```

The first command builds the ARM kernel, compiles the ARM `/init.elf` fixture,
downloads the pinned Raspberry Pi firmware files, creates the FAT16 boot and
ext2 root partitions, and writes `target/gabix-pi2.img`. The second command
checks the MBR, boot files, and ext2 signature.

The builder needs `mkfs.ext2` and `debugfs`. Homebrew installs them under the
`e2fsprogs` prefix, which the scripts search automatically. Set
`PI_FIRMWARE_DIR` to a directory containing `bootcode.bin`, `start.elf`, and
`fixup.dat` to reuse a local firmware copy.

## Run the behavioral tests

Run `sh scripts/lint.sh` to check repository paths without building a kernel.
The test runner starts with the same check.

Run `sh scripts/lint.sh --visibility` to find Rust declarations that may expose
more than their workspace callers need. Install `tree-sitter==0.21.3` and
`tree-sitter-languages==1.10.2` for this check. Add `--json` for the full report
as structured data.

QEMU provides the x86-64 and ARM emulators. Homebrew installs
`qemu-system-arm` on the `PATH`; set `QEMU_SYSTEM_ARM` explicitly if another
ARM QEMU binary should run the tests:

```sh
QEMU_SYSTEM_ARM="$(command -v qemu-system-arm)" \
QEMU_TIMEOUT=30 \
sh tests/run.sh
```

The tests build their own kernels and disk fixtures. They assert observable
behavior from outside the kernel, including x86 process and filesystem calls,
ARM boot and system calls, Raspberry Pi SD and ext2 reads, USB enumeration,
DHCP, and UDP echo.

## Put the image on the Pi

Use Raspberry Pi Imager to write `target/gabix-pi2.img` to an SD card. Then
connect the Pi 2B Ethernet port to the router. Check the router for the Pi’s
DHCP lease, ping the assigned address, and use
[`scripts/pi2-echo.py`](scripts/pi2-echo.py) to check UDP echo. Use
[`scripts/monitor-pi2-uart.sh`](scripts/monitor-pi2-uart.sh) for the serial log.

The physical Pi verification remains separate from QEMU. QEMU verifies the
ARM and emulated USB/RNDIS paths; the board verifies the DWC2 timing, LAN9512
PHY, EEPROM MAC read, and real Ethernet link.

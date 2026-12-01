# Gabix

Gabix is a small Linux-like operating system written in Rust. The repository
contains the x86-64 kernel, shared kernel services, ARMv7 adapters, QEMU
behavioral tests, and the Raspberry Pi 2B SD-card image builder.

Start with the [course map](learn/reference/modules.html) or the
[learning roadmap](learn/LEARNING.md).

Run `python3 scripts/architecture_browser/build-architecture-map.py` to explore
the current directory tree and its placement findings in `target/architecture-map.html`.

## Where new modules go

Within the Pi package, `board/` wires startup, networking and syscall hooks. Place authenticated commands in `management/`, SD image staging and installation in `update/`, and user ELF upload and execution in `user_program/`. Production, emulator and development Pi kernels share the same binary target. The A/B bootloader lives under `src/bin/`.

Place each workspace package in `crates/<package.name>/`, using the exact name from its Cargo manifest.

Name each kernel package and its binary `gabix-<architecture>`, adding
`-<board>` for board-specific kernels: `gabix-x86_64`,
`gabix-arm-virt`, and `gabix-arm-pi2`.


Choose the package that owns the behavior. Declare a module in its parent and
give its source the same name. For example, the Pi's `crate::drivers::timer`
lives at `crates/gabix-arm-pi2/src/drivers/timer/mod.rs`. A directory groups child modules.
Types and functions can live together in the module that owns their state.

When a module has a directory, put its source inside that directory as
`mod.rs`. For example, `drivers/usb/mod.rs` declares the leaf module
`dwc2` in `drivers/usb/dwc2.rs`. Inline helper modules
can stay in the parent file.

`sh scripts/lint/run.sh` checks module declarations starting at all Cargo target roots and
standalone Rust fixtures and probes. It also reports orphan Rust files anywhere
under a workspace package’s `src/`. Explicit `#[path]` declarations can reuse
a matching source file, and literal `include!("file.rs")` inputs are followed. The parser needs
`tree-sitter==0.21.3` and `tree-sitter-languages`.
The default lint also enforces `drivers::<subsystem>::<implementation>`.
Choose the existing subsystem that describes the device: `usb::dwc2` for the
Pi USB host, `serial::pl011` for the shared ARM UART, and `virtio::block` for
a VirtIO disk. Subsystem-level wiring and discovery can live in the parent
module. Add a new subsystem to `scripts/lint/lint-module-layout.py` when needed.

| If the code needs… | Put it here |
| --- | --- |
| QEMU virt device registers or board wiring | `crates/gabix-arm-virt/src/` |
| Pi 2 hardware, firmware, or board policy | `crates/gabix-arm-pi2/src/` |
| ARMv7 registers, exception frames, or an implementation common to both ARM boards | `crates/gabix-armv7/src/` |
| PL011 UART register access shared by the ARM kernels and Pi loader | `crates/gabix-armv7/src/drivers/serial/pl011.rs` |
| x86 CPU state, boot, or devices | `crates/gabix-x86_64/src/` |
| A portable kernel interface or behavior shared across targets | `crates/gabix-kernel/src/` |

The Pi A/B bootloader is a separate executable in
`crates/gabix-arm-pi2/src/bin/ab_bootloader/`. Its `start.S` calls the Rust entry in
`main.rs`. Build it with `sh scripts/build/build.sh pi2-ab-bootloader`.
The recovery image uses the same bootloader. It accepts a UART override, tries the selected SD slot, and listens on UART when SD boot fails.

Both ARM boards wire the shared reset and exception code in `src/main.rs`.
Follow `board::startup::start_kernel` for the initialization sequence and
`board::early_console::initialize` for the first serial output. Board startup
calls its own drivers in `src/drivers/` and runs the board checks at the points
where their prerequisites are ready. On QEMU virt, `board::user_image` reads
the fallback user entry from RAM when the disk supplies no usable init image.

Each architecture decodes its userspace syscall arguments and owns its process
descriptor tables. On `open`, the architecture's file handler asks the shared
[VFS](crates/gabix-kernel/src/fs/vfs.rs) to resolve the path, then inserts the
open file into the process's [descriptor table](crates/gabix-kernel/src/io.rs).
On `read` or `write`, the handler looks up the descriptor and calls the open
file. Two opens have independent cursors over the same cached contents.
Writes update that cache in RAM. On a cache miss, ext2 reads the file through
the block device supplied at boot.

The workspace [Cargo manifest](Cargo.toml) lists the permitted package
dependencies under `workspace.metadata.allowed-dependencies`. Both ARM boards depend on `gabix-armv7` and `gabix-kernel`. ARM reset and vectors live in
`gabix-armv7/src/boot/`; the board supplies its initial console configuration.
The shared kernel owns DHCP leases, syscall numbers common to both architectures,
and the heap wrapper. Each architecture supplies an interrupt guard and heap memory.
The Pi loader uses the PL011 driver and the Pi's early console setup.
[ARM syscall dispatch](crates/gabix-armv7/src/userspace/syscall.rs)
accepts a reset hook, and [the Pi supplies it](crates/gabix-arm-pi2/src/board/syscall_hooks.rs).

Cargo checks these rules when it builds `gabix-kernel`. The check reads
`cargo metadata`, including optional, build, development and target-specific
dependency declarations. Run `python3 scripts/lint/check-cargo-dependencies.py` for the same check without
compiling a kernel.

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
sh scripts/build/build.sh gabix-arm-pi2  # Pi 2B kernel with authenticated Wi-Fi updates
```

The five workspace packages declare no Cargo features. Select a kernel or
bootloader by binary and target. The x86 test runner selects
`x86_64-gabix-qemu.json` to report guest exit status to QEMU. The Pi SD,
loader-trial and Wi-Fi checks are explicit Cargo example targets.

For optimized builds, pass `--release` to Cargo or set `GABIX_ARM_PROFILE=release`
for the Pi build script. The
ARM builds select separate board packages, `gabix-arm-virt` and `gabix-arm-pi2`.
Both use the reset code from `gabix-armv7`. The two kernels and the Pi bootloader
share the polling UART driver in `crates/gabix-armv7/src/drivers/serial/pl011.rs`. The bootloader owns the Pi timer
and its serial upload deadlines.

The Pi kernel launches `/init.elf` from the mounted root filesystem. While init runs,
the kernel can stage serial uploads and, on the physical Pi, authenticated Wi-Fi
uploads. The next ELF starts when the foreground program exits. If init is absent
or invalid, the upload service remains available for recovery.

Use `sh scripts/build/build.sh raspi2b` for QEMU. This selects the Pi emulator target
and its kernel load address (`0x10000`). The physical Pi uses `armv7a-none-eabihf`
and loads its kernel at `0x100000`.

Run `sh scripts/build/build.sh --help` to list build targets. The default builds the SD image. Put helpers that assemble or verify build artifacts in `scripts/build/`.

To build and verify a bootable Raspberry Pi 2B SD image, run:

```sh
sh scripts/build/build.sh
```

Pi firmware starts `pi2-ab-bootloader` from `kernel7.img` at 0x8000. The loader
starts `gabix-arm-pi2` from the selected SD slot at 0x100000. The kernel accepts
authenticated updates over Wi-Fi. A fresh image contains that kernel in both
slots and an ext2 root filesystem. The verifier checks both kernel checksums.

The builder caches Pi boot firmware and the RTL8188C Wi-Fi firmware under `target/`. Set `GABIX_WIFI_FIRMWARE` to use a local radio firmware file. The build reads
the SSID and PMK from `~/.config/gabix/pi2-wifi.json` and the management key
from `~/.config/gabix/pi2-management.key`. The kernel and SD image embed
these credentials. The kernel build goes under `target/private-wifi/build/`.

The builder needs `mkfs.ext2` and `debugfs`. Homebrew installs them under the
`e2fsprogs` prefix, which the scripts search automatically. Set
`PI_FIRMWARE_DIR` to a directory containing `bootcode.bin`, `start.elf`, and
`fixup.dat` to reuse a local firmware copy.

## Run the behavioral tests

Run `sh scripts/lint/run.sh` to check repository paths, Cargo dependencies, module layout, driver subsystems, Rust visibility, and function order. It runs every check and exits unsuccessfully if any check fails. The behavioral test runner requires this suite to pass before starting the tests.

Run `sh scripts/lint/run.sh --function-order` to check that each Rust caller appears above its same-file callees. It rebuilds the architecture browser’s configured production targets and reports each reversed pair with both declaration lines. Mutually recursive calls within a file have no required order. Tests, code omitted from those builds, and unresolved indirect calls are outside its coverage.

Run `sh scripts/lint/run.sh --visibility` to find Rust declarations that may expose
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

On macOS, identify the SD card with `diskutil list external physical`. Run
`sh scripts/build/build.sh flash /dev/diskN` with its whole-disk number. This builds
the verified image, prompts for the device name, writes the card, and ejects it.
Alternatively, write the built image with Raspberry Pi Imager. Then
connect the Pi 2B Ethernet port to the router. Check the router for the Pi’s
DHCP lease and ping the assigned address. Use
[`scripts/pi2/monitor-pi2-uart.sh`](scripts/pi2/monitor-pi2-uart.sh) for the serial log.

The physical Pi verification remains separate from QEMU. QEMU verifies the
ARM and emulated USB/RNDIS paths; the board verifies the DWC2 timing, LAN9512
PHY, EEPROM MAC read, and real Ethernet link.

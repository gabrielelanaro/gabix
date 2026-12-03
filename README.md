# gabix - Gabi's personal OS

gabix is designed to be run on a Raspberry Pi 2. How to build an image:

Run from the repository root:

```sh
python3 scripts/build/build-pi-image.py
```

This produces `target/gabix-arm-pi2.img` with an optimized bootloader and kernel. Set `GABIX_ARM_PROFILE=debug` for an unoptimized diagnostic image. Requires Rust via rustup (the toolchain is pinned in `rust-toolchain.toml`), Python 3, curl, mtools, and e2fsprogs. Firmware is downloaded automatically.

The build also requires your Wi-Fi configuration in `~/.config/gabix/pi2-wifi.json` (`ssid` and `pmk_hex`, a 32-byte WPA2 key encoded as hex) and a private management key at `~/.config/gabix/pi2-management.key`. These credentials are embedded in the image; do not share it.

## Lint

Run `sh scripts/lint/run.sh`.

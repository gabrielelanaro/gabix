# gabix - Gabi's personal OS

gabix is designed to be run on a Raspberry Pi 2. How to build an image:

Run from the repository root:

```sh
python3 scripts/build/build-pi-image.py
```

This produces `target/gabix-arm-pi2.img`. Requires Rust via rustup (the toolchain is pinned in `rust-toolchain.toml`), Python 3, curl, mtools, and e2fsprogs. Firmware is downloaded automatically.

The build also requires your Wi-Fi configuration in `~/.config/gabix/pi2-wifi.json` (`ssid` and `pmk_hex`, a 32-byte WPA2 key encoded as hex) and a private management key at `~/.config/gabix/pi2-management.key`. These credentials are embedded in the image; do not share it.

## Lint

Run `sh scripts/lint/run.sh` for the full suite, `--python` for Python only, or `--function-order` for both languages’ layout checks. Python files are type-checked with `ty` (installed directly or via `uvx`). Rust layout uses the rustc call graph; Python layout checks direct calls to same-file functions and methods. Put callers above callees; mutual recursion is exempt.

For an isolated environment with the optional parser and browser dependencies:

```sh
uv venv --python 3.11 .venv
. .venv/bin/activate
uv pip install ty==1.0.0 tree-sitter==0.21.3 tree-sitter-languages==1.10.2 websockets==15.0.1
sh scripts/lint/run.sh
```

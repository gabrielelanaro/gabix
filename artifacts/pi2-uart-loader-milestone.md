# Raspberry Pi 2 UART loader milestone

The Gabix stage-one UART loader now boots on the physical Raspberry Pi 2B.
The image is preserved separately from disposable build output.

## Verified artifact

- Registry id: `pi2-uart-loader-full-2026-08-15`
- Durable path: `~/Documents/Gabix-Images/gabix-pi2-loader-full.img`
- Size: `2,499,805,184` bytes
- SHA-256:
  `cdd2f94825edea97b865dd002a49e8558bcf3dbb43657f6b5074fc02054d7183`
- Registry status: `hardware-passed`
- Protection: read-only permissions plus macOS user-immutable flag (`uchg`)

## Reproducing the historical procedure

The loader-only tools and procedure are preserved in Git at revision
`09587bd`. To verify the archived image with the current tools, run:

```sh
python3 scripts/pi2/recovery/pi2-image-registry.py verify pi2-uart-loader-full-2026-08-15
```

## Physical result

The sole UART monitor captured this exact line after power-on:

```text
GABIX LOADER READY
```

This proves the Pi firmware found the complete official boot layout, loaded
`KERNEL7.IMG`, entered the Gabix loader, and initialized UART at 115200 baud.
The next experiment is a UART kernel upload; it does not require another SD
card write.

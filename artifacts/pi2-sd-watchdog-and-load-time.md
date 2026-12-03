# Physical Pi 2: SD boot watchdog and load time

## Reproducing the reset

A release kernel was confirmed in slot 0 over authenticated Wi-Fi. Slot 1 was then staged and read back with `scripts/pi2/pi2-sd-transfer.py --kernel`. This disposable **debug** kernel used the original bit-at-a-time CRC over its own 948,352-byte image before the first normal boot banner. It inherited the loader's 15-second watchdog, never refreshed it during the checksum, and never requested a reset. Its only instrumentation was to print and drain UART periodically with elapsed system time, bytes checked, and `PM_WDOG & 0x000fffff` (read-only). No one issued a reboot after it entered the checksum.

```
[negative] inherited watchdog ticks=970408 (65536/s); starting original CRC without refresh
[negative] elapsed_ms=14331 checked=138240 remaining_ticks=74718
[negative] elapsed_ms=14968 checked=144384 remaining_ticks=34907
[negative] elapsed_ms=15286 checked=147456 remaining_ticks=15004
[bootloader] INFO UART set up successfully
[bootloader] INFO Watchdog Reset Status: full reset recorded=no (PM_RSTS=0x00000000)
[bootloader] INFO Boot record: confirmed slot 0, previously attempted mask 0b10
[bootloader] INFO Trying SD kernel slot 0
```

The countdown approached expiry **during** the CRC; the next output was a new firmware-started loader. It skipped the failed trial, booted slot 0, and Wi-Fi status confirmed the fallback. The last sample isn't the instant of reset. In particular, do not infer that the watchdog didn't fire because `HADWRF` was clear on the next boot. Why the bit reads clear is not established.

Positive control: with a refresh after each completed 16 KiB, the bitwise-CRC debug kernel completed verification in **94,229 ms**, confirmed the trial and answered management. Retain the progress-based refresh even with a faster CRC.

## Timing the same bytes from the same card

Both measurements read the **same 287,168-byte release kernel (CRC32 `f6c1ab9b`) from slot 0**, including the final partial sector. The original, firmware-installed debug loader took about **85 s** from the first sector to verification (14:43:00–14:44:25 host UART capture). Its kernel's second CRC took **188 ms**. Don't attribute the whole 85 seconds to the card: the original measurement did not separate the three phases.

For the optimized-loader test a temporary inactive-slot payload copied the candidate loader to its firmware link address (`0x8000`), synchronized instruction fetch, and branched there. This is a RAM trial, **not** replacement of `kernel7.img`. The loader selected the unattempted slot 0 and performed its ordinary SD initialization, attempt-record write, read, CRC, handoff and branch. Its bytes matched the loader in the factory image (SHA-256 `578f83019f506b780286cccb8d4b1f72b824c9e3f70507900751f5f204d5d54e`).

```
[bootloader] INFO SD load: 287168 bytes in 677704 us (read 461872 us, copy + CRC 189064 us)
[bootloader] INFO SD kernel verified
[kernel] SD handoff verified in 80 ms
GABIX SD BOOT CONFIRMED
GABIX USER READY
```

The difference is the combination of optimized compilation, instruction-cache enablement, copying into ordinary RAM instead of bytewise volatile stores, and a table-driven IEEE CRC32. This is not a measurement of any single change in isolation. No change to SD clock, bus width or command mode was required. The result is **~125× faster for loading**, not a subsecond boot to Wi-Fi: on that run the user-ready marker followed about 83 s later after storage initialization, kernel self-tests and network setup. Authenticated status reported boot 5, slot 0 confirmed, no pending copy, attempt mask zero and DHCP bound.

## Deployment boundary

The public build command produces the optimized loader on the FAT partition and optimized kernels in both slots. A Wi-Fi **kernel** update changes only the inactive A/B slot; it cannot upgrade the firmware-loaded FAT file. Don't replace the only recovery loader in place on an unsupported card layout. The temporary negative and loader probes were overwritten with the production kernel after testing. No probe, key, credential-bearing binary or SD image is stored here.

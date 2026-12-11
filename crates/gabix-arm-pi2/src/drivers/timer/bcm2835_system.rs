const SYSTEM_TIMER_LOW: *const u32 = 0x3f00_3004 as *const u32;
const SYSTEM_TIMER_HIGH: *const u32 = 0x3f00_3008 as *const u32;
const MICROSECONDS_PER_MILLISECOND: u64 = 1_000;

/// Busy-wait on the system timer. Wrapping subtraction handles a low-word
/// rollover during a short delay; this function does not yield the CPU.
pub fn delay_us(microseconds: u32) {
    let started = now_us();
    while now_us().wrapping_sub(started) < microseconds {
        core::hint::spin_loop();
    }
}

/// Busy-poll `condition` until it returns `true` or `timeout_us` elapses.
pub fn wait_until_us(timeout_us: u32, mut condition: impl FnMut() -> bool) -> bool {
    let started = now_us();
    while !condition() {
        if now_us().wrapping_sub(started) >= timeout_us {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

/// Read the low 32-bit microsecond counter of the BCM2835 system timer.
pub fn now_us() -> u32 {
    unsafe { core::ptr::read_volatile(SYSTEM_TIMER_LOW) }
}

/// System timer uptime includes startup before IRQ-driven ticks are enabled.
pub fn uptime_millis() -> u64 {
    unsafe {
        // Retry if the low word rolled over between the two high-word reads.
        loop {
            let high = core::ptr::read_volatile(SYSTEM_TIMER_HIGH);
            let low = core::ptr::read_volatile(SYSTEM_TIMER_LOW);
            if high == core::ptr::read_volatile(SYSTEM_TIMER_HIGH) {
                return (((high as u64) << 32) | low as u64) / MICROSECONDS_PER_MILLISECOND;
            }
        }
    }
}

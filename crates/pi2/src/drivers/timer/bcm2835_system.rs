const SYSTEM_TIMER_LOW: *const u32 = 0x3f00_3004 as *const u32;
const SYSTEM_TIMER_HIGH: *const u32 = 0x3f00_3008 as *const u32;
const MICROSECONDS_PER_MILLISECOND: u64 = 1_000;
#[cfg(feature = "pi-network-no-irq-dev")]
pub(super) fn low() -> u32 {
    unsafe { core::ptr::read_volatile(SYSTEM_TIMER_LOW) }
}
/// Busy-wait on the system timer. Wrapping subtraction handles a low-word
/// rollover during a short delay; this function does not yield the CPU.
pub fn delay_us(microseconds: u32) {
    let started = unsafe { core::ptr::read_volatile(SYSTEM_TIMER_LOW) };
    while unsafe { core::ptr::read_volatile(SYSTEM_TIMER_LOW) }.wrapping_sub(started) < microseconds
    {
        core::hint::spin_loop();
    }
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

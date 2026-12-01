use core::arch::asm;
use core::sync::atomic::{AtomicUsize, Ordering};
const TIMER_ENABLED_UNMASKED: u32 = 1; // CNTP_CTL: ENABLE=1, IMASK=0.
const TICKS_PER_SECOND: u32 = 100;

static TICKS: AtomicUsize = AtomicUsize::new(0);
static mut COUNTS_PER_TICK: u32 = 0;

pub unsafe fn init() {
    // CNTFRQ supplies counter ticks per second; divide for a 10 ms interval.
    let frequency: u32;
    asm!("mrc p15, 0, {value}, c14, c0, 0", value = out(reg) frequency);
    COUNTS_PER_TICK = frequency / TICKS_PER_SECOND;
    reload();
}

pub(crate) unsafe fn handle_tick() {
    TICKS.fetch_add(1, Ordering::Release);
    reload();
}

unsafe fn reload() {
    // CNTP_TVAL sets a new deadline relative to the current counter value.
    let interval = COUNTS_PER_TICK;
    asm!("mcr p15, 0, {value}, c14, c2, 0", value = in(reg) interval);
    let enable = TIMER_ENABLED_UNMASKED;
    asm!("mcr p15, 0, {value}, c14, c2, 1", value = in(reg) enable);
    asm!("isb");
}

pub fn ticks() -> usize {
    TICKS.load(Ordering::Acquire)
}

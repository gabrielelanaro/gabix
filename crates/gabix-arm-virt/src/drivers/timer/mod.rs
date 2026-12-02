//! QEMU virt routes the physical timer to GIC interrupt 30.
use super::interrupt::gicv2;
pub use arm_generic::ticks;

pub mod arm_generic;
const TIMER_IRQ: u32 = 30;
pub unsafe fn init() {
    gicv2::enable_irq(TIMER_IRQ);
    arm_generic::init();
    core::arch::asm!("cpsie i", "isb");
}
pub unsafe fn handle_interrupt() -> bool {
    let ack = gicv2::acknowledge();
    let tick = gicv2::irq_id(ack) == TIMER_IRQ;
    if tick {
        arm_generic::handle_tick();
    }
    gicv2::finish(ack);
    tick
}

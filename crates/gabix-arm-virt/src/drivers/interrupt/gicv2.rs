const GIC_DISTRIBUTOR_BASE: usize = 0x0800_0000;
const GIC_CPU_BASE: usize = 0x0801_0000;
const INTERRUPT_ID_MASK: u32 = 0x3ff; // GICC_IAR bits 9:0.
const INTERFACE_DISABLED: u32 = 0;
const INTERFACE_ENABLED: u32 = 1;
const PRIORITY_THRESHOLD: u32 = 0xff;
const GICD_CTLR: usize = 0x000;
const GICD_ISENABLER0: usize = 0x100;
const GICD_ICPENDR0: usize = 0x280;
const GICC_CTLR: usize = 0x000;
const GICC_PMR: usize = 0x004;
const GICC_IAR: usize = 0x00c;
const GICC_EOIR: usize = 0x010;

pub(crate) unsafe fn enable_irq(irq: u32) {
    // Stop distributor forwarding while clearing and enabling the timer source.
    write32(GIC_DISTRIBUTOR_BASE + GICD_CTLR, INTERFACE_DISABLED);
    write32(GIC_DISTRIBUTOR_BASE + GICD_ICPENDR0, 1 << irq);
    write32(GIC_DISTRIBUTOR_BASE + GICD_ISENABLER0, 1 << irq);
    write32(GIC_DISTRIBUTOR_BASE + GICD_CTLR, INTERFACE_ENABLED);

    write32(GIC_CPU_BASE + GICC_PMR, PRIORITY_THRESHOLD);
    write32(GIC_CPU_BASE + GICC_CTLR, INTERFACE_ENABLED);
}

pub unsafe fn finish(ack: u32) {
    write32(GIC_CPU_BASE + GICC_EOIR, ack);
}

unsafe fn write32(address: usize, value: u32) {
    core::ptr::write_volatile(address as *mut u32, value);
}

pub unsafe fn acknowledge() -> u32 {
    read32(GIC_CPU_BASE + GICC_IAR)
}
unsafe fn read32(address: usize) -> u32 {
    core::ptr::read_volatile(address as *const u32)
}
pub(crate) fn irq_id(ack: u32) -> u32 {
    ack & INTERRUPT_ID_MASK
}

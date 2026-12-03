use super::*;
use core::arch::global_asm;

global_asm!(include_str!("isolation_check.S"), options(raw));
extern "C" {
    static process_probe_start: u8;
    static process_probe_end: u8;
}

// Short-descriptor fault status is split between bits [3:0] and bit 10.
const FAULT_STATUS_LOW_MASK: u32 = 0xf;
const FAULT_STATUS_HIGH_BIT: u32 = 1 << 10;
const SECTION_PERMISSION_FAULT: u32 = 0xd;
const DATA_FAULT_WAS_WRITE: u32 = 1 << 11;

// Probe ABI shared with isolation_check.S: sentinel, forbidden address, access kind.
const PROBE_DATA_OFFSET: u32 = 0x10000;
const PROBE_DATA: u32 = memory::PROCESS_BASE + PROBE_DATA_OFFSET;
const PROBE_ADDRESS_OFFSET: u32 = 4;
const PROBE_ACCESS_OFFSET: u32 = 8;
const PROBE_READ: u32 = 0;
const PROBE_WRITE: u32 = 1;
const PROBE_EXECUTE: u32 = 2;
pub(super) const PROBE_STACK_SEPARATION: u32 = 0x100;
const PROBE_EXECUTE_STACK_OFFSET: u32 = 0x200;
const MINIMUM_PREEMPTIONS: u32 = 2;

/// Tests real user-mode execution. Both processes must retain their private
/// sentinel at the same VA, survive multiple timer switches, and exit/fault.
///
/// # Safety
/// Run on the boot core with the scheduler stopped, process memory exclusively
/// available for the test images, and the exception and timer handlers installed.
pub unsafe fn verify_isolation(
    kernel_address: u32,
    mut before_case: impl FnMut(),
    mut log: impl FnMut(&[u8]),
) -> bool {
    let start = core::ptr::addr_of!(process_probe_start);
    let length = core::ptr::addr_of!(process_probe_end) as usize - start as usize;
    let image = core::slice::from_raw_parts(start, length);
    // Baseline, other-process read/write, kernel read, and stack execution.
    for (forbidden, access_kind) in [
        (0, PROBE_READ),
        (memory::process_physical_base(1), PROBE_READ),
        (memory::process_physical_base(1), PROBE_WRITE),
        (kernel_address, PROBE_READ),
        (
            memory::PROCESS_STACK_TOP - PROBE_EXECUTE_STACK_OFFSET,
            PROBE_EXECUTE,
        ),
    ] {
        before_case();
        asm!("cpsid i");
        scheduler::reset_finished_tasks();
        prepare(0, image, forbidden, access_kind);
        prepare(1, image, 0, PROBE_READ);
        if scheduler::spawn_process(0).is_none() || scheduler::spawn_process(1).is_none() {
            return false;
        }
        asm!("cpsie i", "isb");
        scheduler::run_until_finished();
        let outcomes = OUTCOMES;
        let preemptions = PREEMPTIONS;
        log(alloc::format!("gabix isolation address={forbidden:#x} access={access_kind} outcomes={outcomes:?} ticks={preemptions:?}").as_bytes());
        if OUTCOMES[1] != Outcome::Exited(0)
            || preemptions.iter().any(|&ticks| ticks < MINIMUM_PREEMPTIONS)
        {
            return false;
        }
        if forbidden == 0 {
            if OUTCOMES[0] != Outcome::Exited(0) {
                return false;
            }
        } else {
            match OUTCOMES[0] {
                Outcome::Fault {
                    address,
                    status,
                    instruction,
                } if address == forbidden
                    && (status & FAULT_STATUS_LOW_MASK) == SECTION_PERMISSION_FAULT
                    && status & FAULT_STATUS_HIGH_BIT == 0
                    && instruction == (access_kind == PROBE_EXECUTE)
                    && (instruction
                        || (status & DATA_FAULT_WAS_WRITE != 0)
                            == (access_kind == PROBE_WRITE)) => {}
                _ => return false,
            }
        }
    }
    true
}

/// Load a small position-independent flat image into a stopped process.
/// Tables and backing regions are fixed for this first implementation.
/// Loading through the noncacheable user mapping avoids a cached physical alias.
/// Caller must mask IRQs and stop both processes: this changes the current table,
/// clears the whole allocation, then returns to the boot table.
unsafe fn prepare(id: usize, image: &[u8], forbidden_address: u32, access_kind: u32) {
    assert!(image.len() < PROBE_DATA_OFFSET as usize);
    memory::prepare_process_table(id);
    memory::activate_process(Some(id));
    core::ptr::write_bytes(
        memory::PROCESS_BASE as *mut u8,
        0,
        (memory::PROCESS_END - memory::PROCESS_BASE) as usize,
    );
    core::ptr::copy_nonoverlapping(image.as_ptr(), memory::PROCESS_BASE as *mut u8, image.len());
    core::ptr::write_volatile(
        (PROBE_DATA + PROBE_ADDRESS_OFFSET) as *mut u32,
        forbidden_address,
    );
    core::ptr::write_volatile((PROBE_DATA + PROBE_ACCESS_OFFSET) as *mut u32, access_kind);
    memory::synchronize_process_code();
    memory::activate_process(None);
    OUTCOMES[id] = Outcome::Running;
    PREEMPTIONS[id] = 0;
}

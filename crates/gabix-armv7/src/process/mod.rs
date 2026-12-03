//! Bounded first userspace-process implementation: two private address spaces,
//! scheduler-owned kernel stacks, user entry, exit status, and fault termination.
//! Fork/exec/wait and dynamic allocation are separate lifecycle work.
use crate::{memory, task as scheduler};
use core::arch::asm;

pub mod isolation_check;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Outcome {
    Running,
    Exited(u32),
    Fault {
        address: u32,
        status: u32,
        instruction: bool,
    },
}
// Single-core state: callers serialize updates with the scheduler/exception path.
static mut OUTCOMES: [Outcome; memory::PROCESS_COUNT] = [Outcome::Running; memory::PROCESS_COUNT];
static mut PREEMPTIONS: [u32; memory::PROCESS_COUNT] = [0; memory::PROCESS_COUNT];
const CPSR_MODE_MASK: u32 = 0x1f;
const CPSR_USER_MODE: u32 = 0x10;
pub(crate) unsafe fn record_preemption(id: usize) {
    PREEMPTIONS[id] += 1;
}

pub(crate) fn enter_current_process() {
    unsafe {
        let id = scheduler::current_process().expect("process task has identity");
        // Different initial stack positions make missing SP_usr restoration
        // observable even though both processes use the same stack section VA.
        crate::userspace::exec::enter(
            memory::PROCESS_BASE,
            memory::PROCESS_STACK_TOP - id as u32 * isolation_check::PROBE_STACK_SEPARATION,
        );
    }
}

pub(crate) unsafe fn exit_current(status: u32) -> ! {
    let id = scheduler::current_process().expect("process exit has identity");
    crate::fs::release_process(id);
    OUTCOMES[id] = Outcome::Exited(status);
    scheduler::finish_current_process();
}

/// User faults end only that process. Kernel faults keep the diagnostic halt.
///
/// # Safety
/// Call from the abort handler on the faulting core with the exception's saved
/// status and the scheduler state still belonging to the interrupted task.
pub unsafe fn handle_memory_abort(
    address: u32,
    status: u32,
    saved_status: u32,
    instruction: bool,
    report_kernel_fault: impl FnOnce(),
) -> ! {
    if saved_status & CPSR_MODE_MASK == CPSR_USER_MODE {
        if let Some(id) = scheduler::current_process() {
            crate::fs::release_process(id);
            OUTCOMES[id] = Outcome::Fault {
                address,
                status,
                instruction,
            };
            scheduler::finish_current_process();
        } else {
            crate::fs::release_bootstrap();
        }
    }
    report_kernel_fault();
    loop {
        asm!("wfi");
    }
}

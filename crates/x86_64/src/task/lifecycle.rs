//! Process exit, wait, and address-space replacement operations.

use super::scheduler;
use crate::memory::AddressSpace;
use crate::process::{self, Pid};
use x86_64::structures::paging::PhysFrame;

/// Stop scheduling the current task, store its exit status, release its
/// descriptor table and wake a blocked parent. Leaves interrupts disabled;
/// the caller must yield without resuming ordinary work in the exited task.
pub(crate) fn mark_current_zombie(exit_code: i64) {
    let was_enabled = crate::arch::interrupts::are_enabled();
    if was_enabled {
        crate::arch::interrupts::disable();
    }
    let pid = scheduler::mark_current_exited();
    if let Some(parent) = process::record_exit(pid, exit_code) {
        scheduler::wake(parent);
    }
}

/// Reaping returns the saved status. WouldBlock means the parent has already
/// been marked Blocked and must yield; NoChildren leaves its state unchanged.
pub(crate) enum WaitResult {
    Reaped { child_pid: Pid, exit_status: i64 },
    NoChildren,
    WouldBlock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaitTarget {
    Any,
    Specific(Pid),
}

impl WaitTarget {
    fn matches(self, child_pid: Pid) -> bool {
        match self {
            WaitTarget::Any => true,
            WaitTarget::Specific(target_pid) => child_pid == target_pid,
        }
    }
}

/// Reap one matching zombie child or prepare the parent to wait. Scheduler
/// and process locks are acquired separately with interrupts disabled across
/// the operation. Reaping removes the Process but retains the Dead Task and
/// its allocated stacks; address-space reclamation is not implemented here.
pub(crate) fn wait_for_zombie_child(target: WaitTarget) -> WaitResult {
    crate::arch::interrupts::without_interrupts(|| {
        let parent = scheduler::current_pid();
        let matches = |pid| target.matches(pid);
        let zombies = scheduler::zombie_pids();
        if let Some((child_pid, exit_status)) = process::reap_zombie_child(parent, zombies, matches)
        {
            scheduler::retire_zombie(child_pid);
            return WaitResult::Reaped {
                child_pid,
                exit_status,
            };
        }

        if !process::has_child(parent, matches) {
            return WaitResult::NoChildren;
        }

        scheduler::block_current();
        WaitResult::WouldBlock
    })
}

/// Replace the current process's address space and return its PML4 frame.
/// Interrupts stay disabled for the caller's CR3 update and user entry.
pub(crate) fn replace_current_address_space(new_as: AddressSpace, new_name: &str) -> PhysFrame {
    crate::arch::interrupts::disable();
    process::replace_address_space(scheduler::current_pid(), new_as, new_name)
}

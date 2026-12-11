//! Task abstraction: data structures + constructor + context switch.
//!
//! Each Task holds its scheduling state and saved kernel-stack pointer.
//! Its PID selects the Process containing memory, file and parent/child state.
//! `yield_now` serves both voluntary yields and timer-driven preemption.

use crate::arch::context::{fork_trampoline, saved_stack, switch, TaskContext};
use crate::arch::interrupts::IrqMutex;
use crate::frame_allocator;
use crate::memory;
use crate::println;
use crate::process::{self, Pid};
use alloc::boxed::Box;
use alloc::vec::Vec;
use gabix_kernel::memory::FRAME_SIZE;
use x86_64::structures::paging::PageTableFlags;
use x86_64::{PhysAddr, VirtAddr};

/// Size of each task's kernel stack: 64 KB.
const STACK_SIZE: u64 = 64 * 1024;

/// Virtual address where task stacks begin. Each new task gets a 64 KB
/// region at `TASK_STACK_BASE + id * STACK_SIZE`. Picked to be far from
/// the kernel image, the heap (`0x4444_4444_0000`), and the bootloader's
/// physical-memory-offset mapping (`0x18000000000`).
const TASK_STACK_BASE: u64 = 0x5000_0000_0000;

/// Task states for the scheduler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TaskState {
    /// Paused but ready to run, waiting for its turn.
    Ready,
    /// Currently executing on the CPU.
    Running,
    /// Waiting for a wakeup, such as socket data or a child exiting.
    Blocked,
    /// Exited and awaiting wait/reap. The Process stores the exit status.
    /// Reaping removes that Process and changes this task to Dead.
    Zombie,
    /// Reaped and never scheduled. Task storage and stack frames remain allocated.
    Dead,
}

/// Disable interrupts from waiter publication through the context switch,
/// closing the preemption window between marking Blocked and calling `yield_now`.
pub(crate) fn block_and_yield_if(register: impl FnOnce(Pid) -> bool) {
    let was_enabled = x86_64::instructions::interrupts::are_enabled();
    x86_64::instructions::interrupts::disable();
    let should_block = {
        let mut sched = SCHEDULER.lock();
        let current = sched.current;
        let pid = sched.tasks[current].pid;
        if register(pid) {
            sched.tasks[current].state = TaskState::Blocked;
            true
        } else {
            false
        }
    };
    if should_block {
        yield_now();
    }
    if was_enabled {
        x86_64::instructions::interrupts::enable();
    }
}

/// Scan forward, wrapping around the task list, for the next runnable task.
/// Keep the current task if it is the only runnable one.
///
/// Used both for cooperative yields (a task calls this directly) and
/// preemptive yields (the timer interrupt handler calls this on the
/// current task's behalf). Same code path, same `switch`.
///
/// **Re-entrancy safety:** we disable interrupts at the top. The ordinary
/// return path restores their prior state; the no-runnable/blocked-task branch
/// enables interrupts to halt and returns without that restoration.
///
/// Locks the scheduler only long enough to pick the next task and grab
/// raw pointers to the two contexts. The lock is dropped *before* the
/// switch, so we never hold it across a context switch.
pub(crate) fn yield_now() {
    let was_enabled = x86_64::instructions::interrupts::are_enabled();
    if was_enabled {
        x86_64::instructions::interrupts::disable();
    }

    let switch_result: Option<(*mut TaskContext, *const TaskContext, Pid, u64)> = {
        let mut sched = SCHEDULER.lock();
        if sched.tasks.is_empty() {
            None
        } else {
            let old_index = sched.current;
            let mut new_index_opt = None;
            for offset in 1..sched.tasks.len() {
                let candidate = (old_index + offset) % sched.tasks.len();
                if sched.tasks[candidate].state.is_runnable() {
                    new_index_opt = Some(candidate);
                    break;
                }
            }
            match new_index_opt {
                None => {
                    let current_state = sched.tasks[old_index].state;
                    if !current_state.is_runnable() {
                        let any_blocked = sched
                            .tasks
                            .iter()
                            .any(|task| task.state == TaskState::Blocked);
                        if any_blocked {
                            drop(sched);
                            x86_64::instructions::interrupts::enable_and_hlt();
                            return;
                        }
                        println!(
                            "[sched] no runnable tasks (current state={:?}) — done",
                            current_state
                        );
                        drop(sched);
                        #[cfg(target_vendor = "qemu")]
                        {
                            crate::drivers::debug::isa_debug_exit::exit_qemu(
                                crate::drivers::debug::isa_debug_exit::EXIT_SUCCESS,
                            );
                        }
                        #[cfg(not(target_vendor = "qemu"))]
                        {
                            x86_64::instructions::interrupts::disable();
                            loop {
                                x86_64::instructions::hlt();
                            }
                        }
                    }
                    None
                }
                Some(new_index) => {
                    if sched.tasks[old_index].state.is_runnable() {
                        sched.tasks[old_index].state = TaskState::Ready;
                    }
                    sched.tasks[new_index].state = TaskState::Running;
                    sched.current = new_index;
                    let old_ptr = &mut sched.tasks[old_index].context as *mut TaskContext;
                    let new_ptr = &sched.tasks[new_index].context as *const TaskContext;
                    let new_pid = sched.tasks[new_index].pid;
                    let new_entry_rsp = sched.tasks[new_index].entry_stack_top;
                    Some((old_ptr, new_ptr, new_pid, new_entry_rsp))
                }
            }
        }
    };

    if let Some((old_ptr, new_ptr, new_pid, new_entry_rsp)) = switch_result {
        if new_entry_rsp != 0 {
            crate::arch::syscall::set_kernel_rsp(new_entry_rsp);
            crate::arch::gdt::set_rsp0(new_entry_rsp);
        }

        let new_as_frame = process::pml4_frame(new_pid);
        if x86_64::registers::control::Cr3::read().0 != new_as_frame {
            unsafe {
                x86_64::registers::control::Cr3::write(
                    new_as_frame,
                    x86_64::registers::control::Cr3Flags::empty(),
                );
            }
        }

        unsafe {
            switch(old_ptr, new_ptr);
        }
    }

    if was_enabled {
        x86_64::instructions::interrupts::enable();
    }
}

/// A schedulable task — the scheduler-side view of a paused register frame.
struct Task {
    pid: Pid,
    state: TaskState,
    context: TaskContext,
    /// Kernel-thread entry function invoked by `trampoline`. `None` for the
    /// already-running boot task and for fork children (`fork_trampoline`).
    entry_fn: Option<unsafe extern "C" fn()>,
    /// Top of this task's ring-3 entry stack (0 for kernel threads).
    entry_stack_top: u64,
}

impl TaskState {
    fn is_runnable(self) -> bool {
        matches!(self, Self::Ready | Self::Running)
    }
}

/// Spawn a new kernel task. Allocates a `Process` (with the current
/// task as parent) and the matching `Task`, then returns the new pid.
pub(crate) fn spawn(name: &str, entry_fn: unsafe extern "C" fn()) -> Pid {
    let pid = process::allocate_kernel_task(name, current_pid());
    let task = Box::new(Task::new(pid, entry_fn));
    let mut sched = SCHEDULER.lock();
    sched.tasks.push(task);
    println!(
        "[sched] spawned \"{}\" (pid={}), {} tasks total",
        name,
        pid,
        sched.tasks.len()
    );
    pid
}

/// Round-robin scheduler storage.
struct Scheduler {
    #[expect(
        clippy::vec_box,
        reason = "assembly switches via raw pointers into the boxed task contexts"
    )]
    tasks: Vec<Box<Task>>,
    current: usize,
}

impl Task {
    /// Allocate a 64 KiB kernel stack and populate a synthetic `switch` frame
    /// pointing at `trampoline`.
    fn new(pid: Pid, entry_fn: unsafe extern "C" fn()) -> Self {
        let stack_top = TASK_STACK_BASE + (pid.as_u64() + 1) * STACK_SIZE;
        let stack_bottom = stack_top - STACK_SIZE;
        let frames_allocated = map_stack_pages(
            stack_bottom,
            stack_top,
            |virt, phys| unsafe {
                memory::map_to(
                    virt,
                    phys,
                    PageTableFlags::PRESENT | PageTableFlags::WRITABLE,
                )
                .expect("map_to failed while allocating task stack");
            },
            "out of frames while allocating task stack",
        );

        let init_rsp = stack_top - saved_stack::SWITCH_BYTES - saved_stack::RUST_ENTRY_GAP_BYTES;
        unsafe {
            write_switch_frame(init_rsp as *mut u64, [0; 6], trampoline as *const () as u64);
        }

        println!(
            "[task] created pid={} stack=0x{:x}-0x{:x} ({} frames), context.rsp=0x{:x}, entry_fn=0x{:x}",
            pid,
            stack_bottom,
            stack_top,
            frames_allocated,
            init_rsp,
            entry_fn as usize
        );

        Task {
            pid,
            state: TaskState::Ready,
            context: TaskContext { rsp: init_rsp },
            entry_fn: Some(entry_fn),
            entry_stack_top: 0,
        }
    }
}

static SCHEDULER: IrqMutex<Scheduler> = IrqMutex::new(Scheduler::new());

/// First entry for newly spawned kernel tasks. Read `entry_fn` while interrupts
/// are disabled, release the scheduler lock, enable interrupts and call it.
unsafe extern "C" fn trampoline() {
    let entry_fn = {
        let sched = SCHEDULER.lock();
        sched.tasks[sched.current]
            .entry_fn
            .expect("trampoline entered without an entry_fn")
    };
    x86_64::instructions::interrupts::enable();
    entry_fn();
    panic!("task entry_fn returned");
}

impl Scheduler {
    const fn new() -> Self {
        Scheduler {
            tasks: Vec::new(),
            current: 0,
        }
    }
}

/// Register the currently-running code as the "main" task and add it to
/// the scheduler. Must be called once, from main, before any `yield_now()`.
pub(crate) fn init_main() {
    process::init();
    let mut sched = SCHEDULER.lock();
    sched.tasks.push(Box::new(Task {
        pid: Pid::ZERO,
        state: TaskState::Running,
        context: TaskContext { rsp: 0 },
        entry_fn: None,
        entry_stack_top: crate::arch::syscall::SYSCALL_STACK_TOP,
    }));
    sched.current = 0;
    println!("[sched] main task registered (pid={})", Pid::ZERO);
}

/// Snapshot copied by `sys_fork` from `arch::syscall`'s global storage.
pub(crate) struct SavedCalleeSaves {
    pub(crate) rbx: u64,
    pub(crate) rbp: u64,
    pub(crate) r12: u64,
    pub(crate) r13: u64,
    pub(crate) r14: u64,
    pub(crate) r15: u64,
    pub(crate) user_rip: u64,
    pub(crate) user_rsp: u64,
    pub(crate) user_rflags: u64,
}

/// Spawn a fork-child task with its own address space, kernel stack, and entry stack.
pub(crate) fn spawn_fork_child(parent_pid: Pid, saved_callee_saves: SavedCalleeSaves) -> Pid {
    let was_enabled = x86_64::instructions::interrupts::are_enabled();
    if was_enabled {
        x86_64::instructions::interrupts::disable();
    }

    let pid = process::allocate_fork_child(parent_pid);
    let id = pid.as_u64();
    let stack_top = TASK_STACK_BASE + (id + 1) * STACK_SIZE;
    let stack_bottom = stack_top - STACK_SIZE;

    let current_as = memory::AddressSpace::from_current();
    let frames_allocated = map_stack_pages(
        stack_bottom,
        stack_top,
        |virt, phys| unsafe {
            current_as
                .map_to(
                    virt,
                    phys,
                    PageTableFlags::PRESENT | PageTableFlags::WRITABLE,
                )
                .expect("map_to failed while allocating fork-child stack");
        },
        "out of frames while allocating fork-child stack",
    );

    let child_entry_stack_bottom = crate::arch::syscall::SYSCALL_STACK_BOTTOM
        + (id + 1) * crate::arch::syscall::SYSCALL_STACK_SIZE;
    let child_entry_stack_top =
        child_entry_stack_bottom + crate::arch::syscall::SYSCALL_STACK_SIZE;
    map_stack_pages(
        child_entry_stack_bottom,
        child_entry_stack_top,
        |virt, phys| unsafe {
            current_as
                .map_to(
                    virt,
                    phys,
                    PageTableFlags::PRESENT | PageTableFlags::WRITABLE,
                )
                .expect("map_to failed while allocating child syscall stack");
        },
        "out of frames while allocating child syscall stack",
    );

    let init_rsp = stack_top - saved_stack::SWITCH_BYTES;
    let base_ptr = init_rsp as *mut u64;
    unsafe {
        write_switch_frame(
            base_ptr,
            [
                saved_callee_saves.r15,
                saved_callee_saves.r14,
                saved_callee_saves.r13,
                saved_callee_saves.r12,
                saved_callee_saves.rbp,
                saved_callee_saves.rbx,
            ],
            fork_trampoline as *const () as u64,
        );
        // Extra user-state slots below init_rsp read by fork_trampoline after ret.
        core::ptr::write_volatile(
            base_ptr.sub(saved_stack::USER_RIP_BELOW_FRAME),
            saved_callee_saves.user_rip,
        );
        core::ptr::write_volatile(
            base_ptr.sub(saved_stack::USER_FLAGS_BELOW_FRAME),
            saved_callee_saves.user_rflags,
        );
        core::ptr::write_volatile(
            base_ptr.sub(saved_stack::USER_RSP_BELOW_FRAME),
            saved_callee_saves.user_rsp,
        );
    }

    let mut address_space = crate::memory::AddressSpace::new();
    address_space.deep_clone_from_current();
    process::finish_fork(parent_pid, pid, address_space);

    let task = Task {
        pid,
        state: TaskState::Ready,
        context: TaskContext { rsp: init_rsp },
        entry_fn: None,
        entry_stack_top: child_entry_stack_top,
    };

    {
        let mut sched = SCHEDULER.lock();
        sched.tasks.push(Box::new(task));
        println!(
            "[sched] spawned fork-child pid={} (parent={}), stack=0x{:x}-0x{:x} ({} frames), context.rsp=0x{:x}",
            pid, parent_pid, stack_bottom, stack_top, frames_allocated, init_rsp,
        );
    }

    if was_enabled {
        x86_64::instructions::interrupts::enable();
    }

    pid
}

fn map_stack_pages(
    bottom: u64,
    top: u64,
    mut map: impl FnMut(VirtAddr, PhysAddr),
    oom_message: &str,
) -> usize {
    let mut frames_allocated = 0;
    let mut virt = bottom;
    while virt < top {
        let frame_number = frame_allocator::allocate().expect(oom_message);
        map(VirtAddr::new(virt), PhysAddr::new(frame_number * FRAME_SIZE));
        frames_allocated += 1;
        virt += FRAME_SIZE;
    }
    frames_allocated
}

/// Populate the seven-slot `switch` frame: `[r15, r14, r13, r12, rbp, rbx]` and return address.
unsafe fn write_switch_frame(base_ptr: *mut u64, regs: [u64; 6], return_addr: u64) {
    let slots = [
        saved_stack::R15,
        saved_stack::R14,
        saved_stack::R13,
        saved_stack::R12,
        saved_stack::RBP,
        saved_stack::RBX,
    ];
    for (slot, value) in slots.into_iter().zip(regs) {
        core::ptr::write_volatile(base_ptr.add(slot), value);
    }
    core::ptr::write_volatile(base_ptr.add(saved_stack::RETURN_ADDRESS), return_addr);
}

/// Read the current PID under SCHEDULER, release that lock, then run `f`
/// with its Process's descriptor table under PROCESS_TABLE. Interrupts stay
/// disabled across both lookups and the closure.
pub(crate) fn with_current_fd_table<F, R>(f: F) -> R
where
    F: FnOnce(&mut crate::fs::FdTable) -> R,
{
    x86_64::instructions::interrupts::without_interrupts(|| {
        process::with_fd_table(current_pid(), f)
    })
}

/// Return the currently-running task's ID.
pub(crate) fn current_pid() -> Pid {
    let sched = SCHEDULER.lock();
    sched.tasks[sched.current].pid
}

/// Mark the current task Blocked. Execution continues until the caller yields.
pub(crate) fn block_current() {
    let mut sched = SCHEDULER.lock();
    let current = sched.current;
    sched.tasks[current].state = TaskState::Blocked;
}

/// Change a matching Blocked task to Ready.
pub(crate) fn wake(pid: Pid) {
    if let Some(task) = SCHEDULER
        .lock()
        .tasks
        .iter_mut()
        .find(|task| task.pid == pid)
    {
        if task.state == TaskState::Blocked {
            task.state = TaskState::Ready;
        }
    }
}

/// Set the matching task to Blocked, regardless of its previous state.
pub(crate) fn block(pid: Pid) {
    if let Some(task) = SCHEDULER
        .lock()
        .tasks
        .iter_mut()
        .find(|task| task.pid == pid)
    {
        task.state = TaskState::Blocked;
    }
}

/// Mark the current task as exited and return its PID.
pub(super) fn mark_current_exited() -> Pid {
    let mut scheduler = SCHEDULER.lock();
    let current = scheduler.current;
    scheduler.tasks[current].state = TaskState::Zombie;
    scheduler.tasks[current].pid
}

pub(super) fn zombie_pids() -> Vec<Pid> {
    SCHEDULER
        .lock()
        .tasks
        .iter()
        .filter(|task| task.state == TaskState::Zombie)
        .map(|task| task.pid)
        .collect()
}

pub(super) fn retire_zombie(pid: Pid) {
    SCHEDULER
        .lock()
        .tasks
        .iter_mut()
        .find(|task| task.pid == pid)
        .expect("retire_zombie: child task disappeared")
        .state = TaskState::Dead;
}

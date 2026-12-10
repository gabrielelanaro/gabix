//! Single-core kernel tasks with explicit yields and timer preemption.
//! Scheduler mutations and context switches run with IRQs masked.
use context::{switch, TaskContext, SAVED_REGISTER_WORDS, SAVED_RETURN_ADDRESS_WORD};
use core::arch::asm;
use core::sync::atomic::{AtomicUsize, Ordering};

mod context;
pub mod boot_checks;

const MAX_TASKS: usize = 4;
// Slot indices are 0..MAX_TASKS; this value identifies the dispatcher.
const NO_CURRENT_TASK: usize = MAX_TASKS;
const STACK_SIZE: usize = 16 * 1024;
const CPSR_IRQ_MASK: u32 = 1 << 7; // I bit: one disables IRQ exceptions.

#[derive(Clone, Copy)]
enum TaskState {
    Empty,
    Ready {
        entry: fn(),
        process: Option<usize>,
    },
    Running {
        entry: fn(),
        process: Option<usize>,
    },
    Finished,
}

#[derive(Clone, Copy)]
struct Task {
    context: TaskContext,
    state: TaskState,
}
impl Task {
    const EMPTY: Self = Self {
        context: TaskContext::empty(),
        state: TaskState::Empty,
    };
}
#[repr(C, align(8))]
struct TaskStack([u8; STACK_SIZE]);
// Fixed storage lives for the entire kernel run; reset only frees task slots.
static mut STACKS: [TaskStack; MAX_TASKS] = [const { TaskStack([0; STACK_SIZE]) }; MAX_TASKS];
static mut TASKS: [Task; MAX_TASKS] = [Task::EMPTY; MAX_TASKS];
static mut DISPATCHER: TaskContext = TaskContext::empty();
static mut CURRENT_TASK: usize = NO_CURRENT_TASK;

// A switched-out task resumes with IRQs masked, then restores its own prior
// IRQ setting. The dispatcher always runs masked; new tasks inherit this setting.
static mut TASK_IRQS_ENABLED: bool = false;
static PREEMPTIONS: AtomicUsize = AtomicUsize::new(0);

/// Attach a prepared process identity to a new kernel task while IRQs are masked.
/// Safety: id must identify a prepared process table, and the same process must
/// not already have another task. Neither requirement is checked here.
pub(crate) unsafe fn spawn_process(id: usize) -> Option<usize> {
    spawn(crate::process::enter_current_process, Some(id))
}

/// Register a task with a private stack. Finished slots are reused only by reset.
/// Safety: single core, outside a running scheduler. IRQs are masked here.
unsafe fn spawn(entry: fn(), process: Option<usize>) -> Option<usize> {
    let were_enabled = mask_irqs();
    if CURRENT_TASK != NO_CURRENT_TASK {
        restore_irqs(were_enabled);
        return None;
    }
    for id in 0..MAX_TASKS {
        let task = core::ptr::addr_of_mut!(TASKS).cast::<Task>().add(id);
        if !matches!((*task).state, TaskState::Empty) {
            continue;
        }
        let stack = core::ptr::addr_of_mut!(STACKS).cast::<TaskStack>().add(id);
        let top = stack.cast::<u8>().add(STACK_SIZE).cast::<u32>();
        let saved = top.sub(SAVED_REGISTER_WORDS);
        for word in 0..SAVED_REGISTER_WORDS {
            saved.add(word).write(0);
        }
        // Build the frame that context::switch will pop. Its saved lr starts
        // a fresh task at task_entry; later switches resume a suspended call.
        // Popping all nine words restores the eight-byte-aligned stack top.
        saved
            .add(SAVED_RETURN_ADDRESS_WORD)
            .write(task_entry as *const () as u32);
        (*task).context.sp = saved as u32;
        (*task).state = TaskState::Ready { entry, process };
        restore_irqs(were_enabled);
        return Some(id);
    }
    restore_irqs(were_enabled);
    None
}

/// Run ready tasks in slot order until a full scan finds none.
/// A yielding task becomes Ready and is selected on a later scan; there is no
/// blocked/sleeping state. If one task never yields and IRQs are disabled, this
/// call cannot regain control. New tasks inherit the caller's IRQ setting.
/// Safety: single core, initialized mapping tables, no nested scheduler run.
pub(crate) unsafe fn run_until_finished() {
    let were_enabled = mask_irqs();
    assert!(CURRENT_TASK == NO_CURRENT_TASK);
    TASK_IRQS_ENABLED = were_enabled;
    loop {
        let mut ran_task = false;
        for id in 0..MAX_TASKS {
            let task = core::ptr::addr_of_mut!(TASKS).cast::<Task>().add(id);
            let TaskState::Ready { entry, process } = (*task).state else {
                continue;
            };
            ran_task = true;
            CURRENT_TASK = id;
            (*task).state = TaskState::Running { entry, process };
            // Switch address spaces before stacks. Kernel code and every kernel
            // stack have identical mappings in each process table.
            crate::memory::activate_process(process);
            // Keep raw pointers, not live mutable Rust references, across a switch.
            switch(
                core::ptr::addr_of_mut!(DISPATCHER),
                core::ptr::addr_of!((*task).context),
            );
            // The task yielded or finished. We are back on the dispatcher stack
            // with IRQs masked, but still using that task's address space.
            CURRENT_TASK = NO_CURRENT_TASK;
            crate::memory::activate_process(None);
        }
        if !ran_task {
            restore_irqs(were_enabled);
            return;
        }
    }
}

/// # Safety
/// Call after acknowledging the timer, with the IRQ frame on this task's
/// SVC stack. yield_now saves the handler's call chain on that same stack.
/// Returning here later lets the assembly wrapper restore the interrupted code.
pub unsafe fn preempt_on_timer() {
    if CURRENT_TASK < MAX_TASKS {
        PREEMPTIONS.fetch_add(1, Ordering::Relaxed);
        if let Some(id) = current_process() {
            crate::process::record_preemption(id);
        }
        yield_now();
    }
}

/// Save this task's call stack and mark it ready for another turn.
/// The suspended call keeps its own previous IRQ setting on its kernel stack.
/// Timer callers resume inside the IRQ handler; its epilogue restores user state.
fn yield_now() {
    unsafe {
        let were_enabled = mask_irqs();
        assert!(CURRENT_TASK < MAX_TASKS);
        let task = core::ptr::addr_of_mut!(TASKS)
            .cast::<Task>()
            .add(CURRENT_TASK);
        let TaskState::Running { entry, process } = (*task).state else {
            unreachable!("yielding task is not running");
        };
        (*task).state = TaskState::Ready { entry, process };
        switch(
            core::ptr::addr_of_mut!((*task).context),
            core::ptr::addr_of!(DISPATCHER),
        );
        // Execution resumes here when the dispatcher selects this task again.
        restore_irqs(were_enabled);
    }
}

extern "C" fn task_entry() -> ! {
    unsafe {
        let task = core::ptr::addr_of_mut!(TASKS)
            .cast::<Task>()
            .add(CURRENT_TASK);
        let TaskState::Running { entry, .. } = (*task).state else {
            unreachable!("started task is not running");
        };
        restore_irqs(TASK_IRQS_ENABLED);
        entry();
        mask_irqs();
        (*task).state = TaskState::Finished;
        switch(
            core::ptr::addr_of_mut!((*task).context),
            core::ptr::addr_of!(DISPATCHER),
        );
        unreachable!("finished tasks are never resumed");
    }
}

/// Reuse task slots only after every task is Empty or Finished.
/// Stack bytes remain in static storage; future spawn() writes a fresh frame.
/// Safety: single core, outside the dispatcher and all task execution.
pub(crate) unsafe fn reset_finished_tasks() {
    let enabled = mask_irqs();
    assert!(CURRENT_TASK == NO_CURRENT_TASK);
    let tasks = TASKS;
    assert!(tasks
        .iter()
        .all(|task| matches!(task.state, TaskState::Empty | TaskState::Finished)));
    TASKS = [Task::EMPTY; MAX_TASKS];
    restore_irqs(enabled);
}

/// Exit/fault abandons the current kernel call chain by returning to DISPATCHER.
/// Finished tasks are skipped. Their static stacks can be reused after reset;
/// this does not run destructors for locals on the abandoned call chain.
/// Safety: called from the current process on its SVC stack, on the single core.
pub(crate) unsafe fn finish_current_process() -> ! {
    mask_irqs();
    assert!(current_process().is_some());
    let task = core::ptr::addr_of_mut!(TASKS)
        .cast::<Task>()
        .add(CURRENT_TASK);
    (*task).state = TaskState::Finished;
    switch(
        core::ptr::addr_of_mut!((*task).context),
        core::ptr::addr_of!(DISPATCHER),
    );
    unreachable!("finished process resumed");
}

/// Disable IRQ delivery and return whether it was enabled before this call.
unsafe fn mask_irqs() -> bool {
    let status: u32;
    asm!("mrs {status}, cpsr", "cpsid i", status = out(reg) status);
    status & CPSR_IRQ_MASK == 0
}

// Caller must still have IRQs masked. A false argument leaves that state alone.
unsafe fn restore_irqs(were_enabled: bool) {
    if were_enabled {
        asm!("cpsie i", "isb");
    }
}

/// The current process identity comes from scheduler-owned state, never userspace.
pub(crate) unsafe fn current_process() -> Option<usize> {
    if CURRENT_TASK < MAX_TASKS {
        match TASKS[CURRENT_TASK].state {
            TaskState::Ready { process, .. } | TaskState::Running { process, .. } => process,
            TaskState::Empty | TaskState::Finished => None,
        }
    } else {
        None
    }
}

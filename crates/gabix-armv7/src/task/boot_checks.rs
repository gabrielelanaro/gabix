use super::*;

static mut TRACE: [u32; 6] = [0; 6];
static mut TRACE_LEN: usize = 0;
fn record(value: u32) {
    unsafe {
        TRACE[TRACE_LEN] = value;
        TRACE_LEN += 1;
    }
}
fn first_task() {
    let mut local = 10;
    for _ in 0..3 {
        record(local);
        local += 1;
        yield_now();
    }
}
fn second_task() {
    let mut local = 20;
    for _ in 0..2 {
        record(local);
        local += 1;
        yield_now();
    }
    record(local);
}

/// Boot-time behavioral check: independent local counters, round-robin yields,
/// task return, and a second scheduler run after every task has finished.
pub unsafe fn task_resumes() -> bool {
    TASKS = [Task::EMPTY; MAX_TASKS];
    CURRENT_TASK = NO_CURRENT_TASK;
    TRACE_LEN = 0;
    if spawn(first_task) != Some(0) || spawn(second_task) != Some(1) {
        return false;
    }
    run_until_finished();
    run_until_finished();
    TRACE_LEN == 6
        && TRACE == [10, 20, 11, 21, 12, 22]
        && TASKS[0].state == TaskState::Finished
        && TASKS[1].state == TaskState::Finished
}

// Each task waits for progress from the other task. Neither task yields.
// With preemption broken, the first task waits forever and the test times out.
const PREEMPTION_PROBE_ROUNDS: usize = 8;
static PROGRESS: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
fn wait_for_other_task(id: usize) {
    for round in 1..=PREEMPTION_PROBE_ROUNDS {
        PROGRESS[id].store(round, Ordering::SeqCst);
        while PROGRESS[1 - id].load(Ordering::SeqCst) < round {
            core::hint::spin_loop();
        }
    }
}
fn first_busy_task() {
    wait_for_other_task(0);
}
fn second_busy_task() {
    wait_for_other_task(1);
}

/// Requires an initialized timer and enabled IRQs. Call outside the scheduler.
/// Repeated handshakes prove both non-yielding tasks resume across timer IRQs.
pub unsafe fn timer_preempts_tasks() -> bool {
    TASKS = [Task::EMPTY; MAX_TASKS];
    PROGRESS[0].store(0, Ordering::SeqCst);
    PROGRESS[1].store(0, Ordering::SeqCst);
    PREEMPTIONS.store(0, Ordering::SeqCst);
    if spawn(first_busy_task) != Some(0) || spawn(second_busy_task) != Some(1) {
        return false;
    }
    run_until_finished();
    PROGRESS[0].load(Ordering::SeqCst) == PREEMPTION_PROBE_ROUNDS
        && PROGRESS[1].load(Ordering::SeqCst) == PREEMPTION_PROBE_ROUNDS
        && PREEMPTIONS.load(Ordering::SeqCst) >= PREEMPTION_PROBE_ROUNDS
        && TASKS[0].state == TaskState::Finished
        && TASKS[1].state == TaskState::Finished
}

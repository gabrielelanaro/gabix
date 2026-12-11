//! Scheduling and process-lifecycle facade.

pub(crate) use lifecycle::{
    mark_current_zombie, replace_current_address_space, wait_for_zombie_child, WaitResult,
    WaitTarget,
};
pub(crate) use scheduler::{
    block, block_and_yield_if, block_current, current_pid, init_main, spawn, spawn_fork_child,
    wake, with_current_fd_table, yield_now, SavedCalleeSaves,
};

mod lifecycle;
mod scheduler;

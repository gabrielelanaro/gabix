//! Scheduling and process-lifecycle facade.

mod lifecycle;
mod scheduler;

pub(crate) use lifecycle::{
    mark_current_zombie, replace_current_address_space, wait_for_zombie_child, WaitResult,
    WaitTarget,
};
pub(crate) use scheduler::{
    block, block_current, block_current_if, current_pid, init_main, spawn, spawn_fork_child, wake,
    with_current_fd_table, yield_now, SavedCalleeSaves,
};

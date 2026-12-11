pub(crate) mod managed_execution;
pub(crate) mod uart_upload;
pub(super) const MAX_USER_ELF_SIZE: u32 = 512 * 1024;
pub(super) const USER_EXECUTION_DEADMAN_SECONDS: u32 = 10;

/// Enter the newly copied foreground ELF using the bootstrap page table.
pub(super) unsafe fn enter(entry: u32) -> ! {
    use gabix_armv7::{memory, userspace::exec as user};
    memory::allow_user_section(user::USER_STACK_TOP - 1);
    // Finish copying code to the non-cacheable user alias before executing it.
    memory::invalidate_instruction_cache();
    user::enter(entry, user::USER_STACK_TOP)
}

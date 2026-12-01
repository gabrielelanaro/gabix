#[cfg(feature = "pi-sd-transfer")]
pub(crate) mod managed_execution;
pub(crate) mod uart_upload;
pub(super) const MAX_USER_ELF_SIZE: u32 = 512 * 1024;
pub(super) const USER_EXECUTION_DEADMAN_SECONDS: u32 = 10;

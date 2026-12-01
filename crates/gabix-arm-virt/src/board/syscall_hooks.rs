use gabix_armv7::{semihosting, userspace::syscall};

unsafe fn exit_user(_: &mut syscall::UserFrame) -> u32 {
    semihosting::exit_qemu()
}

pub(super) const HOOKS: syscall::SyscallHooks = syscall::SyscallHooks {
    reset: semihosting::exit_qemu,
    exit: exit_user,
    extension: None,
};

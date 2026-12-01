//! System call number dispatch.

mod file;
mod process;
mod socket;
mod time;
mod user;

use gabix_kernel::syscall::{SYS_READ, SYS_WRITE, SYS_OPEN, SYS_CLOSE, SYS_GETPID, SYS_SOCKET, SYS_ACCEPT, SYS_BIND, SYS_LISTEN, SYS_EXIT, SYS_REBOOT};

const SYS_POLL: u32 = 7;
const SYS_CONNECT: u32 = 42;
const SYS_SENDTO: u32 = 44;
const SYS_RECVFROM: u32 = 45;
const SYS_FORK: u32 = 57;
const SYS_EXECVE: u32 = 59;
const SYS_WAIT4: u32 = 61;
const SYS_CLOCK_GETTIME: u32 = 228;
const SYS_NET_CONFIGURE: u32 = 904;

/// Route the register arguments prepared by arch/x86_64/syscall.rs. Each handler
/// validates its own user pointers and supported arguments; this dispatcher only
/// selects the operation. Open/exec/accept/wait implement the argument subsets
/// visible below. Reboot currently ignores arguments and performs no privilege
/// check here. Unknown numbers return the project's generic u64::MAX error.
pub(crate) extern "C" fn dispatch(
    num: u64,
    arg1: u64,
    arg2: u64,
    arg3: u64,
    arg4: u64,
    arg5: u64,
    arg6: u64,
) -> u64 {
    let Ok(number) = u32::try_from(num) else { return u64::MAX };
    match number {
        SYS_READ => file::read(arg1, arg2, arg3),
        SYS_WRITE => file::write(arg1, arg2, arg3),
        SYS_OPEN => file::open(arg1),
        SYS_CLOSE => file::close(arg1),
        SYS_POLL => socket::poll(arg1, arg2, arg3),
        SYS_GETPID => process::getpid(),
        SYS_FORK => process::fork(),
        SYS_EXECVE => process::exec_elf(arg1),
        SYS_EXIT => process::exit(arg1),
        SYS_REBOOT => crate::drivers::reset::i8042::reboot(),
        SYS_WAIT4 => process::wait(arg1, arg2),
        SYS_SOCKET => socket::socket(arg1, arg2, arg3),
        SYS_CONNECT => socket::connect(arg1, arg2, arg3),
        SYS_BIND => socket::bind(arg1, arg2, arg3),
        SYS_SENDTO => socket::sendto(arg1, arg2, arg3, arg4, arg5, arg6),
        SYS_RECVFROM => socket::recvfrom(arg1, arg2, arg3, arg4, arg5, arg6),
        SYS_NET_CONFIGURE => socket::net_configure(arg1, arg2),
        SYS_LISTEN => socket::listen(arg1, arg2),
        SYS_ACCEPT => socket::accept(arg1),
        SYS_CLOCK_GETTIME => time::clock_gettime(arg1, arg2),
        _ => u64::MAX,
    }
}

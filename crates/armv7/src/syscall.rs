use core::arch::asm;
use gabix_kernel::BootConsole;

const SYS_WRITE: u32 = 1;
const SYS_GETPID: u32 = 39;
const SYS_EXIT: u32 = 60;
const SYS_REBOOT: u32 = 169;

const SYSCALL_NUMBER_REGISTER: usize = 7;
const RESULT_REGISTER: usize = 0;
const SAVED_GENERAL_REGISTERS: usize = 13;
const SYSCALL_ERROR: u32 = u32::MAX;
const STDOUT_FD: u32 = 1;
const MAX_WRITE_BYTES: u32 = 4096;

/// Matches boot.S .Lsvc: r0 through r12, followed by LR_svc.
/// r7 selects the call; r0-r3 carry arguments; the saved r0 becomes the result.
/// The saved processor status remains in SPSR_svc, outside this frame.
#[repr(C)]
pub struct UserFrame {
    registers: [u32; SAVED_GENERAL_REGISTERS],
    return_address: u32,
}

impl UserFrame {
    pub fn number(&self) -> u32 {
        self.registers[SYSCALL_NUMBER_REGISTER]
    }

    pub fn argument(&self, index: usize) -> u32 {
        self.registers[index]
    }

    /// The SVC epilogue resumes the kernel trampoline with IRQ/FIQ enabled.
    /// Safety: address must identify executable code entered in Supervisor mode.
    pub unsafe fn resume_in_supervisor(&mut self, address: u32) {
        self.return_address = address;
        const SUPERVISOR_RETURN_STATUS: u32 = 0x13;
        asm!("msr spsr_cxsf, {status}", status = in(reg) SUPERVISOR_RETURN_STATUS);
    }
}

pub struct SyscallHooks {
    pub reset: fn() -> !,
    pub exit: unsafe fn(&mut UserFrame) -> u32,
    pub extension: Option<unsafe fn(&UserFrame) -> Option<u32>>,
}

/// Dispatch Gabix's small ARM ABI (its numbers are defined above).
/// Fixed scheduled processes can exit/getpid but cannot reboot the machine.
/// Bootstrap user programs use the platform-specific exit/reboot path.
/// Safety: frame must be the live SVC frame, with valid current-process state.
pub unsafe fn dispatch(frame: &mut UserFrame, console: &mut impl BootConsole, hooks: &SyscallHooks) {
    if let Some(id) = crate::scheduler::current_process() {
        match frame.registers[SYSCALL_NUMBER_REGISTER] {
            SYS_EXIT => crate::process::exit_current(frame.registers[0]),
            SYS_GETPID => {
                frame.registers[RESULT_REGISTER] = id as u32 + 1;
                return;
            }
            SYS_REBOOT => {
                frame.registers[RESULT_REGISTER] = SYSCALL_ERROR;
                return;
            }
            _ => {}
        }
    }
    if let Some(value) = hooks.extension.and_then(|dispatch| dispatch(frame)) {
        frame.registers[RESULT_REGISTER] = value;
        return;
    }
    let result = match frame.number() {
        SYS_WRITE => write(console, frame.registers[0], frame.registers[1], frame.registers[2]),
        SYS_EXIT => (hooks.exit)(frame),
        SYS_REBOOT => (hooks.reset)(),
        _ => SYSCALL_ERROR,
    };
    frame.registers[RESULT_REGISTER] = result;
}

// Synchronous UART output. Arithmetic checks constrain the address interval;
// they do not inspect page-table permissions or catch a fault during the read.
unsafe fn write(console: &mut impl BootConsole, fd: u32, address: u32, len: u32) -> u32 {
    if crate::scheduler::current_process().is_some()
        && !crate::memory::process_range_is_valid(address, len)
    {
        return SYSCALL_ERROR;
    }
    let end = address.saturating_add(len);
    if fd != STDOUT_FD
        || len > MAX_WRITE_BYTES
        || address < crate::memory::PROCESS_BASE
        || end > crate::memory::PROCESS_END
    {
        return SYSCALL_ERROR;
    }

    for offset in 0..len {
        let byte = core::ptr::read_volatile((address + offset) as *const u8);
        console.write_byte(byte);
    }
    len
}

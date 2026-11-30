use core::arch::asm;
use gabix_kernel::BootConsole;

const SYS_READ: u32 = 0;
const SYS_WRITE: u32 = 1;
const SYS_OPEN: u32 = 2;
const SYS_CLOSE: u32 = 3;
const SYS_GETPID: u32 = 39;
const SYS_EXIT: u32 = 60;
const SYS_REBOOT: u32 = 169;

const SYSCALL_NUMBER_REGISTER: usize = 7;
const RESULT_REGISTER: usize = 0;
const SAVED_GENERAL_REGISTERS: usize = 13;
const SYSCALL_ERROR: u32 = u32::MAX;
const STDOUT_FD: u32 = 1;
const MAX_WRITE_BYTES: u32 = 4096;
const MAX_PATH_BYTES: usize = 256;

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

/// Dispatch Gabix's shared ARM syscall ABI.
/// Fixed scheduled processes can exit/getpid but cannot reboot the machine.
/// Bootstrap user programs use the platform-specific exit/reboot path.
/// Safety: frame must be the live SVC frame, with valid current-process state.
pub unsafe fn dispatch(
    frame: &mut UserFrame,
    console: &mut impl BootConsole,
    hooks: &SyscallHooks,
) {
    if let Some(id) = crate::scheduler::current_process() {
        match frame.number() {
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
        SYS_READ => read_file(frame.registers[0], frame.registers[1], frame.registers[2]),
        SYS_WRITE => write(
            console,
            frame.registers[0],
            frame.registers[1],
            frame.registers[2],
        ),
        SYS_OPEN => open_file(frame.registers[0]),
        SYS_CLOSE => close_file(frame.registers[0]),
        SYS_EXIT => {
            crate::fs::release_bootstrap();
            (hooks.exit)(frame)
        }
        SYS_REBOOT => (hooks.reset)(),
        _ => SYSCALL_ERROR,
    };
    frame.registers[RESULT_REGISTER] = result;
}

// fd 1 is synchronous UART output; other descriptors use the VFS cache.
unsafe fn write(console: &mut impl BootConsole, fd: u32, address: u32, len: u32) -> u32 {
    if fd == STDOUT_FD {
        if len > MAX_WRITE_BYTES || !user_buffer_is_valid(address, len) {
            return SYSCALL_ERROR;
        }
        for offset in 0..len {
            let byte = core::ptr::read_volatile((address + offset) as *const u8);
            console.write_byte(byte);
        }
        return len;
    }
    let Some(file) = crate::fs::get(fd) else {
        return SYSCALL_ERROR;
    };
    if len == 0 {
        return 0;
    }
    if !user_buffer_is_valid(address, len) {
        return SYSCALL_ERROR;
    }
    let bytes = core::slice::from_raw_parts(address as *const u8, len as usize);
    file.write(bytes)
        .and_then(|count| u32::try_from(count).ok())
        .unwrap_or(SYSCALL_ERROR)
}

unsafe fn read_file(fd: u32, address: u32, len: u32) -> u32 {
    let Some(file) = crate::fs::get(fd) else {
        return SYSCALL_ERROR;
    };
    if len == 0 {
        return 0;
    }
    if !user_buffer_is_valid(address, len) {
        return SYSCALL_ERROR;
    }
    let output = core::slice::from_raw_parts_mut(address as *mut u8, len as usize);
    file.read(output) as u32
}

unsafe fn open_file(address: u32) -> u32 {
    let Some(path) = user_path(address) else {
        return SYSCALL_ERROR;
    };
    crate::fs::open(&path).unwrap_or(SYSCALL_ERROR)
}

unsafe fn close_file(fd: u32) -> u32 {
    if crate::fs::close(fd) {
        0
    } else {
        SYSCALL_ERROR
    }
}

unsafe fn user_path(address: u32) -> Option<alloc::string::String> {
    let mut bytes = alloc::vec::Vec::new();
    for offset in 0..MAX_PATH_BYTES {
        let pointer = address.checked_add(offset as u32)?;
        if !user_buffer_is_valid(pointer, 1) {
            return None;
        }
        let byte = core::ptr::read_volatile(pointer as *const u8);
        if byte == 0 {
            let path = core::str::from_utf8(&bytes).ok()?;
            return path
                .starts_with('/')
                .then(|| alloc::string::String::from(path));
        }
        bytes.push(byte);
    }
    None
}

unsafe fn user_buffer_is_valid(address: u32, len: u32) -> bool {
    if len == 0 {
        return true;
    }
    if crate::scheduler::current_process().is_some() {
        crate::memory::process_range_is_valid(address, len)
    } else {
        crate::memory::bootstrap_user_range(address, len)
    }
}

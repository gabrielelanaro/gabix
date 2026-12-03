use core::arch::naked_asm;
use gabix_kernel::elf::Elf32;

const CPSR_SYSTEM_MODE: u32 = 0x1f;
const CPSR_SUPERVISOR_MODE: u32 = 0x13;
const INITIAL_USER_CPSR: u32 = 0x10; // User mode, ARM instructions, IRQ/FIQ enabled.
const USER_IMAGE_START: u32 = 0x4100_0000;
const STACK_RESERVED_BYTES: u32 = 0x10_0000;
pub const USER_STACK_TOP: u32 = 0x47df_f000;

/// Validate the complete ARM executable before modifying the foreground mapping.
///
/// # Safety
/// The caller must own the bootstrap user range and synchronize the
/// instruction cache before entering the newly installed program.
pub unsafe fn load_elf(bytes: &[u8]) -> Option<u32> {
    let elf = Elf32::parse(bytes)?;
    if !elf.validate_arm_entry(USER_IMAGE_START..USER_STACK_TOP - STACK_RESERVED_BYTES) {
        return None;
    }
    load_elf_image(elf)
}

/// Map and copy an ELF image into the bootstrap user address range.
///
/// # Safety
/// The same requirements as `load_elf` apply.
pub unsafe fn load_elf_image(elf: Elf32<'_>) -> Option<u32> {
    elf.load_segments(
        USER_IMAGE_START..USER_STACK_TOP - STACK_RESERVED_BYTES,
        |segment| {
            crate::memory::allow_user_range(segment.virtual_address, segment.memory_size);
            let destination = segment.virtual_address as *mut u8;
            // ELF memory size includes zero-initialized storage such as .bss.
            // Clear the whole region, then copy the bytes actually present in the file.
            core::ptr::write_bytes(destination, 0, segment.memory_size as usize);
            for (offset, byte) in segment.data.iter().enumerate() {
                core::ptr::write_volatile(destination.add(offset), *byte);
            }
        },
    )
}

/// Start ARM user instructions using the current address space.
///
/// # Safety
/// `entry` must contain executable ARM code, stack must be a valid user
/// stack, and exception vectors/kernel stacks must be ready for enabled IRQs.
/// This initializes SP_usr and CPSR; other user registers retain current values.
#[unsafe(naked)]
pub unsafe extern "C" fn enter(entry: u32, stack: u32) -> ! {
    naked_asm!(
        // r0=entry and r1=stack under the ARM calling convention.
        "cpsid i",
        // System mode shares the user SP bank, so this sets SP_usr.
        "cps #{system_mode}",
        "mov sp, r1",
        // Supervisor mode supplies SPSR_svc for the exception-return operation.
        "cps #{supervisor_mode}",
        "mov r2, #{user_status}",
        "msr spsr_cxsf, r2",
        "mov lr, r0",
        // Load PC from LR and CPSR from SPSR_svc together, entering user mode.
        "movs pc, lr",
        system_mode = const CPSR_SYSTEM_MODE,
        supervisor_mode = const CPSR_SUPERVISOR_MODE,
        user_status = const INITIAL_USER_CPSR,
    );
}

//! ELF loader — Lesson 16.
//!
//! Takes a parsed ELF (Lesson 15) and turns it into a runnable user
//! process: allocates a fresh `AddressSpace`, maps each `PT_LOAD`
//! segment with the right permissions, copies file bytes into the
//! new memory, zeros the `.bss` tail, and maps a user stack.
//! Returns an `ExecContext` (entry point + stack top + the new AS)
//! to the caller, which then switches CR3 and `iretq`s to user mode.
//!
//! The Linux counterpart is `load_elf_binary()` in `fs/binfmt_elf.c`.
//! This loader assumes trusted build output: table/segment ranges and address
//! arithmetic are not fully validated and malformed files can panic.

use crate::frame_allocator;
use crate::fs;
use crate::memory::{self, AddressSpace};
use crate::println;
use gabix_kernel::elf::{Elf, LoadSegment, Target};
use gabix_kernel::memory::FRAME_SIZE;
use x86_64::structures::paging::PageTableFlags;
use x86_64::{PhysAddr, VirtAddr};

// All segment and stack mappings use 4 KiB frames. p_align is not validated.
const PAGE_BYTES: u64 = FRAME_SIZE;
const PAGE_OFFSET_MASK: u64 = PAGE_BYTES - 1;

/// Fixed upper boundary of the user stack. The initial RSP points just
/// past the mapped range; pushes move it down into allocated memory.
const STACK_TOP: u64 = 0x7001_0000;
/// Fixed stack allocation: 16 pages = 64 KiB. There is no stack growth
/// or argument/environment setup in this loader.
const STACK_PAGES: u64 = 16;

/// The result of a successful `exec_elf`. The caller uses these to
/// switch to the new address space and jump to user mode.
pub(crate) struct ExecContext {
    /// Virtual address the CPU should jump to (`e_entry` from the ELF header).
    pub(crate) entry: u64,
    /// Top of the mapped user stack. `rsp` value for the iretq frame.
    pub(crate) stack_top: u64,
    /// The new address space. Caller must keep it alive for the
    /// lifetime of the process and install its page table before iretq.
    pub(crate) aspace: AddressSpace,
}

/// Load + map an ELF from `path`. Returns the entry point, stack top,
/// and the populated address space. Does NOT switch CR3 or jump —
/// the caller does that, so this function can return cleanly on error.
pub(crate) fn exec_elf(path: &str) -> Result<ExecContext, &'static str> {
    exec_elf_with(path, false)
}

/// Replace an existing user image with the ELF at `path`.
///
/// The new address space starts as a clone of the current mappings because
/// this kernel still has required low-half kernel mappings. Existing pages at
/// the new ELF segments and fixed user-stack range are removed before the new
/// image is mapped. Old user mappings outside those ranges remain in the clone;
/// replaced frames and abandoned address spaces are not reclaimed here.
pub(crate) fn exec_elf_replace(path: &str) -> Result<ExecContext, &'static str> {
    exec_elf_with(path, true)
}

fn exec_elf_with(path: &str, replace_existing: bool) -> Result<ExecContext, &'static str> {
    println!("[exec] loading {}", path);

    // 1. Resolve + read via VFS (Lesson 14 path).
    let file = fs::open(path).ok_or("no such file")?;
    let bytes = file.snapshot();
    println!("[exec]   {} bytes via VFS", bytes.len());

    // 2. Parse and validate the ELF header (Lesson 15).
    let image = Elf::parse(&bytes, Target::X86_64)?;
    println!("[exec]   {}", image);

    // 3. Clone the current mappings so the kernel can still reach its heap,
    // VGA buffer and physical-memory direct map after switching CR3.
    // deep_clone_from_current also copies existing 4 KiB user pages.
    let mut aspace = AddressSpace::new();
    aspace.deep_clone_from_current();

    // 4. Map each loadable segment.
    let load_count =
        image.load_segments(|segment| map_segment(&aspace, segment, replace_existing))?;
    println!("[exec]   mapped {} PT_LOAD segment(s)", load_count);

    // 5. User stack.
    let stack_top = setup_user_stack(&aspace, replace_existing)?;
    println!(
        "[exec]   user stack at 0x{:X} ({} pages)",
        stack_top, STACK_PAGES
    );

    Ok(ExecContext {
        entry: image.entry(),
        stack_top,
        aspace,
    })
}

/// Map one `PT_LOAD` segment into `aspace`. For each page in the
/// segment's memory range: allocate a frame, zero it, map it with
/// the segment's permissions, and write the file bytes that fall
/// inside that page (if any).
///
/// The "zero first, then write" pattern handles `.bss` automatically:
/// pages past the file range just stay zeroed.
fn map_segment(
    aspace: &AddressSpace,
    segment: LoadSegment<'_>,
    replace_existing: bool,
) -> Result<(), &'static str> {
    // Round the memory range outward to whole pages. This loader trusts the
    // ELF segment alignment and range arithmetic.
    let range = segment.memory_range();
    let page_start = range.start & !PAGE_OFFSET_MASK;
    let page_end = (range.end + PAGE_BYTES - 1) & !PAGE_OFFSET_MASK;
    let num_pages = (page_end - page_start) / PAGE_BYTES;

    // Every mapped page is readable and executable here. The ELF write flag
    // controls writability.
    let mut flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
    if segment.is_writable() {
        flags |= PageTableFlags::WRITABLE;
    }

    println!("[exec]   PT_LOAD: {} ({} pages)", segment, num_pages);

    for i in 0..num_pages {
        let vaddr = page_start + i * PAGE_BYTES;
        if replace_existing {
            let _ = aspace.unmap(VirtAddr::new(vaddr));
        }
        let frame_idx = frame_allocator::allocate().ok_or("out of frames during exec")?;
        let phys = PhysAddr::new(frame_idx * PAGE_BYTES);

        // SAFETY: the physical frame is freshly allocated. Trusted ELF input
        // must keep user ranges separate from required kernel mappings.
        unsafe {
            aspace
                .map_to(VirtAddr::new(vaddr), phys, flags)
                .map_err(|_| "map_to failed")?;
        }

        // Zero first — handles .bss tail automatically.
        memory::zero_frame(phys);

        if let Some((page_offset, bytes)) = segment.file_data_in(vaddr..vaddr + PAGE_BYTES) {
            memory::write_to_frame_at(phys, page_offset, bytes);
        }
    }

    Ok(())
}

/// Map `STACK_PAGES` writable user frames ending at `STACK_TOP`.
/// NO_EXECUTE is not set, so this stack is executable too.
/// Returns the stack-top virtual address (where `rsp` should point).
fn setup_user_stack(aspace: &AddressSpace, replace_existing: bool) -> Result<u64, &'static str> {
    let flags =
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;

    for i in 0..STACK_PAGES {
        // i=0 maps the bottom page, i=N-1 maps the top page.
        let vaddr = STACK_TOP - (STACK_PAGES - i) * PAGE_BYTES;
        if replace_existing {
            let _ = aspace.unmap(VirtAddr::new(vaddr));
        }
        let frame_idx = frame_allocator::allocate().ok_or("out of frames for stack")?;
        let phys = PhysAddr::new(frame_idx * PAGE_BYTES);
        // SAFETY: this fixed user range must be separate from kernel mappings;
        // the frame is freshly allocated. Existing mappings were removed above
        // for replacement; otherwise map_to returns an error on overlap.
        unsafe {
            aspace
                .map_to(VirtAddr::new(vaddr), phys, flags)
                .map_err(|_| "stack map_to failed")?;
        }
        memory::zero_frame(phys);
    }

    Ok(STACK_TOP)
}

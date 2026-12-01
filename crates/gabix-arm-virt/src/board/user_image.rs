const USER_HEADER: *const u32 = 0x4100_0000 as *const u32;
const USER_MAGIC: u32 = 0x5849_4247; // Little-endian bytes "GBIX".
const USER_HEADER_ENTRY_WORD: usize = 1;

/// Read the flat-image header placed in RAM by the QEMU test loader.
/// The magic is the only validation here; the entry address is returned as-is.
pub(crate) fn loaded_entry() -> Option<u32> {
    unsafe {
        if core::ptr::read_volatile(USER_HEADER) == USER_MAGIC {
            Some(core::ptr::read_volatile(
                USER_HEADER.add(USER_HEADER_ENTRY_WORD),
            ))
        } else {
            None
        }
    }
}

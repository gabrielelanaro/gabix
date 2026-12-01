use gabix_armv7::memory;

pub(super) const MEMORY: memory::MemoryLayout = memory::MemoryLayout {
    cacheable_ram: (0x4000_0000, 0x4800_0000),
    bootstrap_user_physical_base: None,
    process_physical_base: 0x4200_0000,
};

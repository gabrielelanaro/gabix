use gabix_armv7::memory::MemoryLayout;

pub const MEMORY: MemoryLayout = MemoryLayout {
    cacheable_ram: (0, 0x3f00_0000),
    bootstrap_user_physical_base: Some(0x0100_0000),
    process_physical_base: 0x0200_0000,
};

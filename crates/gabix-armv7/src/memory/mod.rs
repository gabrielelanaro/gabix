pub use mmu::*;

pub mod heap;
mod mmu;

#[derive(Clone, Copy)]
pub struct MemoryLayout {
    pub cacheable_ram: (u32, u32),
    pub bootstrap_user_physical_base: Option<u32>,
    pub process_physical_base: u32,
}

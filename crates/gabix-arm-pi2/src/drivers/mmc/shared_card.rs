//! Serialize sector transfers when ext2 and the SD installer use the same controller.
use super::sdhci::SdCard;
use alloc::sync::Arc;
use gabix_armv7::interrupts::IrqMutex;
use gabix_kernel::device::{BlockDevice, BlockError, WritableBlockDevice};

#[derive(Clone)]
pub(crate) struct SharedCard(Arc<IrqMutex<SdCard>>);

impl BlockDevice for SharedCard {
    fn read_sector(&mut self, sector: u64) -> [u8; 512] {
        self.try_read_sector(sector).unwrap_or([0; 512])
    }
}

impl SharedCard {
    pub(crate) fn new(card: SdCard) -> Self {
        Self(Arc::new(IrqMutex::new(card)))
    }

    pub(crate) fn sector_count(&self) -> u64 {
        let card = self.0.lock();
        card.sector_count()
    }

    pub(crate) fn try_read_sector(&mut self, sector: u64) -> Option<[u8; 512]> {
        let mut card = self.0.lock();
        card.try_read_sector(sector)
    }
}

impl WritableBlockDevice for SharedCard {
    fn write_sector(&mut self, sector: u64, data: &[u8; 512]) -> Result<(), BlockError> {
        let mut card = self.0.lock();
        card.write_sector(sector, data)
    }
}

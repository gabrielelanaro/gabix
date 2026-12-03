//! Serialize sector transfers when ext2 and the SD installer use the same controller.
use super::sdhci::SdCard;
use alloc::sync::Arc;
use gabix_armv7::interrupts::IrqMutex;
use gabix_kernel::boot_record::{find_partition, BootRecord};
use gabix_kernel::device::{BlockDevice, BlockError, WritableBlockDevice};

#[derive(Clone)]
pub(crate) struct SharedCard(Arc<IrqMutex<SdCard>>);

impl SharedCard {
    pub(crate) fn new(card: SdCard) -> Self {
        Self(Arc::new(IrqMutex::new(card)))
    }

    pub(crate) fn boot_record(&mut self) -> Result<(u64, BootRecord), &'static str> {
        let mbr = self.read_sector(0).map_err(|_| "cannot read MBR")?;
        let (sector, count) = find_partition(&mbr, self.sector_count()).ok_or("invalid kernel partition")?;
        let bytes = self.read_sector(sector).map_err(|_| "cannot read SD boot record")?;
        Ok((sector, BootRecord::decode(&bytes, count).ok_or("invalid SD boot record")?))
    }

    pub(crate) fn save_boot_record(&mut self, sector: u64, record: &BootRecord) -> Result<(), &'static str> {
        let bytes = record.encode();
        self.write_sector(sector, &bytes).map_err(|_| "cannot write SD boot record")?;
        if self.read_sector(sector).map_err(|_| "cannot read back SD boot record")? != bytes {
            return Err("SD boot record read-back mismatch");
        }
        Ok(())
    }

    pub(crate) fn sector_count(&self) -> u64 {
        let card = self.0.lock();
        card.sector_count()
    }
}

impl BlockDevice for SharedCard {
    fn read_sector(&mut self, sector: u64) -> Result<[u8; 512], BlockError> {
        self.0.lock().read_sector(sector)
    }
}

impl WritableBlockDevice for SharedCard {
    fn write_sector(&mut self, sector: u64, data: &[u8; 512]) -> Result<(), BlockError> {
        let mut card = self.0.lock();
        card.write_sector(sector, data)
    }
}

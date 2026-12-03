use crate::drivers::mmc::shared_card::SharedCard;

/// The destination for one upload, chosen relative to the last confirmed copy.
pub(crate) struct KernelTarget {
    record_sector: u64,
    image_sector: u64,
    index: usize,
    length: u32,
}

impl KernelTarget {
    pub(crate) fn select(card: &mut SharedCard, length: u32) -> Option<Self> {
        let (record_sector, record) = card.boot_record().ok()?;
        let (index, offset) = record.inactive_target(length)?;
        Some(Self { record_sector, image_sector: record_sector + offset, index, length })
    }

    pub(crate) fn image_sector(&self) -> u64 { self.image_sector }

    /// Clear the target's descriptor before writing any image bytes.
    pub(crate) fn invalidate(&self, card: &mut SharedCard) -> bool {
        self.persist(card, None)
    }

    /// Mark the verified upload pending for the next boot trial.
    pub fn publish(&self, card: &mut SharedCard, crc: u32) -> bool {
        self.persist(card, Some((self.length, crc)))
    }

    fn persist(&self, card: &mut SharedCard, image: Option<(u32, u32)>) -> bool {
        let Ok((sector, mut record)) = card.boot_record() else { return false; };
        sector == self.record_sector && record.set_inactive_image(self.index, image)
            && card.save_boot_record(sector, &record).is_ok()
    }
}

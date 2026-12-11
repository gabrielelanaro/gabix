//! Read the four primary partition entries in a Master Boot Record (MBR).
//! A partition start is a sector number relative to the whole disk. The adapter
//! below adds that start to filesystem-relative sector numbers.
//! Layout reference: UEFI specification 2.10, section 5.2.1, tables 5.1–5.2.

use crate::device::{BlockDevice, BlockError};

const MBR_SECTOR: u64 = 0;
const MBR_SIGNATURE_OFFSET: usize = 510;
const MBR_SIGNATURE: [u8; 2] = [0x55, 0xaa];
const PRIMARY_PARTITION_COUNT: usize = 4;
const START_SECTOR_BYTES: usize = core::mem::size_of::<u32>();
const PARTITION_TABLE_OFFSET: usize = 446;
const PARTITION_ENTRY_LEN: usize = 16;
const PARTITION_TYPE_OFFSET: usize = 4;
const PARTITION_START_OFFSET: usize = 8;
const PARTITION_LENGTH_OFFSET: usize = 12;

/// Find the first matching primary entry with a nonzero starting sector.
/// This lookup checks the MBR signature, but does not validate partition lengths,
/// overlaps, or filesystem contents. It does not traverse extended partitions.
pub fn mbr_partition_start(device: &mut impl BlockDevice, partition_type: u8) -> Option<u64> {
    primary_partition(device, partition_type).map(|(start, _)| start)
}

impl<D: BlockDevice> OffsetBlockDevice<D> {
    /// Select a partition whose entire extent lies on the device.
    pub fn from_primary(mut device: D, partition_type: u8, capacity: u64) -> Option<Self> {
        let (start_sector, sectors) = primary_partition(&mut device, partition_type)?;
        if sectors == 0 || start_sector.checked_add(sectors)? > capacity {
            return None;
        }
        Some(Self {
            device,
            start_sector,
            sectors,
        })
    }
}

/// Translate filesystem sector numbers to whole-device sector numbers.
/// A view created from an MBR entry confines reads to that partition.
pub struct OffsetBlockDevice<D> {
    device: D,
    start_sector: u64,
    sectors: u64,
}

/// One primary partition entry decoded from an MBR sector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MbrEntry {
    pub(crate) partition_type: u8,
    pub(crate) start_sector: u64,
    pub(crate) sector_count: u64,
}

fn primary_partition(device: &mut impl BlockDevice, partition_type: u8) -> Option<(u64, u64)> {
    let mbr = device.read_sector(MBR_SECTOR).ok()?;
    mbr_entries(&mbr)?
        .into_iter()
        .find(|entry| entry.partition_type == partition_type && entry.start_sector != 0)
        .map(|entry| (entry.start_sector, entry.sector_count))
}

/// Validate the MBR signature and decode the four primary partition entries.
pub(crate) fn mbr_entries(mbr: &[u8; 512]) -> Option<[MbrEntry; PRIMARY_PARTITION_COUNT]> {
    if mbr[MBR_SIGNATURE_OFFSET..MBR_SIGNATURE_OFFSET + MBR_SIGNATURE.len()] != MBR_SIGNATURE {
        return None;
    }
    Some(core::array::from_fn(|index| {
        let entry = PARTITION_TABLE_OFFSET + index * PARTITION_ENTRY_LEN;
        let start = u32::from_le_bytes(
            mbr[entry + PARTITION_START_OFFSET
                ..entry + PARTITION_START_OFFSET + START_SECTOR_BYTES]
                .try_into()
                .unwrap(),
        );
        let length = u32::from_le_bytes(
            mbr[entry + PARTITION_LENGTH_OFFSET..entry + PARTITION_ENTRY_LEN]
                .try_into()
                .unwrap(),
        );
        MbrEntry {
            partition_type: mbr[entry + PARTITION_TYPE_OFFSET],
            start_sector: u64::from(start),
            sector_count: u64::from(length),
        }
    }))
}

impl<D> OffsetBlockDevice<D> {
    pub fn new(device: D, start_sector: u64) -> Self {
        Self {
            device,
            start_sector,
            sectors: u64::MAX,
        }
    }
}

impl<D: BlockDevice> BlockDevice for OffsetBlockDevice<D> {
    fn read_sector(&mut self, sector: u64) -> Result<[u8; 512], BlockError> {
        if sector >= self.sectors {
            return Err(BlockError::AddressOutOfRange);
        }
        let sector = self.start_sector.checked_add(sector).ok_or(BlockError::AddressOutOfRange)?;
        self.device.read_sector(sector)
    }
}

use crate::drivers::mmc::shared_card::SharedCard;
use gabix_kernel::boot_record::{crc32, update_crc};
use gabix_kernel::device::WritableBlockDevice;

pub(crate) fn matches_checksum(
    card: &mut SharedCard,
    first_sector: u64,
    length: u32,
    expected: u32,
) -> Result<bool, ()> {
    let mut crc = !0;
    for offset in (0..length).step_by(512) {
        let sector = card
            .try_read_sector(first_sector + u64::from(offset / 512))
            .ok_or(())?;
        crc = update_crc(crc, &sector[..(length - offset).min(512) as usize]);
    }
    Ok(!crc == expected)
}

pub(crate) fn write_verified(card: &mut SharedCard, sector: u64, data: &[u8]) -> bool {
    let mut padded = [0; 512];
    padded[..data.len()].copy_from_slice(data);
    card.write_sector(sector, &padded).is_ok() && card.try_read_sector(sector) == Some(padded)
}

const HEADER_SECTOR: u64 = 8192;
pub(crate) const DATA_SECTOR: u64 = HEADER_SECTOR + 1;
const END_SECTOR: u64 = 12288;
pub(crate) const SECTOR_BYTES: u32 = 512;
pub(crate) const MAX_BYTES: u32 = ((END_SECTOR - DATA_SECTOR) * SECTOR_BYTES as u64) as u32;
const DISK_MAGIC: &[u8; 8] = b"GABIXNET";
// First 24 bytes of the staging header sector; CRC covers the first 20.
mod disk_field {
    pub(super) const LENGTH: usize = 8;
    pub(super) const IMAGE_CRC: usize = 12;
    pub(super) const COMPLETE: usize = 16;
    pub(super) const HEADER_CRC: usize = 20;
    pub(super) const HEADER_BYTES: usize = 24;
}

pub(crate) struct Header {
    pub length: u32,
    pub(crate) verified: bool,
    pub expected_crc: u32,
}

pub(crate) fn open(card: &mut SharedCard) -> Option<Header> {
    let header = card.try_read_sector(HEADER_SECTOR)?;
    // A valid header identifies previously claimed staging storage. It does
    // not recheck the payload CRC here; verified is restored from its flag.
    let owned = header[..8] == *DISK_MAGIC
        && word(&header, disk_field::HEADER_CRC) == crc32(&header[..disk_field::HEADER_CRC]);
    if !owned {
        // First use requires an empty region, not merely an empty header.
        for sector in HEADER_SECTOR..END_SECTOR {
            if sector % 64 == 0 {
                crate::drivers::watchdog::bcm2835::arm_deadman(15);
            }
            if card.try_read_sector(sector)? != [0; 512] {
                return None;
            }
        }
    }
    let length = if owned {
        word(&header, disk_field::LENGTH)
    } else {
        0
    };
    if owned && (length == 0 || length > MAX_BYTES || word(&header, disk_field::COMPLETE) > 1) {
        return None;
    }
    let verified = owned && word(&header, disk_field::COMPLETE) == 1;
    Some(Header {
        length,
        verified,
        expected_crc: if owned {
            word(&header, disk_field::IMAGE_CRC)
        } else {
            0
        },
    })
}

pub(crate) fn persist(
    card: &mut SharedCard,
    length: u32,
    expected_crc: u32,
    complete: bool,
) -> bool {
    let mut header = [0; 512];
    header[..8].copy_from_slice(DISK_MAGIC);
    header[disk_field::LENGTH..disk_field::IMAGE_CRC].copy_from_slice(&length.to_le_bytes());
    header[disk_field::IMAGE_CRC..disk_field::COMPLETE]
        .copy_from_slice(&expected_crc.to_le_bytes());
    header[disk_field::COMPLETE..disk_field::HEADER_CRC]
        .copy_from_slice(&(complete as u32).to_le_bytes());
    let checksum = crc32(&header[..disk_field::HEADER_CRC]);
    header[disk_field::HEADER_CRC..disk_field::HEADER_BYTES]
        .copy_from_slice(&checksum.to_le_bytes());
    card.write_sector(HEADER_SECTOR, &header).is_ok()
        && card.try_read_sector(HEADER_SECTOR) == Some(header)
}
fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

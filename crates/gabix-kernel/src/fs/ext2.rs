//! Read-only ext2 filesystem for the kernel and boot paths.
//! Directory entries map names to inode numbers. Inodes supply file type, size,
//! and block pointers; this reader follows only the twelve direct pointers.
//! Disk layouts: Linux fs/ext2/ext2.h, ext2_super_block/ext2_inode/ext2_dir_entry_2.

use super::filesystem::{Filesystem, InodeContents};
use crate::device::{BlockDevice, BlockError};
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::ControlFlow;
use spin::Mutex;

const EXT2_MAGIC: u16 = 0xef53;
const ROOT_INODE: u32 = 2;
const DIRECTORY_TYPE: u16 = 0x4000;
const REGULAR_TYPE: u16 = 0x8000;
const TYPE_MASK: u16 = 0xf000;

const SECTOR_BYTES: usize = 512;
const SUPERBLOCK_BYTES: usize = 1024;
const SUPERBLOCK_FIRST_SECTOR: u64 = 2;
const MIN_BLOCK_BYTES: u32 = 1024;
const DIRECT_BLOCK_COUNT: usize = 12;
const INODE_BLOCK_POINTER_COUNT: usize = 15;
const BLOCK_POINTER_BYTES: usize = 4;
const GROUP_DESCRIPTOR_BYTES: usize = 32;
const GROUP_INODE_TABLE_OFFSET: usize = 8;
const BASE_INODE_BYTES: usize = 128;
const FILE_TYPE_INCOMPAT_FEATURE: u32 = 0x0002;

mod superblock_field {
    pub(super) const INODES_COUNT: usize = 0;
    pub(super) const BLOCKS_COUNT: usize = 4;
    pub(super) const FIRST_DATA_BLOCK: usize = 20;
    pub(super) const LOG_BLOCK_SIZE: usize = 24;
    pub(super) const INODES_PER_GROUP: usize = 40;
    pub(super) const MAGIC: usize = 56;
    pub(super) const REVISION: usize = 76;
    pub(super) const INODE_SIZE: usize = 88;
    pub(super) const INCOMPAT_FEATURES: usize = 96;
}

mod inode_field {
    pub(super) const MODE: usize = 0;
    pub(super) const SIZE: usize = 4;
    pub(super) const BLOCK_POINTERS: usize = 40;
}

mod directory_entry {
    pub(super) const HEADER_BYTES: usize = 8;
    pub(super) const RECORD_LENGTH: usize = 4;
    pub(super) const NAME_LENGTH: usize = 6;
}

struct Superblock {
    inodes_count: u32,
    blocks_count: u32,
    first_data_block: u32,
    block_size: u32,
    inodes_per_group: u32,
    inode_size: u16,
}

struct Inode {
    mode: u16,
    size: u32,
    blocks: [u32; INODE_BLOCK_POINTER_COUNT],
}

impl<D: BlockDevice> Filesystem for Ext2<D> {
    fn resolve_path(&self, path: &str) -> Option<u64> {
        self.resolve_inode_number(path).map(u64::from)
    }

    fn read_inode(&self, ino: u64) -> Option<InodeContents> {
        let mut device = self.device.lock();
        let inode = read_inode(&mut *device, &self.superblock, u32::try_from(ino).ok()?)?;
        match inode.mode & TYPE_MASK {
            DIRECTORY_TYPE => {
                list_directory(&mut *device, &self.superblock, &inode).map(InodeContents::Directory)
            }
            REGULAR_TYPE => {
                read_inode_data(&mut *device, &self.superblock, &inode).map(InodeContents::File)
            }
            _ => None,
        }
    }
}

/// A mounted read-only ext2 filesystem. The device starts at the volume.
pub struct Ext2<D> {
    device: Mutex<D>,
    superblock: Superblock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ext2Error {
    Read(BlockError),
    InvalidSuperblock,
    UnsupportedLayout,
}

impl<D: BlockDevice> Ext2<D> {
    /// Validate the superblock and take ownership of the volume's block device.
    pub fn mount(mut device: D) -> Result<Self, Ext2Error> {
        let superblock = read_superblock(&mut device)?;
        Ok(Self {
            device: Mutex::new(device),
            superblock,
        })
    }

    /// Read a regular file by absolute path.
    pub fn read_file_at(&self, path: &str) -> Option<Vec<u8>> {
        let ino = self.resolve_inode_number(path)?;
        let mut device = self.device.lock();
        let inode = read_inode(&mut *device, &self.superblock, ino)?;
        if inode.mode & TYPE_MASK != REGULAR_TYPE {
            return None;
        }
        read_inode_data(&mut *device, &self.superblock, &inode)
    }

    fn resolve_inode_number(&self, path: &str) -> Option<u32> {
        let path = path.strip_prefix('/')?;
        let mut ino = ROOT_INODE;
        for name in path.split('/').filter(|name| !name.is_empty()) {
            let mut device = self.device.lock();
            let directory = read_inode(&mut *device, &self.superblock, ino)?;
            ino = scan_directory(&mut *device, &self.superblock, &directory, |ino, entry| {
                if entry == name.as_bytes() {
                    ControlFlow::Break(ino)
                } else {
                    ControlFlow::Continue(())
                }
            })?
            .break_value()?;
        }
        Some(ino)
    }
}

fn list_directory(
    device: &mut dyn BlockDevice,
    superblock: &Superblock,
    directory: &Inode,
) -> Option<Vec<(String, u64)>> {
    let mut entries = Vec::new();
    let outcome = scan_directory(device, superblock, directory, |ino, name| {
        if name != b"." && name != b".." {
            let Ok(name) = core::str::from_utf8(name) else {
                return ControlFlow::Break(());
            };
            entries.push((String::from(name), u64::from(ino)));
        }
        ControlFlow::Continue(())
    })?;
    match outcome {
        ControlFlow::Continue(()) => Some(entries),
        ControlFlow::Break(()) => None,
    }
}

fn scan_directory<T>(
    device: &mut dyn BlockDevice,
    superblock: &Superblock,
    directory: &Inode,
    mut visit: impl FnMut(u32, &[u8]) -> ControlFlow<T>,
) -> Option<ControlFlow<T>> {
    let block_size = superblock.block_size as usize;
    let length = directory.size as usize;
    if !directory.is_directory() || length > DIRECT_BLOCK_COUNT * block_size {
        return None;
    }
    for (&block_number, offset) in directory.blocks.iter().zip((0..length).step_by(block_size)) {
        if block_number == 0 {
            continue;
        }
        let block = read_block(device, superblock, block_number)?;
        let block = &block[..block_size.min(length - offset)];
        let mut offset = 0usize;
        while offset + directory_entry::HEADER_BYTES <= block.len() {
            let inode = read_u32(block, offset);
            let record_len = read_u16(block, offset + directory_entry::RECORD_LENGTH) as usize;
            let name_len = block[offset + directory_entry::NAME_LENGTH] as usize;
            if record_len < directory_entry::HEADER_BYTES
                || offset + record_len > block.len()
                || name_len > record_len - directory_entry::HEADER_BYTES
            {
                return None;
            }
            let name_start = offset + directory_entry::HEADER_BYTES;
            if inode != 0 {
                let entry_name = &block[name_start..name_start + name_len];
                if inode > superblock.inodes_count {
                    return None;
                }
                if let stop @ ControlFlow::Break(_) = visit(inode, entry_name) {
                    return Some(stop);
                }
            }
            // Records include padding; advance by record length, not name length.
            offset += record_len;
        }
    }
    Some(ControlFlow::Continue(()))
}

impl Inode {
    fn is_directory(&self) -> bool {
        self.mode & TYPE_MASK == DIRECTORY_TYPE
    }
}

fn read_superblock(device: &mut dyn BlockDevice) -> Result<Superblock, Ext2Error> {
    let first = device.read_sector(SUPERBLOCK_FIRST_SECTOR).map_err(Ext2Error::Read)?;
    let second = device.read_sector(SUPERBLOCK_FIRST_SECTOR + 1).map_err(Ext2Error::Read)?;
    let mut bytes = [0u8; SUPERBLOCK_BYTES];
    bytes[..SECTOR_BYTES].copy_from_slice(&first);
    bytes[SECTOR_BYTES..].copy_from_slice(&second);

    if read_u16(&bytes, superblock_field::MAGIC) != EXT2_MAGIC {
        return Err(Ext2Error::InvalidSuperblock);
    }

    let log_block_size = read_u32(&bytes, superblock_field::LOG_BLOCK_SIZE);
    let incompatible = read_u32(&bytes, superblock_field::INCOMPAT_FEATURES);
    if log_block_size > 2 || incompatible & !FILE_TYPE_INCOMPAT_FEATURE != 0 {
        return Err(Ext2Error::UnsupportedLayout);
    }
    let block_size = MIN_BLOCK_BYTES << log_block_size;
    let first_data_block = read_u32(&bytes, superblock_field::FIRST_DATA_BLOCK);
    let inodes_count = read_u32(&bytes, superblock_field::INODES_COUNT);
    let blocks_count = read_u32(&bytes, superblock_field::BLOCKS_COUNT);
    let inodes_per_group = read_u32(&bytes, superblock_field::INODES_PER_GROUP);
    let inode_size = if read_u32(&bytes, superblock_field::REVISION) == 0 {
        BASE_INODE_BYTES as u16
    } else {
        read_u16(&bytes, superblock_field::INODE_SIZE)
    };
    if first_data_block != u32::from(block_size == MIN_BLOCK_BYTES)
        || blocks_count <= first_data_block + 1
        || inodes_count < ROOT_INODE
        || inodes_per_group == 0
        || (inode_size as usize) < BASE_INODE_BYTES
        || !inode_size.is_power_of_two()
        || u32::from(inode_size) > block_size
    {
        return Err(Ext2Error::InvalidSuperblock);
    }

    Ok(Superblock {
        inodes_count,
        blocks_count,
        first_data_block,
        block_size,
        inodes_per_group,
        inode_size,
    })
}

fn read_inode(
    device: &mut dyn BlockDevice,
    superblock: &Superblock,
    inode_number: u32,
) -> Option<Inode> {
    if inode_number == 0 || inode_number > superblock.inodes_count {
        return None;
    }

    // Inode numbers start at one. Convert to a zero-based group and table slot.
    let group = (inode_number - 1) / superblock.inodes_per_group;
    let local_index = (inode_number - 1) % superblock.inodes_per_group;
    // The primary group-descriptor table follows the block containing the
    // superblock; each descriptor identifies its group's inode-table block.
    let descriptor_offset = (superblock.first_data_block + 1) as u64 * superblock.block_size as u64
        + group as u64 * GROUP_DESCRIPTOR_BYTES as u64;
    let volume_bytes = u64::from(superblock.blocks_count) * u64::from(superblock.block_size);
    if descriptor_offset + GROUP_DESCRIPTOR_BYTES as u64 > volume_bytes {
        return None;
    }
    let descriptor = read_bytes(device, descriptor_offset, GROUP_DESCRIPTOR_BYTES)?;
    let inode_table = read_u32(&descriptor, GROUP_INODE_TABLE_OFFSET);
    if inode_table == 0 || inode_table >= superblock.blocks_count {
        return None;
    }

    let inode_offset = inode_table as u64 * superblock.block_size as u64
        + local_index as u64 * superblock.inode_size as u64;
    if inode_offset + BASE_INODE_BYTES as u64 > volume_bytes {
        return None;
    }
    let bytes = read_bytes(device, inode_offset, BASE_INODE_BYTES)?;

    let mut blocks = [0u32; INODE_BLOCK_POINTER_COUNT];
    for (index, block) in blocks.iter_mut().enumerate() {
        *block = read_u32(
            &bytes,
            inode_field::BLOCK_POINTERS + index * BLOCK_POINTER_BYTES,
        );
    }
    Some(Inode {
        mode: read_u16(&bytes, inode_field::MODE),
        size: read_u32(&bytes, inode_field::SIZE),
        blocks,
    })
}

fn read_inode_data(
    device: &mut dyn BlockDevice,
    superblock: &Superblock,
    inode: &Inode,
) -> Option<Vec<u8>> {
    let block_size = superblock.block_size as usize;
    let length = inode.size as usize;
    // Never return a truncated file when indirect blocks are needed.
    if length > DIRECT_BLOCK_COUNT * block_size {
        return None;
    }
    let mut data = Vec::with_capacity(length);
    for &block_number in inode.blocks.iter().take(DIRECT_BLOCK_COUNT) {
        if data.len() == length {
            break;
        }
        let count = (length - data.len()).min(block_size);
        if block_number == 0 {
            // A zero direct pointer represents a hole: return zero-filled bytes.
            data.resize(data.len() + count, 0);
            continue;
        }
        let block = read_block(device, superblock, block_number)?;
        data.extend_from_slice(&block[..count]);
    }
    Some(data)
}

fn read_block(
    device: &mut dyn BlockDevice,
    superblock: &Superblock,
    block_number: u32,
) -> Option<Vec<u8>> {
    if block_number >= superblock.blocks_count {
        return None;
    }
    read_bytes(
        device,
        block_number as u64 * superblock.block_size as u64,
        superblock.block_size as usize,
    )
}

fn read_bytes(device: &mut dyn BlockDevice, offset: u64, len: usize) -> Option<Vec<u8>> {
    let mut output = Vec::with_capacity(len);
    let first_sector = offset / SECTOR_BYTES as u64;
    let end = offset + len as u64;
    let final_sector = end.div_ceil(SECTOR_BYTES as u64);

    for sector_number in first_sector..final_sector {
        let sector = device.read_sector(sector_number).ok()?;
        let start = if sector_number == first_sector {
            (offset % SECTOR_BYTES as u64) as usize
        } else {
            0
        };
        let remaining = len - output.len();
        let count = remaining.min(SECTOR_BYTES - start);
        output.extend_from_slice(&sector[start..start + count]);
    }
    Some(output)
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

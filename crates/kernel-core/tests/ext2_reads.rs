#![cfg(feature = "kernel")]

use gabix_kernel::device::BlockDevice;
use gabix_kernel::fs::ext2::Ext2;
use gabix_kernel::fs::filesystem::{Filesystem, InodeKind};

const BLOCK: usize = 1024;
const ROOT_INODE_OFFSET: usize = 5 * BLOCK + 128;
const FILE_INODE_OFFSET: usize = 6 * BLOCK;

struct Disk(Vec<u8>);

impl BlockDevice for Disk {
    fn read_sector(&mut self, sector: u64) -> [u8; 512] {
        let start = sector as usize * 512;
        self.0[start..start + 512].try_into().unwrap()
    }
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_entry(bytes: &mut [u8], offset: usize, ino: u32, size: u16, name: &[u8]) {
    put_u32(bytes, offset, ino);
    put_u16(bytes, offset + 4, size);
    bytes[offset + 6] = name.len() as u8;
    bytes[offset + 8..offset + 8 + name.len()].copy_from_slice(name);
}

fn disk_with_sparse_file() -> Disk {
    let mut disk = vec![0; 32 * BLOCK];
    let superblock = &mut disk[BLOCK..2 * BLOCK];
    put_u32(superblock, 0, 16); // Inode count.
    put_u32(superblock, 4, 32); // Block count.
    put_u32(superblock, 20, 1); // First data block.
    put_u32(superblock, 40, 8); // Inodes per group.
    put_u16(superblock, 56, 0xef53); // Ext2 magic.

    put_u32(&mut disk, 2 * BLOCK + 8, 5); // Group 0 inode table.
    put_u32(&mut disk, 2 * BLOCK + 32 + 8, 6); // Group 1 inode table.
    put_u16(&mut disk, ROOT_INODE_OFFSET, 0x4000);
    put_u32(&mut disk, ROOT_INODE_OFFSET + 4, BLOCK as u32);
    put_u32(&mut disk, ROOT_INODE_OFFSET + 40, 7);

    put_u16(&mut disk, FILE_INODE_OFFSET, 0x8000);
    put_u32(&mut disk, FILE_INODE_OFFSET + 4, (2 * BLOCK + 3) as u32);
    put_u32(&mut disk, FILE_INODE_OFFSET + 40, 8);
    put_u32(&mut disk, FILE_INODE_OFFSET + 48, 9);
    let directory = &mut disk[7 * BLOCK..8 * BLOCK];
    put_entry(directory, 0, 2, 12, b".");
    put_entry(directory, 12, 2, 12, b"..");
    put_entry(directory, 24, 9, (BLOCK - 24) as u16, b"sparse");
    disk[8 * BLOCK..9 * BLOCK].fill(b'a');
    disk[9 * BLOCK..9 * BLOCK + 3].copy_from_slice(b"end");
    Disk(disk)
}

#[test]
fn test_read_sparse_file_in_second_inode_group() {
    let fs = Ext2::mount(disk_with_sparse_file()).unwrap();
    let root = fs.root_inode();
    assert_eq!(fs.inode_kind(root), Some(InodeKind::Dir));
    assert_eq!(fs.list_dir(root), Some(vec![("sparse".into(), 9)]));
    let ino = fs.lookup(root, "sparse").unwrap();
    assert_eq!(fs.inode_kind(ino), Some(InodeKind::File));
    let bytes = fs.read_file(ino).unwrap();
    assert_eq!(bytes.len(), 2 * BLOCK + 3);
    assert_eq!(bytes[..BLOCK], [b'a'; BLOCK]);
    assert_eq!(bytes[BLOCK..2 * BLOCK], [0; BLOCK]);
    assert_eq!(&bytes[2 * BLOCK..], b"end");
}

#[test]
fn test_read_indirect_file_returns_no_partial_data() {
    let mut disk = disk_with_sparse_file();
    put_u32(&mut disk.0, FILE_INODE_OFFSET + 4, (12 * BLOCK + 1) as u32);
    let fs = Ext2::mount(disk).unwrap();
    assert_eq!(fs.read_file(9), None);
}

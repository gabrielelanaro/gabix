
use gabix_kernel::device::{BlockDevice, BlockError};
use gabix_kernel::fs::ext2::Ext2;
use gabix_kernel::fs::filesystem::{Filesystem, InodeContents};

const BLOCK: usize = 1024;
const ROOT_INODE_OFFSET: usize = 5 * BLOCK + 128;
const FILE_INODE_OFFSET: usize = 6 * BLOCK;

struct Disk(Vec<u8>);

impl BlockDevice for Disk {
    fn read_sector(&mut self, sector: u64) -> Result<[u8; 512], BlockError> {
        let block = self.0.chunks_exact(512).nth(sector as usize).ok_or(BlockError::AddressOutOfRange)?;
        Ok(block.try_into().unwrap())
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
    let root = fs.resolve_path("/").unwrap();
    let Some(InodeContents::Directory(entries)) = fs.read_inode(root) else {
        panic!("root inode did not return directory entries");
    };
    assert_eq!(entries, vec![("sparse".into(), 9)]);
    let ino = fs.resolve_path("/./sparse").unwrap();
    assert_eq!(ino, 9);
    assert_eq!(fs.resolve_path("sparse"), None);
    assert_eq!(fs.resolve_path("/sparse/child"), None);
    let Some(InodeContents::File(bytes)) = fs.read_inode(ino) else {
        panic!("sparse inode did not return file bytes");
    };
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
    assert_eq!(fs.read_file_at("/sparse"), None);
}

#[test]
fn test_read_file_at_rejects_directory_without_reading_entries() {
    let mut disk = disk_with_sparse_file();
    // A directory block outside the backing device would panic if read.
    put_u32(&mut disk.0, BLOCK + 4, 64);
    put_u32(&mut disk.0, ROOT_INODE_OFFSET + 40, 40);
    let fs = Ext2::mount(disk).unwrap();
    assert_eq!(fs.read_file_at("/"), None);
}

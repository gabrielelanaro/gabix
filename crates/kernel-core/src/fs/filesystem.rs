use alloc::string::String;
use alloc::vec::Vec;

/// The inode kinds supported by the read-only filesystem interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InodeKind {
    File,
    Dir,
}

/// Read-only access to one mounted filesystem.
///
/// Inode numbers belong to this mount. Operations return `None` when
/// a requested entry or its contents cannot be read.
pub trait Filesystem {
    fn root_inode(&self) -> u64;
    fn inode_kind(&self, ino: u64) -> Option<InodeKind>;
    fn lookup(&self, dir_ino: u64, name: &str) -> Option<u64>;
    /// List directory entries other than `.` and `..`.
    fn list_dir(&self, dir_ino: u64) -> Option<Vec<(String, u64)>>;
    fn read_file(&self, ino: u64) -> Option<Vec<u8>>;
}

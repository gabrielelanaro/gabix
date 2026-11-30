use alloc::string::String;
use alloc::vec::Vec;

/// Contents of an inode supported by the read-only filesystem.
pub enum InodeContents {
    File(Vec<u8>),
    /// Directory entries other than `.` and `..`, as (name, inode number) pairs.
    Directory(Vec<(String, u64)>),
}

/// Read-only access to one mounted filesystem.
///
/// Inode numbers belong to this mount. Operations return `None` when
/// a requested entry or its contents cannot be read.
pub trait Filesystem {
    /// Resolve an absolute path to an inode number without loading its contents.
    fn resolve_path(&self, path: &str) -> Option<u64>;

    fn read_inode(&self, ino: u64) -> Option<InodeContents>;
}

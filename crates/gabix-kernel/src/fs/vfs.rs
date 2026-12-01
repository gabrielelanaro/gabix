//! Shared cached inode and open-file cursor implementation.

use super::filesystem::{Filesystem, InodeContents};
use crate::sync::{InterruptGuard, IrqMutex};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

struct Inode<G> {
    data: IrqMutex<Vec<u8>, G>,
}

/// A mounted filesystem with a shared in-memory inode cache.
pub struct Vfs<G> {
    filesystem: Box<dyn Filesystem + Send + Sync>,
    inodes: IrqMutex<BTreeMap<u64, Arc<Inode<G>>>, G>,
}

impl<G: InterruptGuard> Vfs<G> {
    /// Create a VFS over one filesystem implementation.
    pub fn new(filesystem: impl Filesystem + Send + Sync + 'static) -> Self {
        Self {
            filesystem: Box::new(filesystem),
            inodes: IrqMutex::new(BTreeMap::new()),
        }
    }

    /// Resolve a path and open a regular file at cursor position zero.
    ///
    /// Mount traversal and inode reads can perform storage I/O, so they run
    /// before the inode cache lock is acquired. The lock protects only RAM data.
    pub fn open(&self, path: &str) -> Option<Arc<File<G>>> {
        let ino = self.filesystem.resolve_path(path)?;
        let cached = { self.inodes.lock().get(&ino).cloned() };
        let inode = if let Some(inode) = cached {
            inode
        } else {
            let contents = match self.filesystem.read_inode(ino)? {
                InodeContents::File(bytes) => bytes,
                InodeContents::Directory(entries) => encode_directory(entries),
            };
            let mut inodes = self.inodes.lock();
            inodes
                .entry(ino)
                .or_insert_with(|| {
                    Arc::new(Inode {
                        data: IrqMutex::new(contents),
                    })
                })
                .clone()
        };
        Some(Arc::new(File {
            inode,
            cursor: IrqMutex::new(0),
        }))
    }
}

/// An open-file description. Cloning the `Arc<File<G>>` shares its cursor;
/// opening the same path again creates an independent cursor over shared data.
pub struct File<G> {
    inode: Arc<Inode<G>>,
    cursor: IrqMutex<usize, G>,
}

impl<G: InterruptGuard> File<G> {
    /// Return a consistent copy of the complete cached file contents.
    pub fn snapshot(&self) -> Vec<u8> {
        self.inode.data.lock().clone()
    }

    /// Copy bytes from the current cursor and advance it by the number read.
    pub fn read(&self, output: &mut [u8]) -> usize {
        let data = self.inode.data.lock();
        let mut cursor = self.cursor.lock();
        let start = (*cursor).min(data.len());
        let count = output.len().min(data.len() - start);
        output[..count].copy_from_slice(&data[start..start + count]);
        *cursor = start + count;
        count
    }

    /// Write bytes at the current cursor, extending the cached file as needed.
    pub fn write(&self, input: &[u8]) -> Option<usize> {
        let mut data = self.inode.data.lock();
        let mut cursor = self.cursor.lock();
        let start = *cursor;
        let end = start.checked_add(input.len())?;
        if end > data.len() {
            let additional = end - data.len();
            data.try_reserve(additional).ok()?;
            data.resize(end, 0);
        }
        data[start..end].copy_from_slice(input);
        *cursor = end;
        Some(input.len())
    }
}

fn encode_directory(entries: alloc::vec::Vec<(alloc::string::String, u64)>) -> Vec<u8> {
    let mut output = Vec::new();
    for (name, inode) in entries {
        let name = name.as_bytes();
        if name.len() > u8::MAX as usize {
            continue;
        }
        output.push(name.len() as u8);
        output.extend_from_slice(name);
        output.extend_from_slice(&inode.to_le_bytes());
    }
    output
}

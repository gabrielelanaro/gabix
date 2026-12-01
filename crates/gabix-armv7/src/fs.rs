//! ARM's retained VFS and per-process regular-file descriptor tables.

use alloc::sync::Arc;
use gabix_kernel::{
    fs::{
        filesystem::Filesystem,
        vfs::{File, Vfs},
    },
    io::FdTable,
};
use spin::Once;

use crate::{
    interrupts::{IrqGuard, IrqMutex},
    memory,
};

const BOOTSTRAP_FD_SLOT: usize = memory::PROCESS_COUNT;
const FD_TABLE_COUNT: usize = memory::PROCESS_COUNT + 1;

struct MountedFilesystem {
    vfs: Vfs<IrqGuard>,
    tables: IrqMutex<[FdTable<Arc<File<IrqGuard>>>; FD_TABLE_COUNT]>,
}

static MOUNTED: Once<MountedFilesystem> = Once::new();

/// Retain one mounted filesystem and configure each process descriptor table.
/// A second mount is ignored so existing open descriptions keep their inode cache.
pub fn mount(filesystem: impl Filesystem + Send + Sync + 'static, first_fd: usize) {
    MOUNTED.call_once(|| MountedFilesystem {
        vfs: Vfs::new(filesystem),
        tables: IrqMutex::new(core::array::from_fn(|_| FdTable::new(first_fd))),
    });
}

/// Return an independent in-memory copy for the board boot loader.
pub fn read_boot_file(path: &str) -> Option<alloc::vec::Vec<u8>> {
    Some(MOUNTED.get()?.vfs.open(path)?.snapshot())
}

/// Open a regular file and assign an ABI descriptor outside reserved slots.
pub(crate) fn open(path: &str) -> Option<u32> {
    let mounted = MOUNTED.get()?;
    // Ext2 holds its device spin mutex while the polling block driver reads
    // sectors. Keep the single-core scheduler from suspending that owner.
    let open_guard = IrqGuard::enter();
    let file = mounted.vfs.open(path)?;
    drop(open_guard);
    let index = current_table_index();
    let mut tables = mounted.tables.lock();
    let fd = tables[index].insert(file);
    let Ok(fd) = u32::try_from(fd) else {
        tables[index].close(fd);
        return None;
    };
    Some(fd)
}

/// Clone the open-file handle, keeping the descriptor table borrow short.
pub(crate) fn get(fd: u32) -> Option<Arc<File<IrqGuard>>> {
    let mounted = MOUNTED.get()?;
    let index = current_table_index();
    let tables = mounted.tables.lock();
    tables[index].get(fd as usize).cloned()
}

pub(crate) fn close(fd: u32) -> bool {
    let Some(mounted) = MOUNTED.get() else {
        return false;
    };
    let index = current_table_index();
    let mut tables = mounted.tables.lock();
    tables[index].close(fd as usize)
}

/// Drop every descriptor before a finished process table can be reused.
pub(crate) fn release_process(id: usize) {
    reset_table(id);
}

/// Drop foreground-user descriptors before its user-memory region is reused.
pub(crate) fn release_bootstrap() {
    reset_table(BOOTSTRAP_FD_SLOT);
}

fn reset_table(index: usize) {
    let Some(mounted) = MOUNTED.get() else { return };
    let mut tables = mounted.tables.lock();
    tables[index].clear();
}

fn current_table_index() -> usize {
    // A scheduled process owns its identity; the foreground user owns the last
    // table. Callers invoke this while in SVC context on the single core.
    unsafe { crate::scheduler::current_process() }.unwrap_or(BOOTSTRAP_FD_SLOT)
}

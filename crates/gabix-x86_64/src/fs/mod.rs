//! x86 VFS adapter and process-local descriptor entries.

use crate::arch::interrupts::{IrqGuard, IrqMutex};
use alloc::sync::Arc;
use gabix_kernel::fs::filesystem::Filesystem;
use gabix_kernel::fs::vfs::{File as SharedFile, Vfs as SharedVfs};
use gabix_kernel::io::FdTable as SharedFdTable;

pub(crate) type File = SharedFile<IrqGuard>;
type Vfs = SharedVfs<IrqGuard>;

lazy_static::lazy_static! {
    static ref MOUNTED_VFS: IrqMutex<Option<Arc<Vfs>>> = IrqMutex::new(None);
}

/// Mount the filesystem used by path-based syscalls and exec.
pub(crate) fn mount(filesystem: impl Filesystem + Send + Sync + 'static) {
    *MOUNTED_VFS.lock() = Some(Arc::new(Vfs::new(filesystem)));
}

/// Resolve and open a path without holding the mount lock during disk access.
pub(crate) fn open(path: &str) -> Option<Arc<File>> {
    let vfs = MOUNTED_VFS.lock().as_ref()?.clone();
    vfs.open(path)
}

/// Process-local descriptor variants. Regular file behavior and descriptor
/// slot allocation live in kernel-core; sockets remain x86 transport objects.
pub struct FdTable {
    table: SharedFdTable<OpenObject>,
}

#[derive(Clone)]
enum OpenObject {
    File(Arc<File>),
    Socket(Arc<crate::net::socket::UdpSocket>),
    TcpSocket(Arc<crate::net::tcp::TcpSocket>),
}

impl FdTable {
    pub fn new() -> Self {
        Self {
            table: SharedFdTable::new(3),
        }
    }

    pub(crate) fn clone_shallow(&self) -> Self {
        Self {
            table: self.table.clone(),
        }
    }

    pub fn open(&mut self, file: Arc<File>) -> u64 {
        self.table.insert(OpenObject::File(file)) as u64
    }

    pub(crate) fn open_socket(&mut self, socket: Arc<crate::net::socket::UdpSocket>) -> u64 {
        self.table.insert(OpenObject::Socket(socket)) as u64
    }

    pub(crate) fn open_tcp_socket(&mut self, socket: Arc<crate::net::tcp::TcpSocket>) -> u64 {
        self.table.insert(OpenObject::TcpSocket(socket)) as u64
    }

    pub fn get(&self, fd: u64) -> Option<Arc<File>> {
        match self.table.get(usize::try_from(fd).ok()?)? {
            OpenObject::File(file) => Some(file.clone()),
            OpenObject::Socket(_) | OpenObject::TcpSocket(_) => None,
        }
    }

    pub(crate) fn get_socket(&self, fd: u64) -> Option<Arc<crate::net::socket::UdpSocket>> {
        match self.table.get(usize::try_from(fd).ok()?)? {
            OpenObject::Socket(socket) => Some(socket.clone()),
            OpenObject::File(_) | OpenObject::TcpSocket(_) => None,
        }
    }

    pub(crate) fn get_tcp_socket(&self, fd: u64) -> Option<Arc<crate::net::tcp::TcpSocket>> {
        match self.table.get(usize::try_from(fd).ok()?)? {
            OpenObject::TcpSocket(socket) => Some(socket.clone()),
            OpenObject::File(_) | OpenObject::Socket(_) => None,
        }
    }

    pub fn close(&mut self, fd: u64) -> bool {
        usize::try_from(fd)
            .ok()
            .is_some_and(|fd| self.table.close(fd))
    }
}

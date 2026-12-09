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
    Socket(Arc<crate::net::UdpSocket>),
    Tcp(TcpHandle),
}

#[derive(Clone)]
enum TcpHandle {
    Unbound,
    Bound(u16),
    Listener(Arc<crate::net::TcpListener>),
    Stream(Arc<crate::net::TcpStream>),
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

    pub(crate) fn open_socket(&mut self, socket: Arc<crate::net::UdpSocket>) -> u64 {
        self.table.insert(OpenObject::Socket(socket)) as u64
    }

    pub(crate) fn open_tcp_unbound(&mut self) -> u64 {
        self.table.insert(OpenObject::Tcp(TcpHandle::Unbound)) as u64
    }

    pub(crate) fn open_tcp_stream(&mut self, stream: Arc<crate::net::TcpStream>) -> u64 {
        self.table.insert(OpenObject::Tcp(TcpHandle::Stream(stream))) as u64
    }

    pub(crate) fn bind_tcp(&mut self, fd: u64, port: u16, available: impl FnOnce(u16) -> bool) -> bool {
        let Some(fd) = usize::try_from(fd).ok() else {
            return false;
        };
        let Some(OpenObject::Tcp(handle @ TcpHandle::Unbound)) = self.table.get_mut(fd) else {
            return false;
        };
        if !available(port) {
            return false;
        }
        *handle = TcpHandle::Bound(port);
        true
    }

    pub(crate) fn bound_tcp_port(&self, fd: u64) -> Option<u16> {
        match self.table.get(usize::try_from(fd).ok()?)? {
            OpenObject::Tcp(TcpHandle::Bound(port)) => Some(*port),
            _ => None,
        }
    }

    pub(crate) fn set_tcp_listener(&mut self, fd: u64, listener: Arc<crate::net::TcpListener>) -> bool {
        let Some(fd) = usize::try_from(fd).ok() else {
            return false;
        };
        let Some(OpenObject::Tcp(handle @ TcpHandle::Bound(_))) = self.table.get_mut(fd) else {
            return false;
        };
        *handle = TcpHandle::Listener(listener);
        true
    }

    pub(crate) fn can_connect_tcp(&self, fd: u64) -> bool {
        let Some(fd) = usize::try_from(fd).ok() else {
            return false;
        };
        matches!(
            self.table.get(fd),
            Some(OpenObject::Tcp(TcpHandle::Unbound | TcpHandle::Bound(_)))
        )
    }

    pub(crate) fn set_tcp_stream(&mut self, fd: u64, stream: Arc<crate::net::TcpStream>) -> bool {
        let Some(fd) = usize::try_from(fd).ok() else {
            return false;
        };
        let Some(OpenObject::Tcp(handle @ (TcpHandle::Unbound | TcpHandle::Bound(_)))) =
            self.table.get_mut(fd)
        else {
            return false;
        };
        *handle = TcpHandle::Stream(stream);
        true
    }

    pub fn get(&self, fd: u64) -> Option<Arc<File>> {
        match self.table.get(usize::try_from(fd).ok()?)? {
            OpenObject::File(file) => Some(file.clone()),
            OpenObject::Socket(_) | OpenObject::Tcp(_) => None,
        }
    }

    pub(crate) fn get_socket(&self, fd: u64) -> Option<Arc<crate::net::UdpSocket>> {
        match self.table.get(usize::try_from(fd).ok()?)? {
            OpenObject::Socket(socket) => Some(socket.clone()),
            OpenObject::File(_) | OpenObject::Tcp(_) => None,
        }
    }

    pub(crate) fn get_tcp_listener(&self, fd: u64) -> Option<Arc<crate::net::TcpListener>> {
        match self.table.get(usize::try_from(fd).ok()?)? {
            OpenObject::Tcp(TcpHandle::Listener(listener)) => Some(listener.clone()),
            _ => None,
        }
    }

    pub(crate) fn get_tcp_stream(&self, fd: u64) -> Option<Arc<crate::net::TcpStream>> {
        match self.table.get(usize::try_from(fd).ok()?)? {
            OpenObject::Tcp(TcpHandle::Stream(stream)) => Some(stream.clone()),
            _ => None,
        }
    }

    pub fn close(&mut self, fd: u64) -> bool {
        usize::try_from(fd)
            .ok()
            .is_some_and(|fd| self.table.close(fd))
    }
}

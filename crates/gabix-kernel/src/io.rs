//! Architecture-independent file descriptor slots.

use alloc::vec::Vec;

/// A process descriptor table. Cloning the table clones each entry, allowing
/// cloned `Arc` handles to keep referring to the same open-file description.
#[derive(Clone)]
pub struct FdTable<T> {
    entries: Vec<Option<T>>,
    first_fd: usize,
}

impl<T> FdTable<T> {
    /// Create an empty table whose first allocatable descriptor is `first_fd`.
    /// Lower descriptors remain reserved and cannot be looked up or closed.
    pub const fn new(first_fd: usize) -> Self {
        Self {
            entries: Vec::new(),
            first_fd,
        }
    }

    /// Drop every open descriptor when a process exits.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Store a value in the lowest available slot and return its descriptor.
    pub fn insert(&mut self, value: T) -> usize {
        if let Some((fd, slot)) = self
            .entries
            .iter_mut()
            .enumerate()
            .skip(self.first_fd)
            .find(|(_, slot)| slot.is_none())
        {
            *slot = Some(value);
            return fd;
        }
        if self.entries.len() < self.first_fd {
            self.entries.resize_with(self.first_fd, || None);
        }
        let fd = self.entries.len();
        self.entries.push(Some(value));
        fd
    }

    /// Borrow the value stored at `fd`.
    pub fn get(&self, fd: usize) -> Option<&T> {
        if fd < self.first_fd {
            return None;
        }
        self.entries.get(fd)?.as_ref()
    }

    /// Mutably borrow the value stored at `fd`.
    pub fn get_mut(&mut self, fd: usize) -> Option<&mut T> {
        if fd < self.first_fd {
            return None;
        }
        self.entries.get_mut(fd)?.as_mut()
    }

    /// Remove a descriptor, returning whether it held a value.
    pub fn close(&mut self, fd: usize) -> bool {
        if fd < self.first_fd {
            return false;
        }
        self.entries.get_mut(fd).and_then(Option::take).is_some()
    }
}

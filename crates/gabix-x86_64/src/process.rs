//! Process identity, parent/child links, address spaces and file tables.
//!
//! A Task stores the PID used to look up its Process. PIDs increase on each
//! allocation; reaping leaves an empty slot and never reuses that PID.
//! The slot vector therefore grows with total allocations, not live processes.

use crate::fs::FdTable;
use crate::arch::interrupts::IrqMutex;
use crate::memory::AddressSpace;
use crate::println;
use alloc::vec::Vec;
use lazy_static::lazy_static;
use x86_64::structures::paging::PhysFrame;

/// Maximum bytes kept for a process name. This is a fixed kernel-side
/// display name, not a full path.
const PROCESS_NAME_MAX: usize = 32;

// ============================================================
// Pid
// ============================================================

/// A process identifier. A newtype over `u64` so the type system can
/// tell "a PID" apart from "some u64" (a task index, a frame number, a
/// file descriptor, ...). Once a process has been assigned `Pid(N)`, no
/// other process is ever `Pid(N)` — `ProcessTable` never recycles.
///
/// `Copy` because a PID is just a name; handing it around by value is
/// fine and never affects the process it names.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Pid(u64);

/// Register the kernel's first process as PID 0 during task initialization.
/// The boot process owns the bootloader's address space, obtained through
/// `AddressSpace::from_current`.
/// It has no parent and starts with an empty descriptor table.
/// The matching Task registered by task::init_main refers to this PID.
pub(crate) fn init() {
    crate::arch::interrupts::without_interrupts(|| {
        let mut table = PROCESS_TABLE.lock();
        let boot = Process::new("main", None, AddressSpace::from_current(), FdTable::new());
        let pid = table.allocate(boot);
        // The boot process is, by construction, the first allocation.
        assert_eq!(pid, Pid::ZERO, "boot process must be PID 0");
        println!("[process] boot process registered as PID 0");
    });
}

pub(crate) fn allocate_kernel_task(name: &str, parent: Pid) -> Pid {
    let mut table = PROCESS_TABLE.lock();
    table.allocate(Process::new(
        name,
        Some(parent),
        AddressSpace::from_current(),
        FdTable::new(),
    ))
}

// ============================================================
// Process
// ============================================================

/// Fixed-size process display name. Owns its bytes inside `Process`, so
/// exec can store a name read from user memory without leaking it into a
/// static buffer.
#[derive(Copy, Clone)]
struct ProcessName {
    bytes: [u8; PROCESS_NAME_MAX],
    len: usize,
}

/// Reserve a PID so fork can derive stack locations before cloning memory.
pub(crate) fn allocate_fork_child(parent: Pid) -> Pid {
    let mut table = PROCESS_TABLE.lock();
    let fd_table = table
        .get(parent)
        .expect("allocate_fork_child: parent process missing")
        .fd_table
        .clone_shallow();
    table.allocate(Process::new(
        "fork-child",
        Some(parent),
        AddressSpace::from_current(),
        fd_table,
    ))
}

/// Store the forked address space after the caller maps and clones both stacks.
pub(crate) fn finish_fork(parent: Pid, child: Pid, address_space: AddressSpace) {
    let mut table = PROCESS_TABLE.lock();
    table
        .get_mut(child)
        .expect("finish_fork: child process missing")
        .address_space = address_space;
    table
        .get_mut(parent)
        .expect("finish_fork: parent process missing")
        .children
        .push(child);
}

/// Process resources stored in ProcessTable and selected by a Task's PID.
/// Scheduling state and saved kernel-stack registers live in Task.
struct Process {
    /// Parent process, or `None` for the boot process. Set at fork
    /// time; walked by `wait` and for orphan reparenting (later).
    parent: Option<Pid>,
    /// Child PIDs recorded by fork and inspected by wait. Kernel-task spawn
    /// currently sets parent without adding to this list.
    children: Vec<Pid>,
    /// Exit code set by `sys_exit`. `None` while the process runs;
    /// read by the parent's `wait`. Kept until the parent reaps.
    exit_status: Option<i64>,
    /// Human-readable name, for log lines. Owned by the process as a
    /// fixed-size buffer; updated by `exec`.
    name: ProcessName,
    /// This process's address space — the PML4 the CPU should use when
    /// running it. Switched via CR3 on context switch.
    address_space: AddressSpace,
    /// Per-process descriptor entries. Fork clones the entries while sharing
    /// the underlying open-file/socket objects; kernel tasks start empty.
    fd_table: FdTable,
}

pub(crate) fn record_exit(pid: Pid, exit_status: i64) -> Option<Pid> {
    let (parent, old_fd_table) = {
        let mut table = PROCESS_TABLE.lock();
        let process = table.get_mut(pid).expect("record_exit: process missing");
        process.exit_status = Some(exit_status);
        let old_fd_table = core::mem::replace(&mut process.fd_table, FdTable::new());
        (process.parent, old_fd_table)
    };
    drop(old_fd_table);
    parent
}

// ============================================================
// ProcessTable
// ============================================================

/// PID-indexed process slots with constant-time lookup on this 64-bit target.
/// Allocation appends monotonically; removal leaves None without shrinking
/// the vector. Historical slots therefore continue consuming memory.
struct ProcessTable {
    /// Slots indexed by pid. `None` once the process that lived here
    /// has been reaped.
    processes: Vec<Option<Process>>,
}

/// Reap the first matching child in the scheduler's zombie order.
pub(crate) fn reap_zombie_child(
    parent: Pid,
    zombies: impl IntoIterator<Item = Pid>,
    matches: impl Fn(Pid) -> bool,
) -> Option<(Pid, i64)> {
    let mut table = PROCESS_TABLE.lock();
    let pid = zombies.into_iter().find(|&pid| {
        table
            .get(pid)
            .is_some_and(|process| process.parent == Some(parent) && matches(pid))
    })?;
    let child = table
        .remove(pid)
        .expect("reap_zombie_child: child disappeared");
    table
        .get_mut(parent)
        .expect("reap_zombie_child: parent process missing")
        .children
        .retain(|&child| child != pid);
    Some((pid, child.exit_status.unwrap_or(0)))
}

lazy_static! {
    /// The kernel's one process table. Mirrors the `SCHEDULER` pattern:
    /// an `IrqMutex` behind `lazy_static!`. The guard disables interrupts
    /// before acquiring the spinlock and restores the previous IF state
    /// after unlocking, so timer preemption cannot strand the lock owner.
    static ref PROCESS_TABLE: IrqMutex<ProcessTable> = IrqMutex::new(ProcessTable::new());
}

pub(crate) fn has_child(parent: Pid, matches: impl Fn(Pid) -> bool) -> bool {
    PROCESS_TABLE
        .lock()
        .get(parent)
        .expect("has_child: parent process missing")
        .children
        .iter()
        .copied()
        .any(matches)
}

pub(crate) fn with_fd_table<R>(pid: Pid, f: impl FnOnce(&mut FdTable) -> R) -> R {
    let mut table = PROCESS_TABLE.lock();
    let process = table.get_mut(pid).expect("with_fd_table: process missing");
    f(&mut process.fd_table)
}

pub(crate) fn pml4_frame(pid: Pid) -> PhysFrame {
    PROCESS_TABLE
        .lock()
        .get(pid)
        .expect("pml4_frame: process missing")
        .address_space
        .pml4_frame()
}

pub(crate) fn replace_address_space(pid: Pid, new_as: AddressSpace, new_name: &str) -> PhysFrame {
    let mut table = PROCESS_TABLE.lock();
    let process = table
        .get_mut(pid)
        .expect("replace_address_space: process missing");
    process.address_space = new_as;
    process.name.set(new_name);
    println!("[process] pid={} exec: now \"{}\"", pid, process.name);
    process.address_space.pml4_frame()
}

impl ProcessTable {
    const fn new() -> Self {
        ProcessTable {
            processes: Vec::new(),
        }
    }

    /// Append a new slot and use its index as the process identifier.
    fn allocate(&mut self, proc: Process) -> Pid {
        let pid = Pid(self.processes.len() as u64);
        self.processes.push(Some(proc));
        pid
    }

    /// Read-only lookup by pid.
    fn get(&self, pid: Pid) -> Option<&Process> {
        self.processes
            .get(pid.as_u64() as usize)
            .and_then(|slot| slot.as_ref())
    }

    /// Mutable lookup by pid.
    fn get_mut(&mut self, pid: Pid) -> Option<&mut Process> {
        self.processes
            .get_mut(pid.as_u64() as usize)
            .and_then(|slot| slot.as_mut())
    }

    /// Take the Process from its slot and permanently retire the PID.
    /// The caller performs parent/child and Task-state updates separately.
    /// Returning the Process transfers its Rust-owned fields to the caller;
    /// dropping its AddressSpace handle does not reclaim mapped frames.
    fn remove(&mut self, pid: Pid) -> Option<Process> {
        self.processes
            .get_mut(pid.as_u64() as usize)
            .and_then(|slot| slot.take())
    }
}

impl Pid {
    /// The kernel's first process — the one booting the system.
    pub(crate) const ZERO: Pid = Pid(0);

    /// Decode an existing PID from an ABI register or atomic storage.
    pub(crate) const fn from_raw(value: u64) -> Self {
        Pid(value)
    }

    /// The raw `u64` form. Used where the syscall ABI hands a pid back
    /// to user code as a plain integer (`sys_getpid`, `sys_fork`).
    pub(crate) const fn as_u64(self) -> u64 {
        self.0
    }
}

impl core::fmt::Display for Pid {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Display::fmt(&self.0, f)
    }
}

impl core::fmt::Display for ProcessName {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Process {
    fn new(
        name: &str,
        parent: Option<Pid>,
        address_space: AddressSpace,
        fd_table: FdTable,
    ) -> Self {
        Process {
            parent,
            children: Vec::new(),
            exit_status: None,
            name: ProcessName::new(name),
            address_space,
            fd_table,
        }
    }
}

impl ProcessName {
    fn new(name: &str) -> Self {
        let mut process_name = ProcessName::empty();
        process_name.set(name);
        process_name
    }

    const fn empty() -> Self {
        ProcessName {
            bytes: [0; PROCESS_NAME_MAX],
            len: 0,
        }
    }

    /// Keep at most PROCESS_NAME_MAX bytes. Truncation currently uses a byte
    /// boundary, which can split a UTF-8 character; see as_str's limitation.
    fn set(&mut self, name: &str) {
        let bytes = name.as_bytes();
        let len = bytes.len().min(PROCESS_NAME_MAX);
        self.bytes[..len].copy_from_slice(&bytes[..len]);
        if len < PROCESS_NAME_MAX {
            self.bytes[len..].fill(0);
        }
        self.len = len;
    }

    fn as_str(&self) -> &str {
        // TODO: set() can truncate inside a UTF-8 character, so this unchecked
        // conversion is only valid when the retained prefix ends on a character
        // boundary. Existing ASCII names satisfy it; arbitrary names may not.
        unsafe { core::str::from_utf8_unchecked(&self.bytes[..self.len]) }
    }
}

use super::*;
use gabix_kernel::memory::FRAME_SIZE;

// ============================================================
// VirtQueue — the shared-memory ring buffer (Lesson 7)
// ============================================================

/// Bytes occupied by one descriptor entry: addr(8) + len(4) + flags(2) + next(2).
const VIRTQ_DESC_SIZE: usize = 16;
// Both rings start with u16 flags and a u16 index, then their entries.
const RING_INDEX_OFFSET: u64 = 2;
const RING_ENTRIES_OFFSET: u64 = 4;
const RING_FIXED_BYTES: usize = 6; // flags + index + optional event field
const AVAILABLE_ENTRY_BYTES: usize = 2; // descriptor head index
const USED_ENTRY_BYTES: usize = 8; // descriptor head (u32), written bytes (u32)
const USED_LENGTH_OFFSET: u64 = 4;

// Descriptor flags (bits in the `flags` field).
const VIRTQ_DESC_F_NEXT: u16 = 0x01;
const VIRTQ_DESC_F_DEVICE_WRITES: u16 = 0x02;

/// Layout of one descriptor entry. `repr(C)` guarantees the fields land
/// at the spec-mandated offsets: addr at 0, len at 8, flags at 12, next at 14.
#[repr(C)]
struct VirtqDesc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

/// One DMA buffer and the device's access to it.
pub(super) struct DmaBuffer {
    address: u64,
    len: u32,
    flags: u16,
}

impl DmaBuffer {
    pub(super) fn device_reads(address: u64, len: u32) -> Self {
        Self {
            address,
            len,
            flags: 0,
        }
    }

    pub(super) fn device_writes(address: u64, len: u32) -> Self {
        Self {
            address,
            len,
            flags: VIRTQ_DESC_F_DEVICE_WRITES,
        }
    }
}

/// The queue reserves these descriptors until the caller reclaims the chain.
pub(super) struct SubmittedChain<const N: usize> {
    indices: [u16; N],
}

impl VirtQueue {
    /// Allocate the three regions for a queue of `queue_size` entries.
    /// Each region gets its own 4 KiB frame, zeroed so the device starts
    /// from a clean state.
    pub(super) fn new(queue_size: u16) -> Self {
        let q = queue_size as usize;
        let desc_bytes = q * VIRTQ_DESC_SIZE;
        let avail_bytes = RING_FIXED_BYTES + q * AVAILABLE_ENTRY_BYTES; // flags + idx + ring + used_event
        let used_bytes = RING_FIXED_BYTES + q * USED_ENTRY_BYTES; // flags + idx + ring entries + avail_event

        // Assert our single-frame-per-region assumption. Larger queues
        // would need multi-frame allocations; we don't need that yet.
        assert!(
            desc_bytes <= FRAME_SIZE as usize,
            "descriptor table doesn't fit in one frame"
        );
        assert!(
            avail_bytes <= FRAME_SIZE as usize,
            "available ring doesn't fit in one frame"
        );
        assert!(
            used_bytes <= FRAME_SIZE as usize,
            "used ring doesn't fit in one frame"
        );

        let (desc_phys, desc_virt) = alloc_zeroed_frame("out of frames for descriptor table");
        let (avail_phys, avail_virt) = alloc_zeroed_frame("out of frames for available ring");
        let (used_phys, used_virt) = alloc_zeroed_frame("out of frames for used ring");

        println!("[virtio] virtqueue allocated (queue_size={})", queue_size);
        println!(
            "[virtio]   descriptor table: virt 0x{:X} phys 0x{:X} ({} bytes used / 4096)",
            desc_virt, desc_phys, desc_bytes
        );
        println!(
            "[virtio]   available ring:   virt 0x{:X} phys 0x{:X} ({} bytes used / 4096)",
            avail_virt, avail_phys, avail_bytes
        );
        println!(
            "[virtio]   used ring:        virt 0x{:X} phys 0x{:X} ({} bytes used / 4096)",
            used_virt, used_phys, used_bytes
        );

        Self {
            queue_size,
            desc_virt,
            avail_virt,
            used_virt,
            desc_phys,
            avail_phys,
            used_phys,
            free_list: (0..queue_size).collect(),
            last_used_idx: 0,
        }
    }

    pub(super) fn queue_size(&self) -> u16 {
        self.queue_size
    }

    pub(super) fn desc_phys(&self) -> u64 {
        self.desc_phys
    }

    pub(super) fn avail_phys(&self) -> u64 {
        self.avail_phys
    }

    pub(super) fn used_phys(&self) -> u64 {
        self.used_phys
    }

    /// Number of descriptors currently free.
    pub(super) fn num_free(&self) -> usize {
        self.free_list.len()
    }

    /// Diagnostic: snapshot of (avail_idx, used_idx, last_used_idx) for
    /// debugging queue state. Useful when a request seems to vanish.
    pub(super) fn debug_state(&self) -> (u16, u16, u16) {
        let avail_idx_atomic: *const AtomicU16 =
            (self.avail_virt + RING_INDEX_OFFSET) as *const AtomicU16;
        let used_idx_atomic: *const AtomicU16 =
            (self.used_virt + RING_INDEX_OFFSET) as *const AtomicU16;
        let avail = unsafe { (*avail_idx_atomic).load(Ordering::Acquire) };
        let used = unsafe { (*used_idx_atomic).load(Ordering::Acquire) };
        (avail, used, self.last_used_idx)
    }

    /// Allocate, link, and publish a chain in device buffer order.
    /// Submitted buffers must stay available until the device returns the chain.
    pub(super) fn submit<const N: usize>(&mut self, buffers: [DmaBuffer; N]) -> SubmittedChain<N> {
        assert!(
            N > 0 && self.free_list.len() >= N,
            "no free descriptors for chain"
        );
        let indices = core::array::from_fn(|_| self.free_list.pop().unwrap());
        for (position, (index, buffer)) in indices.iter().copied().zip(buffers).enumerate() {
            let next = indices.get(position + 1).copied();
            let flags = buffer.flags | if next.is_some() { VIRTQ_DESC_F_NEXT } else { 0 };
            self.write_descriptor(index, buffer.address, buffer.len, flags, next.unwrap_or(0));
        }

        let chain = SubmittedChain { indices };
        self.publish(chain.head());
        chain
    }

    /// Fill a descriptor before publishing its chain. The caller owns this
    /// in-range slot until submission. Volatile writes preserve the accesses;
    /// `publish` orders them before the device sees the available index.
    fn write_descriptor(&self, idx: u16, addr: u64, len: u32, flags: u16, next: u16) {
        let entry_virt = self.desc_virt + (idx as u64) * VIRTQ_DESC_SIZE as u64;
        // SAFETY: `idx` is in range (caller contract), `entry_virt`
        // points at one descriptor inside the descriptor-table frame,
        // which we own and which is reachable via the direct map.
        unsafe {
            let ptr = entry_virt as *mut VirtqDesc;
            write_volatile(&mut (*ptr).addr, addr);
            write_volatile(&mut (*ptr).len, len);
            write_volatile(&mut (*ptr).flags, flags);
            write_volatile(&mut (*ptr).next, next);
        }
    }

    /// Reuse a completed receive chain from this queue with the same buffer.
    pub(super) fn repost(&mut self, chain: &SubmittedChain<1>) {
        self.publish(chain.head());
    }

    /// Return the descriptors of a completed chain from this queue.
    pub(super) fn reclaim<const N: usize>(&mut self, chain: SubmittedChain<N>) {
        self.free_list.extend(chain.indices);
    }

    /// Publish a chain head. The caller notifies the device after publication.
    /// Release ordering publishes descriptor and ring writes before the index.
    fn publish(&mut self, head_index: u16) {
        let q = self.queue_size as u64;

        // Pointer to avail->idx (offset 2 from the region base).
        // SAFETY: this aligned field lies inside the queue's allocated frame.
        let idx_atomic: *const AtomicU16 =
            (self.avail_virt + RING_INDEX_OFFSET) as *const AtomicU16;

        // Read current idx. Relaxed is fine here — no other publication
        // depends on this read.
        let old_idx = unsafe { (*idx_atomic).load(Ordering::Relaxed) };

        // Write the head descriptor index into ring[old_idx % N].
        // Offset 4 (past flags + idx) + slot * 2 bytes.
        let slot = (old_idx as u64) % q;
        let ring_entry_virt =
            self.avail_virt + RING_ENTRIES_OFFSET + slot * AVAILABLE_ENTRY_BYTES as u64;
        unsafe {
            write_volatile(ring_entry_virt as *mut u16, head_index);
        }

        // Release publishes the descriptor and ring entry before the new index.
        unsafe { (*idx_atomic).fetch_add(1, Ordering::Release) };
    }

    /// Wait for the next completion while preserving the caller's interrupt flag.
    pub(super) fn wait_completion(&mut self) -> (u32, u32) {
        let interrupts_were_enabled = x86_64::instructions::interrupts::are_enabled();
        // Check with interrupts disabled, then enable-and-halt to avoid missing
        // a completion interrupt between the empty check and sleep. No timeout.
        let completion = loop {
            x86_64::instructions::interrupts::disable();
            if let Some(completion) = self.poll_completion() {
                break completion;
            }
            x86_64::instructions::interrupts::enable_and_hlt();
        };
        if interrupts_were_enabled {
            x86_64::instructions::interrupts::enable();
        }
        completion
    }

    /// Poll the used ring for new completions. Returns `Some((id, len))`
    /// if a new completion has arrived since the last call, `None` if no
    /// new completions.
    ///
    /// - `id` is the head descriptor index the kernel originally
    ///   submitted — use it to find and free the chain.
    /// - `len` counts device-written bytes across the chain, including status
    ///   bytes for block requests. The caller interprets device-specific data.
    ///
    /// Acquire ordering keeps subsequent entry reads after the index read.
    /// VirtIO requires the device to publish its writes before advancing idx.
    pub(super) fn poll_completion(&mut self) -> Option<(u32, u32)> {
        let q = self.queue_size as u64;

        // Pointer to used->idx (offset 2 from region base).
        let idx_atomic: *const AtomicU16 = (self.used_virt + RING_INDEX_OFFSET) as *const AtomicU16;

        // Observe device completion before reading the used entry.
        let current = unsafe { (*idx_atomic).load(Ordering::Acquire) };

        if current == self.last_used_idx {
            return None;
        }

        // Read the entry at last_used_idx % N. Layout: offset 4 (past
        // flags+idx), each entry is 8 bytes (id u32, len u32).
        let slot = (self.last_used_idx as u64) % q;
        let entry_virt = self.used_virt + RING_ENTRIES_OFFSET + slot * USED_ENTRY_BYTES as u64;
        let (id, len) = unsafe {
            (
                read_volatile(entry_virt as *const u32),
                read_volatile((entry_virt + USED_LENGTH_OFFSET) as *const u32),
            )
        };

        self.last_used_idx = self.last_used_idx.wrapping_add(1);

        Some((id, len))
    }
}

/// Allocate one 4 KiB frame, zero it via the direct map, and return `(phys, virt)`.
pub(super) fn alloc_zeroed_frame(purpose: &str) -> (u64, u64) {
    let frame = crate::frame_allocator::allocate().expect(purpose);
    let phys = frame * FRAME_SIZE;
    let virt = phys + crate::memory::phys_offset();
    unsafe {
        core::ptr::write_bytes(virt as *mut u8, 0, FRAME_SIZE as usize);
    }
    (phys, virt)
}

/// A split virtqueue: three regions in guest memory that the kernel and
/// the device use to exchange requests.
///
/// Each region is allocated as a single 4 KiB frame from the frame allocator.
/// This exceeds the split queue's 16/2/4-byte alignment requirements and
/// supplies contiguous storage. The frame is reachable from kernel code via
/// the bootloader's direct map (`phys_offset() + phys`).
///
/// For `queue_size <= 64`, each region fits in one frame:
///   - descriptor table: 64 × 16 = 1024 B
///   - available ring:    2 + 2 + (64 × 2) + 2 = 134 B
///   - used ring:         2 + 2 + (64 × 8) + 2 = 518 B
pub(super) struct VirtQueue {
    queue_size: u16,

    // Virtual addresses — kernel-side access via the direct map.
    desc_virt: u64,
    avail_virt: u64,
    used_virt: u64,

    // Physical addresses — what we write into common config so the
    // device knows where to DMA.
    desc_phys: u64,
    avail_phys: u64,
    used_phys: u64,

    // Free descriptor indices. Treated as a stack — pop on alloc,
    // push on free. O(1) both ways, no fragmentation.
    free_list: alloc::vec::Vec<u16>,

    /// Last `used->idx` we processed. Initialized to 0 (no completions
    /// seen yet). Used by `poll_completion` to detect new entries.
    last_used_idx: u16,
}

impl<const N: usize> SubmittedChain<N> {
    pub(super) fn head(&self) -> u16 {
        self.indices[0]
    }
}

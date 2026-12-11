//! Shared modern VirtIO MMIO transport and split-queue ring types for QEMU virt.
//! See VirtIO 1.2 sections 2.7 (split queues) and 4.2 (MMIO).

use core::arch::asm;

pub mod block;
pub mod network;

// QEMU virt board address map: 32 transports, each occupying 512 bytes.
const MMIO_START: usize = 0x0a00_0000;
const MMIO_STRIDE: usize = 0x200;
const MMIO_TRANSPORTS: usize = 32;

const MAGIC: usize = 0x000;
const VERSION: usize = 0x004;
const DEVICE_ID: usize = 0x008;
const DEVICE_FEATURES: usize = 0x010;
const DEVICE_FEATURES_SEL: usize = 0x014;
const DRIVER_FEATURES: usize = 0x020;
const DRIVER_FEATURES_SEL: usize = 0x024;
const QUEUE_SEL: usize = 0x030;
const QUEUE_NUM_MAX: usize = 0x034;
const QUEUE_NUM: usize = 0x038;
const QUEUE_READY: usize = 0x044;
const QUEUE_NOTIFY: usize = 0x050;
const STATUS: usize = 0x070;
const QUEUE_DESC_LOW: usize = 0x080;
const QUEUE_DRIVER_LOW: usize = 0x090;
const QUEUE_DEVICE_LOW: usize = 0x0a0;
const DEVICE_CONFIG: usize = 0x100;

const VIRTIO_MAGIC: u32 = 0x7472_6976;
const MODERN_MMIO_VERSION: u32 = 2;
const FEATURE_WORD_LOW: u32 = 0;
const FEATURE_WORD_HIGH: u32 = 1;
// VIRTIO_F_VERSION_1 is bit 32, exposed as bit 0 of feature word 1.
const FEATURE_VERSION_1_IN_HIGH_WORD: u32 = 1 << 0;
const DEVICE_RESET: u32 = 0;
const QUEUE_ENABLED: u32 = 1;
const STATUS_ACKNOWLEDGE: u32 = 1;
const STATUS_DRIVER: u32 = 2;
const STATUS_DRIVER_OK: u32 = 4;
const STATUS_FEATURES_OK: u32 = 8;

const QUEUE_SIZE: usize = 8;
const DESC_NEXT: u16 = 1;
const DESC_DEVICE_WRITES: u16 = 2;

#[derive(Clone, Copy)]
#[repr(C)]
struct Descriptor {
    address: u64,
    len: u32,
    flags: u16,
    next: u16,
}

const EMPTY_DESCRIPTOR: Descriptor = Descriptor {
    address: 0,
    len: 0,
    flags: 0,
    next: 0,
};

#[repr(C, align(4096))]
struct DescriptorTable([Descriptor; QUEUE_SIZE]);

#[repr(C, align(4096))]
struct AvailableRing {
    flags: u16,
    index: u16,
    ring: [u16; QUEUE_SIZE],
    used_event: u16,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct UsedElement {
    id: u32,
    len: u32,
}

const EMPTY_USED: UsedElement = UsedElement { id: 0, len: 0 };

#[repr(C, align(4096))]
struct UsedRing {
    flags: u16,
    index: u16,
    ring: [UsedElement; QUEUE_SIZE],
    available_event: u16,
}

struct MmioTransport {
    base: usize,
}

impl MmioTransport {
    /// Scan the 32 QEMU virt MMIO slots for a modern device matching `device_id`.
    unsafe fn probe(device_id: u32, mut init: impl FnMut(&Self) -> bool) -> Option<Self> {
        for index in 0..MMIO_TRANSPORTS {
            let base = MMIO_START + index * MMIO_STRIDE;
            if read32(base + MAGIC) == VIRTIO_MAGIC
                && read32(base + VERSION) == MODERN_MMIO_VERSION
                && read32(base + DEVICE_ID) == device_id
            {
                let transport = Self { base };
                if init(&transport) {
                    return Some(transport);
                }
            }
        }
        None
    }

    /// Reset, acknowledge, negotiate `required_low` + `VIRTIO_F_VERSION_1`, and verify `FEATURES_OK`.
    unsafe fn negotiate_features(&self, required_low: u32) -> bool {
        write32(self.base + STATUS, DEVICE_RESET);
        write32(self.base + STATUS, STATUS_ACKNOWLEDGE | STATUS_DRIVER);

        if required_low != 0 {
            write32(self.base + DEVICE_FEATURES_SEL, FEATURE_WORD_LOW);
            if read32(self.base + DEVICE_FEATURES) & required_low != required_low {
                return false;
            }
        }
        write32(self.base + DEVICE_FEATURES_SEL, FEATURE_WORD_HIGH);
        if read32(self.base + DEVICE_FEATURES) & FEATURE_VERSION_1_IN_HIGH_WORD == 0 {
            return false;
        }
        write32(self.base + DRIVER_FEATURES_SEL, FEATURE_WORD_LOW);
        write32(self.base + DRIVER_FEATURES, required_low);
        write32(self.base + DRIVER_FEATURES_SEL, FEATURE_WORD_HIGH);
        write32(self.base + DRIVER_FEATURES, FEATURE_VERSION_1_IN_HIGH_WORD);

        let feature_status = STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK;
        write32(self.base + STATUS, feature_status);
        read32(self.base + STATUS) & STATUS_FEATURES_OK != 0
    }

    /// Zero a queue's rings, run optional pre-ready setup, bind addresses, and mark ready.
    unsafe fn configure_queue(
        &self,
        queue: u32,
        descriptors: *mut DescriptorTable,
        available: *mut AvailableRing,
        used: *mut UsedRing,
        prepare: impl FnOnce(&mut DescriptorTable, &mut AvailableRing),
    ) -> bool {
        write32(self.base + QUEUE_SEL, queue);
        if read32(self.base + QUEUE_NUM_MAX) < QUEUE_SIZE as u32 {
            return false;
        }
        write32(self.base + QUEUE_NUM, QUEUE_SIZE as u32);
        core::ptr::write_bytes(descriptors, 0, 1);
        core::ptr::write_bytes(available, 0, 1);
        core::ptr::write_bytes(used, 0, 1);
        prepare(&mut *descriptors, &mut *available);
        write_address(self.base + QUEUE_DESC_LOW, descriptors as u64);
        write_address(self.base + QUEUE_DRIVER_LOW, available as u64);
        write_address(self.base + QUEUE_DEVICE_LOW, used as u64);
        write32(self.base + QUEUE_READY, QUEUE_ENABLED);
        true
    }

    unsafe fn set_driver_ok(&self) {
        write32(
            self.base + STATUS,
            STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK,
        );
    }

    unsafe fn read_config_byte(&self, offset: usize) -> u8 {
        core::ptr::read_volatile((self.base + DEVICE_CONFIG + offset) as *const u8)
    }

    /// Publish `head` into `available`, issue memory barriers, and notify `queue`.
    unsafe fn publish_and_notify(&self, queue: u32, available: *mut AvailableRing, head: u16) {
        let available = &mut *available;
        let index = core::ptr::read_volatile(&available.index);
        core::ptr::write_volatile(&mut available.ring[index as usize % QUEUE_SIZE], head);
        order_device_memory();
        core::ptr::write_volatile(&mut available.index, index.wrapping_add(1));
        self.notify(queue);
    }

    unsafe fn notify(&self, queue: u32) {
        order_device_memory();
        write32(self.base + QUEUE_NOTIFY, queue);
    }

    /// Spin until `used.index` advances past `*last_used`, then update `*last_used`.
    unsafe fn wait_used(&self, used: *const UsedRing, last_used: &mut u16) {
        let used = &*used;
        while core::ptr::read_volatile(&used.index) == *last_used {
            core::hint::spin_loop();
        }
        *last_used = last_used.wrapping_add(1);
        order_device_memory();
    }
}

unsafe fn read32(address: usize) -> u32 {
    core::ptr::read_volatile(address as *const u32)
}

// MMIO splits each 64-bit queue address into adjacent low/high 32-bit words.
unsafe fn write_address(low_register: usize, address: u64) {
    write32(low_register, address as u32);
    write32(low_register + 4, (address >> 32) as u32);
}

unsafe fn write32(address: usize, value: u32) {
    core::ptr::write_volatile(address as *mut u32, value);
}

fn order_device_memory() {
    unsafe {
        asm!("dmb", options(nostack, preserves_flags));
    }
}

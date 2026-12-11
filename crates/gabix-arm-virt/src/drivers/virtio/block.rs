//! QEMU virt block device using the modern VirtIO MMIO transport.
//! One synchronous read owns the shared request buffers until completion.
//! See VirtIO 1.2 sections 2.7 (split queues), 4.2 (MMIO), and 5.2 (block).

use super::{
    AvailableRing, Descriptor, DescriptorTable, MmioTransport, UsedRing, DESC_DEVICE_WRITES,
    DESC_NEXT, EMPTY_DESCRIPTOR, EMPTY_USED, QUEUE_SIZE,
};
use gabix_kernel::device::{BlockDevice, BlockError};

const VIRTIO_BLOCK_DEVICE: u32 = 2;
const REQUEST_QUEUE: u32 = 0;
const SECTOR_BYTES: usize = 512;
// Every request uses this chain: header -> sector data -> completion status.
const HEADER_DESCRIPTOR: usize = 0;
const DATA_DESCRIPTOR: usize = 1;
const STATUS_DESCRIPTOR: usize = 2;
const REQUEST_READ_SECTOR: u32 = 0;
const REQUEST_STATUS_PENDING: u8 = 0xff;
const REQUEST_STATUS_OK: u8 = 0;

#[repr(C, align(16))]
struct RequestHeader {
    request_type: u32,
    reserved: u32,
    sector: u64,
}

#[repr(C, align(512))]
struct Sector([u8; SECTOR_BYTES]);

static mut DESCRIPTORS: DescriptorTable = DescriptorTable([EMPTY_DESCRIPTOR; QUEUE_SIZE]);
static mut AVAILABLE: AvailableRing = AvailableRing {
    flags: 0,
    index: 0,
    ring: [0; QUEUE_SIZE],
    used_event: 0,
};
static mut USED: UsedRing = UsedRing {
    flags: 0,
    index: 0,
    ring: [EMPTY_USED; QUEUE_SIZE],
    available_event: 0,
};
static mut HEADER: RequestHeader = RequestHeader {
    request_type: REQUEST_READ_SECTOR,
    reserved: 0,
    sector: 0,
};
static mut DATA: Sector = Sector([0; SECTOR_BYTES]);
static mut REQUEST_STATUS: u8 = REQUEST_STATUS_PENDING;

pub(crate) struct VirtioBlock {
    transport: MmioTransport,
    last_used: u16,
}

impl BlockDevice for VirtioBlock {
    fn read_sector(&mut self, sector: u64) -> Result<[u8; SECTOR_BYTES], BlockError> {
        unsafe { self.submit_read(sector) }
    }
}

impl VirtioBlock {
    pub unsafe fn probe() -> Option<Self> {
        let transport = MmioTransport::probe(VIRTIO_BLOCK_DEVICE, |transport| {
            if !transport.negotiate_features(0) {
                return false;
            }
            if !transport.configure_queue(
                REQUEST_QUEUE,
                core::ptr::addr_of_mut!(DESCRIPTORS),
                core::ptr::addr_of_mut!(AVAILABLE),
                core::ptr::addr_of_mut!(USED),
                |_, _| {},
            ) {
                return false;
            }
            transport.set_driver_ok();
            true
        })?;
        Some(Self {
            transport,
            last_used: 0,
        })
    }

    /// Polls the used ring until the device completes this read, with no timeout.
    /// The caller must serialize access to the module's shared request buffers.
    unsafe fn submit_read(&mut self, sector: u64) -> Result<[u8; SECTOR_BYTES], BlockError> {
        core::ptr::write_volatile(
            core::ptr::addr_of_mut!(HEADER),
            RequestHeader {
                request_type: REQUEST_READ_SECTOR,
                reserved: 0,
                sector,
            },
        );
        core::ptr::write_bytes(
            core::ptr::addr_of_mut!(DATA.0).cast::<u8>(),
            0,
            SECTOR_BYTES,
        );
        core::ptr::write_volatile(
            core::ptr::addr_of_mut!(REQUEST_STATUS),
            REQUEST_STATUS_PENDING,
        );

        // The device reads our header, then writes the sector and status byte.
        let descriptors = &mut *core::ptr::addr_of_mut!(DESCRIPTORS);
        core::ptr::write_volatile(
            &mut descriptors.0[HEADER_DESCRIPTOR],
            Descriptor {
                address: core::ptr::addr_of!(HEADER) as u64,
                len: core::mem::size_of::<RequestHeader>() as u32,
                flags: DESC_NEXT,
                next: DATA_DESCRIPTOR as u16,
            },
        );
        core::ptr::write_volatile(
            &mut descriptors.0[DATA_DESCRIPTOR],
            Descriptor {
                address: core::ptr::addr_of!(DATA) as u64,
                len: SECTOR_BYTES as u32,
                flags: DESC_NEXT | DESC_DEVICE_WRITES,
                next: STATUS_DESCRIPTOR as u16,
            },
        );
        core::ptr::write_volatile(
            &mut descriptors.0[STATUS_DESCRIPTOR],
            Descriptor {
                address: core::ptr::addr_of!(REQUEST_STATUS) as u64,
                len: 1,
                flags: DESC_DEVICE_WRITES,
                next: 0,
            },
        );

        self.transport.publish_and_notify(
            REQUEST_QUEUE,
            core::ptr::addr_of_mut!(AVAILABLE),
            HEADER_DESCRIPTOR as u16,
        );
        self.transport
            .wait_used(core::ptr::addr_of!(USED), &mut self.last_used);

        let status = core::ptr::read_volatile(core::ptr::addr_of!(REQUEST_STATUS));
        if status != REQUEST_STATUS_OK {
            return Err(BlockError::Controller(u32::from(status)));
        }

        let mut result = [0u8; SECTOR_BYTES];
        let data = core::ptr::addr_of!(DATA.0).cast::<u8>();
        for (offset, byte) in result.iter_mut().enumerate() {
            *byte = core::ptr::read_volatile(data.add(offset));
        }
        Ok(result)
    }
}

unsafe impl Send for VirtioBlock {}

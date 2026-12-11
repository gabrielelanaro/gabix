use super::queue::{alloc_zeroed_frame, DmaBuffer};
use super::*;
use gabix_kernel::memory::FRAME_SIZE;

const REQUEST_QUEUE: u16 = 0;
const REQUEST_INTERRUPT_ENTRY: u16 = 0;
const SECTOR_BYTES: usize = 512;
const VIRTIO_BLK_T_IN: u32 = 0;
const VIRTIO_BLK_S_OK: u8 = 0;

/// Driver state for the virtio-blk device.
pub(crate) struct VirtioBlk {
    transport: VirtioPciTransport,
    queue: VirtQueue,
}

impl crate::drivers::BlockDevice for VirtioBlk {
    fn read_sector(
        &mut self,
        sector: u64,
    ) -> Result<[u8; SECTOR_BYTES], gabix_kernel::device::BlockError> {
        VirtioBlk::read_sector(self, sector)
    }
}

impl VirtioBlk {
    /// Find the virtio-blk device and initialize it for sector reads.
    pub(crate) fn probe(queue_size: u16) -> Option<Self> {
        let dev = pci_bus::find_virtio_blk()?;
        let transport = VirtioPciTransport::probe(dev, "virtio")?;
        let driver = Self {
            transport,
            queue: VirtQueue::new(queue_size),
        };
        driver.transport.reset_and_acknowledge("virtio");
        driver.transport.negotiate_features("virtio", 0, false);
        driver.transport.set_driver_ok("virtio");
        driver
            .transport
            .configure_queue_at("virtio", REQUEST_QUEUE, &driver.queue, "virtio-blk request");
        driver.transport.configure_queue_interrupt(
            "virtio",
            REQUEST_QUEUE,
            REQUEST_INTERRUPT_ENTRY,
            crate::arch::interrupts::VIRTIO_BLK_VECTOR,
        );
        Some(driver)
    }

    /// Read one sector synchronously: submit header/data/status descriptors,
    /// wait for completion, and copy the sector bytes once the status is OK.
    ///
    /// Each call allocates three frames (12 KiB) that are currently retained.
    /// Repeated reads therefore consume memory; buffer reclamation is pending.
    fn read_sector(
        &mut self,
        sector: u64,
    ) -> Result<[u8; SECTOR_BYTES], gabix_kernel::device::BlockError> {
        println!("[virtio] read_sector({})", sector);
        let buffers = BlkBuffers::new();
        let req = VirtioBlkReq::new_read(sector);
        buffers.write_header(&req);

        let chain = self.queue.submit([
            DmaBuffer::device_reads(
                buffers.header_phys,
                core::mem::size_of::<VirtioBlkReq>() as u32,
            ),
            DmaBuffer::device_writes(buffers.data_phys, SECTOR_BYTES as u32),
            DmaBuffer::device_writes(buffers.status_phys, 1),
        ]);
        self.transport.kick_queue(REQUEST_QUEUE);
        let _ = self.queue.wait_completion();
        if crate::arch::interrupts::VIRTIO_BLK_INTERRUPTS.load(Ordering::Acquire) > 0
            && FIRST_DISK_COMPLETION_REPORTED
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            println!("[virtio] first disk completion delivered by MSI-X");
        }

        let status = buffers.read_status();
        self.queue.reclaim(chain);
        if status != VIRTIO_BLK_S_OK {
            return Err(gabix_kernel::device::BlockError::Controller(u32::from(
                status,
            )));
        }

        let mut block = [0u8; SECTOR_BYTES];
        buffers.copy_data(&mut block);
        Ok(block)
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct VirtioBlkReq {
    type_: u32,
    reserved: u32,
    sector: u64,
}

impl VirtioBlkReq {
    fn new_read(sector: u64) -> Self {
        Self {
            type_: VIRTIO_BLK_T_IN,
            reserved: 0,
            sector,
        }
    }
}

/// Three DMA buffers: request header, sector bytes, and completion status.
struct BlkBuffers {
    header_virt: u64,
    data_virt: u64,
    status_virt: u64,
    header_phys: u64,
    data_phys: u64,
    status_phys: u64,
}

impl BlkBuffers {
    fn new() -> Self {
        let (header_phys, header_virt) = alloc_zeroed_frame("out of frames for blk request header");
        let (data_phys, data_virt) = alloc_zeroed_frame("out of frames for blk data buffer");
        let (status_phys, status_virt) = alloc_zeroed_frame("out of frames for blk status byte");
        Self {
            header_virt,
            data_virt,
            status_virt,
            header_phys,
            data_phys,
            status_phys,
        }
    }

    fn write_header(&self, req: &VirtioBlkReq) {
        unsafe {
            core::ptr::write_volatile(self.header_virt as *mut VirtioBlkReq, *req);
        }
    }

    fn read_status(&self) -> u8 {
        unsafe { core::ptr::read_volatile(self.status_virt as *const u8) }
    }

    fn copy_data(&self, out: &mut [u8]) {
        assert!(
            out.len() <= FRAME_SIZE as usize,
            "copy_data asked for too many bytes"
        );
        unsafe {
            for (i, byte) in out.iter_mut().enumerate() {
                *byte = core::ptr::read_volatile((self.data_virt + i as u64) as *const u8);
            }
        }
    }
}

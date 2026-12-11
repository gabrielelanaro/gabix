//! QEMU virt network adapter with one transmit and one receive buffer.
//! Transmit waits for completion; receive checks once and returns if empty.
//! VirtIO 1.2 sections 2.7, 4.2 and 5.1 define the queues and packet header.

use super::{
    order_device_memory, AvailableRing, Descriptor, DescriptorTable, MmioTransport, UsedRing,
    DESC_DEVICE_WRITES, DESC_NEXT, EMPTY_DESCRIPTOR, EMPTY_USED, QUEUE_SIZE,
};
use gabix_kernel::device::{EthernetFrame, FrameDevice, MAX_ETHERNET_FRAME_LEN};

const VIRTIO_NET_DEVICE: u32 = 1;
const VIRTIO_NET_F_MAC: u32 = 1 << 5;
const RX_QUEUE: u32 = 0;
const TX_QUEUE: u32 = 1;
// Modern header: flags, segmentation/checksum fields, and buffer count.
const VIRTIO_NET_HEADER_BYTES: usize = 12;
const MIN_ETHERNET_BYTES_WITHOUT_FCS: usize = 60;
const RX_BUFFER_LEN: usize = 2048;
const TX_HEADER_DESCRIPTOR: usize = 0;
const TX_FRAME_DESCRIPTOR: usize = 1;
const RX_BUFFER_DESCRIPTOR: usize = 0;

#[repr(C, align(16))]
struct NetHeader([u8; VIRTIO_NET_HEADER_BYTES]);

#[repr(C, align(64))]
struct FrameBuffer([u8; MAX_ETHERNET_FRAME_LEN]);

#[repr(C, align(4096))]
struct ReceiveBuffer([u8; RX_BUFFER_LEN]);

static mut TX_DESCRIPTORS: DescriptorTable = DescriptorTable([EMPTY_DESCRIPTOR; QUEUE_SIZE]);
static mut TX_AVAILABLE: AvailableRing = AvailableRing {
    flags: 0,
    index: 0,
    ring: [0; QUEUE_SIZE],
    used_event: 0,
};
static mut TX_USED: UsedRing = UsedRing {
    flags: 0,
    index: 0,
    ring: [EMPTY_USED; QUEUE_SIZE],
    available_event: 0,
};
static mut TX_HEADER: NetHeader = NetHeader([0; VIRTIO_NET_HEADER_BYTES]);
static mut TX_FRAME: FrameBuffer = FrameBuffer([0; MAX_ETHERNET_FRAME_LEN]);
static mut RX_DESCRIPTORS: DescriptorTable = DescriptorTable([EMPTY_DESCRIPTOR; QUEUE_SIZE]);
static mut RX_AVAILABLE: AvailableRing = AvailableRing {
    flags: 0,
    index: 0,
    ring: [0; QUEUE_SIZE],
    used_event: 0,
};
static mut RX_USED: UsedRing = UsedRing {
    flags: 0,
    index: 0,
    ring: [EMPTY_USED; QUEUE_SIZE],
    available_event: 0,
};
static mut RX_BUFFER: ReceiveBuffer = ReceiveBuffer([0; RX_BUFFER_LEN]);

pub struct VirtioNet {
    transport: MmioTransport,
    mac: [u8; 6],
    tx_last_used: u16,
    rx_last_used: u16,
}

impl VirtioNet {
    pub unsafe fn probe() -> Option<Self> {
        let mut mac = [0u8; 6];
        let transport = MmioTransport::probe(VIRTIO_NET_DEVICE, |transport| {
            if !transport.negotiate_features(VIRTIO_NET_F_MAC) {
                return false;
            }
            for (index, byte) in mac.iter_mut().enumerate() {
                *byte = transport.read_config_byte(index);
            }
            // Offer one writable buffer: VirtIO header followed by Ethernet bytes.
            if !transport.configure_queue(
                RX_QUEUE,
                core::ptr::addr_of_mut!(RX_DESCRIPTORS),
                core::ptr::addr_of_mut!(RX_AVAILABLE),
                core::ptr::addr_of_mut!(RX_USED),
                |descriptors, available| {
                    core::ptr::write_bytes(
                        core::ptr::addr_of_mut!(RX_BUFFER.0).cast::<u8>(),
                        0,
                        RX_BUFFER_LEN,
                    );
                    core::ptr::write_volatile(
                        &mut descriptors.0[RX_BUFFER_DESCRIPTOR],
                        Descriptor {
                            address: core::ptr::addr_of!(RX_BUFFER) as u64,
                            len: RX_BUFFER_LEN as u32,
                            flags: DESC_DEVICE_WRITES,
                            next: 0,
                        },
                    );
                    core::ptr::write_volatile(&mut available.ring[0], RX_BUFFER_DESCRIPTOR as u16);
                    core::ptr::write_volatile(&mut available.index, 1);
                },
            ) {
                return false;
            }
            if !transport.configure_queue(
                TX_QUEUE,
                core::ptr::addr_of_mut!(TX_DESCRIPTORS),
                core::ptr::addr_of_mut!(TX_AVAILABLE),
                core::ptr::addr_of_mut!(TX_USED),
                |_, _| {},
            ) {
                return false;
            }
            transport.set_driver_ok();
            transport.notify(RX_QUEUE);
            true
        })?;
        Some(Self {
            transport,
            mac,
            tx_last_used: 0,
            rx_last_used: 0,
        })
    }
}

unsafe impl Send for VirtioNet {}

impl FrameDevice for VirtioNet {
    fn mac_address(&self) -> [u8; 6] {
        self.mac
    }

    // Caller supplies checksums. This synchronous poll has no timeout.
    fn transmit(&mut self, frame: &[u8]) -> bool {
        assert!(frame.len() <= MAX_ETHERNET_FRAME_LEN);
        let frame_len = frame.len().max(MIN_ETHERNET_BYTES_WITHOUT_FCS);

        unsafe {
            // Zero header disables checksum/segmentation requests; zero frame pads short packets.
            core::ptr::write_bytes(
                core::ptr::addr_of_mut!(TX_HEADER.0).cast::<u8>(),
                0,
                VIRTIO_NET_HEADER_BYTES,
            );
            core::ptr::write_bytes(
                core::ptr::addr_of_mut!(TX_FRAME.0).cast::<u8>(),
                0,
                MAX_ETHERNET_FRAME_LEN,
            );
            for (offset, byte) in frame.iter().enumerate() {
                core::ptr::write_volatile(
                    core::ptr::addr_of_mut!(TX_FRAME.0).cast::<u8>().add(offset),
                    *byte,
                );
            }

            // Both transmit descriptors are device-readable: header -> frame.
            let descriptors = &mut *core::ptr::addr_of_mut!(TX_DESCRIPTORS);
            core::ptr::write_volatile(
                &mut descriptors.0[TX_HEADER_DESCRIPTOR],
                Descriptor {
                    address: core::ptr::addr_of!(TX_HEADER) as u64,
                    len: VIRTIO_NET_HEADER_BYTES as u32,
                    flags: DESC_NEXT,
                    next: TX_FRAME_DESCRIPTOR as u16,
                },
            );
            core::ptr::write_volatile(
                &mut descriptors.0[TX_FRAME_DESCRIPTOR],
                Descriptor {
                    address: core::ptr::addr_of!(TX_FRAME) as u64,
                    len: frame_len as u32,
                    flags: 0,
                    next: 0,
                },
            );

            self.transport.publish_and_notify(
                TX_QUEUE,
                core::ptr::addr_of_mut!(TX_AVAILABLE),
                TX_HEADER_DESCRIPTOR as u16,
            );
            self.transport
                .wait_used(core::ptr::addr_of!(TX_USED), &mut self.tx_last_used);
        }
        true
    }

    fn receive(&mut self) -> Option<EthernetFrame> {
        unsafe {
            let used = &*core::ptr::addr_of!(RX_USED);
            if core::ptr::read_volatile(&used.index) == self.rx_last_used {
                return None;
            }

            let element =
                core::ptr::read_volatile(&used.ring[self.rx_last_used as usize % QUEUE_SIZE]);
            self.rx_last_used = self.rx_last_used.wrapping_add(1);
            order_device_memory();

            // The used length includes the VirtIO header; callers receive Ethernet only.
            let written = (element.len as usize).min(RX_BUFFER_LEN);
            let frame =
                if element.id == RX_BUFFER_DESCRIPTOR as u32 && written > VIRTIO_NET_HEADER_BYTES {
                    let length = (written - VIRTIO_NET_HEADER_BYTES).min(MAX_ETHERNET_FRAME_LEN);
                    let source = core::ptr::addr_of!(RX_BUFFER.0)
                        .cast::<u8>()
                        .add(VIRTIO_NET_HEADER_BYTES);
                    let mut bytes = [0u8; MAX_ETHERNET_FRAME_LEN];
                    for (offset, byte) in bytes.iter_mut().take(length).enumerate() {
                        *byte = core::ptr::read_volatile(source.add(offset));
                    }
                    Some(EthernetFrame::from_bytes(&bytes[..length]))
                } else {
                    None
                };

            // Copying above releases our need for the received bytes. Reoffer the buffer.
            core::ptr::write_bytes(
                core::ptr::addr_of_mut!(RX_BUFFER.0).cast::<u8>(),
                0,
                RX_BUFFER_LEN,
            );
            self.transport.publish_and_notify(
                RX_QUEUE,
                core::ptr::addr_of_mut!(RX_AVAILABLE),
                RX_BUFFER_DESCRIPTOR as u16,
            );
            frame
        }
    }
}

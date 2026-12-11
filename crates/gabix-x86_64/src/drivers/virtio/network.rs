use super::queue::{alloc_zeroed_frame, DmaBuffer, SubmittedChain};
use super::*;
use crate::drivers::{EthernetFrame, FrameDevice, MAX_ETHERNET_FRAME_LEN};
use gabix_kernel::memory::FRAME_SIZE;

const RX_QUEUE: u16 = 0;
const TX_QUEUE: u16 = 1;
const RX_INTERRUPT_ENTRY: u16 = 0;
const TX_INTERRUPT_ENTRY: u16 = 1;
// Existing driver padding policy: submit at least 64 Ethernet bytes.
const MIN_TX_BYTES: usize = 64;
const ETHERNET_HEADER_LEN: usize = 14;

/// One receive buffer posted to the virtio-net RX queue.
struct RxBuffer {
    chain: SubmittedChain<1>,
    virt: u64,
    len: u32,
}

// Each transmit allocates two frames. Descriptors are reclaimed on completion;
// these frames currently remain allocated (8 KiB per transmit).
struct NetTxBuffers {
    header_phys: u64,
    frame_phys: u64,
}

impl FrameDevice for VirtioNet {
    fn mac_address(&self) -> [u8; 6] {
        self.mac
    }

    fn transmit(&mut self, eth_frame: &[u8]) -> bool {
        assert!(
            eth_frame.len() >= ETHERNET_HEADER_LEN,
            "transmit needs at least an Ethernet header"
        );
        assert!(
            eth_frame.len() <= MAX_ETHERNET_FRAME_LEN,
            "Ethernet frame length {} exceeds {}",
            eth_frame.len(),
            MAX_ETHERNET_FRAME_LEN
        );

        let tx_len = core::cmp::max(eth_frame.len(), MIN_TX_BYTES);
        let buffers = NetTxBuffers::new(eth_frame);
        let chain = self.tx_queue.submit([
            DmaBuffer::device_reads(buffers.header_phys, VIRTIO_NET_HDR_LEN as u32),
            DmaBuffer::device_reads(buffers.frame_phys, tx_len as u32),
        ]);

        self.transport.kick_queue(TX_QUEUE);
        let completion = self.tx_queue.wait_completion();

        assert_eq!(
            completion.0,
            chain.head() as u32,
            "virtio-net TX completed unexpected descriptor"
        );

        self.tx_queue.reclaim(chain);

        println!(
            "[net] TX frame completion head={} len={} (descriptor bytes={})",
            completion.0,
            completion.1,
            VIRTIO_NET_HDR_LEN + tx_len
        );
        true
    }

    fn receive(&mut self) -> Option<EthernetFrame> {
        let (desc_id, written_len) = self.rx_queue.poll_completion()?;

        let desc_idx = desc_id as u16;
        let buffer = self
            .rx_buffers
            .iter()
            .find(|buffer| buffer.chain.head() == desc_idx)
            .expect("virtio-net RX completion used an unknown descriptor");
        let rx_len = core::cmp::min(written_len as usize, buffer.len as usize);

        // Each buffer starts with VirtIO metadata; copy only the Ethernet bytes.
        let frame = if rx_len >= VIRTIO_NET_HDR_LEN + ETHERNET_HEADER_LEN {
            let eth_start = buffer.virt + VIRTIO_NET_HDR_LEN as u64;
            let eth_len = core::cmp::min(rx_len - VIRTIO_NET_HDR_LEN, MAX_ETHERNET_FRAME_LEN);
            let bytes = unsafe { core::slice::from_raw_parts(eth_start as *const u8, eth_len) };
            Some(EthernetFrame::from_bytes(bytes))
        } else {
            println!(
                "[net] RX dropped short virtio-net buffer desc={} len={}",
                desc_idx, rx_len
            );
            None
        };

        // The returned frame owns its copy, so the device can reuse this buffer.
        self.recycle_rx_buffer(desc_idx);
        frame
    }
}

/// Driver state for the virtio-net device after PCI probing.
pub(crate) struct VirtioNet {
    transport: VirtioPciTransport,
    device_config_virt: u64,
    mac: [u8; 6],
    rx_queue: VirtQueue,
    tx_queue: VirtQueue,
    rx_buffers: alloc::vec::Vec<RxBuffer>,
}

impl NetTxBuffers {
    fn new(eth_frame: &[u8]) -> Self {
        assert!(
            eth_frame.len() <= FRAME_SIZE as usize,
            "single-frame TX buffer cannot hold {} bytes",
            eth_frame.len()
        );
        let (header_phys, _) = alloc_zeroed_frame("out of frames for virtio-net TX header");
        let (frame_phys, frame_virt) = alloc_zeroed_frame("out of frames for virtio-net TX frame");
        // Zero header requests no checksum or segmentation work from the device.
        // Zero frame bytes also supply the padding after the caller's packet.
        unsafe {
            core::ptr::copy_nonoverlapping(
                eth_frame.as_ptr(),
                frame_virt as *mut u8,
                eth_frame.len(),
            );
        }
        Self {
            header_phys,
            frame_phys,
        }
    }
}

impl VirtioNet {
    /// Find and initialize the modern virtio-net PCI device. Requires MSI-X.
    pub(crate) fn probe(queue_size: u16) -> Option<Self> {
        let dev = pci_bus::find_virtio_device(pci_bus::VIRTIO_NET_NON_TRANSITIONAL)?;
        let transport = VirtioPciTransport::probe(dev, "virtio-net")?;
        let device_config_virt = transport.device_config_virt()?;

        let mut driver = Self {
            transport,
            device_config_virt,
            mac: [0; 6],
            rx_queue: VirtQueue::new(queue_size),
            tx_queue: VirtQueue::new(queue_size),
            rx_buffers: alloc::vec::Vec::new(),
        };
        driver.transport.reset_and_acknowledge("virtio-net");
        driver
            .transport
            .negotiate_features("virtio-net", VIRTIO_NET_F_MAC, true);
        driver.read_mac();
        driver
            .transport
            .configure_queue_at("virtio-net", RX_QUEUE, &driver.rx_queue, "RX");
        driver
            .transport
            .configure_queue_at("virtio-net", TX_QUEUE, &driver.tx_queue, "TX");
        driver.transport.configure_queue_interrupt(
            "virtio-net",
            RX_QUEUE,
            RX_INTERRUPT_ENTRY,
            crate::arch::interrupts::VIRTIO_NET_RX_VECTOR,
        );
        driver.transport.configure_queue_interrupt(
            "virtio-net",
            TX_QUEUE,
            TX_INTERRUPT_ENTRY,
            crate::arch::interrupts::VIRTIO_NET_TX_VECTOR,
        );
        driver.post_initial_rx_buffers();
        driver.transport.set_driver_ok("virtio-net");
        Some(driver)
    }

    fn recycle_rx_buffer(&mut self, desc_idx: u16) {
        let buffer = self
            .rx_buffers
            .iter()
            .find(|buffer| buffer.chain.head() == desc_idx)
            .expect("cannot recycle unknown RX descriptor");

        unsafe {
            core::ptr::write_bytes(buffer.virt as *mut u8, 0, buffer.len as usize);
        }

        self.rx_queue.repost(&buffer.chain);
        let (avail_idx, used_idx, last_used_idx) = self.rx_queue.debug_state();
        println!(
            "[net] RX buffer desc={} recycled (avail_idx={}, used_idx={}, last_used_idx={})",
            desc_idx, avail_idx, used_idx, last_used_idx
        );

        self.transport.kick_queue(RX_QUEUE);
    }

    /// Read and store the MAC address from device config offset 0.
    fn read_mac(&mut self) {
        let mut mac = [0u8; 6];
        for (i, byte) in mac.iter_mut().enumerate() {
            *byte = unsafe { read_volatile((self.device_config_virt + i as u64) as *const u8) };
        }
        self.mac = mac;
        println!(
            "[virtio-net] MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
        );
    }

    /// Allocate reusable receive buffers, each in its own frame.
    /// Publishing gives the device permission to write; notification happens later.
    fn post_initial_rx_buffers(&mut self) {
        assert!(
            self.rx_queue.num_free() >= VIRTIO_NET_RX_BUFFER_COUNT,
            "not enough RX descriptors for initial supply"
        );

        for _ in 0..VIRTIO_NET_RX_BUFFER_COUNT {
            let (phys, virt) = alloc_zeroed_frame("out of frames for virtio-net RX buffer");
            let chain = self
                .rx_queue
                .submit([DmaBuffer::device_writes(phys, VIRTIO_NET_RX_BUFFER_LEN)]);
            self.rx_buffers.push(RxBuffer {
                chain,
                virt,
                len: VIRTIO_NET_RX_BUFFER_LEN,
            });
        }

        let (avail_idx, used_idx, last_used_idx) = self.rx_queue.debug_state();
        println!(
            "[virtio-net] posted {} RX buffers (len={} bytes each, avail_idx={}, used_idx={}, last_used_idx={})",
            self.rx_buffers.len(),
            VIRTIO_NET_RX_BUFFER_LEN,
            avail_idx,
            used_idx,
            last_used_idx
        );
    }
}

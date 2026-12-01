use crate::drivers;
use core::arch::asm;
use gabix_armv7::drivers::serial::pl011::Pl011;
use gabix_kernel::device::FrameDevice;
use gabix_kernel::net::dhcp_client::{DhcpSession, NetworkEvent};
use gabix_kernel::BootConsole;

const BOOT_DHCP_TRANSACTION_ID: u32 = 0x4741_4258;

pub(super) unsafe fn initialize(console: &mut Pl011) {
    if let Some(mut network) = drivers::virtio::network::VirtioNet::probe() {
        let mut session = DhcpSession::new(network.mac_address(), BOOT_DHCP_TRANSACTION_ID);
        let mut frame = [0u8; 29];
        frame[..6].fill(0xff);
        frame[6..12].copy_from_slice(&network.mac_address());
        frame[12..14].copy_from_slice(&0x88b5u16.to_be_bytes());
        frame[14..].copy_from_slice(b"gabix-arm-frame");
        network.transmit(&frame);
        session.send_discover(&mut network);
        let deadline = drivers::timer::ticks() + 10;
        while drivers::timer::ticks() < deadline {
            if let Some(received) = network.receive() {
                let bytes = received.bytes();
                if bytes.len() >= 30 && bytes[14..].starts_with(b"gabix-host-frame") {
                    console.write_line(b"gabix arm virt frame received");
                }
                if matches!(
                    session.handle_frame(&mut network, bytes),
                    NetworkEvent::Configured
                ) {
                    console.write_line(b"gabix arm virt dhcp configured");
                }
            }
            asm!("wfi");
        }
    }
}

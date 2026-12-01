#![no_std]
#![no_main]
//! Physical Wi-Fi bring-up check: runs in RAM and returns to SD boot by watchdog.
#[path = "../src/drivers/firmware/mailbox.rs"]
mod mailbox;
#[path = "../src/drivers/wifi/rtl8188cu/mod.rs"]
mod rtl8188cu;
#[path = "../src/drivers/usb/mod.rs"]
mod usb;
use core::fmt::{self, Write};
core::arch::global_asm!(include_str!("wifi_boot.S"));
struct Console;
impl Write for Console {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            unsafe {
                while core::ptr::read_volatile(0x3f201018 as *const u32) & 32 != 0 {}
                core::ptr::write_volatile(0x3f201000 as *mut u32, byte as u32);
            }
        }
        Ok(())
    }
}
#[no_mangle]
extern "C" fn wifi_check_main() -> ! {
    let _ = writeln!(Console, "WIFI CHECK START");
    match check() {
        Ok(()) => {
            let _ = writeln!(Console, "WIFI CHECK PASS");
        }
        Err(error) => {
            let _ = writeln!(
                Console,
                "WIFI CHECK FAILED {error:?} uptime_us={}",
                unsafe { core::ptr::read_volatile(0x3f003004 as *const u32) }
            );
        }
    }
    loop {
        core::hint::spin_loop();
    }
}
fn check() -> Result<(), rtl8188cu::Error> {
    use rtl8188cu::Error;
    let mut usb = unsafe { usb::dwc2::Dwc2::initialize() }.ok_or(Error::Configuration)?;
    let _ = writeln!(
        Console,
        "WIFI FIFO RX={:08x} NPTX={:08x} PTX={:08x} HW3={:08x} DFIFO={:08x}",
        unsafe { core::ptr::read_volatile(0x3f980024 as *const u32) },
        unsafe { core::ptr::read_volatile(0x3f980028 as *const u32) },
        unsafe { core::ptr::read_volatile(0x3f980100 as *const u32) },
        unsafe { core::ptr::read_volatile(0x3f98004c as *const u32) },
        unsafe { core::ptr::read_volatile(0x3f98005c as *const u32) }
    );
    let root = unsafe { usb.enumerate_root() }.ok_or(Error::Configuration)?;
    let mut wifi = None;
    unsafe {
        usb.visit_hub_children(root, |port, child| {
            let _ = writeln!(
                Console,
                "USB port={port} id={:04x}:{:04x}",
                child.vendor_id, child.product_id
            );
            if (child.vendor_id, child.product_id) == (0x0bda, 0x8176) {
                wifi = Some(child);
            }
            true
        })
    }
    .map_err(|_| Error::Configuration)?;
    let device = wifi.ok_or(Error::WrongDevice)?;
    #[cfg(feature = "pi-sd-transfer")]
    {
        let network = unsafe {
            wifi_ethernet::WifiEthernet::configure(
                usb,
                device,
                env!("GABIX_WIFI_SSID").as_bytes(),
                include_bytes!(env!("GABIX_WIFI_PMK_FILE")),
                include_bytes!(env!("GABIX_WIFI_FIRMWARE")),
            )
        }?;
        return dhcp_check(network);
    }
    #[cfg(not(feature = "pi-sd-transfer"))]
    {
        use rtl8188cu::diagnostics::{run, Checkpoint};

        let stage = option_env!("GABIX_WIFI_STAGE");
        let checkpoint = match stage {
            Some("registers") => Checkpoint::Registers,
            Some("scan" | "join" | "wpa") => Checkpoint::Receiver,
            _ => Checkpoint::Firmware,
        };
        let firmware = include_bytes!(env!("GABIX_WIFI_FIRMWARE"));
        let Some(mut radio) = (unsafe { run(usb, device, firmware, checkpoint, &mut Console) })?
        else {
            return Ok(());
        };

        let (bssid, channel, capabilities) = passive_scan(&mut radio)?;
        if matches!(stage, Some("join" | "wpa")) {
            radio.prepare_station(bssid, channel)?;
            radio.clear_keys()?;
            join(&mut radio, bssid, capabilities)?;
        }
        Ok(())
    }
}
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let _ = writeln!(Console, "WIFI PANIC {info}");
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(not(feature = "pi-sd-transfer"))]
#[repr(align(64))]
struct ReceiveBuffer([u8; 4096]);
#[cfg(not(feature = "pi-sd-transfer"))]
fn passive_scan(radio: &mut rtl8188cu::Rtl8188cu) -> Result<([u8; 6], u8, u16), rtl8188cu::Error> {
    let target = option_env!("GABIX_WIFI_SSID").unwrap_or("");
    let mut buffer = ReceiveBuffer([0; 4096]);
    let mut count = 0u32;

    for channel in (1..=13).cycle().take(39) {
        unsafe {
            core::ptr::write_volatile(0x3f100024 as *mut u32, 0x5a0f0000);
        }
        radio.set_channel(channel)?;
        let timer = 0x3f003004 as *const u32;
        let start = unsafe { core::ptr::read_volatile(timer) };
        while unsafe { core::ptr::read_volatile(timer) }.wrapping_sub(start) < 500_000 {
            let Some(frame) = radio.receive_frame(&mut buffer.0) else {
                continue;
            };
            if let Some(beacon) = gabix_kernel::net::wifi::parse_beacon(frame.bytes) {
                count += 1;
                if beacon.ssid == target.as_bytes() {
                    let _ = writeln!(
                        Console,
                        "WIFI TARGET channel={:?} bssid={:02x?} rsn={:02x?}",
                        beacon.channel, beacon.bssid, beacon.rsn
                    );
                    return Ok((
                        beacon.bssid,
                        beacon.channel.unwrap_or(channel),
                        beacon.capabilities,
                    ));
                }
            }
        }
        let _ = writeln!(Console, "WIFI SCAN channel={channel} beacons={count}");
    }
    Err(rtl8188cu::Error::Configuration)
}

// This probe uses fixed buffers in both radio modes.
mod heap {
    struct NoHeap;
    unsafe impl core::alloc::GlobalAlloc for NoHeap {
        unsafe fn alloc(&self, _: core::alloc::Layout) -> *mut u8 {
            core::ptr::null_mut()
        }
        unsafe fn dealloc(&self, _: *mut u8, _: core::alloc::Layout) {}
    }
    #[global_allocator]
    static NO_HEAP: NoHeap = NoHeap;
}

#[cfg(not(feature = "pi-sd-transfer"))]
fn join(
    radio: &mut rtl8188cu::Rtl8188cu,
    bssid: [u8; 6],
    capabilities: u16,
) -> Result<(), rtl8188cu::Error> {
    use gabix_kernel::net::wifi;
    let station = radio.mac_address();
    let mut request = [0u8; 256];
    let mut receive = ReceiveBuffer([0; 4096]);
    for subtype in [0xb0, 0x10] {
        let length = if subtype == 0xb0 {
            wifi::authentication_request(&mut request, station, bssid, 1)
        } else {
            wifi::association_request(
                &mut request,
                station,
                bssid,
                2,
                option_env!("GABIX_WIFI_SSID").unwrap_or("").as_bytes(),
                capabilities,
            )
        }
        .ok_or(rtl8188cu::Error::Configuration)?;
        let mut accepted = false;
        for _ in 0..3 {
            unsafe {
                core::ptr::write_volatile(0x3f100024 as *mut u32, 0x5a0f0000);
            }
            radio.transmit(&request[..length])?;
            let _ = writeln!(Console, "WIFI JOIN request={subtype:02x} sent");
            let start = unsafe { core::ptr::read_volatile(0x3f003004 as *const u32) };
            while unsafe { core::ptr::read_volatile(0x3f003004 as *const u32) }.wrapping_sub(start)
                < 1_000_000
            {
                let Some(frame) = radio.receive_frame(&mut receive.0) else {
                    continue;
                };
                if let Some(status) =
                    wifi::management_reply_status(frame.bytes, subtype, station, bssid)
                {
                    let _ = writeln!(Console, "WIFI JOIN reply={subtype:02x} status={status}");
                    if status != 0 {
                        return Err(rtl8188cu::Error::Configuration);
                    }
                    accepted = true;
                    break;
                }
            }
            if accepted {
                break;
            }
        }
        if !accepted {
            return Err(rtl8188cu::Error::Configuration);
        }
    }
    let _ = writeln!(
        Console,
        "WIFI ASSOCIATED; WPA2 authentication still required"
    );
    Ok(())
}

#[cfg(feature = "pi-sd-transfer")]
#[path = "../src/drivers/rng/bcm2835.rs"]
mod bcm2835;
#[cfg(feature = "pi-sd-transfer")]
use bcm2835 as random;

#[cfg(feature = "pi-sd-transfer")]
use gabix_kernel::net::dhcp_client as network;
#[cfg(feature = "pi-sd-transfer")]
#[path = "../src/drivers/net/wifi_station.rs"]
mod wifi_station;
#[cfg(feature = "pi-sd-transfer")]
use wifi_station as wifi_ethernet;

#[cfg(feature = "pi-sd-transfer")]
fn dhcp_check(mut device: wifi_ethernet::WifiEthernet) -> Result<(), rtl8188cu::Error> {
    use gabix_kernel::device::FrameDevice;
    let mut session = network::DhcpSession::new(device.mac_address(), 0x57494649);
    let start = unsafe { core::ptr::read_volatile(0x3f003004 as *const u32) };
    let mut configured_at = None;
    let mut previous_link = false;
    let mut connections = 0;
    let mut reconnected = false;
    loop {
        let elapsed = unsafe { core::ptr::read_volatile(0x3f003004 as *const u32) }
            .wrapping_sub(start)
            / 1000;
        if elapsed > 60_000 {
            return Err(rtl8188cu::Error::Configuration);
        }
        unsafe {
            core::ptr::write_volatile(0x3f100024 as *mut u32, 0x5a0f0000);
        }
        let link = device.link_up();
        if link != previous_link {
            if link {
                connections += 1;
            }
            session.restart("Wi-Fi link changed");
            previous_link = link;
        }
        session.poll(&mut device, elapsed as u64 / 1000, link);
        if let Some(frame) = device.receive() {
            if let network::NetworkEvent::Configured =
                session.handle_frame(&mut device, frame.bytes())
            {
                let _ = writeln!(Console, "WIFI DHCP address={:?}", session.address());
                configured_at = Some(elapsed);
            }
        }
        if let Some(event) = device.take_event() {
            let _ = writeln!(Console, "WIFI STATE {event:?}");
        }
        if !reconnected && configured_at.is_some_and(|at| elapsed - at > 5_000) {
            let _ = writeln!(Console, "WIFI RECONNECT requested");
            device.reconnect();
            session.restart("physical reconnect check");
            configured_at = None;
            reconnected = true;
        }
        if connections >= 2 && configured_at.is_some_and(|at| elapsed - at > 15_000) {
            let _ = writeln!(Console, "WIFI RECONNECT verified connections={connections}");
            return Ok(());
        }
    }
}

//! PCI (Peripheral Component Interconnect) bus access.
//!
//! Configuration access, bus-0 discovery, and Base Address Register decoding.
//! The configuration address/data port pair must be accessed serially.
//!
//! The PCI standard reserves two 32-bit I/O ports for config space access:
//!   - port 0xCF8: write a 32-bit address word identifying bus/device/func/offset
//!   - port 0xCFC: read or write 32 bits of data at that address
//!
//! See Lesson 5 for the bitfield diagram of the address word.

use x86_64::instructions::port::Port;

/// Coordinates of one function on the PCI bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PciDevice {
    pub(super) bus: u8,
    pub(super) device: u8,
    pub(super) func: u8,
}

/// I/O port for the PCI configuration address (32-bit).
const CONFIG_ADDRESS: u16 = 0xCF8;

/// I/O port for PCI configuration data (32-bit).
const CONFIG_DATA: u16 = 0xCFC;

// Conventional PCI configuration layout; see Linux include/uapi/linux/pci_regs.h.
const ROOT_BUS: u8 = 0;
const DEVICES_PER_BUS: u8 = 32;
const FUNCTIONS_PER_DEVICE: u8 = 8;
const VENDOR_DEVICE_IDS: u8 = 0x00;
const FIRST_BAR: u8 = 0x10;
const CONFIG_WORD_BYTES: u8 = 4;
const BAR_IO_SPACE: u32 = 1;
const BAR_IO_ADDRESS_MASK: u32 = !0x3;
const BAR_MEMORY_ADDRESS_MASK: u32 = !0xf;
const BAR_MEMORY_TYPE_SHIFT: u32 = 1;
const BAR_MEMORY_TYPE_MASK: u32 = 0b11;
const BAR_MEMORY_64_BIT: u32 = 0b10;

/// Read the base physical address encoded in BAR number `bar_index`.
///
/// For 32-bit memory BARs, returns the address in the low 32 bits with the
/// type bits masked off. For 64-bit memory BARs, combines the next BAR slot
/// to form a 64-bit address. For I/O BARs, returns the address from the low
/// 32 bits (treated as a u64 — callers can downcast if they know it's small).
///
/// Returns 0 for an unused BAR (one that reads as all zeros).
pub(super) fn bar_base(bus: u8, device: u8, func: u8, bar_index: u8) -> u64 {
    let offset = FIRST_BAR + bar_index * CONFIG_WORD_BYTES;
    let bar = config_read(bus, device, func, offset);

    if bar == 0 {
        return 0;
    }

    if bar & BAR_IO_SPACE != 0 {
        // I/O BAR: bit 0 selects I/O, bit 1 is reserved, remaining bits form the address.
        return (bar & BAR_IO_ADDRESS_MASK) as u64;
    }

    // Memory BAR
    let type_bits = (bar >> BAR_MEMORY_TYPE_SHIFT) & BAR_MEMORY_TYPE_MASK;
    let base_low = (bar & BAR_MEMORY_ADDRESS_MASK) as u64;

    if type_bits == BAR_MEMORY_64_BIT {
        // 64-bit memory BAR — combine with the next BAR slot's high 32 bits
        let next_offset = FIRST_BAR + (bar_index + 1) * CONFIG_WORD_BYTES;
        let bar_high = config_read(bus, device, func, next_offset);
        base_low | ((bar_high as u64) << 32)
    } else {
        base_low
    }
}

/// Search bus 0 for the virtio-blk device.
///
/// Returns `Some((bus, device, func))` if found, `None` if no virtio-blk
/// device is attached. Accepts both transitional (0x1001) and non-transitional
/// (0x1042) device IDs — QEMU exposes transitional by default.
pub(super) fn find_virtio_blk() -> Option<(u8, u8, u8)> {
    if let Some(dev) = find_virtio_device(VIRTIO_BLK_NON_TRANSITIONAL) {
        return Some((dev.bus, dev.device, dev.func));
    }

    for device in 0..DEVICES_PER_BUS {
        for func in 0..FUNCTIONS_PER_DEVICE {
            let vendor_word = config_read(ROOT_BUS, device, func, VENDOR_DEVICE_IDS);
            let vendor_id = (vendor_word & 0xFFFF) as u16;
            if vendor_id != VIRTIO_VENDOR_ID {
                continue;
            }
            let device_id = (vendor_word >> 16) as u16;
            if device_id == VIRTIO_BLK_TRANSITIONAL {
                return Some((ROOT_BUS, device, func));
            }
        }
    }
    None
}

/// Search bus 0 for one modern virtio device ID.
pub(super) fn find_virtio_device(device_id: u16) -> Option<PciDevice> {
    for device in 0..DEVICES_PER_BUS {
        for func in 0..FUNCTIONS_PER_DEVICE {
            let vendor_word = config_read(ROOT_BUS, device, func, VENDOR_DEVICE_IDS);
            let vendor_id = (vendor_word & 0xFFFF) as u16;
            if vendor_id != VIRTIO_VENDOR_ID {
                continue;
            }
            let found_device_id = (vendor_word >> 16) as u16;
            if found_device_id == device_id {
                return Some(PciDevice {
                    bus: ROOT_BUS,
                    device,
                    func,
                });
            }
        }
    }
    None
}

/// Read 32 bits from PCI config space at the given bus/device/function/offset.
///
/// Offset must be 4-byte aligned (the low 2 bits are masked off automatically).
/// Reading from a non-existent device returns `0xFFFFFFFF`.
pub(super) fn config_read(bus: u8, device: u8, func: u8, offset: u8) -> u32 {
    let address = make_address(bus, device, func, offset);
    unsafe {
        let mut addr_port: Port<u32> = Port::new(CONFIG_ADDRESS);
        let mut data_port: Port<u32> = Port::new(CONFIG_DATA);
        addr_port.write(address);
        data_port.read()
    }
}

/// Write 32 bits to PCI config space at the given bus/device/function/offset.
///
/// Used for PCI command fields such as bus mastering and for BAR addresses.
/// VirtIO device status is accessed through its transport-specific registers.
pub(super) fn config_write(bus: u8, device: u8, func: u8, offset: u8, value: u32) {
    let address = make_address(bus, device, func, offset);
    unsafe {
        let mut addr_port: Port<u32> = Port::new(CONFIG_ADDRESS);
        let mut data_port: Port<u32> = Port::new(CONFIG_DATA);
        addr_port.write(address);
        data_port.write(value);
    }
}

/// Build the 32-bit PCI config address word.
///
/// Bit layout:
///   bit 31    : enable (must be 1 or the access is ignored)
///   bits 30-24: reserved (must be 0)
///   bits 23-16: bus number (0-255)
///   bits 15-11: device number (0-31)
///   bits 10-8 : function number (0-7)
///   bits 7-2  : register offset (4-byte aligned — low 2 bits are masked off)
///   bits 1-0  : always 0 (32-bit access)
fn make_address(bus: u8, device: u8, func: u8, offset: u8) -> u32 {
    (1u32 << 31)
        | ((bus as u32) << 16)
        | ((device as u32) << 11)
        | ((func as u32) << 8)
        | ((offset as u32) & 0xFC)
}

/// PCI vendor ID for Red Hat / virtio devices.
const VIRTIO_VENDOR_ID: u16 = 0x1AF4;

/// Transitional virtio-blk device ID — supports both legacy and modern transports.
const VIRTIO_BLK_TRANSITIONAL: u16 = 0x1001;

/// Non-transitional (modern-only) virtio-blk device ID.
const VIRTIO_BLK_NON_TRANSITIONAL: u16 = 0x1042;

/// Non-transitional (modern-only) virtio-net device ID.
pub(super) const VIRTIO_NET_NON_TRANSITIONAL: u16 = 0x1041;

use super::*;

// Offsets are relative to the start of a PCI capability.
const VIRTIO_CAP_BAR: u8 = 4;
const VIRTIO_CAP_REGION_OFFSET: u8 = 8;
const VIRTIO_CAP_REGION_LENGTH: u8 = 12;
const VIRTIO_CAP_NOTIFY_MULTIPLIER: u8 = 16;
const MSIX_TABLE_LOCATION: u8 = 4;
const MSIX_TABLE_SIZE_MASK: u16 = 0x07ff;
const MSIX_FUNCTION_MASK: u16 = 1 << 14;
const MSIX_TABLE_BAR_MASK: u32 = 0b111;
const MSIX_TABLE_OFFSET_MASK: u32 = !MSIX_TABLE_BAR_MASK;
const MSIX_TABLE_ENTRY_BYTES: u64 = 16;
const MSIX_ADDRESS_HIGH_OFFSET: u64 = 4;
const MSIX_MESSAGE_DATA_OFFSET: u64 = 8;
const MSIX_VECTOR_CONTROL_OFFSET: u64 = 12;
const MSIX_VECTOR_UNMASKED: u32 = 0;
const CAP_ID_AND_NEXT_MASK: u32 = 0x0000_ffff;
const CAP_CONTROL_SHIFT: u32 = 16;
const FEATURE_WORD_LOW: u32 = 0;
const FEATURE_WORD_HIGH: u32 = 1;
const FEATURE_VERSION_1_IN_HIGH_WORD: u32 = (VIRTIO_F_VERSION_1 >> 32) as u32;
const DEVICE_RESET: u8 = 0;
const QUEUE_ENABLED: u16 = 1;

/// One parsed virtio vendor-specific capability.
#[derive(Debug, Clone, Copy)]
struct VirtioCap {
    cfg_type: u8,
    bar: u8,
    offset: u32,
    length: u32,
    notify_off_multiplier: u32,
}

#[derive(Debug, Clone, Copy)]
struct MsixCap {
    table_virt: u64,
    entries: u16,
}

/// Shared modern VirtIO PCI transport: mapped common/notify/device regions and MSI-X.
pub(super) struct VirtioPciTransport {
    common_virt: u64,
    notify_virt: u64,
    notify_off_multiplier: u32,
    device_config_virt: Option<u64>,
    msix: MsixCap,
}

impl VirtioPciTransport {
    /// Discover capabilities, map common/notification/optional device regions, and enable MSI-X.
    pub(super) fn probe(dev: pci_bus::PciDevice, tag: &str) -> Option<Self> {
        let caps = parse_virtio_capabilities(dev.bus, dev.device, dev.func);
        let msix = parse_msix_capability(dev.bus, dev.device, dev.func)?;

        let common_cap = caps.iter().find(|c| c.cfg_type == VIRTIO_CAP_COMMON)?;
        let (common_phys, common_virt) = map_capability(dev, *common_cap);
        println!(
            "[{}] common config: BAR{}+0x{:X} = phys 0x{:X} = virt 0x{:X}",
            tag, common_cap.bar, common_cap.offset, common_phys, common_virt
        );

        let notify_cap = caps.iter().find(|c| c.cfg_type == VIRTIO_CAP_NOTIFY)?;
        let (notify_phys, notify_virt) = map_capability(dev, *notify_cap);
        println!(
            "[{}] notifications: BAR{}+0x{:X} = phys 0x{:X} = virt 0x{:X} (multiplier {})",
            tag,
            notify_cap.bar,
            notify_cap.offset,
            notify_phys,
            notify_virt,
            notify_cap.notify_off_multiplier,
        );

        let device_config_virt = caps
            .iter()
            .find(|c| c.cfg_type == VIRTIO_CAP_DEVICE_CONFIG)
            .map(|cap| {
                let (phys, virt) = map_capability(dev, *cap);
                println!(
                    "[{}] device config: BAR{}+0x{:X} = phys 0x{:X} = virt 0x{:X}",
                    tag, cap.bar, cap.offset, phys, virt
                );
                virt
            });

        Some(Self {
            common_virt,
            notify_virt,
            notify_off_multiplier: notify_cap.notify_off_multiplier,
            device_config_virt,
            msix,
        })
    }

    pub(super) fn device_config_virt(&self) -> Option<u64> {
        self.device_config_virt
    }

    /// Reset the device, acknowledge discovery, then identify driver support.
    pub(super) fn reset_and_acknowledge(&self, tag: &str) {
        let before = self.read_status();
        println!("[{}] device_status before reset: 0x{:02X}", tag, before);

        self.write_status(DEVICE_RESET);
        let after_reset = self.read_status();
        println!("[{}] device_status after reset:  0x{:02X}", tag, after_reset);
        assert_eq!(after_reset, DEVICE_RESET, "{} did not reset cleanly", tag);

        self.write_status(STATUS_ACKNOWLEDGE);
        println!(
            "[{}] device_status after ACK:    0x{:02X}",
            tag,
            self.read_status()
        );

        self.write_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER);
        println!(
            "[{}] device_status after DRIVER: 0x{:02X}",
            tag,
            self.read_status()
        );
    }

    /// Read both feature words, offer `required_low` and `VIRTIO_F_VERSION_1`, and verify `FEATURES_OK`.
    pub(super) fn negotiate_features(&self, tag: &str, required_low: u32, require_version_1: bool) {
        self.write_common_u32(COMMON_DEVICE_FEATURE_SELECT, FEATURE_WORD_LOW);
        let device_features_low = self.read_common_u32(COMMON_DEVICE_FEATURE);
        self.write_common_u32(COMMON_DEVICE_FEATURE_SELECT, FEATURE_WORD_HIGH);
        let device_features_high = self.read_common_u32(COMMON_DEVICE_FEATURE);

        println!("[{}] device features low:  0x{:08X}", tag, device_features_low);
        println!("[{}] device features high: 0x{:08X}", tag, device_features_high);

        assert!(
            device_features_low & required_low == required_low,
            "{} missing required low feature bits 0x{:08X}",
            tag,
            required_low
        );
        let has_version_1 = device_features_high & FEATURE_VERSION_1_IN_HIGH_WORD != 0;
        assert!(
            !require_version_1 || has_version_1,
            "{} did not advertise VIRTIO_F_VERSION_1",
            tag
        );

        let supported_high = if has_version_1 {
            FEATURE_VERSION_1_IN_HIGH_WORD
        } else {
            0
        };
        self.write_common_u32(COMMON_DRIVER_FEATURE_SELECT, FEATURE_WORD_LOW);
        self.write_common_u32(COMMON_DRIVER_FEATURE, required_low);
        self.write_common_u32(COMMON_DRIVER_FEATURE_SELECT, FEATURE_WORD_HIGH);
        self.write_common_u32(COMMON_DRIVER_FEATURE, supported_high);

        self.write_status(STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK);
        let status = self.read_status();
        println!("[{}] device_status after FEATURES_OK: 0x{:02X}", tag, status);
        assert!(
            status & STATUS_FEATURES_OK != 0,
            "{} rejected our feature subset",
            tag
        );
    }

    /// Set DRIVER_OK to permit device operation, then check status for errors.
    pub(super) fn set_driver_ok(&self, tag: &str) {
        self.write_status(
            STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK,
        );
        let status = self.read_status();
        println!("[{}] device_status after DRIVER_OK: 0x{:02X}", tag, status);
        assert!(status & STATUS_FAILED == 0, "{} entered FAILED state", tag);
        assert!(
            status & STATUS_DEVICE_NEEDS_RESET == 0,
            "{} requested reset during DRIVER_OK",
            tag
        );
        assert!(
            status & STATUS_DRIVER_OK != 0,
            "{} DRIVER_OK did not stick",
            tag
        );
    }

    /// Select a queue, set its size and three physical addresses, then enable it.
    pub(super) fn configure_queue_at(
        &self,
        tag: &str,
        queue_index: u16,
        queue: &VirtQueue,
        label: &str,
    ) {
        println!("[{}] configuring queue {} ({})", tag, queue_index, label);
        self.write_common_u16(COMMON_QUEUE_SELECT, queue_index);

        let device_max = self.read_common_u16(COMMON_QUEUE_SIZE);
        assert!(
            queue.queue_size() <= device_max,
            "{} queue {} max size {} < requested {}",
            tag,
            queue_index,
            device_max,
            queue.queue_size()
        );
        self.write_common_u16(COMMON_QUEUE_SIZE, queue.queue_size());
        self.write_common_u64(COMMON_QUEUE_DESC, queue.desc_phys());
        self.write_common_u64(COMMON_QUEUE_AVAIL, queue.avail_phys());
        self.write_common_u64(COMMON_QUEUE_USED, queue.used_phys());
        self.write_common_u16(COMMON_QUEUE_ENABLE, QUEUE_ENABLED);

        let enable_readback = self.read_common_u16(COMMON_QUEUE_ENABLE);
        assert_eq!(
            enable_readback, QUEUE_ENABLED,
            "{} queue {} was rejected",
            tag, queue_index
        );
        println!("[{}] queue {} ({}) active", tag, queue_index, label);
    }

    /// Program one MSI-X table entry and bind `queue_index` to it.
    pub(super) fn configure_queue_interrupt(
        &self,
        tag: &str,
        queue_index: u16,
        entry_index: u16,
        vector: u8,
    ) {
        assert!(
            entry_index < self.msix.entries,
            "{} MSI-X table has {} entries, need entry {}",
            tag,
            self.msix.entries,
            entry_index
        );
        let entry = self.msix.table_virt + entry_index as u64 * MSIX_TABLE_ENTRY_BYTES;
        unsafe {
            write_volatile(entry as *mut u32, crate::drivers::interrupt::local_apic::MSI_ADDRESS);
            write_volatile((entry + MSIX_ADDRESS_HIGH_OFFSET) as *mut u32, 0);
            write_volatile((entry + MSIX_MESSAGE_DATA_OFFSET) as *mut u32, vector as u32);
            write_volatile(
                (entry + MSIX_VECTOR_CONTROL_OFFSET) as *mut u32,
                MSIX_VECTOR_UNMASKED,
            );
        }
        self.write_common_u16(COMMON_QUEUE_SELECT, queue_index);
        self.write_common_u16(COMMON_QUEUE_MSIX_VECTOR, entry_index);
        let assigned = self.read_common_u16(COMMON_QUEUE_MSIX_VECTOR);
        assert_eq!(
            assigned, entry_index,
            "{} queue {} rejected MSI-X entry {}",
            tag, queue_index, entry_index
        );
        println!(
            "[{}] MSI-X queue {} -> table {} -> vector 0x{:02x}",
            tag, queue_index, entry_index, vector
        );
    }

    /// Notify the device that `queue_index` has available work.
    pub(super) fn kick_queue(&self, queue_index: u16) {
        self.write_common_u16(COMMON_QUEUE_SELECT, queue_index);
        let queue_notify_off = self.read_common_u16(COMMON_QUEUE_NOTIFY_OFF) as u64;
        let off = queue_notify_off * (self.notify_off_multiplier as u64);
        let notify_addr = self.notify_virt + off;
        unsafe {
            write_volatile(notify_addr as *mut u16, queue_index);
        }
    }

    fn read_status(&self) -> u8 {
        self.read_common_u8(COMMON_DEVICE_STATUS)
    }

    fn write_status(&self, value: u8) {
        self.write_common_u8(COMMON_DEVICE_STATUS, value);
    }

    fn read_common_u8(&self, offset: u8) -> u8 {
        unsafe { read_volatile((self.common_virt + offset as u64) as *const u8) }
    }

    fn write_common_u8(&self, offset: u8, value: u8) {
        unsafe {
            write_volatile((self.common_virt + offset as u64) as *mut u8, value);
        }
    }

    fn read_common_u16(&self, offset: u8) -> u16 {
        unsafe { read_volatile((self.common_virt + offset as u64) as *const u16) }
    }

    fn write_common_u16(&self, offset: u8, value: u16) {
        unsafe {
            write_volatile((self.common_virt + offset as u64) as *mut u16, value);
        }
    }

    fn read_common_u32(&self, offset: u8) -> u32 {
        unsafe { read_volatile((self.common_virt + offset as u64) as *const u32) }
    }

    fn write_common_u32(&self, offset: u8, value: u32) {
        unsafe {
            write_volatile((self.common_virt + offset as u64) as *mut u32, value);
        }
    }

    fn write_common_u64(&self, offset: u8, value: u64) {
        unsafe {
            write_volatile((self.common_virt + offset as u64) as *mut u64, value);
        }
    }
}

fn map_capability(dev: pci_bus::PciDevice, cap: VirtioCap) -> (u64, u64) {
    let bar_base = pci_bus::bar_base(dev.bus, dev.device, dev.func, cap.bar);
    let phys = bar_base + cap.offset as u64;
    let virt = crate::memory::map_mmio(phys, cap.length as u64);
    (phys, virt)
}

fn parse_msix_capability(bus: u8, device: u8, func: u8) -> Option<MsixCap> {
    let mut offset =
        (pci_bus::config_read(bus, device, func, CAPABILITIES_POINTER_OFFSET) & 0xff) as u8;
    while offset != 0 {
        let header = pci_bus::config_read(bus, device, func, offset);
        let next = ((header >> 8) & 0xff) as u8;
        if (header & 0xff) as u8 == CAP_MSIX {
            let control = (header >> CAP_CONTROL_SHIFT) as u16;
            // The field stores the highest entry index, so add one for the count.
            let entries = (control & MSIX_TABLE_SIZE_MASK) + 1;
            let table = pci_bus::config_read(bus, device, func, offset + MSIX_TABLE_LOCATION);
            let table_bar = (table & MSIX_TABLE_BAR_MASK) as u8;
            let table_phys = pci_bus::bar_base(bus, device, func, table_bar)
                + (table & MSIX_TABLE_OFFSET_MASK) as u64;
            let table_virt =
                crate::memory::map_mmio(table_phys, entries as u64 * MSIX_TABLE_ENTRY_BYTES);
            // Message Control shares its dword with cap ID/next. Preserve them.
            // Enable MSI-X and clear the function-wide interrupt mask.
            let enabled_control = (control | MSIX_ENABLE) & !MSIX_FUNCTION_MASK;
            let enabled_header =
                (header & CAP_ID_AND_NEXT_MASK) | ((enabled_control as u32) << CAP_CONTROL_SHIFT);
            pci_bus::config_write(bus, device, func, offset, enabled_header);
            println!(
                "[virtio] MSI-X table: {} entries at phys 0x{:x}",
                entries, table_phys
            );
            return Some(MsixCap {
                table_virt,
                entries,
            });
        }
        offset = next;
    }
    None
}

/// Walk the PCI capability list of the device at `bus`:`device`:`func`,
/// collecting every virtio vendor-specific capability found.
fn parse_virtio_capabilities(bus: u8, device: u8, func: u8) -> alloc::vec::Vec<VirtioCap> {
    let mut caps = alloc::vec::Vec::new();
    let cap_ptr_word = pci_bus::config_read(bus, device, func, CAPABILITIES_POINTER_OFFSET);
    let mut cap_offset = (cap_ptr_word & 0xFF) as u8;

    while cap_offset != 0 {
        let word0 = pci_bus::config_read(bus, device, func, cap_offset);
        let cap_id = (word0 & 0xFF) as u8;
        let next_ptr = ((word0 >> 8) & 0xFF) as u8;

        if cap_id == CAP_VENDOR_SPECIFIC {
            let cfg_type = ((word0 >> 24) & 0xFF) as u8;
            let bar = (pci_bus::config_read(bus, device, func, cap_offset + VIRTIO_CAP_BAR) & 0xFF)
                as u8;
            let region_offset =
                pci_bus::config_read(bus, device, func, cap_offset + VIRTIO_CAP_REGION_OFFSET);
            let region_length =
                pci_bus::config_read(bus, device, func, cap_offset + VIRTIO_CAP_REGION_LENGTH);
            let notify_off_multiplier =
                pci_bus::config_read(bus, device, func, cap_offset + VIRTIO_CAP_NOTIFY_MULTIPLIER);

            caps.push(VirtioCap {
                cfg_type,
                bar,
                offset: region_offset,
                length: region_length,
                notify_off_multiplier,
            });
        }

        cap_offset = next_ptr;
    }

    caps
}

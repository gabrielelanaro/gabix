pub mod dwc2;

// USB setup-packet values, independent of the DWC2 register encodings above.
mod request {
    pub(super) const STANDARD_DEVICE_OUT: u8 = 0x00;
    pub(super) const STANDARD_DEVICE_IN: u8 = 0x80;
    pub(super) const CLASS_HUB_IN: u8 = 0xa0;
    pub(super) const CLASS_PORT_OUT: u8 = 0x23;
    pub(super) const CLASS_PORT_IN: u8 = 0xa3;
    pub(super) const GET_STATUS: u8 = 0;
    pub(super) const CLEAR_FEATURE: u8 = 1;
    pub(super) const SET_FEATURE: u8 = 3;
    pub(super) const SET_ADDRESS: u8 = 5;
    pub(super) const GET_DESCRIPTOR: u8 = 6;
    pub(super) const SET_CONFIGURATION: u8 = 9;
    // GET_DESCRIPTOR puts the type in the high byte and descriptor index in
    // the low byte of wValue. We request index zero in each case.
    pub(super) const DEVICE_DESCRIPTOR: u16 = 0x0100;
    pub(super) const CONFIGURATION_DESCRIPTOR: u16 = 0x0200;
    pub(super) const HUB_DESCRIPTOR: u16 = 0x2900;
}

mod hub_port {
    pub(super) const FEATURE_RESET: u16 = 4;
    pub(super) const FEATURE_POWER: u16 = 8;
    pub(super) const FEATURE_RESET_CHANGE: u16 = 20;
    pub(super) const STATUS_CONNECTED: u16 = 1;
    pub(super) const STATUS_ENABLED: u16 = 2;
}

const HUB_DEVICE_CLASS: u8 = 9;
const DEFAULT_DEVICE_ADDRESS: u8 = 0;
const ROOT_DEVICE_ADDRESS: u8 = 1;
const MAX_DEVICE_ADDRESS: u8 = 127;
const INITIAL_CONTROL_PACKET_SIZE: u8 = 64;
const DEVICE_DESCRIPTOR_BYTES: usize = 18;
const DEVICE_DESCRIPTOR_TYPE: u8 = 1;
const CONFIGURATION_HEADER_BYTES: usize = 9;
const CONTROL_BUFFER_BYTES: usize = 256;
const SETUP_PACKET_BYTES: usize = 8;
const ADDRESS_SETTLE_US: u32 = 10_000;
const HUB_POWER_SETTLE_US: u32 = 100_000;
const HUB_RESET_SETTLE_US: u32 = 50_000;
const ENDPOINT_DESCRIPTOR_TYPE: u8 = 5;
const ENDPOINT_DESCRIPTOR_BYTES: usize = 7;
const ENDPOINT_TRANSFER_TYPE_MASK: u8 = 3;
const ENDPOINT_TRANSFER_BULK: u8 = 2;
const ENDPOINT_ADDRESS_IN: u8 = 0x80;
const ENDPOINT_ADDRESS_NUMBER_MASK: u8 = 0x0f;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UsbDevice {
    address: u8,
    max_packet_size: u8,
    pub(crate) device_class: u8,
    pub vendor_id: u16,
    pub product_id: u16,
}

/// Bulk transfer parameters obtained from an addressed device's descriptors.
pub(crate) struct BulkDevice {
    address: u8,
    endpoints: BulkEndpoints,
}

pub(crate) enum BulkOutput {
    /// Use the last bulk OUT endpoint in the configuration descriptor.
    #[allow(dead_code, reason = "used by the Ethernet drivers, not by the standalone Wi-Fi example")]
    Last,
    /// Select an OUT pipe by its zero-based position in the descriptor.
    #[cfg(not(target_vendor = "qemu"))]
    Pipe(usize),
}

impl BulkDevice {
    #[cfg(not(target_vendor = "qemu"))]
    pub(crate) fn output_count(&self) -> usize {
        self.endpoints.output_count
    }

    pub(crate) fn packet_size(&self) -> usize {
        self.endpoints.max_packet_size.into()
    }

    #[cfg(not(target_vendor = "qemu"))]
    pub(crate) fn endpoint_numbers(&self) -> (u8, u8) {
        (
            self.endpoints.input,
            self.endpoints.outputs[self.output_count() - 1],
        )
    }
}

struct BulkEndpoints {
    input: u8,
    outputs: [u8; 3],
    output_count: usize,
    max_packet_size: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HubEnumerationError {
    NotHub = 1,
    SetConfiguration = 2,
    ReadDescriptor = 3,
    NoPorts = 4,
    PowerPort = 5,
    ReadPortStatus = 6,
    ResetPort = 7,
    ReadResetStatus = 8,
    NoConnectedChild = 9,
    NoEnabledChild = 10,
    EnumerateChild = 11,
}

#[derive(Clone, Copy)]
struct SetupPacket {
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    length: u16,
}

impl SetupPacket {
    const fn new(request_type: u8, request: u8, value: u16, index: u16, length: u16) -> Self {
        Self {
            request_type,
            request,
            value,
            index,
            length,
        }
    }
}

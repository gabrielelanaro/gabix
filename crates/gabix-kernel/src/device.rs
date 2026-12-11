/// Sector-oriented storage used by filesystems.
pub trait BlockDevice: Send {
    /// Read one 512-byte logical sector by index, relative to this device/adapter.
    fn read_sector(&mut self, sector: u64) -> Result<[u8; 512], BlockError>;
}

impl<D: BlockDevice + ?Sized> BlockDevice for &mut D {
    fn read_sector(&mut self, sector: u64) -> Result<[u8; 512], BlockError> {
        (**self).read_sector(sector)
    }
}

/// Errors reported by a sector transfer. Status words retain the driver's diagnostic information.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockError {
    AddressOutOfRange,
    Timeout,
    Controller(u32),
    Card(u32),
}

/// Optional write capability. Read-only devices can implement BlockDevice alone.
/// Success means the device completed this sector write. It does not promise
/// an atomic update across power loss; update protocols must provide recovery.
pub trait WritableBlockDevice: BlockDevice {
    fn write_sector(&mut self, sector: u64, data: &[u8; 512]) -> Result<(), BlockError>;

    /// Write one sector and require byte-for-byte readback.
    fn write_sector_verified(&mut self, sector: u64, data: &[u8; 512]) -> Result<bool, BlockError> {
        self.write_sector(sector, data)?;
        Ok(self.read_sector(sector)? == *data)
    }
}

/// 14-byte Ethernet header plus 1500-byte payload; excludes the hardware FCS.
pub const MAX_ETHERNET_FRAME_LEN: usize = 1514;

/// Owned frame bytes copied out of device memory; protocol validity is unchecked.
pub struct EthernetFrame {
    bytes: [u8; MAX_ETHERNET_FRAME_LEN],
    len: usize,
}

impl EthernetFrame {
    /// Copy bytes without parsing them. Empty/short inputs are accepted; inputs
    /// over the fixed capacity panic. Protocol parsers perform their own checks.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        assert!(
            bytes.len() <= MAX_ETHERNET_FRAME_LEN,
            "Ethernet frame exceeds the device boundary"
        );
        let mut frame = Self {
            bytes: [0; MAX_ETHERNET_FRAME_LEN],
            len: bytes.len(),
        };
        frame.bytes[..bytes.len()].copy_from_slice(bytes);
        frame
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

/// Raw Ethernet frame transport implemented by a network driver.
pub trait FrameDevice: Send {
    fn mac_address(&self) -> [u8; 6];
    /// Return whether the driver completed its local submission successfully.
    /// This does not confirm that the remote computer received the frame.
    fn transmit(&mut self, frame: &[u8]) -> bool;
    /// Poll for one owned frame. None supplies no error detail: it may represent
    /// no available packet or a driver failure. Poll duration is driver-specific.
    fn receive(&mut self) -> Option<EthernetFrame>;
}

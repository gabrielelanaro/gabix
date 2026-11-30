//! Bounded Ethernet uploads into staging storage or the inactive kernel copy.
//! UDP retries acknowledge only sectors already written and read back.
use crate::{boot_trial::KernelTarget, raspi2b::sdhci::SdCard, sd_install};
use gabix_kernel::boot_record::{crc32, update_crc};
use gabix_kernel::device::WritableBlockDevice;

pub const PORT: u16 = 5556;
const HEADER_SECTOR: u64 = 8192;
const DATA_SECTOR: u64 = HEADER_SECTOR + 1;
const END_SECTOR: u64 = 12288;
const SECTOR_BYTES: u32 = 512;
const MAX_BYTES: u32 = ((END_SECTOR - DATA_SECTOR) * SECTOR_BYTES as u64) as u32;
const DISK_MAGIC: &[u8; 8] = b"GABIXNET";
const WIRE_MAGIC: &[u8; 4] = b"GBSD";
const HEADER_LEN: usize = 20;
// Little-endian UDP header; requests and replies share these positions.
mod wire_field {
    pub(super) const OPERATION: usize = 4;
    pub(super) const SESSION: usize = 8;
    pub(super) const ARGUMENT: usize = 12;
    pub(super) const VALUE_OR_STATUS: usize = 16;
}
const REPLY_OPERATION_BIT: u32 = 1 << 31;
// First 24 bytes of the staging header sector; CRC covers the first 20.
mod disk_field {
    pub(super) const LENGTH: usize = 8;
    pub(super) const IMAGE_CRC: usize = 12;
    pub(super) const COMPLETE: usize = 16;
    pub(super) const HEADER_CRC: usize = 20;
    pub(super) const HEADER_BYTES: usize = 24;
}
const BEGIN: u32 = 1;
const DATA: u32 = 2;
const FINISH: u32 = 3;
const READ: u32 = 4;
const OPEN: u32 = 5;
const INSTALL: u32 = 6;
const READ_SECTOR: u32 = 7;
const CARD_INFO: u32 = 8;
const BEGIN_KERNEL: u32 = 9;
#[cfg(feature = "pi-managed")]
const AUTH_CHALLENGE: u32 = 10;
const STATUS: u32 = 11;
const READ_LOG: u32 = 12;
const REBOOT: u32 = 13;
const OK: u32 = 0;
const INVALID: u32 = 1;
const ORDER: u32 = 2;
const IO_ERROR: u32 = 3;
const CHECKSUM: u32 = 4;

// Version-1 diagnostic payload consumed by scripts/pi2-manage.py.
// Integers are little-endian. Bytes 38..40 and 168..176 remain reserved/zero.
mod status_field {
    pub(super) const BYTES: usize = 176;
    pub(super) const FORMAT_VERSION: u32 = 1;
    pub(super) const VERSION: usize = 0;
    pub(super) const DHCP_STATE: usize = 4;
    pub(super) const LINK: usize = 8;
    pub(super) const DHCP_ATTEMPTS: usize = 40;
    pub(super) const NETWORK_TX_FAILURES: usize = 44;
    pub(super) const RECEIVED_FRAMES: usize = 48;
    pub(super) const REJECTED_DHCP: usize = 52;
    pub(super) const LEASE_LOSSES: usize = 56;
    pub(super) const LEASE_SECONDS: usize = 60;
    pub(super) const UPTIME_MS: usize = 72;
    pub(super) const BOOT_NUMBER: usize = 80;
    pub(super) const NEWEST_LOG: usize = 88;
    pub(super) const OLDEST_LOG: usize = 96;
    pub(super) const LOG_WRITE_ERRORS: usize = 104;
    pub(super) const DROPPED_LOG_LINES: usize = 108;
    pub(super) const CORRUPT_LOG_RECORDS: usize = 112;
    pub(super) const AUTH_REJECTIONS: usize = 116;
    pub(super) const REQUESTS: usize = 120;
    pub(super) const TX_FAILURES: usize = 124;
    pub(super) const LAST_REQUEST_MS: usize = 128;
    pub(super) const ACTIVE_COPY: usize = 136;
    pub(super) const PENDING_COPY: usize = 140;
    pub(super) const ATTEMPTED_MASK: usize = 144;
    pub(super) const RESET_STATUS: usize = 148;
    pub(super) const KERNEL_CRC: usize = 152;
    pub(super) const KERNEL_LIMIT_BYTES: usize = 156;
    pub(super) const LOG_CAPACITY_SECTORS: usize = 160;
    pub(super) const AUTH_ENABLED: usize = 164;
    pub(super) const IP: core::ops::Range<usize> = 12..16;
    pub(super) const SUBNET_MASK: core::ops::Range<usize> = 16..20;
    pub(super) const GATEWAY: core::ops::Range<usize> = 20..24;
    pub(super) const DHCP_SERVER: core::ops::Range<usize> = 24..28;
    pub(super) const DNS: core::ops::Range<usize> = 28..32;
    pub(super) const LEASE_ADDRESSES: core::ops::Range<usize> = 16..32;
    pub(super) const MAC: core::ops::Range<usize> = 32..38;
    pub(super) const LEASE_REMAINING_SECONDS: core::ops::Range<usize> = 64..72;
}

struct StorageCommand<'a> {
    operation: u32,
    session: u32,
    argument: u32,
    value: u32,
    data: &'a [u8],
}

enum UploadTarget {
    Staging,
    Kernel(KernelTarget),
}

impl UploadTarget {
    fn data_sector(&self) -> u64 {
        match self {
            Self::Staging => DATA_SECTOR,
            Self::Kernel(target) => target.image_sector(),
        }
    }
}

pub struct Receiver {
    #[cfg(feature = "pi-ram-probes")]
    probe: crate::ram_probe::Runner,
    card: SdCard,
    journal: crate::diagnostics::Journal,
    #[cfg(feature = "pi-managed")]
    authentication: crate::management_auth::Authentication,
    status: [u8; status_field::BYTES],
    requests: u32,
    tx_failures: u32,
    last_request: u64,
    reboot_at: Option<u64>,
    last_error: (u32, u32),
    repeated_errors: u32,
    session: u32,
    length: u32,
    expected_crc: u32,
    // Next byte offset accepted for a new write; earlier offsets are retries.
    next: u32,
    verified: bool,
    // I/O error latch: ordinary storage requests stay disabled until reinit.
    failed: bool,
    peer: Option<([u8; 4], u16)>,
    target: UploadTarget,
}

impl Receiver {
    pub unsafe fn initialize() -> Option<Self> {
        let mut card = SdCard::initialize()?;
        sd_install::validate_staging_card(&mut card)?;
        let header = card.try_read_sector(HEADER_SECTOR)?;
        // A valid header identifies previously claimed staging storage. It does
        // not recheck the payload CRC here; verified is restored from its flag.
        let owned = header[..8] == *DISK_MAGIC
            && word(&header, disk_field::HEADER_CRC) == crc32(&header[..disk_field::HEADER_CRC]);
        if !owned {
            // First use requires an empty region, not merely an empty header.
            for sector in HEADER_SECTOR..END_SECTOR {
                if sector % 64 == 0 {
                    crate::raspi2b::reset::arm_deadman(15);
                }
                if card.try_read_sector(sector)? != [0; 512] {
                    return None;
                }
            }
        }
        let length = if owned {
            word(&header, disk_field::LENGTH)
        } else {
            0
        };
        if owned && (length == 0 || length > MAX_BYTES || word(&header, disk_field::COMPLETE) > 1) {
            return None;
        }
        let verified = owned && word(&header, disk_field::COMPLETE) == 1;
        let journal =
            crate::diagnostics::Journal::open(&mut card, crate::raspi2b::timer::uptime_millis())?;
        #[cfg(feature = "pi-managed")]
        let boot_number = journal.persistent_boot_number()?;
        if let Some(record) = sd_install::read_boot_record(&mut card) {
            crate::diagnostics::event(format_args!(
                "boot selection active={} pending={} attempted={} running={}",
                record.active_copy,
                record.pending_copy,
                record.attempted_mask,
                record.running_copy
            ));
        }
        crate::diagnostics::event(format_args!(
            "reset_status_raw={:#x}",
            crate::raspi2b::reset::status()
        ));
        #[cfg(feature = "pi-managed")]
        let authentication = crate::management_auth::Authentication::new(boot_number);
        Some(Self {
            card,
            journal,
            #[cfg(feature = "pi-managed")]
            authentication,
            #[cfg(feature = "pi-ram-probes")]
            probe: crate::ram_probe::Runner::new(),
            status: [0; status_field::BYTES],
            requests: 0,
            tx_failures: 0,
            last_request: 0,
            reboot_at: None,
            last_error: (0, 0),
            repeated_errors: 0,
            session: 0,
            length,
            expected_crc: if owned {
                word(&header, disk_field::IMAGE_CRC)
            } else {
                0
            },
            next: if verified { length } else { 0 },
            verified,
            failed: false,
            peer: None,
            target: UploadTarget::Staging,
        })
    }

    pub fn handle(
        &mut self,
        peer: ([u8; 4], u16),
        packet: &[u8],
        reply: &mut [u8; 584],
    ) -> Option<usize> {
        #[cfg(feature = "pi-managed")]
        {
            // A public challenge exposes only the persistent boot number and
            // counter. Every diagnostic/read/write/reboot command requires HMAC.
            if packet.len() == 20
                && &packet[..4] == WIRE_MAGIC
                && word(packet, wire_field::OPERATION) == AUTH_CHALLENGE
            {
                reply[..20].copy_from_slice(packet);
                reply[4..8].copy_from_slice(&(AUTH_CHALLENGE | REPLY_OPERATION_BIT).to_le_bytes());
                reply[16..20].fill(0);
                let (boot_number, sequence) = self.authentication.challenge();
                reply[20..28].copy_from_slice(&boot_number.to_le_bytes());
                reply[28..36].copy_from_slice(&sequence.to_le_bytes());
                return Some(36);
            }
            match self.authentication.verify(packet) {
                crate::management_auth::Request::Rejected => return None,
                crate::management_auth::Request::Retry => {
                    return Some(self.authentication.reply(reply))
                }
                crate::management_auth::Request::Fresh(inner) => {
                    let mut response = [0; 532];
                    let length = self.handle_command(peer, inner, &mut response)?;
                    self.authentication.seal(&response[..length]);
                    return Some(self.authentication.reply(reply));
                }
            }
        }
        #[cfg(not(feature = "pi-managed"))]
        {
            let mut response = [0; 532];
            let length = self.handle_command(peer, packet, &mut response)?;
            reply[..length].copy_from_slice(&response[..length]);
            Some(length)
        }
    }

    fn handle_command(
        &mut self,
        peer: ([u8; 4], u16),
        packet: &[u8],
        reply: &mut [u8; 532],
    ) -> Option<usize> {
        if packet.len() < HEADER_LEN || &packet[..4] != WIRE_MAGIC {
            return None;
        }
        self.requests = self.requests.saturating_add(1);
        self.last_request = crate::raspi2b::timer::uptime_millis();
        let operation = word(packet, wire_field::OPERATION);
        let session = word(packet, wire_field::SESSION);
        let argument = word(packet, wire_field::ARGUMENT);
        let value = word(packet, wire_field::VALUE_OR_STATUS);
        // A blocked socket syscall pumps this same receiver. Keep the running
        // executable and its devices owned until it exits.
        #[cfg(all(feature = "pi-wifi", feature = "pi-managed"))]
        if crate::user_upload::wifi::running()
            && !matches!(operation, STATUS | READ_LOG | REBOOT | crate::user_upload::wifi::RESULT)
        {
            reply[..HEADER_LEN].copy_from_slice(&packet[..HEADER_LEN]);
            reply[4..8].copy_from_slice(&(operation | REPLY_OPERATION_BIT).to_le_bytes());
            reply[16..20].copy_from_slice(&ORDER.to_le_bytes());
            return Some(HEADER_LEN);
        }
        let data = &packet[HEADER_LEN..];
        #[cfg(feature = "pi-ram-probes")]
        let probe_reply = self.probe.command(
            operation, session, argument, value, data, &mut reply[HEADER_LEN..],
        );
        #[cfg(not(feature = "pi-ram-probes"))]
        let probe_reply: Option<Result<usize, u32>> = None;
        let result = match probe_reply {
            Some(Ok(length)) => (OK, length),
            Some(Err(error)) => (error, 0),
            None => self.handle_storage_command(
                peer,
                StorageCommand { operation, session, argument, value, data },
                reply,
            ),
        };
        #[cfg(all(feature = "pi-wifi", feature = "pi-managed"))]
        let result = match crate::user_upload::wifi::command(
            operation, session, argument, value, data, &mut reply[HEADER_LEN..],
        ) {
            Some(Ok(length)) => (OK, length),
            Some(Err(error)) => (error, result.1),
            None => result,
        };
        let (status, reply_data_len) = result;
        if status != OK {
            if self.last_error != (operation, status) {
                self.repeated_errors = 0;
            }
            self.last_error = (operation, status);
            self.repeated_errors = self.repeated_errors.saturating_add(1);
            if self.repeated_errors.is_power_of_two() {
                crate::diagnostics::event(format_args!(
                    "management operation={} offset={} failure={} count={}",
                    operation, argument, status, self.repeated_errors
                ));
                self.maintenance(status == IO_ERROR);
            }
        }
        if status == IO_ERROR {
            self.failed = true;
        }
        reply[..4].copy_from_slice(WIRE_MAGIC);
        for (offset, value) in [
            (wire_field::OPERATION, operation | REPLY_OPERATION_BIT),
            (wire_field::SESSION, session),
            (wire_field::ARGUMENT, argument),
            (wire_field::VALUE_OR_STATUS, status),
        ] {
            reply[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        Some(HEADER_LEN + reply_data_len)
    }

    fn handle_storage_command(
        &mut self,
        peer: ([u8; 4], u16),
        command: StorageCommand<'_>,
        reply: &mut [u8; 532],
    ) -> (u32, usize) {
        let StorageCommand { operation, session, argument, value, data } = command;
        let mut status = INVALID;
        let mut reply_data_len = 0;
        if operation == STATUS && data.is_empty() {
            self.fill_storage_status();
            reply[HEADER_LEN..HEADER_LEN + status_field::BYTES].copy_from_slice(&self.status);
            reply_data_len = status_field::BYTES;
            status = OK;
        } else if operation == READ_LOG && data.is_empty() {
            let sequence = (value as u64) << 32 | argument as u64;
            if let Some(bytes) = self.journal.read(&mut self.card, sequence) {
                reply[20..532].copy_from_slice(&bytes);
                reply_data_len = 512;
                status = OK;
            }
        } else if operation == REBOOT && data.is_empty() {
            crate::diagnostics::line(b"management reboot requested");
            self.maintenance(true);
            if self.journal.flush(&mut self.card, self.last_request) {
                self.reboot_at = Some(self.last_request + 1000);
                status = OK;
            } else {
                status = IO_ERROR;
            }
        } else if self.failed {
            status = IO_ERROR;
        } else if operation == CARD_INFO && data.is_empty() {
            reply[20..28].copy_from_slice(&self.card.sector_count().to_le_bytes());
            reply_data_len = 8;
            status = OK;
        } else if operation == READ_SECTOR
            && data.is_empty()
            && sd_install::readable(argument as u64)
        {
            if let Some(sector) = self.card.try_read_sector(argument as u64) {
                reply[20..532].copy_from_slice(&sector);
                reply_data_len = 512;
                status = OK;
            } else {
                status = IO_ERROR;
            }
        } else if operation == OPEN && data.is_empty() && session != 0 && self.verified {
            self.peer = Some(peer);
            self.session = session;
            reply[20..24].copy_from_slice(&self.length.to_le_bytes());
            reply[24..28].copy_from_slice(&self.expected_crc.to_le_bytes());
            reply_data_len = 8;
            status = OK;
        } else if matches!(operation, BEGIN | BEGIN_KERNEL)
            && data.is_empty()
            && session != 0
            && argument > 0
            && argument
                <= if operation == BEGIN_KERNEL {
                    gabix_kernel::loader_protocol::MAX_KERNEL_SIZE
                } else {
                    MAX_BYTES
                }
        {
            status = self.begin_transfer(peer, session, operation == BEGIN_KERNEL, argument, value);
        } else if self.peer == Some(peer) && self.session == session {
            return self.handle_active_transfer(operation, argument, value, data, reply);
        }
        (status, reply_data_len)
    }

    fn handle_active_transfer(
        &mut self,
        operation: u32,
        argument: u32,
        value: u32,
        data: &[u8],
        reply: &mut [u8; 532],
    ) -> (u32, usize) {
        let mut status = INVALID;
        let mut reply_data_len = 0;
        match operation {
            DATA if argument % SECTOR_BYTES == 0 && argument < self.length => {
                status = self.store_data(argument, value, data);
            }
            INSTALL
                if data.is_empty()
                    && self.verified
                    && matches!(self.target, UploadTarget::Staging) =>
            {
                status = if sd_install::apply(&mut self.card, DATA_SECTOR, self.length).is_some() {
                    OK
                } else {
                    INVALID
                };
            }
            // Verify exactly length bytes from SD, then publish metadata.
            // Repeated FINISH rechecks the bytes but skips metadata rewrites
            // once this receiver has marked the upload verified.
            FINISH if data.is_empty() && self.next == self.length => {
                status = self.finish_transfer();
            }
            READ if data.is_empty()
                && self.verified
                && argument % SECTOR_BYTES == 0
                && argument < self.length =>
            {
                let lba = self.target.data_sector() + argument as u64 / SECTOR_BYTES as u64;
                status = match self.card.try_read_sector(lba) {
                    Some(sector) => {
                        reply_data_len = (self.length - argument).min(SECTOR_BYTES) as usize;
                        reply[HEADER_LEN..HEADER_LEN + reply_data_len]
                            .copy_from_slice(&sector[..reply_data_len]);
                        OK
                    }
                    None => IO_ERROR,
                };
            }
            _ => {}
        }
        (status, reply_data_len)
    }

    fn begin_transfer(
        &mut self,
        peer: ([u8; 4], u16),
        session: u32,
        kernel: bool,
        argument: u32,
        value: u32,
    ) -> u32 {
        let mut status = INVALID;
        // Repeated BEGIN with the same peer/session must match its metadata.
        // A different peer/session can replace the in-progress transfer.
        if self.peer == Some(peer) && self.session == session {
            status = if self.length == argument
                && self.expected_crc == value
                && matches!(self.target, UploadTarget::Kernel(_)) == kernel
            {
                OK
            } else {
                INVALID
            };
        } else {
            let target = if kernel {
                KernelTarget::select(&mut self.card, argument).map(UploadTarget::Kernel)
            } else {
                Some(UploadTarget::Staging)
            };
            if let Some(target) = target {
                self.target = target;
                self.peer = Some(peer);
                self.session = session;
                self.length = argument;
                self.expected_crc = value;
                self.next = 0;
                self.verified = false;
                crate::diagnostics::line(if kernel {
                    b"kernel update started"
                } else {
                    b"staging upload started"
                });
                self.maintenance(true);
                status = if self.persist_upload_state(false) {
                    OK
                } else {
                    IO_ERROR
                };
            }
        }
        status
    }

    fn store_data(&mut self, argument: u32, value: u32, data: &[u8]) -> u32 {
        let expected_len = (self.length - argument).min(SECTOR_BYTES) as usize;
        if data.len() != expected_len || crc32(data) != value {
            return CHECKSUM;
        }
        if argument > self.next {
            return ORDER;
        }
        let lba = self.target.data_sector() + argument as u64 / SECTOR_BYTES as u64;
        if argument < self.next {
            // A lost ACK must not cause another flash write.
            return match self.card.try_read_sector(lba) {
                Some(stored) if stored[..data.len()] == *data => OK,
                Some(_) => CHECKSUM,
                None => IO_ERROR,
            };
        }
        if self.verified {
            return INVALID;
        }
        // Pad the final partial sector with zeroes and verify the whole sector
        // before advancing the next offset.
        let mut sector = [0; 512];
        sector[..data.len()].copy_from_slice(data);
        if self.card.write_sector(lba, &sector).is_err()
            || self.card.try_read_sector(lba) != Some(sector)
        {
            return IO_ERROR;
        }
        self.next += data.len() as u32;
        OK
    }

    fn finish_transfer(&mut self) -> u32 {
        let mut crc = !0;
        for offset in (0..self.length).step_by(SECTOR_BYTES as usize) {
            let lba = self.target.data_sector() + offset as u64 / SECTOR_BYTES as u64;
            let Some(sector) = self.card.try_read_sector(lba) else {
                return IO_ERROR;
            };
            crc = update_crc(crc, &sector[..(self.length - offset).min(SECTOR_BYTES) as usize]);
        }
        if !crc != self.expected_crc {
            return CHECKSUM;
        }
        if !self.verified && !self.persist_upload_state(true) {
            return IO_ERROR;
        }
        self.verified = true;
        crate::diagnostics::line(b"upload verified and committed");
        self.maintenance(true);
        OK
    }

    pub fn maintenance(&mut self, critical: bool) {
        let now = crate::raspi2b::timer::uptime_millis();
        self.journal.drain(&mut self.card, now, critical);
        if self.reboot_at.map(|at| now >= at).unwrap_or(false) {
            self.journal.flush(&mut self.card, now);
            crate::raspi2b::reset::reset();
        }
    }

    pub fn transmitted(&mut self, success: bool) {
        if !success {
            self.tx_failures = self.tx_failures.saturating_add(1);
        }
    }

    /// Refresh cached network fields. STATUS combines this snapshot with current
    /// storage counters; the two groups need not describe the same instant.
    pub(super) fn network_status(&mut self, network: &crate::network::DhcpStatus, link: u32) {
        let put = |bytes: &mut [u8], at: usize, value: u32| {
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes())
        };
        put(
            &mut self.status,
            status_field::VERSION,
            status_field::FORMAT_VERSION,
        );
        put(
            &mut self.status,
            status_field::DHCP_STATE,
            network.state as u32,
        );
        put(&mut self.status, status_field::LINK, link);
        self.status[status_field::IP].copy_from_slice(&network.address);
        if let Some(lease) = network.lease {
            self.status[status_field::SUBNET_MASK].copy_from_slice(&lease.subnet_mask);
            self.status[status_field::GATEWAY].copy_from_slice(&lease.gateway);
            self.status[status_field::DHCP_SERVER].copy_from_slice(&lease.server);
            self.status[status_field::DNS].copy_from_slice(&lease.dns);
            put(
                &mut self.status,
                status_field::LEASE_SECONDS,
                lease.lease_seconds,
            );
        } else {
            self.status[status_field::LEASE_ADDRESSES].fill(0);
            put(&mut self.status, status_field::LEASE_SECONDS, 0);
        }
        self.status[status_field::MAC].copy_from_slice(&network.mac);
        for (at, value) in [
            (status_field::DHCP_ATTEMPTS, network.attempts),
            (status_field::NETWORK_TX_FAILURES, network.tx_failures),
            (status_field::RECEIVED_FRAMES, network.received_frames),
            (status_field::REJECTED_DHCP, network.rejected_dhcp),
            (status_field::LEASE_LOSSES, network.lease_losses),
        ] {
            put(&mut self.status, at, value);
        }
        self.status[status_field::LEASE_REMAINING_SECONDS]
            .copy_from_slice(&network.lease_remaining_seconds.to_le_bytes());
    }

    fn fill_storage_status(&mut self) {
        let now = crate::raspi2b::timer::uptime_millis();
        let journal = self.journal.status();
        for (at, value) in [
            (status_field::UPTIME_MS, now),
            (status_field::BOOT_NUMBER, journal.boot_number),
            (status_field::NEWEST_LOG, journal.newest_sequence),
            (status_field::OLDEST_LOG, journal.oldest_sequence),
            (status_field::LAST_REQUEST_MS, self.last_request),
        ] {
            self.status[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        #[cfg(feature = "pi-managed")]
        let (rejected, authenticated) = (self.authentication.rejected_requests(), 1);
        #[cfg(not(feature = "pi-managed"))]
        let (rejected, authenticated) = (0, 0);
        for (at, value) in [
            (status_field::LOG_WRITE_ERRORS, journal.write_errors),
            (status_field::DROPPED_LOG_LINES, journal.dropped_lines),
            (status_field::CORRUPT_LOG_RECORDS, journal.corrupt_records),
            (status_field::AUTH_REJECTIONS, rejected),
            (status_field::REQUESTS, self.requests),
            (status_field::TX_FAILURES, self.tx_failures),
            (status_field::RESET_STATUS, crate::raspi2b::reset::status()),
            (
                status_field::KERNEL_LIMIT_BYTES,
                gabix_kernel::loader_protocol::MAX_KERNEL_SIZE,
            ),
            (status_field::LOG_CAPACITY_SECTORS, journal.capacity_sectors),
            (status_field::AUTH_ENABLED, authenticated),
        ] {
            self.status[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        // If reading/decoding fails, preserve the previous boot fields (initially
        // zero). The current format has no validity flag for these cached values.
        if let Some(record) = sd_install::read_boot_record(&mut self.card) {
            for (at, value) in [
                (status_field::ACTIVE_COPY, record.active_copy as u32),
                (status_field::PENDING_COPY, record.pending_copy),
                (status_field::ATTEMPTED_MASK, record.attempted_mask),
                (
                    status_field::KERNEL_CRC,
                    record.copies[record.active_copy].image_crc32,
                ),
            ] {
                self.status[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
        }
    }

    pub fn confirm_boot(&mut self) -> bool {
        crate::boot_trial::confirm(&mut self.card)
    }

    // A failed read-back may follow a completed write. Callers latch I/O failure.
    fn persist_upload_state(&mut self, complete: bool) -> bool {
        if let UploadTarget::Kernel(target) = &self.target {
            return if complete {
                target.publish(&mut self.card, self.expected_crc)
            } else {
                target.invalidate(&mut self.card)
            };
        }
        let mut header = [0; 512];
        header[..8].copy_from_slice(DISK_MAGIC);
        header[disk_field::LENGTH..disk_field::IMAGE_CRC]
            .copy_from_slice(&self.length.to_le_bytes());
        header[disk_field::IMAGE_CRC..disk_field::COMPLETE]
            .copy_from_slice(&self.expected_crc.to_le_bytes());
        header[disk_field::COMPLETE..disk_field::HEADER_CRC]
            .copy_from_slice(&(complete as u32).to_le_bytes());
        let checksum = crc32(&header[..disk_field::HEADER_CRC]);
        header[disk_field::HEADER_CRC..disk_field::HEADER_BYTES]
            .copy_from_slice(&checksum.to_le_bytes());
        self.card.write_sector(HEADER_SECTOR, &header).is_ok()
            && self.card.try_read_sector(HEADER_SECTOR) == Some(header)
    }
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

/// Handle an update datagram before ordinary network traffic.
pub fn handle_frame(
    session: &gabix_armv7::network::DhcpSession,
    device: &mut impl gabix_kernel::device::FrameDevice,
    bytes: &[u8],
    receiver: &mut Receiver,
) -> bool {
    use gabix_kernel::net::stack::MAX_FRAME_LEN;
    let interface = session.interface();
    let Some(datagram) = interface.receive_udp(bytes) else {
        return false;
    };
    if !session.is_configured()
        || datagram.destination_ip != interface.address()
        || datagram.destination_port != PORT
    {
        return false;
    }
    let mut payload = [0; 584];
    if let Some(length) = receiver.handle(
        (datagram.source_ip, datagram.source_port),
        datagram.payload,
        &mut payload,
    ) {
        let mut frame = [0; MAX_FRAME_LEN];
        if let Some(frame_length) = interface.write_udp(
            datagram.source_mac,
            datagram.source_ip,
            PORT,
            datagram.source_port,
            &payload[..length],
            &mut frame,
        ) {
            receiver.transmitted(device.transmit(&frame[..frame_length]));
        }
    }
    true
}

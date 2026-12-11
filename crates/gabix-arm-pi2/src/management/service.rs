//! Bounded Ethernet uploads into staging storage or the inactive kernel copy.
//! UDP retries acknowledge only sectors already written and read back.
use crate::{drivers::mmc::shared_card::SharedCard, update::{kernel_target::KernelTarget, sd_install}};
use crate::update::staging::{self, DATA_SECTOR, MAX_BYTES, SECTOR_BYTES};
use gabix_kernel::boot_record::crc32;
use gabix_kernel::device::BlockDevice;

pub const PORT: u16 = 5556;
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
const BEGIN: u32 = 1;
const DATA: u32 = 2;
const FINISH: u32 = 3;
const READ: u32 = 4;
const OPEN: u32 = 5;
const INSTALL: u32 = 6;
const READ_SECTOR: u32 = 7;
const CARD_INFO: u32 = 8;
const BEGIN_KERNEL: u32 = 9;

const AUTH_CHALLENGE: u32 = 10;
const STATUS: u32 = 11;
const READ_LOG: u32 = 12;
const REBOOT: u32 = 13;
const OK: u32 = 0;
const INVALID: u32 = 1;
const ORDER: u32 = 2;
const IO_ERROR: u32 = 3;
const CHECKSUM: u32 = 4;

// Version-1 diagnostic payload consumed by scripts/pi2/pi2-manage.py.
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

#[derive(Clone, Copy)]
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

#[derive(Clone, Copy, PartialEq, Eq)]
struct TransferOwner {
    peer: ([u8; 4], u16),
    session: u32,
}

struct Transfer {
    owner: TransferOwner,
    target: UploadTarget,
    length: u32,
    expected_crc: u32,
}

enum Storage {
    Empty,
    Staged {
        length: u32,
        expected_crc: u32,
    },
    Receiving {
        transfer: Transfer,
        // Next byte offset accepted for a new write; earlier offsets are retries.
        next: u32,
    },
    Verified(Transfer),
    // I/O error latch: ordinary storage requests stay disabled until reinit.
    Failed,
}

/// Handle an update datagram before ordinary network traffic.
pub fn handle_frame(
    session: &gabix_kernel::net::dhcp_client::DhcpSession,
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

pub struct Receiver {
    card: SharedCard,
    journal: crate::diagnostics::journal::Journal,
    authentication: crate::management::auth::Authentication,
    storage: Storage,
    status: [u8; status_field::BYTES],
    requests: u32,
    tx_failures: u32,
    last_request: u64,
    reboot_at: Option<u64>,
    last_error: (u32, u32),
    repeated_errors: u32,
}

impl Receiver {
    pub fn initialize(mut card: SharedCard) -> Option<Self> {
        sd_install::validate_staging_card(&mut card)?;
        let staging::Header { length, verified, expected_crc } = staging::open(&mut card)?;
        let journal =
            crate::diagnostics::journal::Journal::open(&mut card, crate::drivers::timer::uptime_millis())?;

        let boot_number = journal.boot_number();
        if let Some(record) = sd_install::read_boot_record(&mut card) {
            crate::diagnostics::journal::event(format_args!(
                "boot selection active={} pending={} attempted={} running={}",
                record.active_copy,
                record.pending_copy,
                record.attempted_mask,
                record.running_copy
            ));
        }

        let authentication = crate::management::auth::Authentication::new(boot_number);
        Some(Self {
            card,
            journal,
            authentication,
            storage: if verified {
                Storage::Staged { length, expected_crc }
            } else {
                Storage::Empty
            },
            status: [0; status_field::BYTES],
            requests: 0,
            tx_failures: 0,
            last_request: 0,
            reboot_at: None,
            last_error: (0, 0),
            repeated_errors: 0,
        })
    }

    pub fn handle(
        &mut self,
        peer: ([u8; 4], u16),
        packet: &[u8],
        reply: &mut [u8; 584],
    ) -> Option<usize> {
        // A public challenge exposes only the persistent boot number and
        // counter. Every diagnostic/read/write/reboot command requires HMAC.
        if packet.len() == 20
            && &packet[..4] == WIRE_MAGIC
            && word(packet, wire_field::OPERATION) == AUTH_CHALLENGE
        {
            write_reply_header(
                reply,
                AUTH_CHALLENGE,
                word(packet, wire_field::SESSION),
                word(packet, wire_field::ARGUMENT),
                0,
            );
            let (boot_number, sequence) = self.authentication.challenge();
            reply[20..28].copy_from_slice(&boot_number.to_le_bytes());
            reply[28..36].copy_from_slice(&sequence.to_le_bytes());
            return Some(36);
        }
        match self.authentication.verify(packet) {
            crate::management::auth::Request::Rejected => None,
            crate::management::auth::Request::Retry => {
                Some(self.authentication.reply(reply))
            }
            crate::management::auth::Request::Fresh(inner) => {
                let mut response = [0; 532];
                let length = self.handle_command(peer, inner, &mut response)?;
                self.authentication.seal(&response[..length]);
                Some(self.authentication.reply(reply))
            }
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
        self.last_request = crate::drivers::timer::uptime_millis();
        let operation = word(packet, wire_field::OPERATION);
        let session = word(packet, wire_field::SESSION);
        let argument = word(packet, wire_field::ARGUMENT);
        let value = word(packet, wire_field::VALUE_OR_STATUS);
        // A blocked socket syscall pumps this same receiver. Keep the running
        // executable and its devices owned until it exits.

        if crate::user_program::managed_execution::running()
            && !matches!(operation, STATUS | READ_LOG | REBOOT | crate::user_program::managed_execution::RESULT)
        {
            write_reply_header(reply, operation, session, argument, ORDER);
            return Some(HEADER_LEN);
        }
        let data = &packet[HEADER_LEN..];
        let result = match crate::user_program::managed_execution::command(
            operation,
            session,
            argument,
            value,
            data,
            &mut reply[HEADER_LEN..],
        ) {
            Some(Ok(length)) => (OK, length),
            Some(Err(error)) => (error, 0),
            None => self.handle_storage_command(
                peer,
                StorageCommand { operation, session, argument, value, data },
                reply,
            ),
        };
        let (status, reply_data_len) = result;
        if status != OK {
            if self.last_error != (operation, status) {
                self.repeated_errors = 0;
            }
            self.last_error = (operation, status);
            self.repeated_errors = self.repeated_errors.saturating_add(1);
            if self.repeated_errors.is_power_of_two() {
                crate::diagnostics::journal::event(format_args!(
                    "management operation={} offset={} failure={} count={}",
                    operation, argument, status, self.repeated_errors
                ));
                self.maintenance(status == IO_ERROR);
            }
        }
        if status == IO_ERROR {
            self.storage = Storage::Failed;
        }
        write_reply_header(reply, operation, session, argument, status);
        Some(HEADER_LEN + reply_data_len)
    }

    fn handle_storage_command(
        &mut self,
        peer: ([u8; 4], u16),
        command: StorageCommand<'_>,
        reply: &mut [u8; 532],
    ) -> (u32, usize) {
        let StorageCommand { operation, argument, value, data, .. } = command;
        if operation == STATUS && data.is_empty() {
            self.fill_storage_status();
            reply[HEADER_LEN..HEADER_LEN + status_field::BYTES].copy_from_slice(&self.status);
            return (OK, status_field::BYTES);
        }
        if operation == READ_LOG && data.is_empty() {
            let sequence = (value as u64) << 32 | argument as u64;
            return match self.journal.read(&mut self.card, sequence) {
                Some(bytes) => {
                    reply[20..532].copy_from_slice(&bytes);
                    (OK, 512)
                }
                None => (INVALID, 0),
            };
        }
        if operation == REBOOT && data.is_empty() {
            crate::diagnostics::journal::line(b"management reboot requested");
            self.maintenance(true);
            let status = if self.journal.flush(&mut self.card, self.last_request) {
                self.reboot_at = Some(self.last_request + 1000);
                OK
            } else {
                IO_ERROR
            };
            return (status, 0);
        }
        let journal = &mut self.journal;
        let reboot_at = self.reboot_at;
        self.storage.handle(&mut self.card, peer, command, reply, |card| {
            drain_journal(card, journal, reboot_at, true);
        })
    }

    pub(crate) fn maintenance(&mut self, critical: bool) {
        drain_journal(&mut self.card, &mut self.journal, self.reboot_at, critical);
    }

    pub(crate) fn transmitted(&mut self, success: bool) {
        if !success {
            self.tx_failures = self.tx_failures.saturating_add(1);
        }
    }

    /// Refresh cached network fields. STATUS combines this snapshot with current
    /// storage counters; the two groups need not describe the same instant.
    pub(crate) fn network_status(&mut self, network: &gabix_kernel::net::dhcp_client::DhcpStatus, link: u32) {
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
        let now = crate::drivers::timer::uptime_millis();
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

        let (rejected, authenticated) = (self.authentication.rejected_requests(), 1);
        for (at, value) in [
            (status_field::LOG_WRITE_ERRORS, journal.write_errors),
            (status_field::DROPPED_LOG_LINES, journal.dropped_lines),
            (status_field::CORRUPT_LOG_RECORDS, journal.corrupt_records),
            (status_field::AUTH_REJECTIONS, rejected),
            (status_field::REQUESTS, self.requests),
            (status_field::TX_FAILURES, self.tx_failures),
            (status_field::RESET_STATUS, crate::drivers::watchdog::bcm2835::status()),
            (
                status_field::KERNEL_LIMIT_BYTES,
                gabix_kernel::loader_protocol::KERNEL_LOAD_CAPACITY_BYTES,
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

}

impl Storage {
    fn handle(
        &mut self,
        card: &mut SharedCard,
        peer: ([u8; 4], u16),
        command: StorageCommand<'_>,
        reply: &mut [u8; 532],
        flush_journal: impl FnMut(&mut SharedCard),
    ) -> (u32, usize) {
        if matches!(self, Self::Failed) {
            return (IO_ERROR, 0);
        }
        let StorageCommand { operation, session, argument, data, .. } = command;
        if operation == CARD_INFO && data.is_empty() {
            reply[20..28].copy_from_slice(&card.sector_count().to_le_bytes());
            return (OK, 8);
        }
        if operation == READ_SECTOR && data.is_empty() && sd_install::readable(argument as u64) {
            return match card.read_sector(argument as u64) {
                Ok(sector) => {
                    reply[20..532].copy_from_slice(&sector);
                    (OK, 512)
                }
                Err(_) => (IO_ERROR, 0),
            };
        }
        let owner = TransferOwner { peer, session };
        if operation == OPEN && data.is_empty() && session != 0 {
            return self.open(owner, reply);
        }
        let limit = if operation == BEGIN_KERNEL {
            gabix_kernel::loader_protocol::KERNEL_LOAD_CAPACITY_BYTES
        } else {
            MAX_BYTES
        };
        if matches!(operation, BEGIN | BEGIN_KERNEL)
            && data.is_empty()
            && session != 0
            && argument > 0
            && argument <= limit
        {
            return (self.begin_transfer(card, owner, command, flush_journal), 0);
        }
        self.handle_active_transfer(card, owner, command, reply, flush_journal)
    }

    fn open(&mut self, owner: TransferOwner, reply: &mut [u8; 532]) -> (u32, usize) {
        let (length, expected_crc) = match self {
            Self::Staged { length, expected_crc } => {
                let (length, expected_crc) = (*length, *expected_crc);
                *self = Self::Verified(Transfer {
                    owner,
                    target: UploadTarget::Staging,
                    length,
                    expected_crc,
                });
                (length, expected_crc)
            }
            Self::Verified(transfer) => {
                transfer.owner = owner;
                (transfer.length, transfer.expected_crc)
            }
            Self::Empty | Self::Receiving { .. } | Self::Failed => return (INVALID, 0),
        };
        reply[20..24].copy_from_slice(&length.to_le_bytes());
        reply[24..28].copy_from_slice(&expected_crc.to_le_bytes());
        (OK, 8)
    }

    fn begin_transfer(
        &mut self,
        card: &mut SharedCard,
        owner: TransferOwner,
        command: StorageCommand<'_>,
        mut flush_journal: impl FnMut(&mut SharedCard),
    ) -> u32 {
        let kernel = command.operation == BEGIN_KERNEL;
        // Repeated BEGIN with the same peer/session must match its metadata.
        // A different peer/session can replace the in-progress transfer.
        if let Some(transfer) = self.active_transfer() {
            if transfer.owner == owner {
                return if transfer.length == command.argument
                    && transfer.expected_crc == command.value
                    && matches!(transfer.target, UploadTarget::Kernel(_)) == kernel
                {
                    OK
                } else {
                    INVALID
                };
            }
        }
        let target = if kernel {
            KernelTarget::select(card, command.argument).map(UploadTarget::Kernel)
        } else {
            Some(UploadTarget::Staging)
        };
        let Some(target) = target else {
            return INVALID;
        };
        let transfer = Transfer {
            owner,
            target,
            length: command.argument,
            expected_crc: command.value,
        };
        crate::diagnostics::journal::line(if kernel {
            b"kernel update started"
        } else {
            b"staging upload started"
        });
        flush_journal(card);
        let status = if transfer.persist(card, false) { OK } else { IO_ERROR };
        *self = Self::Receiving { transfer, next: 0 };
        status
    }

    fn handle_active_transfer(
        &mut self,
        card: &mut SharedCard,
        owner: TransferOwner,
        command: StorageCommand<'_>,
        reply: &mut [u8; 532],
        flush_journal: impl FnMut(&mut SharedCard),
    ) -> (u32, usize) {
        let StorageCommand { operation, argument, value, data, .. } = command;
        match self {
            Self::Receiving { transfer, next } if transfer.owner == owner => match operation {
                DATA if argument.is_multiple_of(SECTOR_BYTES) && argument < transfer.length => {
                    (store_data(transfer, next, card, argument, value, data), 0)
                }
                // Verify exactly length bytes from SD, then publish metadata.
                // Repeated FINISH rechecks the bytes but skips metadata rewrites
                // once this receiver has marked the upload verified.
                FINISH if data.is_empty() && *next == transfer.length => {
                    (self.finish_transfer(card, flush_journal), 0)
                }
                _ => (INVALID, 0),
            },
            Self::Verified(transfer) if transfer.owner == owner => match operation {
                DATA if argument.is_multiple_of(SECTOR_BYTES) && argument < transfer.length => {
                    (verify_data_retry(transfer, card, argument, value, data), 0)
                }
                INSTALL if data.is_empty() && matches!(transfer.target, UploadTarget::Staging) => {
                    let status =
                        if sd_install::apply(card, DATA_SECTOR, transfer.length).is_some() {
                            OK
                        } else {
                            INVALID
                        };
                    (status, 0)
                }
                FINISH if data.is_empty() => (self.finish_transfer(card, flush_journal), 0),
                READ if data.is_empty()
                    && argument.is_multiple_of(SECTOR_BYTES)
                    && argument < transfer.length =>
                {
                    let lba = transfer.target.data_sector() + argument as u64 / SECTOR_BYTES as u64;
                    match card.read_sector(lba) {
                        Ok(sector) => {
                            let reply_data_len =
                                (transfer.length - argument).min(SECTOR_BYTES) as usize;
                            reply[HEADER_LEN..HEADER_LEN + reply_data_len]
                                .copy_from_slice(&sector[..reply_data_len]);
                            (OK, reply_data_len)
                        }
                        Err(_) => (IO_ERROR, 0),
                    }
                }
                _ => (INVALID, 0),
            },
            _ => (INVALID, 0),
        }
    }

    fn finish_transfer(
        &mut self,
        card: &mut SharedCard,
        mut flush_journal: impl FnMut(&mut SharedCard),
    ) -> u32 {
        let Some(transfer) = self.active_transfer() else {
            return INVALID;
        };
        match staging::matches_checksum(
            card,
            transfer.target.data_sector(),
            transfer.length,
            transfer.expected_crc,
        ) {
            Ok(true) => {}
            Ok(false) => return CHECKSUM,
            Err(_) => return IO_ERROR,
        }
        if matches!(self, Self::Receiving { .. }) {
            if !transfer.persist(card, true) {
                return IO_ERROR;
            }
            if let Self::Receiving { transfer, .. } = core::mem::replace(self, Self::Failed) {
                *self = Self::Verified(transfer);
            }
        }
        crate::diagnostics::journal::line(b"upload verified and committed");
        flush_journal(card);
        OK
    }

    fn active_transfer(&self) -> Option<&Transfer> {
        match self {
            Self::Receiving { transfer, .. } | Self::Verified(transfer) => Some(transfer),
            Self::Empty | Self::Staged { .. } | Self::Failed => None,
        }
    }
}

fn store_data(
    transfer: &Transfer,
    next: &mut u32,
    card: &mut SharedCard,
    argument: u32,
    value: u32,
    data: &[u8],
) -> u32 {
    if argument < *next {
        return verify_data_retry(transfer, card, argument, value, data);
    }
    if !matches_data_chunk(transfer, argument, value, data) {
        return CHECKSUM;
    }
    if argument > *next {
        return ORDER;
    }
    let lba = transfer.target.data_sector() + argument as u64 / SECTOR_BYTES as u64;
    // Pad the final partial sector with zeroes and verify the whole sector
    // before advancing the next offset.
    if !staging::write_verified(card, lba, data) {
        return IO_ERROR;
    }
    *next += data.len() as u32;
    OK
}

fn verify_data_retry(
    transfer: &Transfer,
    card: &mut SharedCard,
    argument: u32,
    value: u32,
    data: &[u8],
) -> u32 {
    if !matches_data_chunk(transfer, argument, value, data) {
        return CHECKSUM;
    }
    let lba = transfer.target.data_sector() + argument as u64 / SECTOR_BYTES as u64;
    verify_stored_sector(card, lba, data)
}

fn matches_data_chunk(transfer: &Transfer, argument: u32, value: u32, data: &[u8]) -> bool {
    let expected_len = (transfer.length - argument).min(SECTOR_BYTES) as usize;
    data.len() == expected_len && crc32(data) == value
}

fn verify_stored_sector(card: &mut SharedCard, lba: u64, data: &[u8]) -> u32 {
    // A lost ACK must not cause another flash write.
    match card.read_sector(lba) {
        Ok(stored) if stored[..data.len()] == *data => OK,
        Ok(_) => CHECKSUM,
        Err(_) => IO_ERROR,
    }
}

fn write_reply_header(
    reply: &mut [u8],
    operation: u32,
    session: u32,
    argument: u32,
    status: u32,
) {
    reply[..4].copy_from_slice(WIRE_MAGIC);
    for (offset, field_value) in [
        (wire_field::OPERATION, operation | REPLY_OPERATION_BIT),
        (wire_field::SESSION, session),
        (wire_field::ARGUMENT, argument),
        (wire_field::VALUE_OR_STATUS, status),
    ] {
        reply[offset..offset + 4].copy_from_slice(&field_value.to_le_bytes());
    }
}

fn drain_journal(
    card: &mut SharedCard,
    journal: &mut crate::diagnostics::journal::Journal,
    reboot_at: Option<u64>,
    critical: bool,
) {
    let now = crate::drivers::timer::uptime_millis();
    journal.drain(card, now, critical);
    if reboot_at.map(|at| now >= at).unwrap_or(false) {
        journal.flush(card, now);
        crate::drivers::watchdog::bcm2835::reset();
    }
}

impl Transfer {
    // A failed read-back may follow a completed write. Callers latch I/O failure.
    fn persist(&self, card: &mut SharedCard, complete: bool) -> bool {
        if let UploadTarget::Kernel(target) = &self.target {
            return if complete {
                target.publish(card, self.expected_crc)
            } else {
                target.invalidate(card)
            };
        }
        staging::persist(card, self.length, self.expected_crc, complete)
    }
}

impl UploadTarget {
    fn data_sector(&self) -> u64 {
        match self {
            Self::Staging => DATA_SECTOR,
            Self::Kernel(target) => target.image_sector(),
        }
    }
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

//! Exchange a property request in RAM with the Pi's VideoCore firmware.
//! The mailbox register carries the buffer address and channel; firmware reads
//! the request and writes its reply into that same buffer.
//! Format: raspberrypi/firmware wiki, "Mailbox property interface".

use gabix_armv7::memory::{data_cache_lines, CacheOp};

const BASE: usize = 0x3f00_b880;
const READ: usize = 0x00;
const STATUS: usize = 0x18;
const WRITE: usize = 0x20;

const STATUS_FULL: u32 = 1 << 31;
const STATUS_EMPTY: u32 = 1 << 30;
const PROPERTY_CHANNEL: u32 = 8;
const RESPONSE_SUCCESS: u32 = 0x8000_0000;
const SET_POWER_STATE: u32 = 0x0002_8001;
const USB_HCD_DEVICE: u32 = 3;
const POWER_ON: u32 = 1 << 0;
const WAIT_FOR_STABLE_POWER: u32 = 1 << 1;
const PROCESS_REQUEST: u32 = 0;
const TAG_REQUEST: u32 = 0;
const END_TAG: u32 = 0;
const MESSAGE_BYTES: u32 = 32;
const VALUE_BYTES: u32 = 8; // Two u32 values: resource ID and state/rate.
const BUFFER_RESPONSE_WORD: usize = 1;
const TAG_RESPONSE_WORD: usize = 4;
const RESOURCE_ID_WORD: usize = 5;
const VALUE_WORD: usize = 6;
const RAM_ADDRESS_MASK: u32 = 0x3fff_ffff;
const VIDEOCORE_BUS_ALIAS: u32 = 0xc000_0000;
const MAILBOX_TIMEOUT_US: u32 = 1_000_000;

// Firmware requires 16-byte alignment; 64 also isolates our cache maintenance
// from adjacent objects.
#[repr(C, align(64))]
struct PropertyMessage([u32; 16]);

static mut MESSAGE: PropertyMessage = PropertyMessage([0; 16]);

/// # Safety
/// The Pi mailbox registers must be mapped. Serialize requests: callers share MESSAGE.
pub unsafe fn power_on_usb() -> Option<()> {
    let returned_state = exchange_id_value(
        SET_POWER_STATE,
        USB_HCD_DEVICE,
        POWER_ON | WAIT_FOR_STABLE_POWER,
    )?;
    (returned_state & POWER_ON != 0).then_some(())
}

/// Firmware owns the EMMC source clock. Query it before calculating SD dividers.
/// Caller must serialize requests with other mailbox operations: all share MESSAGE.
pub(crate) unsafe fn emmc_clock_rate() -> Option<u32> {
    const GET_CLOCK_RATE: u32 = 0x0003_0002;
    const EMMC_CLOCK: u32 = 1;
    // This query supplies only the clock ID; its output value starts empty.
    let rate = exchange_id_value(GET_CLOCK_RATE, EMMC_CLOCK, 0)?;
    (rate != 0).then_some(rate)
}

// Both supported tags exchange an ID and one value. Keep the wire offsets
// visible here so the response checks can be read against the request layout.
unsafe fn exchange_id_value(tag: u32, id: u32, value: u32) -> Option<u32> {
    let mut words = [
        MESSAGE_BYTES,
        PROCESS_REQUEST,
        tag,
        VALUE_BYTES,
        TAG_REQUEST,
        id,
        value,
        END_TAG,
    ];
    property_call(&mut words, VALUE_BYTES)?;
    (words[RESOURCE_ID_WORD] == id).then_some(words[VALUE_WORD])
}

/// Exchange a single-tag property message with firmware and copy the reply back into `words`.
/// # Safety
/// The Pi mailbox registers must be mapped and callers must serialize access to `MESSAGE`.
pub unsafe fn property_call(words: &mut [u32], response_bytes: u32) -> Option<()> {
    let message = &mut *core::ptr::addr_of_mut!(MESSAGE);
    if words.len() > message.0.len() {
        return None;
    }
    message.0[..words.len()].copy_from_slice(words);
    let ptr = core::ptr::addr_of!(MESSAGE).cast::<u8>();
    let request = bus_address(ptr as u32) | PROPERTY_CHANNEL;

    // Publish the RAM request before notifying firmware through the mailbox.
    data_cache_lines(ptr, core::mem::size_of::<PropertyMessage>(), CacheOp::CleanInvalidate);
    if !crate::drivers::timer::bcm2835_system::wait_until_us(MAILBOX_TIMEOUT_US, || {
        read32(STATUS) & STATUS_FULL == 0
    }) {
        return None;
    }
    write32(WRITE, request);
    if !crate::drivers::timer::bcm2835_system::wait_until_us(MAILBOX_TIMEOUT_US, || {
        read32(STATUS) & STATUS_EMPTY == 0 && read32(READ) == request
    }) {
        return None;
    }
    // Discard the CPU's cached request before reading firmware's reply.
    data_cache_lines(ptr, core::mem::size_of::<PropertyMessage>(), CacheOp::Invalidate);
    if message.0[BUFFER_RESPONSE_WORD] != RESPONSE_SUCCESS
        || message.0[TAG_RESPONSE_WORD] != (RESPONSE_SUCCESS | response_bytes)
    {
        return None;
    }
    words.copy_from_slice(&message.0[..words.len()]);
    Some(())
}

/// Convert a low-RAM physical address to the uncached VideoCore DMA bus alias.
pub const fn bus_address(address: u32) -> u32 {
    (address & RAM_ADDRESS_MASK) | VIDEOCORE_BUS_ALIAS
}

unsafe fn read32(offset: usize) -> u32 {
    core::ptr::read_volatile((BASE + offset) as *const u32)
}

unsafe fn write32(offset: usize, value: u32) {
    core::ptr::write_volatile((BASE + offset) as *mut u32, value);
}

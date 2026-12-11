//! Synchronous 64x64 VC4 triangle rendering for the Pi 2B.
use core::arch::global_asm;
use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};
use gabix_arm_pi2::drivers::firmware::{bus_address, property_call};
use gabix_arm_pi2::drivers::timer::bcm2835_system::wait_until_us;
use gabix_armv7::memory::{data_cache_lines, CacheOp};

global_asm!(include_str!("v3d_lists.S"));
extern "C" {
    static gpu_data: u8;
    static gpu_data_end: u8;
    static gpu_work: u8;
    static gpu_work_end: u8;
    static mut pixels: [u8; FRAME_BYTES];
    static bin_list: u8;
    static bin_end: u8;
    static render_list: u8;
    static render_end: u8;
    static mut clear_color: [u8; 8];
    static fragment_code: u8;
    static fragment_end: u8;
    static shader_storage: u8;
    static mut vertices: [[u32; 6]; 3];
    static mut fragment_color: u32;
}

const V3D: usize = 0x3fc0_0000;
const IDENT0: usize = 0;
const BINNING: usize = 0;
const RENDERING: usize = 1;
const EXPECTED_ID: u32 = 0x02443356;
const TIMEOUT_US: u32 = 1_000_000;
pub const FRAME_BYTES: usize = 64 * 64 * 4;
pub type Triangle = [[i16; 2]; 3];

#[repr(align(64))]
struct DmaControlBlock([u32; 8]);
static mut DMA_BLOCK: DmaControlBlock = DmaControlBlock([0; 8]);

/// Called by the single foreground SVC after validating the destination.
pub(crate) unsafe fn triangle(output: *mut u8, background: u32, foreground: u32, points: Triangle) -> i32 {
    // XY in the NV vertex record uses signed 12.4 fixed-point coordinates.
    if points.iter().flatten().any(|c| !(-2048..=2047).contains(c)) {
        return -1;
    }
    if let Err(error) = set_v3d_power(true) {
        return error;
    }
    let id = read(V3D + IDENT0);
    if id != EXPECTED_ID {
        return -13;
    }
    for (index, [x, y]) in points.into_iter().enumerate() {
        let xy = u32::from((x * 16) as u16) | (u32::from((y * 16) as u16) << 16);
        addr_of_mut!(vertices[index][0]).write(xy);
    }
    let clear = addr_of_mut!(clear_color).cast::<u32>();
    clear.write_unaligned(background);
    clear.add(1).write_unaligned(background);
    addr_of_mut!(fragment_color).write(foreground);
    data_cache_lines(
        addr_of!(gpu_data),
        addr_of!(gpu_data_end) as usize - addr_of!(gpu_data) as usize,
        CacheOp::CleanInvalidate,
    );
    data_cache_lines(
        addr_of!(gpu_work),
        addr_of!(gpu_work_end) as usize - addr_of!(gpu_work) as usize,
        CacheOp::CleanInvalidate,
    );
    write(V3D + 0x504, 0); // Allocate VPM to graphics shaders
    if let Err(error) = publish_shader() {
        return error;
    }
    write(V3D + 0x20, 5); // Enable and clear GPU L2
    write(V3D + 0x24, 0xffffffff); // Invalidate instruction, uniform and texture slice caches
    if !submit(BINNING, addr_of!(bin_list), addr_of!(bin_end)) {
        return stop_stalled_job(-20);
    }
    if !submit(RENDERING, addr_of!(render_list), addr_of!(render_end)) {
        return stop_stalled_job(-21);
    }
    data_cache_lines(addr_of!(pixels).cast::<u8>(), FRAME_BYTES, CacheOp::Invalidate);
    core::ptr::copy_nonoverlapping(addr_of!(pixels).cast::<u8>(), output, FRAME_BYTES);
    FRAME_BYTES as i32
}

// Stop DMA before allowing another render. If the power manager also
// stalls, the already-armed board watchdog resets the Pi.
unsafe fn stop_stalled_job(error: i32) -> i32 {
    if set_v3d_power(false).is_err() {
        loop {
            core::hint::spin_loop();
        }
    }
    error
}

unsafe fn set_v3d_power(on: bool) -> Result<(), i32> {
    if on && v3d_ready() {
        return Ok(());
    }
    // Firmware domain identifiers are one-based. Linux DT index 10 is V3D.
    let mut words = [32, 0, 0x00038030, 8, 0, 11, on as u32, 0];
    property_call(&mut words, 8).ok_or(-12)?;
    if words[6] != on as u32
        || !wait_until_us(TIMEOUT_US, || {
            if on {
                v3d_ready()
            } else {
                read(0x3f10010c) & 0x40 == 0
            }
        })
    {
        return Err(-12);
    }
    Ok(())
}

// The ARM publishes the source through the direct alias. Write the executable
// copy through the same VideoCore cache alias the QPU uses for instructions.
// On this Pi, changing the source through the direct alias alone allowed the
// QPU to execute an earlier shader at the same address.
unsafe fn publish_shader() -> Result<(), i32> {
    const CHANNEL: usize = 5;
    const ENABLE: usize = 0x3f007ff0;
    const CS: usize = 0x3f007000 + CHANNEL * 0x100;
    const CHANNEL_BIT: u32 = 1 << CHANNEL;
    const ACTIVE: u32 = 1;
    const END: u32 = 2;
    const ERROR: u32 = 1 << 8;
    const RESET: u32 = 1 << 31;
    const WAIT_FOR_WRITES: u32 = 1 << 28;
    const COPY: u32 = (1 << 8) | (1 << 4) | (1 << 3); // SRC_INC, DEST_INC, WAIT_RESP
    let mut words = [28, 0, 0x00060001, 4, 0, 0, 0];
    property_call(&mut words, 4).ok_or(-12)?;
    if words[5] & CHANNEL_BIT == 0 || read(CS) & ACTIVE != 0 {
        return Err(-30);
    }
    let enabled = read(ENABLE);
    write(ENABLE, enabled | CHANNEL_BIT);
    write(CS, RESET);
    if !wait_until_us(TIMEOUT_US, || read(CS) & RESET == 0) {
        if enabled & CHANNEL_BIT == 0 {
            write(ENABLE, read(ENABLE) & !CHANNEL_BIT);
        }
        return Err(-31);
    }
    let block = addr_of_mut!(DMA_BLOCK.0);
    let start = addr_of!(fragment_code);
    let size = addr_of!(fragment_end) as usize - start as usize;
    *block = [
        COPY,
        bus_address(start as u32),
        addr_of!(shader_storage) as u32 | 0x40000000,
        size as u32,
        0,
        0,
        0,
        0,
    ];
    data_cache_lines(block.cast::<u8>(), core::mem::size_of::<DmaControlBlock>(), CacheOp::CleanInvalidate);
    write(CS + 4, bus_address(block as u32));
    write(CS, WAIT_FOR_WRITES | ACTIVE);
    if !wait_until_us(TIMEOUT_US, || read(CS) & ACTIVE == 0) {
        // The watchdog recovers ownership if the DMA controller is wedged.
        loop {
            core::hint::spin_loop();
        }
    }
    let status = read(CS);
    write(CS, END);
    if enabled & CHANNEL_BIT == 0 {
        write(ENABLE, read(ENABLE) & !CHANNEL_BIT);
    }
    if status & (ERROR | END) != END {
        return Err(-32);
    }
    Ok(())
}

// Start a control thread and wait for its flush or completed-frame counter.
unsafe fn submit(thread: usize, start: *const u8, end: *const u8) -> bool {
    let counter = V3D + 0x134 + thread * 4;
    let previous = read(counter);
    write(V3D + 0x110 + thread * 4, bus_address(start as u32));
    write(V3D + 0x108 + thread * 4, bus_address(end as u32));
    wait_until_us(TIMEOUT_US, || read(counter) != previous)
}

// Reset released, clock busy and both AXI bridges accepting transactions.
unsafe fn v3d_ready() -> bool {
    read(0x3f10010c) & 0x7f == 0x7f
        && read(0x3f101038) & 0x80 != 0
        && read(0x3f00a008) & 3 == 0
        && read(0x3f00a00c) & 3 == 0
}

unsafe fn read(address: usize) -> u32 {
    read_volatile(address as *const u32)
}

unsafe fn write(address: usize, value: u32) {
    write_volatile(address as *mut u32, value);
}

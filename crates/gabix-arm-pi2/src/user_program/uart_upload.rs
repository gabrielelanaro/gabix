use super::MAX_USER_ELF_SIZE;
#[cfg(not(target_vendor = "qemu"))]
use super::managed_execution as wifi;
use crate::board::startup::write_line;
use crate::drivers::timer;
use core::sync::atomic::{AtomicBool, Ordering};
use gabix_kernel::serial;
use gabix_armv7::userspace::exec as user;
use gabix_kernel::loader_protocol::{UploadEvent, UploadFailure, UploadReceiver};

const UPLOAD_IDLE_TIMEOUT_TICKS: u64 = 100;
const UART_BYTES_PER_POLL: usize = 1024;
static INIT_RUNNING: AtomicBool = AtomicBool::new(false);

// Single-core owner: either the foreground loop, or a timer interrupt that
// interrupted init in user mode. Both drain the same persistent receiver.
struct Service {
    receiver: UploadReceiver,
    ready: Option<usize>,
    last_byte: u64,
    next_poll: u64,
    next_discover: u64,
    #[cfg(not(target_vendor = "qemu"))]
    next_watchdog: u64,
}

static mut IMAGE: [u8; MAX_USER_ELF_SIZE as usize] = [0; MAX_USER_ELF_SIZE as usize];
static mut SERVICE: Service = Service {
    receiver: UploadReceiver::with_max_size(MAX_USER_ELF_SIZE),
    ready: None,
    last_byte: 0,
    next_poll: 0,
    next_discover: 0,
    #[cfg(not(target_vendor = "qemu"))]
    next_watchdog: 0,
};

pub(crate) unsafe fn start_init(console: &mut impl serial::Write, entry: u32) -> ! {
    write_line(console, b"gabix starting /init.elf");
    write_line(console, b"GABIX USER READY (init running)");
    INIT_RUNNING.store(true, Ordering::Relaxed);
    super::enter(entry)
}

pub(crate) fn init_running() -> bool {
    INIT_RUNNING.load(Ordering::Relaxed)
}

pub(crate) fn serve(console: &mut (impl serial::Read + serial::Write)) -> ! {
    INIT_RUNNING.store(false, Ordering::Relaxed);
    write_line(console, b"GABIX USER READY");
    loop {
        poll(console);
        #[cfg(not(target_vendor = "qemu"))]
        wifi::run_pending();
        // Loading writes to the same virtual addresses as init. Install the
        // staged ELF only from this loop, after the foreground program exits.
        let entry = unsafe {
            let service = &mut *core::ptr::addr_of_mut!(SERVICE);
            service.ready.take().and_then(|size| {
                let entry = user::load_elf(&(&*core::ptr::addr_of!(IMAGE))[..size]);
                if entry.is_none() {
                    write_line(console, b"USER ELF FAILED");
                    write_line(console, b"USER UPLOAD FAILED");
                    write_line(console, b"GABIX USER READY");
                }
                entry
            })
        };
        if let Some(entry) = entry {
            write_line(console, b"USER UPLOAD OK");
            unsafe {
                #[cfg(not(target_vendor = "qemu"))]
                crate::drivers::watchdog::bcm2835::arm_deadman(super::USER_EXECUTION_DEADMAN_SECONDS);
                super::enter(entry);
            }
        }
        core::hint::spin_loop();
    }
}

pub(crate) fn poll(console: &mut (impl serial::Read + serial::Write)) {
    let service = unsafe { &mut *core::ptr::addr_of_mut!(SERVICE) };
    let image = unsafe { &mut *core::ptr::addr_of_mut!(IMAGE) };
    let now = timer::ticks();
    if service.ready.is_none() {
        for _ in 0..UART_BYTES_PER_POLL {
            let event = if let Some(byte) = console.try_read_byte() {
                service.last_byte = now;
                service.receiver.push(byte)
            } else if service.receiver.is_upload_active()
                && now.wrapping_sub(service.last_byte) >= UPLOAD_IDLE_TIMEOUT_TICKS
            {
                service.receiver.timeout()
            } else {
                break;
            };
            match event {
                UploadEvent::Waiting => {}
                UploadEvent::Payload { offset, byte } => image[offset as usize] = byte,
                UploadEvent::Complete { offset, byte, size, .. } => {
                    image[offset as usize] = byte;
                    write_line(console, b"USER UPLOAD CRC OK");
                    service.ready = Some(size as usize);
                    break;
                }
                UploadEvent::Failed { reason } => {
                    write_line(console, match reason {
                        UploadFailure::InvalidHeader => b"USER UPLOAD HEADER FAILED",
                        UploadFailure::CrcMismatch => b"USER UPLOAD CRC FAILED",
                        UploadFailure::Timeout => b"USER UPLOAD TIMEOUT",
                    });
                    write_line(console, b"USER UPLOAD FAILED");
                    write_line(console, b"GABIX USER READY");
                }
            }
        }
    }
    #[cfg(not(target_vendor = "qemu"))]
    {
        if now >= service.next_watchdog {
            crate::drivers::watchdog::bcm2835::arm_deadman(15);
            service.next_watchdog = now + 100;
        }
        crate::board::startup::flush_diagnostics(false);
    }
    if now >= service.next_poll && !service.receiver.is_upload_active() {
        crate::board::network::poll_ethernet_and_reply(console, &mut service.next_discover);
        service.next_poll = now + 1;
    }
}

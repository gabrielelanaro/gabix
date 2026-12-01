use super::{MAX_USER_ELF_SIZE, USER_EXECUTION_DEADMAN_SECONDS};
#[cfg(feature = "pi-sd-transfer")]
use super::managed_execution as wifi;
use gabix_armv7::drivers::serial::pl011::Pl011;
use gabix_armv7::{memory, userspace::exec as user};
use crate::board::startup::write_line;
use gabix_kernel::loader_protocol::{UploadEvent, UploadFailure, UploadReceiver};

// drivers::timer provides 100 ticks per second.
const UPLOAD_IDLE_TIMEOUT_TICKS: u64 = 100;
const ETHERNET_POLL_INTERVAL_TICKS: u64 = 1;
#[cfg(feature = "pi-sd-transfer")]
const SERVICE_WATCHDOG_SECONDS: u32 = 15;
#[cfg(feature = "pi-sd-transfer")]
const SERVICE_WATCHDOG_REFRESH_TICKS: u64 = 100;

#[repr(C, align(16))]
struct UserElfBuffer([u8; MAX_USER_ELF_SIZE as usize]);

static mut USER_ELF: UserElfBuffer = UserElfBuffer([0; MAX_USER_ELF_SIZE as usize]);

/// Run the foreground UART upload and network polling loop.
/// The caller owns exclusive access to the static upload buffer and service
/// state. Device calls and diagnostic flushes run synchronously in this loop;
/// the poll interval schedules opportunities, not a maximum response latency.
/// Successful user entry abandons this call chain; the exit trampoline later
/// restarts kernel service on its configured stack.
pub(crate) fn serve_uart_uploads_and_ethernet(uart_console: &mut Pl011) -> ! {
    let mut uart_upload_receiver = UploadReceiver::with_max_size(MAX_USER_ELF_SIZE);
    let mut last_uart_byte_tick = crate::drivers::timer::ticks();
    let mut next_ethernet_poll_tick = last_uart_byte_tick;
    let mut next_dhcp_discover_tick = last_uart_byte_tick;
    #[cfg(feature = "pi-sd-transfer")]
    let mut next_watchdog_tick = last_uart_byte_tick;
    #[cfg(feature = "pi-sd-transfer")]
    crate::board::startup::confirm_sd_boot(uart_console);
    write_line(uart_console, b"GABIX USER READY");
    #[cfg(feature = "pi-sd-transfer")]
    crate::board::startup::flush_diagnostics(true);

    loop {
        #[cfg(feature = "pi-sd-transfer")]
        wifi::run_pending();
        #[cfg(feature = "pi-sd-transfer")]
        if crate::drivers::timer::ticks() >= next_watchdog_tick {
            // Refresh from foreground work, so a stuck device driver triggers
            // recovery. UART uploads also keep this service loop progressing.
            crate::drivers::watchdog::bcm2835::arm_deadman(SERVICE_WATCHDOG_SECONDS);
            next_watchdog_tick = crate::drivers::timer::ticks() + SERVICE_WATCHDOG_REFRESH_TICKS;
        }
        #[cfg(feature = "pi-sd-transfer")]
        crate::board::startup::flush_diagnostics(false);
        // 1. Read one UART byte, or detect an interrupted upload. Any received
        // byte refreshes the idle timer; the timeout is checked only when RX is empty.
        let uart_upload_event = if let Some(byte) = uart_console.try_read_byte() {
            last_uart_byte_tick = crate::drivers::timer::ticks();
            Some(uart_upload_receiver.push(byte))
        } else if uart_upload_receiver.is_upload_active()
            && crate::drivers::timer::ticks().wrapping_sub(last_uart_byte_tick)
                >= UPLOAD_IDLE_TIMEOUT_TICKS
        {
            Some(uart_upload_receiver.timeout())
        } else {
            None
        };
        let Some(uart_upload_event) = uart_upload_event else {
            let current_tick = crate::drivers::timer::ticks();
            // 2. With no UART event, give Ethernet a turn when its poll is due.
            // Pause network polling during uploads so the UART FIFO can be drained
            // promptly. Continuous UART events can delay network work even when
            // the decoder has not accepted an upload header.
            let uart_upload_in_progress = uart_upload_receiver.is_upload_active();
            let ethernet_poll_is_due = current_tick >= next_ethernet_poll_tick;
            if !uart_upload_in_progress && ethernet_poll_is_due {
                crate::board::network::poll_ethernet_and_reply(uart_console, &mut next_dhcp_discover_tick);
                next_ethernet_poll_tick = current_tick + ETHERNET_POLL_INTERVAL_TICKS;
            }
            core::hint::spin_loop();
            continue;
        };
        // 3. Handle the UART upload event before checking either device again.
        match uart_upload_event {
            UploadEvent::Waiting => {}
            UploadEvent::Payload { offset, byte } => write_byte(offset, byte),
            UploadEvent::Complete {
                offset, byte, size, ..
            } => {
                write_byte(offset, byte);
                write_line(uart_console, b"USER UPLOAD CRC OK");
                let image = unsafe {
                    core::slice::from_raw_parts(
                        core::ptr::addr_of!(USER_ELF).cast::<u8>(),
                        size as usize,
                    )
                };
                if let Some(entry) = unsafe { user::load_elf(image) } {
                    write_line(uart_console, b"USER UPLOAD OK");
                    unsafe {
                        memory::allow_user_section(user::USER_STACK_TOP - 1);
                        #[cfg(feature = "pi-hardware")]
                        crate::drivers::watchdog::bcm2835::arm_deadman(USER_EXECUTION_DEADMAN_SECONDS);
                        user::enter(entry, user::USER_STACK_TOP);
                    }
                }
                write_line(uart_console, b"USER ELF FAILED");
                write_line(uart_console, b"USER UPLOAD FAILED");
                write_line(uart_console, b"GABIX USER READY");
            }
            UploadEvent::Failed { reason } => {
                match reason {
                    UploadFailure::InvalidHeader => {
                        write_line(uart_console, b"USER UPLOAD HEADER FAILED")
                    }
                    UploadFailure::CrcMismatch => {
                        write_line(uart_console, b"USER UPLOAD CRC FAILED")
                    }
                    UploadFailure::Timeout => write_line(uart_console, b"USER UPLOAD TIMEOUT"),
                }
                write_line(uart_console, b"USER UPLOAD FAILED");
                write_line(uart_console, b"GABIX USER READY");
            }
        }
    }
}

// UploadReceiver's configured maximum bounds every emitted payload offset.
// The raw buffer store relies on that decoder contract and has no local check.
fn write_byte(offset: u32, byte: u8) {
    unsafe {
        core::ptr::write_volatile(
            core::ptr::addr_of_mut!(USER_ELF)
                .cast::<u8>()
                .add(offset as usize),
            byte,
        );
    }
}

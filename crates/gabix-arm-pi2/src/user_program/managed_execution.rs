//! One authenticated ELF upload in RAM. Network handling queues entry only;
//! the foreground service enters user mode after the signed reply is cached.
use gabix_armv7::{memory, userspace::exec as user};
use core::ptr::addr_of_mut;
use gabix_kernel::{boot_record::crc32, elf::{Elf, Target}};

const BEGIN: u32 = 24;
const WRITE: u32 = 25;
const START: u32 = 26;
pub(crate) const RESULT: u32 = 27;
const INVALID: u32 = 1;
const ORDER: u32 = 2;
const CHECKSUM: u32 = 4;
const MAX_IMAGE: usize = super::MAX_USER_ELF_SIZE as usize;

#[derive(Clone, Copy)]
enum Upload {
    Idle,
    Receiving {
        session: u32,
        size: usize,
        received: usize,
        checksum: u32,
    },
    Ready {
        session: u32,
        size: usize,
    },
    Running {
        session: u32,
    },
    Exited {
        session: u32,
        code: u32,
    },
}

// One foreground network receiver. The exit handler accesses this state only
// after the foreground borrow has ended and control has passed to user mode.
static mut IMAGE: [u8; MAX_IMAGE] = [0; MAX_IMAGE];
static mut UPLOAD: Upload = Upload::Idle;

pub fn command(
    op: u32,
    session: u32,
    arg: u32,
    value: u32,
    data: &[u8],
    reply: &mut [u8],
) -> Option<Result<usize, u32>> {
    if !(BEGIN..=RESULT).contains(&op) {
        return None;
    }
    let upload = unsafe { &mut *addr_of_mut!(UPLOAD) };
    let image = unsafe { &mut *addr_of_mut!(IMAGE) };
    let offset = arg as usize;
    Some(match op {
        BEGIN if session != 0 && (1..=MAX_IMAGE).contains(&offset) && data.is_empty() => {
            *upload = Upload::Receiving {
                session,
                size: offset,
                received: 0,
                checksum: value,
            };
            Ok(0)
        }
        _ if session == 0 || upload.session() != Some(session) => Err(ORDER),
        WRITE if (1..=512).contains(&data.len()) => match upload {
            Upload::Receiving { size, received, .. }
                if offset == *received && data.len() <= *size - offset =>
            {
                image[offset..offset + data.len()].copy_from_slice(data);
                *received += data.len();
                Ok(0)
            }
            _ => Err(INVALID),
        },
        START if data.is_empty() => match *upload {
            Upload::Receiving { session, size, received, checksum } if received == size => {
                let bytes = &image[..size];
                if crc32(bytes) != checksum {
                    Err(CHECKSUM)
                } else if Elf::parse(bytes, Target::Arm32).is_ok_and(|elf| {
                    elf.validate_entry(
                        u64::from(memory::PROCESS_BASE)..u64::from(memory::PROCESS_END),
                        user::ARM_INSTRUCTION_BYTES,
                        user::ARM_INSTRUCTION_BYTES as usize,
                    )
                }) {
                    *upload = Upload::Ready { session, size };
                    Ok(0)
                } else {
                    Err(INVALID)
                }
            }
            _ => Err(INVALID),
        },
        RESULT if data.is_empty() => match *upload {
            Upload::Exited { code, .. } => {
                reply[..4].copy_from_slice(&code.to_le_bytes());
                Ok(4)
            }
            Upload::Ready { .. } | Upload::Running { .. } => Ok(0),
            Upload::Idle | Upload::Receiving { .. } => Err(ORDER),
        },
        _ => Err(INVALID),
    })
}

pub(crate) fn run_pending() {
    let upload = unsafe { &mut *addr_of_mut!(UPLOAD) };
    if let Upload::Ready { session, size } = *upload {
        let bytes = unsafe { &(&*core::ptr::addr_of!(IMAGE))[..size] };
        let Some(entry) = load(bytes) else {
            *upload = Upload::Exited { session, code: u32::MAX };
            return;
        };
        *upload = Upload::Running { session };
        unsafe {
            crate::drivers::watchdog::bcm2835::arm_deadman(super::USER_EXECUTION_DEADMAN_SECONDS);
            super::enter(entry);
        }
    }
}

fn load(bytes: &[u8]) -> Option<u32> {
    let elf = Elf::parse(bytes, Target::Arm32).ok()?;
    // Validate every segment before copying any. The bootstrap ABI runs ARM
    // instructions and accepts only the user image range supported by write().
    if !elf.validate_entry(
        u64::from(memory::PROCESS_BASE)..u64::from(memory::PROCESS_END),
        user::ARM_INSTRUCTION_BYTES,
        user::ARM_INSTRUCTION_BYTES as usize,
    ) {
        return None;
    }
    unsafe { user::load_elf_image(elf) }
}

pub(crate) fn running() -> bool {
    unsafe { matches!(*core::ptr::addr_of!(UPLOAD), Upload::Running { .. }) }
}

pub(crate) fn exited(code: u32) {
    crate::board::socket_hooks::reset();
    let upload = unsafe { &mut *addr_of_mut!(UPLOAD) };
    if let Upload::Running { session } = *upload {
        *upload = Upload::Exited { session, code };
    }
}

impl Upload {
    fn session(self) -> Option<u32> {
        match self {
            Self::Idle => None,
            Self::Receiving { session, .. }
            | Self::Ready { session, .. }
            | Self::Running { session }
            | Self::Exited { session, .. } => Some(session),
        }
    }
}

//! Decode fixed-address little-endian ELF executables (32-bit ARM and 64-bit x86-64)
//! without allocating memory.
//! Layout: System V ELF ABI, ELF Header and Program Header Entry (Elf32 / Elf64).
//! Callers supply the memory mapping and copying through `load_segments`.

use core::{fmt, ops::Range};

mod header32 {
    pub(super) const BYTES: usize = 52;
    pub(super) const FILE_TYPE: usize = 16;
    pub(super) const MACHINE: usize = 18;
    pub(super) const ENTRY_ADDRESS: usize = 24;
    pub(super) const PROGRAM_TABLE_OFFSET: usize = 28;
    pub(super) const PROGRAM_ENTRY_BYTES: usize = 42;
    pub(super) const PROGRAM_ENTRY_COUNT: usize = 44;
}

mod header64 {
    pub(super) const BYTES: usize = 64;
    pub(super) const FILE_TYPE: usize = 0x10;
    pub(super) const MACHINE: usize = 0x12;
    pub(super) const ENTRY_ADDRESS: usize = 0x18;
    pub(super) const PROGRAM_TABLE_OFFSET: usize = 0x20;
    pub(super) const PROGRAM_ENTRY_BYTES: usize = 0x36;
    pub(super) const PROGRAM_ENTRY_COUNT: usize = 0x38;
}

mod program_header32 {
    pub(super) const BYTES: usize = 32;
    pub(super) const SEGMENT_TYPE: usize = 0;
    pub(super) const FILE_OFFSET: usize = 4;
    pub(super) const VIRTUAL_ADDRESS: usize = 8;
    pub(super) const FILE_BYTES: usize = 16;
    pub(super) const MEMORY_BYTES: usize = 20;
    pub(super) const FLAGS: usize = 24;
}

mod program_header64 {
    pub(super) const BYTES: usize = 56;
    pub(super) const SEGMENT_TYPE: usize = 0x00;
    pub(super) const FLAGS: usize = 0x04;
    pub(super) const FILE_OFFSET: usize = 0x08;
    pub(super) const VIRTUAL_ADDRESS: usize = 0x10;
    pub(super) const FILE_BYTES: usize = 0x20;
    pub(super) const MEMORY_BYTES: usize = 0x28;
}

const ELF_MAGIC: &[u8; 4] = b"\x7fELF";
const IDENT_CLASS: usize = 4;
const IDENT_BYTE_ORDER: usize = 5;
const ELF32_CLASS: u8 = 1;
const ELF64_CLASS: u8 = 2;
const LITTLE_ENDIAN: u8 = 1;
const EXECUTABLE: u16 = 2;
const ARM_MACHINE: u16 = 40;
const X86_64_MACHINE: u16 = 0x3e;
const PT_LOAD: u32 = 1;
const PF_R: u32 = 0x4;
const PF_W: u32 = 0x2;
const PF_X: u32 = 0x1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Arm32,
    X86_64,
}

pub struct Elf<'a> {
    bytes: &'a [u8],
    target: Target,
    entry: u64,
    program_offset: usize,
    program_size: usize,
    program_count: usize,
}

/// A borrowed file slice plus its requested location, flags, and total size in memory.
/// The loader must zero any memory beyond `data.len()` up to `memory_size`.
pub struct LoadSegment<'a> {
    pub virtual_address: u64,
    pub memory_size: u64,
    pub data: &'a [u8],
    flags: u32,
}

impl<'a> Elf<'a> {
    pub fn parse(bytes: &'a [u8], target: Target) -> Result<Self, &'static str> {
        let (header_bytes, expected_class, expected_machine, min_ph_bytes) = match target {
            Target::Arm32 => (
                header32::BYTES,
                ELF32_CLASS,
                ARM_MACHINE,
                program_header32::BYTES,
            ),
            Target::X86_64 => (
                header64::BYTES,
                ELF64_CLASS,
                X86_64_MACHINE,
                program_header64::BYTES,
            ),
        };
        if bytes.len() < header_bytes || !bytes.starts_with(ELF_MAGIC) {
            return Err("not ELF (magic mismatch)");
        }
        let (file_type, machine, entry, raw_phoff, program_size, program_count) = match target {
            Target::Arm32 => (
                read_u16(bytes, header32::FILE_TYPE),
                read_u16(bytes, header32::MACHINE),
                u64::from(read_u32(bytes, header32::ENTRY_ADDRESS)),
                u64::from(read_u32(bytes, header32::PROGRAM_TABLE_OFFSET)),
                usize::from(read_u16(bytes, header32::PROGRAM_ENTRY_BYTES)),
                usize::from(read_u16(bytes, header32::PROGRAM_ENTRY_COUNT)),
            ),
            Target::X86_64 => (
                read_u16(bytes, header64::FILE_TYPE),
                read_u16(bytes, header64::MACHINE),
                read_u64(bytes, header64::ENTRY_ADDRESS),
                read_u64(bytes, header64::PROGRAM_TABLE_OFFSET),
                usize::from(read_u16(bytes, header64::PROGRAM_ENTRY_BYTES)),
                usize::from(read_u16(bytes, header64::PROGRAM_ENTRY_COUNT)),
            ),
        };
        if bytes[IDENT_CLASS] != expected_class
            || bytes[IDENT_BYTE_ORDER] != LITTLE_ENDIAN
            || file_type != EXECUTABLE
            || machine != expected_machine
        {
            return Err("unsupported ELF target or type");
        }
        let program_offset =
            usize::try_from(raw_phoff).map_err(|_| "program header offset out of range")?;
        let table_bytes = program_size
            .checked_mul(program_count)
            .ok_or("program header table size overflow")?;
        let table_end = program_offset
            .checked_add(table_bytes)
            .ok_or("program header table range overflow")?;
        if program_size < min_ph_bytes || table_end > bytes.len() {
            return Err("program header table out of bounds");
        }

        Ok(Self {
            bytes,
            target,
            entry,
            program_offset,
            program_size,
            program_count,
        })
    }

    pub fn entry(&self) -> u64 {
        self.entry
    }

    /// Check every loadable segment fits inside `allowed` and `entry` is aligned
    /// and points to at least `min_entry_bytes` of executable file data.
    pub fn validate_entry(
        &self,
        allowed: Range<u64>,
        entry_alignment: u64,
        min_entry_bytes: usize,
    ) -> bool {
        if entry_alignment == 0 || !self.entry.is_multiple_of(entry_alignment) {
            return false;
        }
        let mut entry_has_code = false;
        let result = self.load_segments(|segment| {
            let range = segment.memory_range();
            if range.start < allowed.start || range.end > allowed.end {
                return Err("segment outside allowed range");
            }
            if segment.is_executable() {
                entry_has_code |= self
                    .entry
                    .checked_sub(segment.virtual_address)
                    .and_then(|offset| usize::try_from(offset).ok())
                    .and_then(|offset| segment.data.get(offset..))
                    .is_some_and(|bytes| bytes.len() >= min_entry_bytes);
            }
            Ok(())
        });
        result.is_ok() && entry_has_code
    }

    /// Visit `PT_LOAD` segments in file order. Bounds are validated before invoking
    /// `load`. A parse or callback error stops the walk, leaving earlier effects in place.
    pub fn load_segments(
        &self,
        mut load: impl FnMut(LoadSegment<'a>) -> Result<(), &'static str>,
    ) -> Result<usize, &'static str> {
        let mut load_count = 0;
        for index in 0..self.program_count {
            let header = &self.bytes[self.program_offset + index * self.program_size..];
            let raw = decode_program_header(header, self.target);
            if raw.segment_type != PT_LOAD {
                continue;
            }
            if raw.file_size > raw.memory_size {
                return Err("segment file size exceeds memory size");
            }
            let file_offset =
                usize::try_from(raw.file_offset).map_err(|_| "segment file offset out of range")?;
            let file_size =
                usize::try_from(raw.file_size).map_err(|_| "segment file size out of range")?;
            let file_end = file_offset
                .checked_add(file_size)
                .ok_or("segment file range overflow")?;
            if file_end > self.bytes.len() {
                return Err("segment exceeds file length");
            }
            raw.virtual_address
                .checked_add(raw.memory_size)
                .ok_or("segment memory range overflow")?;

            load(LoadSegment {
                virtual_address: raw.virtual_address,
                memory_size: raw.memory_size,
                data: &self.bytes[file_offset..file_end],
                flags: raw.flags,
            })?;
            load_count += 1;
        }
        if load_count == 0 {
            return Err("no PT_LOAD segments");
        }
        Ok(load_count)
    }
}

impl fmt::Display for Elf<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "entry=0x{:X}, phnum={}, phentsize={}",
            self.entry, self.program_count, self.program_size
        )
    }
}

impl fmt::Display for LoadSegment<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let r = if self.flags & PF_R != 0 { 'r' } else { '-' };
        let w = if self.is_writable() { 'w' } else { '-' };
        let x = if self.is_executable() { 'x' } else { '-' };
        write!(
            f,
            "vaddr=0x{:X} memsz={} filesz={} flags={}{}{}",
            self.virtual_address,
            self.memory_size,
            self.data.len(),
            r,
            w,
            x
        )
    }
}

impl<'a> LoadSegment<'a> {
    pub fn memory_range(&self) -> Range<u64> {
        self.virtual_address..self.virtual_address + self.memory_size
    }

    pub fn is_writable(&self) -> bool {
        self.flags & PF_W != 0
    }

    fn is_executable(&self) -> bool {
        self.flags & PF_X != 0
    }

    /// Find the initialized bytes in a virtual range and their offset within
    /// that range. Memory beyond the file data stays zero-filled.
    pub fn file_data_in(&self, range: Range<u64>) -> Option<(usize, &'a [u8])> {
        let file_end = self.virtual_address + self.data.len() as u64;
        let copy_start = range.start.max(self.virtual_address);
        let copy_end = range.end.min(file_end);
        if copy_start >= copy_end {
            return None;
        }

        let offset_in_data = (copy_start - self.virtual_address) as usize;
        let len = (copy_end - copy_start) as usize;
        let offset_in_range = (copy_start - range.start) as usize;
        Some((offset_in_range, &self.data[offset_in_data..offset_in_data + len]))
    }
}

struct RawProgramHeader {
    segment_type: u32,
    flags: u32,
    file_offset: u64,
    virtual_address: u64,
    file_size: u64,
    memory_size: u64,
}

fn decode_program_header(header: &[u8], target: Target) -> RawProgramHeader {
    match target {
        Target::Arm32 => RawProgramHeader {
            segment_type: read_u32(header, program_header32::SEGMENT_TYPE),
            flags: read_u32(header, program_header32::FLAGS),
            file_offset: u64::from(read_u32(header, program_header32::FILE_OFFSET)),
            virtual_address: u64::from(read_u32(header, program_header32::VIRTUAL_ADDRESS)),
            file_size: u64::from(read_u32(header, program_header32::FILE_BYTES)),
            memory_size: u64::from(read_u32(header, program_header32::MEMORY_BYTES)),
        },
        Target::X86_64 => RawProgramHeader {
            segment_type: read_u32(header, program_header64::SEGMENT_TYPE),
            flags: read_u32(header, program_header64::FLAGS),
            file_offset: read_u64(header, program_header64::FILE_OFFSET),
            virtual_address: read_u64(header, program_header64::VIRTUAL_ADDRESS),
            file_size: read_u64(header, program_header64::FILE_BYTES),
            memory_size: read_u64(header, program_header64::MEMORY_BYTES),
        },
    }
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
        bytes[offset + 4],
        bytes[offset + 5],
        bytes[offset + 6],
        bytes[offset + 7],
    ])
}

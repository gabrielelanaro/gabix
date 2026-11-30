//! Decode fixed-address x86-64 ELF executables without allocating memory.
//! The System V ELF ABI defines the header and program-header field offsets.
//! The exec loader supplies the address space and maps the loadable segments.

use core::{fmt, ops::Range};

mod header {
    pub(super) const BYTES: usize = 64;
    pub(super) const CLASS: usize = 4;
    pub(super) const BYTE_ORDER: usize = 5;
    pub(super) const FILE_TYPE: usize = 0x10;
    pub(super) const MACHINE: usize = 0x12;
    pub(super) const ENTRY_ADDRESS: usize = 0x18;
    pub(super) const PROGRAM_TABLE_OFFSET: usize = 0x20;
    pub(super) const PROGRAM_ENTRY_BYTES: usize = 0x36;
    pub(super) const PROGRAM_ENTRY_COUNT: usize = 0x38;
}

mod program_header {
    pub(super) const BYTES: usize = 56;
    pub(super) const SEGMENT_TYPE: usize = 0x00;
    pub(super) const FLAGS: usize = 0x04;
    pub(super) const FILE_OFFSET: usize = 0x08;
    pub(super) const VIRTUAL_ADDRESS: usize = 0x10;
    pub(super) const FILE_BYTES: usize = 0x20;
    pub(super) const MEMORY_BYTES: usize = 0x28;
}

const ELF_MAGIC: &[u8; 4] = b"\x7fELF";
const ELF64_CLASS: u8 = 2;
const LITTLE_ENDIAN: u8 = 1;
const EXECUTABLE: u16 = 2;
const X86_64_MACHINE: u16 = 0x3e;
const PT_LOAD: u32 = 1;
const PF_R: u32 = 0x4;
const PF_W: u32 = 0x2;
const PF_X: u32 = 0x1;

pub(crate) struct Elf64<'a> {
    bytes: &'a [u8],
    entry: u64,
    program_offset: usize,
    program_entry_bytes: usize,
    program_entry_count: u16,
}

impl<'a> Elf64<'a> {
    pub(crate) fn parse(bytes: &'a [u8]) -> Result<Self, &'static str> {
        if bytes.len() < header::BYTES || !bytes.starts_with(ELF_MAGIC) {
            return Err("not ELF (magic mismatch)");
        }
        if bytes[header::CLASS] != ELF64_CLASS
            || bytes[header::BYTE_ORDER] != LITTLE_ENDIAN
            || read_u16(bytes, header::FILE_TYPE) != EXECUTABLE
            || read_u16(bytes, header::MACHINE) != X86_64_MACHINE
        {
            return Err("not a 64-bit LE ET_EXEC x86-64 ELF");
        }

        Ok(Self {
            bytes,
            entry: read_u64(bytes, header::ENTRY_ADDRESS),
            program_offset: read_u64(bytes, header::PROGRAM_TABLE_OFFSET) as usize,
            program_entry_bytes: read_u16(bytes, header::PROGRAM_ENTRY_BYTES) as usize,
            program_entry_count: read_u16(bytes, header::PROGRAM_ENTRY_COUNT),
        })
    }

    pub(crate) fn entry(&self) -> u64 {
        self.entry
    }

    /// Visit PT_LOAD segments in file order. A parse or mapping error stops
    /// the walk, with earlier mappings left in place.
    pub(crate) fn load_segments(
        &self,
        mut load: impl FnMut(LoadSegment<'a>) -> Result<(), &'static str>,
    ) -> Result<u16, &'static str> {
        let mut load_count = 0;
        for index in 0..self.program_entry_count {
            // The file supplies the entry stride. An out-of-range table
            // offset can panic here.
            let offset = self.program_offset + index as usize * self.program_entry_bytes;
            let header = &self.bytes[offset..];
            if header.len() < program_header::BYTES {
                return Err("ph parse failed");
            }
            if read_u32(header, program_header::SEGMENT_TYPE) != PT_LOAD {
                continue;
            }

            load(LoadSegment {
                bytes: self.bytes,
                flags: read_u32(header, program_header::FLAGS),
                file_offset: read_u64(header, program_header::FILE_OFFSET),
                virtual_address: read_u64(header, program_header::VIRTUAL_ADDRESS),
                file_size: read_u64(header, program_header::FILE_BYTES),
                memory_size: read_u64(header, program_header::MEMORY_BYTES),
            })?;
            load_count += 1;
        }

        if load_count == 0 {
            return Err("no PT_LOAD segments");
        }
        Ok(load_count)
    }
}

impl fmt::Display for Elf64<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "entry=0x{:X}, phnum={}, phentsize={}",
            self.entry, self.program_entry_count, self.program_entry_bytes
        )
    }
}

pub(crate) struct LoadSegment<'a> {
    bytes: &'a [u8],
    flags: u32,
    file_offset: u64,
    virtual_address: u64,
    file_size: u64,
    memory_size: u64,
}

impl<'a> LoadSegment<'a> {
    pub(crate) fn memory_range(&self) -> Range<u64> {
        self.virtual_address..self.virtual_address + self.memory_size
    }

    pub(crate) fn is_writable(&self) -> bool {
        self.flags & PF_W != 0
    }

    /// Find the initialized bytes in a virtual range and their offset within
    /// that range. Memory beyond the file data stays zero-filled.
    pub(crate) fn file_data_in(&self, range: Range<u64>) -> Option<(usize, &'a [u8])> {
        let copy_start = range.start.max(self.virtual_address);
        let copy_end = range.end.min(self.virtual_address + self.file_size);
        if copy_start >= copy_end {
            return None;
        }

        let offset_in_segment = copy_start - self.virtual_address;
        let file_offset = (self.file_offset + offset_in_segment) as usize;
        let len = (copy_end - copy_start) as usize;
        let offset_in_range = (copy_start - range.start) as usize;
        Some((offset_in_range, &self.bytes[file_offset..file_offset + len]))
    }
}

impl fmt::Display for LoadSegment<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let r = if self.flags & PF_R != 0 { 'r' } else { '-' };
        let w = if self.is_writable() { 'w' } else { '-' };
        let x = if self.flags & PF_X != 0 { 'x' } else { '-' };
        write!(
            f,
            "vaddr=0x{:X} memsz={} filesz={} flags={}{}{}",
            self.virtual_address, self.memory_size, self.file_size, r, w, x
        )
    }
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

use gabix_kernel::elf::{Elf, Target};

#[test]
fn parses_arm32_and_validates_entry() {
    let image = build_elf32(0x4100_0000, 0x4100_0000, b"\x01\x02\x03\x04", 0x100, 0x5);
    let elf = Elf::parse(&image, Target::Arm32).expect("valid ARM32 ELF");
    assert_eq!(elf.entry(), 0x4100_0000);
    assert!(elf.validate_entry(0x4100_0000..0x4120_0000, 4, 4));
    assert!(!elf.validate_entry(0x4100_1000..0x4120_0000, 4, 4));
    assert!(Elf::parse(&image, Target::X86_64).is_err());

    let mut seen = 0;
    let count = elf
        .load_segments(|segment| {
            assert_eq!(segment.virtual_address, 0x4100_0000);
            assert_eq!(segment.memory_size, 0x100);
            assert_eq!(segment.memory_range(), 0x4100_0000..0x4100_0100);
            assert!(!segment.is_writable());
            assert_eq!(
                format!("{segment}"),
                "vaddr=0x41000000 memsz=256 filesz=4 flags=r-x"
            );
            assert_eq!(segment.data, b"\x01\x02\x03\x04");
            seen += 1;
            Ok(())
        })
        .expect("segment load succeeds");
    assert_eq!(count, 1);
    assert_eq!(seen, 1);
}

#[test]
fn parses_x86_64_and_slices_page_data() {
    let image = build_elf64(0x40_1000, 0x40_0f00, b"hello-elf", 0x2000, 0x6);
    let elf = Elf::parse(&image, Target::X86_64).expect("valid x86_64 ELF");
    assert_eq!(elf.entry(), 0x40_1000);
    assert!(Elf::parse(&image, Target::Arm32).is_err());

    let count = elf
        .load_segments(|segment| {
            assert!(segment.is_writable());
            assert_eq!(
                format!("{segment}"),
                "vaddr=0x400F00 memsz=8192 filesz=9 flags=rw-"
            );
            assert_eq!(
                segment.file_data_in(0x40_0000..0x40_1000),
                Some((0xf00, &b"hello-elf"[..]))
            );
            assert_eq!(segment.file_data_in(0x40_1000..0x40_2000), None);
            Ok(())
        })
        .expect("segment load succeeds");
    assert_eq!(count, 1);
}

#[test]
fn rejects_out_of_bounds_program_table_and_segments() {
    let mut bad_table = build_elf64(0x40_0000, 0x40_0000, b"abcd", 4, 0x5);
    bad_table[0x38..0x3a].copy_from_slice(&99u16.to_le_bytes());
    assert!(Elf::parse(&bad_table, Target::X86_64).is_err());

    let mut bad_segment = build_elf64(0x40_0000, 0x40_0000, b"abcd", 4, 0x5);
    // Inflate p_filesz past the end of the file (while keeping p_filesz <= p_memsz).
    let ph_off = 64;
    bad_segment[ph_off + 0x20..ph_off + 0x28].copy_from_slice(&4096u64.to_le_bytes());
    bad_segment[ph_off + 0x28..ph_off + 0x30].copy_from_slice(&4096u64.to_le_bytes());
    let elf = Elf::parse(&bad_segment, Target::X86_64).expect("header parses");
    assert!(elf.load_segments(|_| Ok(())).is_err());
}

#[test]
fn rejects_misaligned_or_non_executable_arm_entry() {
    let misaligned = build_elf32(0x4100_0002, 0x4100_0000, b"\x01\x02\x03\x04\x05\x06", 8, 0x5);
    let elf = Elf::parse(&misaligned, Target::Arm32).expect("parses");
    assert!(!elf.validate_entry(0x4100_0000..0x4120_0000, 4, 4));

    let non_exec = build_elf32(0x4100_0000, 0x4100_0000, b"\x01\x02\x03\x04", 8, 0x4);
    let elf = Elf::parse(&non_exec, Target::Arm32).expect("parses");
    assert!(!elf.validate_entry(0x4100_0000..0x4120_0000, 4, 4));
}

fn build_elf32(entry: u32, vaddr: u32, payload: &[u8], memsz: u32, flags: u32) -> Vec<u8> {
    let ph_off: u32 = 52;
    let data_off: u32 = ph_off + 32;
    let mut image = vec![0u8; data_off as usize + payload.len()];
    image[0..4].copy_from_slice(b"\x7fELF");
    image[4] = 1; // ELF32
    image[5] = 1; // little-endian
    image[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    image[18..20].copy_from_slice(&40u16.to_le_bytes()); // EM_ARM
    image[24..28].copy_from_slice(&entry.to_le_bytes());
    image[28..32].copy_from_slice(&ph_off.to_le_bytes());
    image[42..44].copy_from_slice(&32u16.to_le_bytes());
    image[44..46].copy_from_slice(&1u16.to_le_bytes());

    let ph = ph_off as usize;
    image[ph..ph + 4].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
    image[ph + 4..ph + 8].copy_from_slice(&data_off.to_le_bytes());
    image[ph + 8..ph + 12].copy_from_slice(&vaddr.to_le_bytes());
    image[ph + 16..ph + 20].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    image[ph + 20..ph + 24].copy_from_slice(&memsz.to_le_bytes());
    image[ph + 24..ph + 28].copy_from_slice(&flags.to_le_bytes());
    image[data_off as usize..].copy_from_slice(payload);
    image
}

fn build_elf64(entry: u64, vaddr: u64, payload: &[u8], memsz: u64, flags: u32) -> Vec<u8> {
    let ph_off: u64 = 64;
    let data_off: u64 = ph_off + 56;
    let mut image = vec![0u8; data_off as usize + payload.len()];
    image[0..4].copy_from_slice(b"\x7fELF");
    image[4] = 2; // ELF64
    image[5] = 1; // little-endian
    image[0x10..0x12].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    image[0x12..0x14].copy_from_slice(&0x3eu16.to_le_bytes()); // EM_X86_64
    image[0x18..0x20].copy_from_slice(&entry.to_le_bytes());
    image[0x20..0x28].copy_from_slice(&ph_off.to_le_bytes());
    image[0x36..0x38].copy_from_slice(&56u16.to_le_bytes());
    image[0x38..0x3a].copy_from_slice(&1u16.to_le_bytes());

    let ph = ph_off as usize;
    image[ph..ph + 4].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
    image[ph + 4..ph + 8].copy_from_slice(&flags.to_le_bytes());
    image[ph + 8..ph + 16].copy_from_slice(&data_off.to_le_bytes());
    image[ph + 16..ph + 24].copy_from_slice(&vaddr.to_le_bytes());
    image[ph + 32..ph + 40].copy_from_slice(&(payload.len() as u64).to_le_bytes());
    image[ph + 40..ph + 48].copy_from_slice(&memsz.to_le_bytes());
    image[data_off as usize..].copy_from_slice(payload);
    image
}

// HyperTK, no upstream counterpart: a regression test.
//
// The slack for drivers with initial-exec TLS (`hypertk_vk::static_tls`)
// exists only while the program's `PT_TLS` segment is aligned to at least
// `TLS_SEGMENT_ALIGNMENT`. This test reads the program headers of its own
// executable (a plain ELF64 parse with std only) and checks that alignment,
// which would silently fall back to 8 if the aligned thread-local were
// removed or dropped by the linker.

use std::fs;

use hypertk_vk::static_tls::{TLS_SEGMENT_ALIGNMENT, reserve};

/// `p_type` of a thread-local storage segment.
const PT_TLS: u32 = 7;

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"))
}

/// `(p_memsz, p_align)` of the `PT_TLS` program header of an ELF64
/// little-endian image, if it has one.
fn tls_segment(elf: &[u8]) -> Option<(u64, u64)> {
    assert_eq!(&elf[..4], b"\x7fELF", "an ELF image");
    assert_eq!(elf[4], 2, "ELF64");
    assert_eq!(elf[5], 1, "little endian");
    let phoff = u64_at(elf, 0x20) as usize;
    let phentsize = u16_at(elf, 0x36) as usize;
    let phnum = u16_at(elf, 0x38) as usize;
    (0..phnum)
        .map(|i| phoff + i * phentsize)
        .filter(|&at| u32_at(elf, at) == PT_TLS)
        .map(|at| (u64_at(elf, at + 0x28), u64_at(elf, at + 0x30)))
        .next()
}

#[test]
fn executable_tls_segment_is_aligned_for_late_static_tls() {
    reserve();
    let exe = std::env::current_exe().expect("the path of this test executable");
    let elf = fs::read(&exe).expect("the test executable is readable");
    let (size, align) = tls_segment(&elf).expect("the executable has a PT_TLS segment");
    assert!(size > 0, "the TLS segment is not empty");
    assert!(
        align >= TLS_SEGMENT_ALIGNMENT as u64,
        "PT_TLS alignment of {} is {align}, at least {TLS_SEGMENT_ALIGNMENT} is needed",
        exe.display()
    );
}

#[test]
fn parses_a_minimal_elf_header() {
    // A hand-made ELF64 header with one PT_TLS program header: memsz 56,
    // align 8 (the values of a 56-byte driver TLS segment).
    let mut elf = vec![0u8; 64 + 56];
    elf[..4].copy_from_slice(b"\x7fELF");
    elf[4] = 2;
    elf[5] = 1;
    elf[0x20..0x28].copy_from_slice(&64u64.to_le_bytes());
    elf[0x36..0x38].copy_from_slice(&56u16.to_le_bytes());
    elf[0x38..0x3a].copy_from_slice(&1u16.to_le_bytes());
    elf[64..68].copy_from_slice(&PT_TLS.to_le_bytes());
    elf[64 + 0x28..64 + 0x30].copy_from_slice(&56u64.to_le_bytes());
    elf[64 + 0x30..64 + 0x38].copy_from_slice(&8u64.to_le_bytes());
    assert_eq!(tls_segment(&elf), Some((56, 8)));
    elf[64..68].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(tls_segment(&elf), None);
}

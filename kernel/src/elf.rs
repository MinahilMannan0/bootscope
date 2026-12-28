//! Reading the kernel's own file (ELF format).
//!
//! Used by the integrity demo, both in the kernel and in build.rs, so the two
//! always measure exactly the same bytes.

/// The part of an ELF file that never changes while it runs: the headers, the
/// constants and the code. The bootloader uses the file's memory directly for
/// the kernel's variables too, and those change all the time, so everything
/// from the first WRITABLE segment on is left out.
pub fn fixed_part(file: &[u8]) -> Option<&[u8]> {
    const LOAD: u64 = 1; // segment type: "copy this into memory"
    const WRITABLE: u64 = 2; // segment flag
    let number = |at: usize, len: usize| -> Option<u64> {
        let bytes = file.get(at..at.checked_add(len)?)?;
        Some(bytes.iter().rev().fold(0, |n, &b| (n << 8) | b as u64)) // little-endian
    };
    if file.get(..4)? != b"\x7fELF" {
        return None;
    }
    let (table, entry_size, count) = (number(32, 8)? as usize, number(54, 2)? as usize, number(56, 2)? as usize);
    let mut end = file.len();
    for i in 0..count {
        let entry = table + i * entry_size;
        if number(entry, 4)? == LOAD && number(entry + 4, 4)? & WRITABLE != 0 {
            end = end.min(number(entry + 8, 8)? as usize);
        }
    }
    file.get(..end)
}

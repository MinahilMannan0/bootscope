//! ATA hard-disk driver (PIO mode).
//!
//! The classic PC disk controller sits behind I/O ports 0x1F0-0x1F7 (primary
//! bus). Each bus has a "master" and a "slave" drive. BootScope boots from the
//! master; the runner attaches a second disk image as the SLAVE, which the
//! kernel uses to store files (see fs.rs) so they survive a reboot.
//!
//! PIO ("programmed I/O") is the simplest mode: the CPU copies every 16-bit
//! word through the data port itself. Slow, but only a few lines of code.
//! Sectors are 512 bytes and addressed by number (LBA = logical block address).

use crate::port::{read_port, write_port};
use alloc::string::String;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const DATA: u16 = 0x1F0;
const SECTOR_COUNT: u16 = 0x1F2;
const LBA_LOW: u16 = 0x1F3;
const LBA_MID: u16 = 0x1F4;
const LBA_HIGH: u16 = 0x1F5;
const DRIVE: u16 = 0x1F6;
const STATUS_COMMAND: u16 = 0x1F7;
const CONTROL: u16 = 0x3F6;

const STATUS_ERR: u8 = 0x01;
const STATUS_DRQ: u8 = 0x08; // data ready
const STATUS_DF: u8 = 0x20; // drive fault
const STATUS_BSY: u8 = 0x80;

const CMD_READ: u8 = 0x20;
const CMD_WRITE: u8 = 0x30;
const CMD_FLUSH: u8 = 0xE7;
const CMD_IDENTIFY: u8 = 0xEC;

pub const SECTOR_SIZE: usize = 512;

pub struct Disk {
    pub model: String,
    pub sectors: u64,
}

/// Set while a command runs. A thread may be interrupted in the middle of one;
/// the pager checks this before it uses the disk.
static BUSY: AtomicBool = AtomicBool::new(false);

/// Sectors read and written since the start.
pub static MOVED: AtomicU64 = AtomicU64::new(0);

pub fn busy() -> bool {
    BUSY.load(Ordering::Acquire)
}

/// Run one disk command while nobody else can start another one.
fn alone(f: impl FnOnce() -> Result<(), &'static str>) -> Result<(), &'static str> {
    while BUSY.swap(true, Ordering::Acquire) {
        crate::thread::sleep(1);
    }
    let result = f();
    BUSY.store(false, Ordering::Release);
    result
}

unsafe fn read_u16(port: u16) -> u16 {
    let value: u16;
    asm!("in ax, dx", out("ax") value, in("dx") port, options(nomem, nostack, preserves_flags));
    value
}

/// Copy a whole sector with one instruction: `rep` repeats `insw`/`outsw`.
unsafe fn read_sector(sector: &mut [u8]) {
    asm!("rep insw", in("dx") DATA, inout("rdi") sector.as_mut_ptr() => _, inout("rcx") sector.len() / 2 => _, options(nostack, preserves_flags));
}

unsafe fn write_sector(sector: &[u8]) {
    asm!("rep outsw", in("dx") DATA, inout("rsi") sector.as_ptr() => _, inout("rcx") sector.len() / 2 => _, options(nostack, preserves_flags, readonly));
}

/// Wait until the drive is not busy; Err on error or after a time limit.
fn wait_ready(need_drq: bool) -> Result<(), &'static str> {
    for _ in 0..1_000_000 {
        // SAFETY: reading the status port has no side effects besides acking.
        let status = unsafe { read_port(STATUS_COMMAND) };
        if status & STATUS_BSY != 0 {
            continue;
        }
        if status & (STATUS_ERR | STATUS_DF) != 0 {
            return Err("disk reported an error");
        }
        if !need_drq || status & STATUS_DRQ != 0 {
            return Ok(());
        }
    }
    Err("disk timed out")
}

/// The slave drive on the primary bus: 0xF0 = LBA mode + slave.
fn select(lba: u64) {
    // SAFETY: standard ATA register writes on the primary bus.
    unsafe {
        write_port(DRIVE, 0xF0 | ((lba >> 24) & 0x0F) as u8);
        for _ in 0..4 {
            read_port(CONTROL); // ~400 ns delay for the drive to switch
        }
    }
}

/// Look for the data disk. Returns None if there is none.
pub fn detect() -> Option<Disk> {
    select(0);
    // SAFETY: IDENTIFY is a read-only query of the selected drive.
    unsafe {
        write_port(CONTROL, 0x02); // no interrupts from the disk; we poll
        write_port(SECTOR_COUNT, 0);
        write_port(LBA_LOW, 0);
        write_port(LBA_MID, 0);
        write_port(LBA_HIGH, 0);
        write_port(STATUS_COMMAND, CMD_IDENTIFY);
        if read_port(STATUS_COMMAND) == 0 {
            return None; // no drive here
        }
        // ATAPI/SATA devices put a signature here; we only handle plain ATA.
        if read_port(LBA_MID) != 0 || read_port(LBA_HIGH) != 0 {
            return None;
        }
    }
    wait_ready(true).ok()?;
    let mut id = [0u16; 256];
    for word in id.iter_mut() {
        // SAFETY: DRQ is set, so 256 words of IDENTIFY data are waiting.
        *word = unsafe { read_u16(DATA) };
    }
    // Words 27-46: model name, two ASCII characters per word, high byte first.
    let mut model = String::new();
    for word in &id[27..47] {
        model.push((word >> 8) as u8 as char);
        model.push((word & 0xFF) as u8 as char);
    }
    let model = String::from(model.trim());
    let sectors = (id[60] as u64) | ((id[61] as u64) << 16); // LBA28 sector count
    Some(Disk { model, sectors })
}

fn command(lba: u64, count: u8, cmd: u8) -> Result<(), &'static str> {
    MOVED.fetch_add(count as u64, Ordering::Relaxed);
    wait_ready(false)?;
    select(lba);
    // SAFETY: standard LBA28 command sequence on the primary bus.
    unsafe {
        write_port(SECTOR_COUNT, count);
        write_port(LBA_LOW, lba as u8);
        write_port(LBA_MID, (lba >> 8) as u8);
        write_port(LBA_HIGH, (lba >> 16) as u8);
        write_port(STATUS_COMMAND, cmd);
    }
    Ok(())
}

/// Read sectors starting at `lba` into `buf` (a multiple of 512 bytes, max 255 sectors).
pub fn read(lba: u64, buf: &mut [u8]) -> Result<(), &'static str> {
    alone(|| read_quick(lba, buf))
}

/// The same for callers that know the disk is free (interrupts are off).
pub fn read_quick(lba: u64, buf: &mut [u8]) -> Result<(), &'static str> {
    let count = buf.len() / SECTOR_SIZE;
    command(lba, count as u8, CMD_READ)?;
    for sector in buf.chunks_mut(SECTOR_SIZE) {
        wait_ready(true)?;
        // SAFETY: DRQ is set: the drive has a whole sector ready.
        unsafe { read_sector(sector) };
    }
    Ok(())
}

/// Write `buf` (a multiple of 512 bytes, max 255 sectors) starting at `lba`.
pub fn write(lba: u64, buf: &[u8]) -> Result<(), &'static str> {
    alone(|| {
        write_quick(lba, buf)?;
        // SAFETY: flush the drive's write cache so data really reaches the disk.
        unsafe { write_port(STATUS_COMMAND, CMD_FLUSH) };
        wait_ready(false)
    })
}

/// Without the flush: swapped pages need not survive a power cut.
pub fn write_quick(lba: u64, buf: &[u8]) -> Result<(), &'static str> {
    let count = buf.len() / SECTOR_SIZE;
    command(lba, count as u8, CMD_WRITE)?;
    for sector in buf.chunks(SECTOR_SIZE) {
        wait_ready(true)?;
        // SAFETY: DRQ is set: the drive expects a whole sector.
        unsafe { write_sector(sector) };
    }
    wait_ready(false)
}

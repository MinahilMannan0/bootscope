//! Saving the file system to the data disk (glue between fs.rs and ata.rs).

use crate::ata::{self, Disk, SECTOR_SIZE};
use crate::fs::RamFs;
use alloc::vec;
use spin::Mutex;

static DISK: Mutex<Option<Disk>> = Mutex::new(None);
/// Sectors per ATA command (the hardware limit is 255).
const CHUNK: usize = 128;

/// Look for the data disk. Returns (model, size in bytes) if found.
pub fn init() -> Option<(alloc::string::String, u64)> {
    let disk = ata::detect()?;
    let info = (disk.model.clone(), disk.sectors * SECTOR_SIZE as u64);
    *DISK.lock() = Some(disk);
    Some(info)
}

pub fn info() -> Option<(alloc::string::String, u64)> {
    DISK.lock().as_ref().map(|d| (d.model.clone(), d.sectors * SECTOR_SIZE as u64))
}

/// Load the file system saved on disk, if there is one.
pub fn load() -> Option<RamFs> {
    let disk = DISK.lock();
    let disk = disk.as_ref()?;
    let mut header = vec![0u8; SECTOR_SIZE];
    ata::read(0, &mut header).ok()?;
    let len = RamFs::body_len(&header)?;
    let sectors = len.div_ceil(SECTOR_SIZE);
    if sectors as u64 + 1 > disk.sectors {
        return None;
    }
    let mut body = vec![0u8; sectors * SECTOR_SIZE];
    for (i, chunk) in body.chunks_mut(CHUNK * SECTOR_SIZE).enumerate() {
        ata::read(1 + (i * CHUNK) as u64, chunk).ok()?;
    }
    RamFs::from_bytes(&header, &body[..len])
}

/// Write the file system to disk. Returns the bytes written.
pub fn save(fs: &RamFs) -> Result<usize, &'static str> {
    let disk = DISK.lock();
    let disk = disk.as_ref().ok_or("no data disk attached")?;
    let bytes = fs.to_bytes();
    if (bytes.len() / SECTOR_SIZE) as u64 > disk.sectors {
        return Err("disk too small");
    }
    for (i, chunk) in bytes.chunks(CHUNK * SECTOR_SIZE).enumerate() {
        ata::write((i * CHUNK) as u64, chunk)?;
    }
    crate::activity::log(crate::activity::Kind::Disk,
        format_args!("Files written to the hard disk: {} sectors, so they survive a restart", bytes.len() / SECTOR_SIZE));
    Ok(bytes.len())
}

pub fn present() -> bool {
    DISK.lock().is_some()
}

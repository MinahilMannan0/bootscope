//! Saving the file system to the data disk (between fs.rs and ata.rs).
//!
//! The format is our own, "BSFS" version 2. It is a COPY-ON-WRITE design:
//! nothing that the disk still needs is ever overwritten.
//!
//!   sector 0 and 1   two copies of the "start here" block. Each has a number
//!                    that goes up with every save; the higher one is valid.
//!   anywhere else    the content of each file, and the TABLE: one line for
//!                    each file with its name, size, date and first sector.
//!
//! A save writes the changed files and a new table into free sectors. Only then
//! does it write ONE sector: the older of the two start blocks. If the power
//! fails before that moment, the disk still has the complete old state; after
//! it, the complete new one. Checksums detect damage.
//!
//! Version 1 (BootScope 1.0) rewrote everything after each change. Such a disk
//! is still read, and is converted at the first save.

use crate::ata::{self, Disk, SECTOR_SIZE};
use crate::fs::{File, RamFs, MAX_ENTRIES};
use crate::integrity::fnv1a;
use crate::pager::SWAP_SECTORS;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use spin::Mutex;

const MAGIC: &[u8; 4] = b"BSFS";
/// Sectors per ATA command (the hardware limit is 255).
const CHUNK: usize = 128;
const LINE: usize = 29; // fixed part of a table line

/// (first sector, number of sectors)
type Extent = (u32, u32);

struct Volume {
    disk: Disk,
    generation: u64,
    /// Sectors that the valid state on disk uses: these must not be touched.
    used: Vec<Extent>,
    /// Sectors written since the start, to show how little a save costs.
    written: u64,
    saves: u64,
}

static VOLUME: Mutex<Option<Volume>> = Mutex::new(None);

/// The end of a big enough disk is kept free for swap (see pager.rs).
fn file_sectors(disk: &Disk) -> u64 {
    if disk.sectors >= 4 * SWAP_SECTORS { disk.sectors - SWAP_SECTORS } else { disk.sectors }
}

/// First sector of the swap area, unless files are stored there.
pub fn swap_area() -> Option<u64> {
    let volume = VOLUME.lock();
    let v = volume.as_ref()?;
    let first = file_sectors(&v.disk);
    (first < v.disk.sectors && v.used.iter().all(|e| (e.0 + e.1) as u64 <= first)).then_some(first)
}

fn sectors(bytes: usize) -> u32 {
    bytes.div_ceil(SECTOR_SIZE) as u32
}

/// Look for the data disk. Returns (model, size in bytes) if found.
pub fn init() -> Option<(String, u64)> {
    let disk = ata::detect()?;
    let info = (disk.model.clone(), disk.sectors * SECTOR_SIZE as u64);
    *VOLUME.lock() = Some(Volume { disk, generation: 1, used: Vec::new(), written: 0, saves: 0 });
    Some(info)
}

pub fn info() -> Option<(String, u64)> {
    VOLUME.lock().as_ref().map(|v| (v.disk.model.clone(), v.disk.sectors * SECTOR_SIZE as u64))
}

pub fn present() -> bool {
    VOLUME.lock().is_some()
}

pub struct Usage {
    pub total: u64,
    pub used: u64,
    pub saves: u64,
    pub written: u64,
    /// Used areas as (first sector, sectors), and the disk's size in sectors.
    pub areas: Vec<(u32, u32)>,
    pub sectors: u64,
}

pub fn usage() -> Option<Usage> {
    VOLUME.lock().as_ref().map(|v| Usage {
        total: file_sectors(&v.disk) * SECTOR_SIZE as u64,
        used: (v.used.iter().map(|e| e.1 as u64).sum::<u64>() + 2) * SECTOR_SIZE as u64,
        saves: v.saves,
        written: v.written * SECTOR_SIZE as u64,
        areas: v.used.clone(),
        sectors: v.disk.sectors,
    })
}

fn read_at(first: u32, bytes: usize) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; sectors(bytes) as usize * SECTOR_SIZE];
    for (i, chunk) in buf.chunks_mut(CHUNK * SECTOR_SIZE).enumerate() {
        ata::read(first as u64 + (i * CHUNK) as u64, chunk).ok()?;
    }
    buf.truncate(bytes);
    Some(buf)
}

fn write_at(first: u32, data: &[u8]) -> Result<(), &'static str> {
    for (i, chunk) in data.chunks(CHUNK * SECTOR_SIZE).enumerate() {
        let at = first as u64 + (i * CHUNK) as u64;
        if chunk.len() % SECTOR_SIZE == 0 {
            ata::write(at, chunk)?;
        } else {
            let mut full = chunk.to_vec();
            full.resize(sectors(chunk.len()) as usize * SECTOR_SIZE, 0);
            ata::write(at, &full)?;
        }
    }
    Ok(())
}

/// Reads numbers and text from bytes; None at the end instead of a crash.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }
    fn number(&mut self, bytes: usize) -> Option<u64> {
        Some(self.take(bytes)?.iter().rev().fold(0, |n, b| n << 8 | *b as u64))
    }
    fn text(&mut self, n: usize) -> Option<String> {
        core::str::from_utf8(self.take(n)?).ok().map(String::from)
    }
}

struct Start {
    generation: u64,
    table: u32,
    bytes: u32,
    count: u32,
    checksum: u64,
}

impl Start {
    fn to_sector(&self) -> Vec<u8> {
        let mut s = Vec::with_capacity(SECTOR_SIZE);
        s.extend_from_slice(MAGIC);
        s.extend_from_slice(&[2, 0, 0, 0]);
        s.extend_from_slice(&self.generation.to_le_bytes());
        s.extend_from_slice(&self.table.to_le_bytes());
        s.extend_from_slice(&self.bytes.to_le_bytes());
        s.extend_from_slice(&self.count.to_le_bytes());
        s.extend_from_slice(&self.checksum.to_le_bytes());
        let own = fnv1a(&s);
        s.extend_from_slice(&own.to_le_bytes());
        s.resize(SECTOR_SIZE, 0);
        s
    }

    fn from_sector(s: &[u8]) -> Option<Start> {
        let mut r = Reader(s);
        if r.take(4)? != MAGIC || r.number(4)? != 2 {
            return None;
        }
        let start = Start {
            generation: r.number(8)?, table: r.number(4)? as u32, bytes: r.number(4)? as u32,
            count: r.number(4)? as u32, checksum: r.number(8)?,
        };
        (r.number(8)? == fnv1a(&s[..36])).then_some(start)
    }
}

/// Load the file system saved on disk, if there is one.
pub fn load() -> Option<RamFs> {
    let mut volume = VOLUME.lock();
    let v = volume.as_mut()?;
    let first = read_at(0, SECTOR_SIZE)?;
    let mut starts: Vec<Start> = [Start::from_sector(&first), Start::from_sector(&read_at(1, SECTOR_SIZE)?)].into_iter().flatten().collect();
    starts.sort_by_key(|s| core::cmp::Reverse(s.generation));
    for s in starts {
        if let Some((fs, used)) = load_state(&s, v.disk.sectors) {
            v.generation = s.generation;
            v.used = used;
            return Some(fs);
        }
    }
    let (fs, body) = load_version_1(&first, v.disk.sectors)?;
    v.used = vec![(1, body)];
    Some(fs)
}

fn load_state(s: &Start, total: u64) -> Option<(RamFs, Vec<Extent>)> {
    let fits = |e: Extent| e.0 as u64 + e.1 as u64 <= total;
    let table = (s.table, sectors(s.bytes as usize));
    if !fits(table) {
        return None;
    }
    let bytes = read_at(s.table, s.bytes as usize)?;
    if fnv1a(&bytes) != s.checksum {
        return None;
    }
    let mut r = Reader(&bytes);
    let (mut fs, mut used) = (RamFs::empty(), vec![table]);
    for _ in 0..(s.count as usize).min(MAX_ENTRIES) {
        let is_dir = r.number(1)? == 1;
        let (path_len, origin_len) = (r.number(2)? as usize, r.number(2)? as usize);
        let (modified, len, place, checksum) = (r.number(4)? as u32, r.number(4)? as usize, r.number(4)? as u32, r.number(8)?);
        let _reserved = r.number(4)?;
        let (path, origin) = (r.text(path_len)?, r.text(origin_len)?);
        let area = (place, sectors(len));
        let mut data = Vec::new();
        if len > 0 {
            if !fits(area) {
                return None;
            }
            data = read_at(place, len)?;
            used.push(area);
            if fnv1a(&data) != checksum {
                crate::activity::log(crate::activity::Kind::Disk, format_args!("The file {path} is damaged on the disk"));
            }
        }
        fs.entries.push(File { path, is_dir, data, modified, origin, place: Some((place, checksum)) });
    }
    Some((fs, used))
}

/// The format of BootScope 1.0: a header, then all files one after another.
fn load_version_1(header: &[u8], total: u64) -> Option<(RamFs, u32)> {
    if &header[..4] != MAGIC || header[4] != 1 {
        return None;
    }
    let mut h = Reader(&header[8..]);
    let (count, len, checksum) = (h.number(4)? as usize, h.number(4)? as usize, h.number(8)?);
    if sectors(len) as u64 + 1 > total {
        return None;
    }
    let body = read_at(1, len)?;
    if fnv1a(&body) != checksum {
        return None;
    }
    let mut r = Reader(&body);
    let mut fs = RamFs::empty();
    for _ in 0..count.min(MAX_ENTRIES) {
        let is_dir = r.number(1)? == 1;
        let (path_len, data_len) = (r.number(2)? as usize, r.number(4)? as usize);
        let path = r.text(path_len)?;
        let data = r.take(data_len)?.to_vec();
        fs.entries.push(File { path, is_dir, data, modified: 0, origin: String::new(), place: None });
    }
    Some((fs, sectors(len)))
}

/// The first gap of `need` sectors between the used areas (sorted by start).
fn find_gap(used: &[Extent], need: u32, total: u64) -> Option<u32> {
    let mut at = 2;
    for &(first, count) in used {
        if first >= at && first - at >= need {
            return Some(at);
        }
        at = at.max(first + count);
    }
    (at as u64 + need as u64 <= total).then_some(at)
}

fn claim(used: &mut Vec<Extent>, need: u32, total: u64) -> Result<u32, &'static str> {
    let at = find_gap(used, need, total).ok_or("the disk is full")?;
    let i = used.partition_point(|e| e.0 < at);
    used.insert(i, (at, need));
    Ok(at)
}

/// Write what changed. Returns the number of bytes written.
pub fn save(fs: &mut RamFs) -> Result<usize, &'static str> {
    let mut volume = VOLUME.lock();
    let v = volume.as_mut().ok_or("no data disk attached")?;
    let total = file_sectors(&v.disk);
    // Areas we must not touch: the valid state, and what an interrupted
    // earlier save already wrote.
    let mut busy = v.used.clone();
    busy.extend(fs.entries.iter().filter_map(|f| f.place.map(|p| (p.0, sectors(f.data.len())))).filter(|e| e.1 > 0));
    busy.sort_unstable();
    let mut cost = 0;

    // 1. The content of new and changed files, into free sectors.
    let mut table = Vec::new();
    let mut kept = Vec::new();
    for f in fs.entries.iter_mut() {
        let need = sectors(f.data.len());
        let (place, checksum) = match f.place {
            Some(p) => p,
            None if need == 0 => (0, 0),
            None => {
                let at = claim(&mut busy, need, total)?;
                write_at(at, &f.data)?;
                cost += need;
                (at, fnv1a(&f.data))
            }
        };
        f.place = Some((place, checksum));
        if need > 0 {
            kept.push((place, need));
        }
        table.push(f.is_dir as u8);
        table.extend_from_slice(&(f.path.len() as u16).to_le_bytes());
        table.extend_from_slice(&(f.origin.len() as u16).to_le_bytes());
        table.extend_from_slice(&f.modified.to_le_bytes());
        table.extend_from_slice(&(f.data.len() as u32).to_le_bytes());
        table.extend_from_slice(&place.to_le_bytes());
        table.extend_from_slice(&checksum.to_le_bytes());
        table.extend_from_slice(&[0; LINE - 25]);
        table.extend_from_slice(f.path.as_bytes());
        table.extend_from_slice(f.origin.as_bytes());
    }

    // 2. A new table, also into free sectors.
    let need = sectors(table.len()).max(1);
    let at = claim(&mut busy, need, total)?;
    write_at(at, &table)?;
    kept.push((at, need));

    // 3. One sector that makes the new state the valid one.
    let generation = v.generation + 1;
    let start = Start { generation, table: at, bytes: table.len() as u32, count: fs.entries.len() as u32, checksum: fnv1a(&table) };
    write_at((generation % 2) as u32, &start.to_sector())?;
    v.generation = generation;
    v.used = kept;
    cost += need + 1;
    v.written += cost as u64;
    v.saves += 1;
    crate::activity::log(crate::activity::Kind::Disk,
        format_args!("Files saved to the hard disk: {cost} sectors written, so they survive a restart"));
    Ok(cost as usize * SECTOR_SIZE)
}

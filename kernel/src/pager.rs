//! Memory on demand, and swap.
//!
//! A program can ask for much more memory than it uses. The kernel only notes
//! "these addresses belong to you" and maps nothing. When the program touches
//! such a page for the first time, the CPU reports a PAGE FAULT. The kernel
//! then takes a free page, fills it with zeros, puts it in the page table and
//! lets the same instruction run again. The program never notices.
//!
//! All programs together may keep only a limited number of these pages in RAM
//! (see `budget`). If they need more, the kernel looks for a page that was not
//! used lately, writes it to the SWAP area at the end of the hard disk and
//! gives its RAM to someone else. If the old page is needed again, that is a
//! page fault too, and the kernel reads it back.
//!
//! Which page has to go? The "clock" algorithm: a hand walks over all pages.
//! The CPU sets the ACCESSED bit of each page that is used. If the hand finds
//! the bit set, it clears it and moves on: a second chance. If it is still
//! clear when the hand comes around again, nobody used the page: out it goes.
//!
//! Where a page is, is written in the page table itself:
//!   entry = 0                      never touched
//!   PRESENT bit set                in RAM; the entry holds the frame's address
//!   PRESENT clear, ON_DISK set     on the disk; the entry holds the slot number
//!
//! One step here runs with interrupts off, so no other thread can see half of
//! it. If the disk is in the middle of saving a file, the program waits.

use crate::activity::{log, Kind};
use crate::ata;
use crate::memory::{self, Memory, PAGE_SIZE};
use crate::thread::MAX_THREADS;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};
use spin::Mutex;
use x86_64::instructions::interrupts::without_interrupts;
use x86_64::structures::paging::page_table::PageTableEntry;
use x86_64::structures::paging::{FrameAllocator, FrameDeallocator, PageTable, PageTableFlags, PhysFrame};
use x86_64::{PhysAddr, VirtAddr};

/// On-demand memory starts this far above the program's base address.
const START: u64 = 0x100_0000;
/// The most one program may ask for: 4096 pages = 16 MiB.
pub const LIMIT: u64 = 4096;
const SECTORS_PER_PAGE: u64 = PAGE_SIZE / ata::SECTOR_SIZE as u64;
/// Swap has room for 2048 pages = 8 MiB.
pub const SLOTS: usize = 2048;
pub const SWAP_SECTORS: u64 = SLOTS as u64 * SECTORS_PER_PAGE;
/// Our own mark in a page-table entry (the CPU ignores this bit).
const ON_DISK: PageTableFlags = PageTableFlags::BIT_9;

/// Pages that all programs together may keep in RAM.
static BUDGET: AtomicU64 = AtomicU64::new(512);
pub static FAULTS: AtomicU64 = AtomicU64::new(0);
pub static WRITTEN: AtomicU64 = AtomicU64::new(0);
pub static READ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Default)]
pub struct Process {
    pub id: u32,
    cr3: u64,
    base: u64,
    pub reserved: u64, // pages it asked for
    pub in_ram: u64,
    pub on_disk: u64,
    pub faults: u64,
    pub loaded: u64, // pages that came back from the disk
}

struct Pager {
    processes: [Option<Process>; MAX_THREADS],
    hand: (usize, u64), // the clock hand: (process, page)
    swap: Option<u64>,  // first sector of the swap area
    slots: [u64; SLOTS / 64], // one bit for each slot: 1 = in use
}

static PAGER: Mutex<Pager> = Mutex::new(Pager { processes: [None; MAX_THREADS], hand: (0, 0), swap: None, slots: [0; SLOTS / 64] });

/// Use the swap area that begins at this sector.
pub fn use_swap(first: u64) {
    without_interrupts(|| PAGER.lock().swap = Some(first));
}

pub fn budget() -> u64 {
    BUDGET.load(Relaxed)
}

pub fn set_budget(pages: u64) {
    BUDGET.store(pages.max(16), Relaxed);
}

pub fn register(cr3: u64, base: u64) {
    without_interrupts(|| {
        if let Some(free) = PAGER.lock().processes.iter_mut().find(|p| p.is_none()) {
            *free = Some(Process { cr3, base, ..Process::default() });
        }
    });
}

/// The process got its number.
pub fn named(cr3: u64, id: u32) {
    without_interrupts(|| {
        if let Some(p) = PAGER.lock().processes.iter_mut().flatten().find(|p| p.cr3 == cr3) {
            p.id = id;
        }
    });
}

pub fn forget(cr3: u64) {
    without_interrupts(|| {
        for p in PAGER.lock().processes.iter_mut().filter(|p| p.is_some_and(|p| p.cr3 == cr3)) {
            *p = None;
        }
    });
}

/// A process ended: its slot on the disk is free again.
pub fn release_entry(entry: &PageTableEntry) -> bool {
    let on_disk = is_on_disk(entry);
    if on_disk {
        without_interrupts(|| PAGER.lock().free_slot(slot_of(entry)));
    }
    on_disk
}

fn is_on_disk(e: &PageTableEntry) -> bool {
    e.flags().contains(ON_DISK) && !e.flags().contains(PageTableFlags::PRESENT)
}

fn slot_of(e: &PageTableEntry) -> usize {
    (e.addr().as_u64() / PAGE_SIZE) as usize
}

/// Find the level-1 entry of an address by walking the four tables. If
/// `create` is set, missing tables are made on the way.
fn entry(m: &mut Memory, cr3: u64, addr: u64, create: bool) -> Option<&'static mut PageTableEntry> {
    let mut table = cr3;
    for (level, index) in memory::indexes(VirtAddr::new(addr)).into_iter().enumerate() {
        // SAFETY: `table` is a page table, reachable through the map of all RAM.
        let entries = unsafe { &mut *((m.phys_offset + table) as *mut PageTable) };
        let e = &mut entries[index as usize];
        if level == 3 {
            return Some(e);
        }
        if e.is_unused() {
            if !create {
                return None;
            }
            let frame = m.frames.allocate_frame()?.start_address();
            // SAFETY: a fresh frame that nobody uses.
            unsafe { core::ptr::write_bytes((m.phys_offset + frame.as_u64()) as *mut u8, 0, PAGE_SIZE as usize) };
            e.set_addr(frame, PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE);
        }
        table = e.addr().as_u64();
    }
    None
}

enum Step {
    Done,
    /// The disk is busy: try again a moment later.
    Wait,
    Refused(&'static str),
}

impl Pager {
    fn free_slot(&mut self, slot: usize) {
        self.slots[slot / 64] &= !(1 << (slot % 64));
    }

    fn take_slot(&mut self) -> Option<usize> {
        let word = self.slots.iter().position(|w| *w != u64::MAX)?;
        let slot = word * 64 + self.slots[word].trailing_ones() as usize;
        self.slots[word] |= 1 << (slot % 64);
        Some(slot)
    }

    fn in_ram(&self) -> u64 {
        self.processes.iter().flatten().map(|p| p.in_ram).sum()
    }

    /// Move one page from RAM to the disk. The clock algorithm picks it.
    fn evict(&mut self, m: &mut Memory, first: u64) -> Result<(), &'static str> {
        // Two rounds are enough: the first one clears every ACCESSED bit.
        let most = 2 * (self.processes.iter().flatten().map(|p| p.reserved).sum::<u64>() + MAX_THREADS as u64) + 1;
        for _ in 0..most {
            let (who, page) = self.hand;
            let Some(p) = self.processes[who].filter(|p| page < p.reserved) else {
                self.hand = ((who + 1) % MAX_THREADS, 0);
                continue;
            };
            self.hand.1 += 1;
            let addr = p.base + START + page * PAGE_SIZE;
            let Some(e) = entry(m, p.cr3, addr, false) else { continue };
            let flags = e.flags();
            if !flags.contains(PageTableFlags::PRESENT) {
                continue;
            }
            if flags.contains(PageTableFlags::ACCESSED) {
                e.set_flags(flags - PageTableFlags::ACCESSED);
                x86_64::instructions::tlb::flush(VirtAddr::new(addr));
                continue;
            }
            let slot = self.take_slot().ok_or("the swap area on the disk is full")?;
            let frame = e.addr();
            // SAFETY: the frame belongs to this page; the disk only reads it.
            let bytes = unsafe { core::slice::from_raw_parts((m.phys_offset + frame.as_u64()) as *const u8, PAGE_SIZE as usize) };
            if let Err(why) = ata::write_quick(first + slot as u64 * SECTORS_PER_PAGE, bytes) {
                self.free_slot(slot);
                return Err(why);
            }
            e.set_addr(PhysAddr::new(slot as u64 * PAGE_SIZE), ON_DISK);
            x86_64::instructions::tlb::flush(VirtAddr::new(addr));
            // SAFETY: no page table points at the frame any more.
            unsafe { m.frames.deallocate_frame(PhysFrame::containing_address(frame)) };
            if WRITTEN.fetch_add(1, Relaxed) % 4096 == 0 {
                log(Kind::Memory, format_args!("Programs filled their share of RAM. Pages that nobody used lately move to the disk (swap)"));
            }
            if let Some(p) = self.processes[who].as_mut() {
                p.in_ram -= 1;
                p.on_disk += 1;
            }
            return Ok(());
        }
        Err("no page can move to the disk")
    }

    /// Make the page at `addr` usable for the process with this page table.
    fn resolve(&mut self, m: &mut Memory, cr3: u64, addr: u64) -> Step {
        const NOT_YOURS: Step = Step::Refused("page fault: address not mapped");
        let Some(who) = self.processes.iter().position(|p| p.is_some_and(|p| p.cr3 == cr3)) else { return NOT_YOURS };
        let Some(p) = self.processes[who] else { return NOT_YOURS };
        let begin = p.base + START;
        if addr < begin || addr >= begin + p.reserved * PAGE_SIZE {
            return NOT_YOURS;
        }
        let Some(e) = entry(m, cr3, addr, true) else { return Step::Refused("the computer has no free memory left") };
        if e.flags().contains(PageTableFlags::PRESENT) {
            return Step::Done; // it came back while we waited
        }
        let back = is_on_disk(e);
        // 1. Make room, if the programs already have their share of RAM.
        while let Some(first) = self.swap.filter(|_| self.in_ram() >= budget()) {
            if ata::busy() {
                return Step::Wait;
            }
            if self.evict(m, first).is_err() {
                break; // swap is full: use more RAM, as long as there is some
            }
        }
        if back && ata::busy() {
            return Step::Wait;
        }
        // 2. A free frame, filled with zeros or with the page from the disk.
        let Some(frame) = m.frames.allocate_frame() else { return Step::Refused("the computer has no free memory left") };
        // SAFETY: the frame is ours and reachable through the map of all RAM.
        let bytes = unsafe { core::slice::from_raw_parts_mut((m.phys_offset + frame.start_address().as_u64()) as *mut u8, PAGE_SIZE as usize) };
        if back {
            let slot = slot_of(e);
            if let Err(why) = ata::read_quick(self.swap.unwrap_or(0) + slot as u64 * SECTORS_PER_PAGE, bytes) {
                // SAFETY: the frame was never put into a page table.
                unsafe { m.frames.deallocate_frame(frame) };
                return Step::Refused(why);
            }
            self.free_slot(slot);
            READ.fetch_add(1, Relaxed);
        } else {
            bytes.fill(0);
        }
        // 3. Into the page table. The program continues where it stopped.
        e.set_addr(frame.start_address(), PageTableFlags::PRESENT | PageTableFlags::WRITABLE
            | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::NO_EXECUTE | PageTableFlags::ACCESSED);
        FAULTS.fetch_add(1, Relaxed);
        if let Some(p) = self.processes[who].as_mut() {
            p.in_ram += 1;
            p.faults += 1;
            if back {
                p.on_disk -= 1;
                p.loaded += 1;
            }
        }
        Step::Done
    }
}

/// Called for a page fault of the running program, with interrupts off.
/// Ok: the page is there now. Err: the program had no right to that address.
pub fn page_in(cr3: u64, addr: u64) -> Result<(), &'static str> {
    loop {
        match memory::with(|m| PAGER.lock().resolve(m, cr3, addr)) {
            Step::Done => return Ok(()),
            Step::Refused(why) => return Err(why),
            Step::Wait => {
                // Let the others work until the disk is free. We hold no lock here.
                x86_64::instructions::interrupts::enable();
                crate::thread::sleep(1);
                x86_64::instructions::interrupts::disable();
            }
        }
    }
}

/// System call 5: "I want `bytes` more memory." Returns its address.
pub fn reserve(cr3: u64, bytes: u64) -> Option<u64> {
    let pages = bytes.div_ceil(PAGE_SIZE);
    without_interrupts(|| {
        let mut pager = PAGER.lock();
        let p = pager.processes.iter_mut().flatten().find(|p| p.cr3 == cr3)?;
        if pages == 0 || pages > LIMIT - p.reserved {
            log(Kind::Memory, format_args!("Process {} asked for {} MB of memory. That is over the limit: refused", p.id, bytes >> 20));
            return None;
        }
        let at = p.base + START + p.reserved * PAGE_SIZE;
        p.reserved += pages;
        log(Kind::Memory, format_args!("Process {} may use {} KB more. It gets real pages only when it touches them", p.id, pages * 4));
        Some(at)
    })
}

/// (slots in use, is there a swap area?)
pub fn swap() -> (u64, bool) {
    without_interrupts(|| {
        let pager = PAGER.lock();
        (pager.slots.iter().map(|w| w.count_ones() as u64).sum(), pager.swap.is_some())
    })
}

pub fn processes() -> Vec<Process> {
    let all = without_interrupts(|| PAGER.lock().processes);
    all.into_iter().flatten().collect()
}

#[derive(Clone, Copy, PartialEq)]
pub enum Place {
    Untouched,
    Ram,
    RecentlyUsed,
    Disk,
}

/// Where each page of a program is right now, for the picture in the Memory app.
pub fn map(id: u32) -> Vec<Place> {
    let mut out = Vec::with_capacity(LIMIT as usize); // so that nothing is allocated below
    memory::with(|m| {
        let pager = PAGER.lock();
        let Some(p) = pager.processes.iter().flatten().find(|p| p.id == id) else { return };
        for page in 0..p.reserved {
            out.push(match entry(m, p.cr3, p.base + START + page * PAGE_SIZE, false) {
                Some(e) if e.flags().contains(PageTableFlags::PRESENT | PageTableFlags::ACCESSED) => Place::RecentlyUsed,
                Some(e) if e.flags().contains(PageTableFlags::PRESENT) => Place::Ram,
                Some(e) if is_on_disk(e) => Place::Disk,
                _ => Place::Untouched,
            });
        }
    });
    out
}

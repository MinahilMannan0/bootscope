//! Virtual memory: physical frames and page tables.
//!
//! x86_64 uses 4-level paging. Every virtual address is split into four 9-bit
//! table indexes plus a 12-bit offset inside a 4 KiB page:
//!
//!   | L4 index | L3 index | L2 index | L1 index | offset |
//!     47..39     38..30     29..21     20..12     11..0
//!
//! CR3 holds the physical address of the level-4 table. Each entry points to
//! the next table, and level-1 entries point to the physical "frame" that
//! backs the page. The bootloader maps all physical memory at a fixed offset,
//! so the kernel can reach any frame (and any page table) by adding that offset.
//!
//! This module owns:
//! * a FRAME ALLOCATOR that hands out unused 4 KiB frames of physical RAM
//!   (from the bootloader's memory map, skipping the frames given to the heap),
//! * a MAPPER that creates and removes page-table entries.

use alloc::vec::Vec;
use bootloader_api::info::{MemoryRegion, MemoryRegionKind};
use spin::Mutex;
use x86_64::registers::control::Cr3;
use x86_64::structures::paging::mapper::{MapToError, MappedFrame, Translate, TranslateResult};
use x86_64::structures::paging::{
    FrameAllocator, FrameDeallocator, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags,
    PhysFrame, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

pub const PAGE_SIZE: u64 = 4096;
const LOW_MEMORY: u64 = 0x10_0000;

/// Hands out free physical frames. Frames that are given back are reused first.
pub struct Frames {
    regions: &'static [MemoryRegion],
    region: usize,
    next: u64,
    skip: (u64, u64), // physical range used by the heap
    recycled: Vec<PhysFrame>,
    pub allocated: u64,
    pub freed: u64,
}

impl Frames {
    fn new(regions: &'static [MemoryRegion], skip: (u64, u64)) -> Self {
        Frames { regions, region: 0, next: 0, skip, recycled: Vec::new(), allocated: 0, freed: 0 }
    }

    /// Total number of usable frames outside the heap.
    pub fn total(&self) -> u64 {
        self.usable().map(|r| (r.end.saturating_sub(r.start.max(LOW_MEMORY))) / PAGE_SIZE).sum::<u64>()
            - (self.skip.1 - self.skip.0) / PAGE_SIZE
    }

    fn usable(&self) -> impl Iterator<Item = &MemoryRegion> {
        self.regions.iter().filter(|r| r.kind == MemoryRegionKind::Usable)
    }
}

unsafe impl FrameAllocator<Size4KiB> for Frames {
    fn allocate_frame(&mut self) -> Option<PhysFrame> {
        if let Some(frame) = self.recycled.pop() {
            self.allocated += 1;
            return Some(frame);
        }
        while let Some(region) = self.regions.get(self.region) {
            if region.kind != MemoryRegionKind::Usable {
                self.region += 1;
                continue;
            }
            // Skip the first 1 MiB: legacy BIOS/VGA memory and the null frame.
            let start = ((region.start + PAGE_SIZE - 1) & !(PAGE_SIZE - 1)).max(self.next).max(LOW_MEMORY);
            if start + PAGE_SIZE > region.end {
                self.region += 1;
                continue;
            }
            self.next = start + PAGE_SIZE;
            if start >= self.skip.0 && start < self.skip.1 {
                self.next = self.skip.1; // jump over the heap
                continue;
            }
            self.allocated += 1;
            return Some(PhysFrame::containing_address(PhysAddr::new(start)));
        }
        None
    }
}

impl FrameDeallocator<Size4KiB> for Frames {
    unsafe fn deallocate_frame(&mut self, frame: PhysFrame) {
        self.freed += 1;
        self.recycled.push(frame);
    }
}

pub struct Memory {
    pub mapper: OffsetPageTable<'static>,
    pub frames: Frames,
    pub phys_offset: u64,
}

pub static MEMORY: Mutex<Option<Memory>> = Mutex::new(None);

/// Set up the frame allocator and the page-table mapper. Call after the heap.
pub fn init(regions: &'static [MemoryRegion], phys_offset: u64, heap: (u64, u64)) {
    let (l4_frame, _) = Cr3::read();
    let l4_virt = phys_offset + l4_frame.start_address().as_u64();
    // SAFETY: the bootloader maps all physical memory at `phys_offset`, so this
    // is the active level-4 table. We create exactly one mapper for it.
    let l4: &'static mut PageTable = unsafe { &mut *(l4_virt as *mut PageTable) };
    let mapper = unsafe { OffsetPageTable::new(l4, VirtAddr::new(phys_offset)) };
    *MEMORY.lock() = Some(Memory { mapper, frames: Frames::new(regions, heap), phys_offset });
}

/// Run `f` with the memory manager. Panics if called before `init`.
pub fn with<R>(f: impl FnOnce(&mut Memory) -> R) -> R {
    x86_64::instructions::interrupts::without_interrupts(|| {
        f(MEMORY.lock().as_mut().expect("memory manager not initialised"))
    })
}

impl Memory {
    /// Map `count` fresh zeroed frames at `start` with the given flags.
    pub fn map_range(&mut self, start: VirtAddr, count: u64, flags: PageTableFlags)
        -> Result<(), MapToError<Size4KiB>>
    {
        let first = Page::<Size4KiB>::containing_address(start);
        // Parent tables must also allow user access if the page does.
        let parent = flags & (PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE)
            | PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
        for page in Page::range(first, first + count) {
            let frame = self.frames.allocate_frame().ok_or(MapToError::FrameAllocationFailed)?;
            let ptr = (self.phys_offset + frame.start_address().as_u64()) as *mut u8;
            // SAFETY: the frame is fresh and reachable through the physical map.
            unsafe { core::ptr::write_bytes(ptr, 0, PAGE_SIZE as usize) };
            // SAFETY: the page was unmapped (map_to fails otherwise) and the frame is unused.
            unsafe { self.mapper.map_to_with_table_flags(page, frame, flags, parent, &mut self.frames)? }.flush();
        }
        Ok(())
    }

    /// Unmap `count` pages starting at `start` and give their frames back.
    pub fn unmap_range(&mut self, start: VirtAddr, count: u64) {
        let first = Page::<Size4KiB>::containing_address(start);
        for page in Page::range(first, first + count) {
            if let Ok((frame, flush)) = self.mapper.unmap(page) {
                flush.flush();
                // SAFETY: nothing else refers to this frame once it is unmapped.
                unsafe { self.frames.deallocate_frame(frame) };
            }
        }
    }

    /// Physical address and flags for a virtual address, if mapped.
    pub fn translate(&self, addr: VirtAddr) -> Option<(PhysAddr, PageTableFlags, &'static str)> {
        match self.mapper.translate(addr) {
            TranslateResult::Mapped { frame, offset, flags } => {
                let size = match frame {
                    MappedFrame::Size4KiB(_) => "4 KiB",
                    MappedFrame::Size2MiB(_) => "2 MiB",
                    MappedFrame::Size1GiB(_) => "1 GiB",
                };
                Some((frame.start_address() + offset, flags, size))
            }
            _ => None,
        }
    }
}

/// The four table indexes of a virtual address (for teaching output).
pub fn indexes(addr: VirtAddr) -> [u16; 4] {
    [u16::from(addr.p4_index()), u16::from(addr.p3_index()), u16::from(addr.p2_index()), u16::from(addr.p1_index())]
}

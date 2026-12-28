//! Kernel heap: dynamic memory allocation.
//!
//! Until now every buffer had a fixed size chosen in advance. A heap lets the
//! kernel ask for memory while running ("give me 200 bytes for this file") and
//! give it back later. This enables Rust's `Vec`, `String` and `Box`.
//!
//! How it works:
//! 1. From the bootloader's memory map we pick the largest "Usable" RAM region.
//! 2. We give (up to) 256 MiB of it to `linked_list_allocator`, which keeps a
//!    linked list of free blocks: allocating takes a block out of the list,
//!    freeing puts it back.

use crate::sysinfo::SystemInfo;
use alloc::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use x86_64::instructions::interrupts::without_interrupts;
use bootloader_api::info::MemoryRegionKind;
use linked_list_allocator::LockedHeap;

/// Pictures need room: one 1920 x 1080 screen is 8 MiB, and all
/// files are kept in memory too.
const MAX_HEAP_SIZE: u64 = 256 * 1024 * 1024;

/// The heap, plus two numbers for the Memory app.
///
/// Several threads use the heap. Interrupts are off while one of them changes
/// the list of free blocks, so the timer cannot switch to another thread in
/// the middle of that. The change takes less than a microsecond or two.
struct KernelHeap {
    heap: LockedHeap,
    requests: AtomicU64,
    peak: AtomicUsize,
}

/// `#[global_allocator]` tells Rust: use this for every Vec/String/Box.
#[global_allocator]
static ALLOCATOR: KernelHeap = KernelHeap { heap: LockedHeap::empty(), requests: AtomicU64::new(0), peak: AtomicUsize::new(0) };

// SAFETY: the real work is done by linked_list_allocator; we only add counting.
unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        without_interrupts(|| {
            self.requests.fetch_add(1, Ordering::Relaxed);
            let p = unsafe { self.heap.alloc(layout) };
            self.peak.fetch_max(self.heap.lock().used(), Ordering::Relaxed);
            p
        })
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        without_interrupts(|| unsafe { self.heap.dealloc(p, layout) })
    }
}

/// Set up the heap. Returns (physical start address, size in bytes).
pub fn init(info: &SystemInfo) -> Option<(u64, u64)> {
    let offset = info.physical_memory_offset?;

    // Largest usable region, starting at a 4 KiB boundary.
    let region = info
        .memory_regions
        .iter()
        .filter(|r| matches!(r.kind, MemoryRegionKind::Usable))
        .max_by_key(|r| r.end - r.start)?;
    let start = (region.start + 0xFFF) & !0xFFF;
    if start >= region.end {
        return None;
    }
    // Leave a quarter of the region for page frames (user programs).
    let size = ((region.end - start) / 4 * 3).min(MAX_HEAP_SIZE) & !0xFFF;

    // SAFETY: the bootloader reported this RAM as unused ("Usable"), and it maps
    // all physical memory at `offset`, so offset + start is a valid address we
    // now own. We call init exactly once, during boot.
    unsafe {
        ALLOCATOR.heap.lock().init((offset + start) as *mut u8, size as usize);
    }
    Some((start, size))
}

/// (used bytes, free bytes, total bytes) - real numbers from the allocator.
pub fn stats() -> (usize, usize, usize) {
    without_interrupts(|| {
        let heap = ALLOCATOR.heap.lock();
        (heap.used(), heap.free(), heap.size())
    })
}

/// (requests since the start, most bytes ever in use at once)
pub fn history() -> (u64, usize) {
    (ALLOCATOR.requests.load(Ordering::Relaxed), ALLOCATOR.peak.load(Ordering::Relaxed))
}

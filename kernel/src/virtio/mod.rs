//! virtio: devices designed for virtual machines.
//!
//! QEMU can imitate old hardware (a 1987 PS/2 mouse, a VGA card), but every
//! access to it is slow. virtio devices skip the imitation: the kernel writes
//! requests into a queue in ordinary RAM, rings a "doorbell" once, and QEMU
//! reads them directly. Real operating systems use the same devices in the
//! cloud. We drive four of them: a graphics card (gpu.rs), a pointer (input.rs),
//! a network card (net.rs) and a source of random numbers (rng.rs).
//!
//! A queue ("virtqueue") has three parts:
//! * descriptors - address and length of each buffer,
//! * available ring - buffers the kernel hands to the device,
//! * used ring - buffers the device has finished with.

pub mod gpu;
pub mod input;
pub mod net;
pub mod rng;

use crate::pci;
use alloc::alloc::{alloc_zeroed, Layout};
use core::sync::atomic::{fence, AtomicU64, Ordering};

static PHYS_OFFSET: AtomicU64 = AtomicU64::new(0);

pub fn init(phys_offset: u64) {
    PHYS_OFFSET.store(phys_offset, Ordering::Relaxed);
}

/// Kernel pointer for a device register at a physical address.
fn mmio(phys: u64) -> Option<*mut u8> {
    // The bootloader maps the first 4 GiB, which is where QEMU puts devices.
    (phys < 1 << 32).then(|| (PHYS_OFFSET.load(Ordering::Relaxed) + phys) as *mut u8)
}

/// Physical address of heap memory (the heap is one physically contiguous block).
pub fn phys<T>(ptr: *const T) -> u64 {
    ptr as u64 - PHYS_OFFSET.load(Ordering::Relaxed)
}

/// Page-aligned zeroed memory that is never freed (shared with a device).
fn dma(size: usize) -> *mut u8 {
    // SAFETY: the size is never zero; the heap reports failure as null.
    let p = unsafe { alloc_zeroed(Layout::from_size_align(size, 4096).expect("valid layout")) };
    assert!(!p.is_null(), "out of memory for a device queue");
    p
}

/// A virtio device found on the PCI bus.
pub struct Transport {
    pub pci: pci::Device,
    common: *mut u8,
    notify: *mut u8,
    notify_step: u32,
    pub isr: *mut u8,
    pub config: *mut u8,
}

// Offsets in the common configuration structure (virtio 1.2, section 4.1.4.3).
const OFFERED_SELECT: usize = 0;
const OFFERED: usize = 4;
const FEATURE_SELECT: usize = 8;
const FEATURE: usize = 12;
const STATUS: usize = 20;
const QUEUE_SELECT: usize = 22;
const QUEUE_SIZE: usize = 24;
const QUEUE_ENABLE: usize = 28;
const QUEUE_NOTIFY: usize = 30;
const QUEUE_DESC: usize = 32;
const QUEUE_AVAIL: usize = 40;
const QUEUE_USED: usize = 48;

impl Transport {
    /// Find virtio device `id`, reset it and agree on features.
    pub fn open(id: u16, irq: bool) -> Option<Transport> {
        Self::open_with(id, irq, 0)
    }

    /// The same, and switch on those of the features in `wanted` it has.
    pub fn open_with(id: u16, irq: bool, wanted: u32) -> Option<Transport> {
        let dev = pci::find(0x1AF4, 0x1040 + id)?;
        dev.enable(irq);
        let (mut common, mut notify, mut isr, mut config) = (None, None, None, None);
        let mut notify_step = 0;
        // Walk the capability list: each vendor entry (9) locates one structure.
        let mut at = dev.read8(0x34);
        while at != 0 {
            if dev.read8(at) == 9 {
                let place = || mmio(dev.bar(dev.read8(at + 4))? + dev.read32(at + 8) as u64);
                match dev.read8(at + 3) {
                    1 if common.is_none() => common = place(),
                    2 if notify.is_none() => {
                        notify = place();
                        notify_step = dev.read32(at + 16);
                    }
                    3 if isr.is_none() => isr = place(),
                    4 if config.is_none() => config = place(),
                    _ => {}
                }
            }
            at = dev.read8(at + 1);
        }
        let t = Transport { pci: dev, common: common?, notify: notify?, notify_step, isr: isr?, config: config? };
        // SAFETY: `common` points at this device's registers; the order of
        // steps is the one required by the specification.
        unsafe {
            t.write::<u8>(STATUS, 0); // reset
            while t.read::<u8>(STATUS) != 0 {
                core::hint::spin_loop();
            }
            t.write::<u8>(STATUS, 1 | 2); // "I see you" and "I know how to drive you"
            t.write::<u32>(OFFERED_SELECT, 0);
            let offered = t.read::<u32>(OFFERED);
            t.write::<u32>(FEATURE_SELECT, 0);
            t.write::<u32>(FEATURE, offered & wanted);
            t.write::<u32>(FEATURE_SELECT, 1);
            t.write::<u32>(FEATURE, 1); // only VIRTIO_F_VERSION_1
            t.write::<u8>(STATUS, 1 | 2 | 8);
            if t.read::<u8>(STATUS) & 8 == 0 {
                return None;
            }
        }
        Some(t)
    }

    unsafe fn read<T>(&self, offset: usize) -> T {
        (self.common.add(offset) as *const T).read_volatile()
    }
    unsafe fn write<T>(&self, offset: usize, value: T) {
        (self.common.add(offset) as *mut T).write_volatile(value)
    }

    /// Everything is set up: start the device.
    pub fn start(&self) {
        // SAFETY: see `open`.
        unsafe { self.write::<u8>(STATUS, 1 | 2 | 8 | 4) };
    }

    /// Address of the status register; writing 0 there resets the device.
    pub fn status_register(&self) -> u64 {
        self.common as u64 + STATUS as u64
    }

    pub fn queue(&self, index: u16, want: u16, irq: bool) -> Option<Queue> {
        // SAFETY: registers of this device; the rings are fresh DMA memory.
        unsafe {
            self.write::<u16>(QUEUE_SELECT, index);
            let size = self.read::<u16>(QUEUE_SIZE).min(want);
            if size == 0 {
                return None;
            }
            self.write::<u16>(QUEUE_SIZE, size);
            let memory = dma(4096 * 3);
            let (desc, avail, used) = (memory, memory.add(4096), memory.add(8192));
            // The addresses are written as two halves, as the spec asks.
            for (register, p) in [(QUEUE_DESC, desc), (QUEUE_AVAIL, avail), (QUEUE_USED, used)] {
                self.write::<u32>(register, phys(p) as u32);
                self.write::<u32>(register + 4, (phys(p) >> 32) as u32);
            }
            let doorbell = self.notify.add(self.read::<u16>(QUEUE_NOTIFY) as usize * self.notify_step as usize) as *mut u16;
            self.write::<u16>(QUEUE_ENABLE, 1);
            if !irq {
                (avail as *mut u16).write_volatile(1); // "do not interrupt me"
            }
            Some(Queue { index, size, desc: desc as *mut Desc, avail: avail as *mut u16, used, doorbell, next: 0, seen: 0 })
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Desc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}
const NEXT: u16 = 1;
const DEVICE_WRITES: u16 = 2;

pub struct Queue {
    index: u16,
    pub size: u16,
    desc: *mut Desc,
    avail: *mut u16,
    used: *mut u8,
    doorbell: *mut u16,
    next: u16, // how many buffers we have made available
    seen: u16, // how many finished buffers we have looked at
}

impl Queue {
    fn set(&mut self, slot: u16, addr: u64, len: u32, flags: u16, next: u16) {
        assert!(slot < self.size);
        // SAFETY: slot is inside the descriptor table.
        unsafe { self.desc.add(slot as usize).write_volatile(Desc { addr, len, flags, next }) };
    }

    /// Hand the chain starting at descriptor `slot` to the device.
    fn offer(&mut self, slot: u16) {
        // SAFETY: ring entries follow the two header words.
        unsafe { self.avail.add(2 + (self.next % self.size) as usize).write_volatile(slot) };
        fence(Ordering::SeqCst); // the entry must be visible before the counter
        self.next = self.next.wrapping_add(1);
        unsafe { self.avail.add(1).write_volatile(self.next) };
        fence(Ordering::SeqCst);
    }

    fn ring(&self) {
        // SAFETY: the doorbell register of this queue.
        unsafe { self.doorbell.write_volatile(self.index) };
    }

    fn done(&self) -> u16 {
        // SAFETY: the used ring's counter, written by the device.
        let done = unsafe { (self.used as *const u16).add(1).read_volatile() };
        fence(Ordering::SeqCst);
        done
    }

    /// Requests the device has not finished yet.
    fn pending(&self) -> u16 {
        self.next.wrapping_sub(self.done())
    }

    /// Next finished buffer: (descriptor, bytes written by the device).
    fn take(&mut self) -> Option<(u16, u32)> {
        if self.done() == self.seen {
            return None;
        }
        let at = 4 + (self.seen % self.size) as usize * 8;
        // SAFETY: inside the used ring; the device has finished this entry.
        let (id, len) = unsafe {
            ((self.used.add(at) as *const u32).read_volatile(), (self.used.add(at + 4) as *const u32).read_volatile())
        };
        self.seen = self.seen.wrapping_add(1);
        Some((id as u16 % self.size, len))
    }
}

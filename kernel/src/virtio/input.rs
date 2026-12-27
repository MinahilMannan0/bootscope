//! virtio-tablet: a pointer that reports WHERE it is, not how far it moved.
//!
//! A PS/2 mouse says "3 left, 1 up", so the pointer inside the virtual machine
//! drifts away from the real one, and QEMU has to capture the real one. The
//! tablet sends exact positions (0-32767 across the screen), so both pointers
//! are always at the same place and the mouse can leave the window freely.

use super::{dma, phys, Queue, Transport, DEVICE_WRITES};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use spin::Mutex;

struct Tablet {
    queue: Queue,
    buffers: *mut u8, // one 8-byte event per descriptor
    x: u32,
    y: u32,
    buttons: u8,
    moved: bool,
}

// SAFETY: only used by the shell thread, behind the mutex.
unsafe impl Send for Tablet {}

static TABLET: Mutex<Option<Tablet>> = Mutex::new(None);
static ISR: AtomicU64 = AtomicU64::new(0);
static PENDING: AtomicBool = AtomicBool::new(false);
pub static IRQS: AtomicU64 = AtomicU64::new(0);

pub enum Event {
    /// Position (0-32767) and the buttons held.
    Pointer { x: u32, y: u32, buttons: u8 },
    Wheel(i32),
}

pub fn init() -> bool {
    let Some(device) = Transport::open(18, true) else { return false };
    let Some(mut queue) = device.queue(0, 64, true) else { return false };
    let buffers = dma(queue.size as usize * 8);
    for slot in 0..queue.size {
        queue.set(slot, phys(buffers) + slot as u64 * 8, 8, DEVICE_WRITES, 0);
        queue.offer(slot);
    }
    ISR.store(device.isr as u64, Ordering::Release);
    device.start();
    queue.ring();
    *TABLET.lock() = Some(Tablet { queue, buffers, x: 0, y: 0, buttons: 0, moved: false });
    crate::interrupts::enable_irq(device.pci.irq_line());
    true
}

pub fn present() -> bool {
    ISR.load(Ordering::Relaxed) != 0
}

/// Called by the PCI interrupt handler. Reading the ISR register tells the
/// device that we noticed, so it lowers its interrupt line.
pub fn on_interrupt() {
    let isr = ISR.load(Ordering::Acquire);
    if isr != 0 {
        // SAFETY: the mapped ISR register found by `init`.
        if unsafe { (isr as *const u8).read_volatile() } & 1 != 0 {
            IRQS.fetch_add(1, Ordering::Relaxed);
            PENDING.store(true, Ordering::Release);
        }
    }
}

pub fn pending() -> bool {
    PENDING.load(Ordering::Acquire)
}

/// Next pointer event. Movements are merged; every click is kept.
pub fn poll() -> Option<Event> {
    let mut guard = TABLET.lock();
    let t = guard.as_mut()?;
    PENDING.store(false, Ordering::Release);
    while let Some((slot, _)) = t.queue.take() {
        // SAFETY: the device finished writing this 8-byte event.
        let (kind, code, value) = unsafe {
            let p = t.buffers.add(slot as usize * 8);
            ((p as *const u16).read_volatile(), (p as *const u16).add(1).read_volatile(), (p as *const u32).add(1).read_volatile())
        };
        t.queue.offer(slot); // give the buffer back
        t.queue.ring();
        match (kind, code) {
            (3, 0) => (t.x, t.moved) = (value, true),
            (3, 1) => (t.y, t.moved) = (value, true),
            (2, 8) => {
                PENDING.store(true, Ordering::Release);
                return Some(Event::Wheel(value as i32));
            }
            (1, 0x110..=0x112) => {
                let bit = 1u8 << (code - 0x110);
                let buttons = if value != 0 { t.buttons | bit } else { t.buttons & !bit };
                if buttons != t.buttons {
                    t.buttons = buttons;
                    t.moved = false;
                    PENDING.store(true, Ordering::Release);
                    return Some(Event::Pointer { x: t.x, y: t.y, buttons });
                }
            }
            _ => {}
        }
    }
    core::mem::take(&mut t.moved).then_some(Event::Pointer { x: t.x, y: t.y, buttons: t.buttons })
}

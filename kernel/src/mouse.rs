//! PS/2 mouse.
//!
//! The mouse is the second ("auxiliary") device on the PS/2 controller, the
//! same chip as the keyboard. It raises IRQ 12 and sends 3-byte packets:
//!
//!   byte 0: buttons (bit 0 left, 1 right, 2 middle), sign bits, bit 3 always 1
//!   byte 1: X movement (9-bit two's complement with the sign bit in byte 0)
//!   byte 2: Y movement (up is positive)
//!
//! The interrupt handler adds the movement to counters; the desktop takes
//! (and resets) them on every frame. No queue is needed.

use crate::port::{read_port, write_port};
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};

static DX: AtomicI32 = AtomicI32::new(0);
static DY: AtomicI32 = AtomicI32::new(0);
static BUTTONS: AtomicU8 = AtomicU8::new(0);
static PRESENT: AtomicBool = AtomicBool::new(false);
static PACKET: [AtomicU8; 3] = [const { AtomicU8::new(0) }; 3];
static MOVED: AtomicBool = AtomicBool::new(false);
static INDEX: AtomicU8 = AtomicU8::new(0);

fn wait_write() {
    // SAFETY: reading the PS/2 status port has no side effects.
    for _ in 0..100_000 {
        if unsafe { read_port(0x64) } & 0x02 == 0 {
            return;
        }
    }
}

fn wait_read() -> bool {
    for _ in 0..100_000 {
        // SAFETY: as above.
        if unsafe { read_port(0x64) } & 0x01 != 0 {
            return true;
        }
    }
    false
}

/// Send a byte to the mouse and wait for its 0xFA acknowledgement.
fn mouse_command(byte: u8) -> bool {
    // SAFETY: 0xD4 tells the controller "next data byte goes to the mouse".
    unsafe {
        wait_write();
        write_port(0x64, 0xD4);
        wait_write();
        write_port(0x60, byte);
    }
    wait_read() && unsafe { read_port(0x60) } == 0xFA
}

/// Switch the mouse on. Called once at boot, before interrupts are enabled.
pub fn init() -> bool {
    // SAFETY: standard PS/2 controller commands on ports 0x60/0x64.
    unsafe {
        wait_write();
        write_port(0x64, 0xA8); // enable the auxiliary (mouse) port
        wait_write();
        write_port(0x64, 0x20); // read the controller configuration byte
        if !wait_read() {
            return false;
        }
        let config = (read_port(0x60) | 0x02) & !0x20; // IRQ 12 on, mouse clock on
        wait_write();
        write_port(0x64, 0x60); // write the configuration byte
        wait_write();
        write_port(0x60, config);
    }
    let ok = mouse_command(0xF6) && mouse_command(0xF4); // defaults, then start reporting
    PRESENT.store(ok, Ordering::Relaxed);
    ok
}

/// Called by the IRQ 12 handler with each byte from port 0x60.
pub fn handle_byte(byte: u8) {
    let i = INDEX.load(Ordering::Relaxed) as usize;
    if i == 0 && byte & 0x08 == 0 {
        return; // out of sync: the first byte always has bit 3 set
    }
    PACKET[i].store(byte, Ordering::Relaxed);
    if i < 2 {
        INDEX.store(i as u8 + 1, Ordering::Relaxed);
        return;
    }
    INDEX.store(0, Ordering::Relaxed);
    let flags = PACKET[0].load(Ordering::Relaxed);
    if flags & 0xC0 != 0 {
        return; // overflow: ignore this packet
    }
    let mut dx = PACKET[1].load(Ordering::Relaxed) as i32;
    let mut dy = byte as i32;
    if flags & 0x10 != 0 {
        dx -= 256;
    }
    if flags & 0x20 != 0 {
        dy -= 256;
    }
    DX.fetch_add(dx, Ordering::Relaxed);
    DY.fetch_add(-dy, Ordering::Relaxed); // screen Y grows downwards
    BUTTONS.store(flags & 0x07, Ordering::Relaxed);
    MOVED.store(true, Ordering::Release);
}

/// Movement since the last call, and the buttons held now.
pub fn take() -> (i32, i32, u8) {
    MOVED.store(false, Ordering::Release);
    (DX.swap(0, Ordering::Relaxed), DY.swap(0, Ordering::Relaxed), BUTTONS.load(Ordering::Relaxed))
}

/// Has a packet arrived since the last `take`?
pub fn pending() -> bool {
    MOVED.load(Ordering::Acquire)
}

pub fn present() -> bool {
    PRESENT.load(Ordering::Relaxed)
}

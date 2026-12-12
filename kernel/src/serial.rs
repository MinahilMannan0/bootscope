//! Serial port (COM1) output.
//!
//! A 16550 UART is the classic PC serial port. QEMU connects it to a file, a
//! terminal or a pipe on the host, so the kernel can send text out of the
//! virtual machine. We use it for a boot log that automated tests can read,
//! and for panic reports that survive even when the screen is unreadable.

use crate::port::{read_port, write_port};
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

/// I/O port base of COM1.
const COM1: u16 = 0x3F8;

static READY: AtomicBool = AtomicBool::new(false);
static LOCK: Mutex<()> = Mutex::new(());

/// Program the UART: 115200 baud, 8 data bits, no parity, 1 stop bit.
pub fn init() {
    // SAFETY: COM1 registers at 0x3F8-0x3FF, programmed once at boot.
    unsafe {
        write_port(COM1 + 1, 0x00); // interrupts off (we poll)
        write_port(COM1 + 3, 0x80); // DLAB on: next two writes set the baud divisor
        write_port(COM1, 0x01); //     divisor 1 = 115200 baud (low byte)
        write_port(COM1 + 1, 0x00); // (high byte)
        write_port(COM1 + 3, 0x03); // DLAB off, 8N1
        write_port(COM1 + 2, 0xC7); // enable and clear FIFOs
        write_port(COM1 + 4, 0x0B); // DTR, RTS, OUT2
    }
    READY.store(true, Ordering::Release);
}

fn send(byte: u8) {
    // SAFETY: bit 5 of the line status register = transmit buffer empty.
    unsafe {
        while read_port(COM1 + 5) & 0x20 == 0 {
            core::hint::spin_loop();
        }
        write_port(COM1, byte);
    }
}

/// Read one byte from COM1 if one has arrived (we poll; no interrupt needed).
pub fn try_read() -> Option<u8> {
    if !READY.load(Ordering::Acquire) {
        return None;
    }
    // SAFETY: bit 0 of the line status register = a received byte is waiting.
    unsafe { (read_port(COM1 + 5) & 0x01 != 0).then(|| read_port(COM1)) }
}

struct Writer;

impl Write for Writer {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            if byte == b'\n' {
                send(b'\r');
            }
            send(byte);
        }
        Ok(())
    }
}

/// Write formatted text to COM1. Does nothing before `init`.
pub fn print(args: fmt::Arguments) {
    if !READY.load(Ordering::Acquire) {
        return;
    }
    // Interrupts off so a handler cannot interleave its output with ours.
    x86_64::instructions::interrupts::without_interrupts(|| {
        let _guard = LOCK.lock();
        let _ = Writer.write_fmt(args);
    });
}

/// Like `print`, but usable from the panic handler even if the lock is held.
pub fn print_unlocked(args: fmt::Arguments) {
    if READY.load(Ordering::Acquire) {
        let _ = Writer.write_fmt(args);
    }
}

#[macro_export]
macro_rules! serial_println {
    () => { $crate::serial::print(format_args!("\n")) };
    ($($arg:tt)*) => { $crate::serial::print(format_args!("{}\n", format_args!($($arg)*))) };
}

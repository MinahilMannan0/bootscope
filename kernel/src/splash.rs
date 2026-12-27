//! The boot screen: logo, progress bar and what the kernel is doing right now.
//! It is drawn before the heap exists, so it uses one fixed buffer.

use crate::console::Console;
use crate::display::copy_pixels;
use crate::gfx::{Canvas, Font, Rect};
use core::fmt::{self, Write};
use spin::Mutex;

const W: usize = 640;
const H: usize = 300;
const BACK: u32 = 0x0b0d14;

static BUFFER: Mutex<[u32; W * H]> = Mutex::new([BACK; W * H]);

/// Fixed-size text (the start of a longer message).
struct Short {
    bytes: [u8; 90],
    len: usize,
}
impl Write for Short {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes().filter(|b| (32..127).contains(b)) {
            if self.len < self.bytes.len() {
                self.bytes[self.len] = b;
                self.len += 1;
            }
        }
        Ok(())
    }
}

pub fn start(console: &mut Console) {
    let (fb, info) = console.raw();
    let line = [BACK; 64];
    for y in 0..info.height {
        for x in (0..info.width).step_by(64) {
            let w = (info.width - x).min(64) as i32;
            copy_pixels(fb, &info, &line, 64, Rect::new(0, 0, w, 1), (x as i32, y as i32));
        }
    }
    draw(console, "Starting", 0, 1);
}

pub fn step(console: &mut Console, message: fmt::Arguments, done: usize, total: usize) {
    let mut text = Short { bytes: [0; 90], len: 0 };
    let _ = text.write_fmt(message);
    draw(console, core::str::from_utf8(&text.bytes[..text.len]).unwrap_or(""), done, total);
}

fn draw(console: &mut Console, message: &str, done: usize, total: usize) {
    let mut buffer = BUFFER.lock();
    let (w, h) = (W as i32, H as i32);
    let mut c = Canvas::new(&mut buffer[..], W, H);
    c.fill(Rect::new(0, 0, w, h), BACK);
    c.icon("logo-96", (w - 96) / 2, 10, 0);
    c.text_center(Font::Huge, Rect::new(0, 118, w, 40), "BootScope", 0xeceef3);
    let bar = Rect::new((w - 280) / 2, 196, 280, 6);
    c.round(bar, 3, 0x232732, 255);
    let filled = bar.w * done.min(total) as i32 / total.max(1) as i32;
    if filled >= 6 {
        c.round(Rect::new(bar.x, bar.y, filled, 6), 3, 0x7a7dff, 255);
    }
    let width = Font::Small.width(message).min(w - 20);
    c.text_fit(Font::Small, (w - width) / 2, 222, message, 0x98a0b0, w - 20);
    let (fb, info) = console.raw();
    let at = ((info.width as i32 - w) / 2, (info.height as i32 - h) / 2);
    if at.0 >= 0 && at.1 >= 0 {
        copy_pixels(fb, &info, &buffer[..], W, Rect::new(0, 0, w, h), at);
    }
}

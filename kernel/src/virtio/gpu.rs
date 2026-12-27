//! virtio-gpu: the graphics card.
//!
//! We draw each frame in normal RAM. The card is told once where that memory
//! is; after that we only send small messages: "this rectangle changed, copy
//! it" and "show it". The mouse pointer is a separate little picture that the
//! card moves by itself (a HARDWARE CURSOR), so it follows the hand instantly,
//! even while the kernel is busy drawing.

use super::{dma, phys, Queue, Transport, DEVICE_WRITES, NEXT};
use crate::gfx::{Icon, Rect};
use core::sync::atomic::{AtomicU64, Ordering};

const GET_DISPLAY_INFO: u32 = 0x100;
const CREATE_2D: u32 = 0x101;
const UNREF: u32 = 0x102;
const SET_SCANOUT: u32 = 0x103;
const FLUSH: u32 = 0x104;
const TRANSFER: u32 = 0x105;
const ATTACH_BACKING: u32 = 0x106;
const UPDATE_CURSOR: u32 = 0x300;
const OK_DISPLAY_INFO: u32 = 0x1101;

const FORMAT_BGRA: u32 = 1;
const FORMAT_BGRX: u32 = 2;

const COMMAND: usize = 64; // bytes per request
const REPLY: usize = 448; // bytes per answer (the display list is the largest)
const CURSOR: usize = 64; // cursor pictures are always 64 x 64

/// Status register of the running card, so a panic can switch it off.
static STATUS: AtomicU64 = AtomicU64::new(0);

/// A queue with a request and an answer buffer for every slot.
struct Channel {
    queue: Queue,
    memory: *mut u8,
}

impl Channel {
    fn new(queue: Queue) -> Self {
        let slots = queue.size as usize / 2;
        Channel { memory: dma(slots * (COMMAND + REPLY)), queue }
    }

    /// Send a request without waiting for it. Returns its slot.
    fn send(&mut self, words: &[u32]) -> u16 {
        let slots = self.queue.size / 2;
        while self.queue.pending() >= slots {
            core::hint::spin_loop();
        }
        let slot = self.queue.next % slots;
        // SAFETY: the slot is free (checked above) and large enough.
        let request = unsafe { self.memory.add(slot as usize * (COMMAND + REPLY)) };
        assert!(words.len() * 4 <= COMMAND);
        for (i, w) in words.iter().enumerate() {
            unsafe { (request as *mut u32).add(i).write_volatile(*w) };
        }
        let reply = phys(request) + COMMAND as u64;
        self.queue.set(slot * 2, phys(request), words.len() as u32 * 4, NEXT, slot * 2 + 1);
        self.queue.set(slot * 2 + 1, reply, REPLY as u32, DEVICE_WRITES, 0);
        self.queue.offer(slot * 2);
        self.queue.ring();
        slot
    }

    fn wait(&self) {
        while self.queue.pending() > 0 {
            core::hint::spin_loop();
        }
    }

    /// Word `i` of the answer in `slot`.
    fn reply(&self, slot: u16, i: usize) -> u32 {
        // SAFETY: inside this slot's reply buffer.
        unsafe { (self.memory.add(slot as usize * (COMMAND + REPLY) + COMMAND) as *const u32).add(i).read_volatile() }
    }
}

pub struct Gpu {
    device: Transport,
    control: Channel,
    cursor: Channel,
    frame: Option<u32>, // resource id of the screen picture
    next_id: u32,
    width: i32,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Pointer {
    Arrow,
    Hand,
    Text,
    Resize,
}

impl Pointer {
    const ALL: [(Pointer, &'static str, u32, u32); 4] = [
        (Pointer::Arrow, "cur-arrow", 2, 2),
        (Pointer::Hand, "cur-hand", 8, 4),
        (Pointer::Text, "cur-ibeam", 8, 12),
        (Pointer::Resize, "cur-resize", 11, 11),
    ];
    pub fn icon_name(self) -> (&'static str, u32, u32) {
        let (_, name, x, y) = Self::ALL.into_iter().find(|p| p.0 == self).expect("every pointer is listed");
        (name, x, y)
    }
}

/// A request starts with a 24-byte header; only the type is used.
fn command<const N: usize>(kind: u32, body: [u32; N]) -> ([u32; 16], usize) {
    let mut words = [0u32; 16];
    words[0] = kind;
    words[6..6 + N].copy_from_slice(&body);
    (words, 6 + N)
}

impl Gpu {
    pub fn open() -> Option<Gpu> {
        let device = Transport::open(16, false)?;
        let control = Channel::new(device.queue(0, 64, false)?);
        let cursor = Channel::new(device.queue(1, 16, false)?);
        device.start();
        STATUS.store(device.status_register(), Ordering::Relaxed);
        let mut gpu = Gpu { device, control, cursor, frame: None, next_id: 10, width: 0 };
        for (i, (_, name, _, _)) in Pointer::ALL.iter().enumerate() {
            if let Some(icon) = crate::gfx::icon(name) {
                gpu.upload_pointer(1 + i as u32, icon);
            }
        }
        Some(gpu)
    }

    fn send<const N: usize>(&mut self, kind: u32, body: [u32; N]) -> u16 {
        let (words, n) = command(kind, body);
        self.control.send(&words[..n])
    }

    /// Size of the window (or monitor) QEMU shows us in.
    pub fn display_size(&mut self) -> Option<(usize, usize)> {
        let slot = self.send(GET_DISPLAY_INFO, []);
        self.control.wait();
        if self.control.reply(slot, 0) != OK_DISPLAY_INFO || self.control.reply(slot, 10) == 0 {
            return None;
        }
        Some((self.control.reply(slot, 8) as usize, self.control.reply(slot, 9) as usize))
    }

    /// Did the window change size since the last call?
    pub fn size_changed(&mut self) -> bool {
        // SAFETY: events_read and events_clear, the first two config registers.
        unsafe {
            let config = self.device.config as *mut u32;
            let changed = config.read_volatile() & 1 != 0;
            if changed {
                config.add(1).write_volatile(1);
            }
            changed
        }
    }

    fn create(&mut self, id: u32, format: u32, w: u32, h: u32, pixels: *const u32) {
        self.send(CREATE_2D, [id, format, w, h]);
        let address = phys(pixels);
        self.send(ATTACH_BACKING, [id, 1, address as u32, (address >> 32) as u32, w * h * 4, 0]);
    }

    /// Show `pixels` (w x h, 0x00RRGGBB) on the screen. The memory must stay
    /// valid until the next call or `close`.
    pub fn show(&mut self, pixels: &[u32], w: usize, h: usize) {
        let id = self.next_id;
        self.next_id += 1;
        self.create(id, FORMAT_BGRX, w as u32, h as u32, pixels.as_ptr());
        self.send(SET_SCANOUT, [0, 0, w as u32, h as u32, 0, id]);
        if let Some(old) = self.frame.replace(id) {
            self.send(UNREF, [old, 0]);
        }
        self.width = w as i32;
        self.control.wait();
    }

    /// Is the card still working on the previous frame?
    pub fn busy(&self) -> bool {
        self.control.queue.pending() > 0
    }

    pub fn update(&mut self, r: Rect) {
        let Some(id) = self.frame else { return };
        let offset = ((r.y * self.width + r.x) * 4) as u32;
        let (x, y, w, h) = (r.x as u32, r.y as u32, r.w as u32, r.h as u32);
        self.send(TRANSFER, [x, y, w, h, offset, 0, id, 0]);
        self.send(FLUSH, [x, y, w, h, id, 0]);
    }

    fn upload_pointer(&mut self, id: u32, icon: Icon) {
        let pixels = dma(CURSOR * CURSOR * 4) as *mut u32;
        for (i, p) in icon.rgba().chunks_exact(4).enumerate().take(CURSOR * CURSOR) {
            // The card expects colours already multiplied by the opacity.
            let a = p[3] as u32;
            let c = |v: u8| v as u32 * a / 255;
            // SAFETY: i is inside the 64 x 64 picture.
            unsafe { pixels.add(i).write_volatile(a << 24 | c(p[0]) << 16 | c(p[1]) << 8 | c(p[2])) };
        }
        self.create(id, FORMAT_BGRA, CURSOR as u32, CURSOR as u32, pixels);
        self.send(TRANSFER, [0, 0, CURSOR as u32, CURSOR as u32, 0, 0, id, 0]);
        self.control.wait();
    }

    /// Choose the pointer's picture, or hide it.
    pub fn set_pointer(&mut self, pointer: Option<Pointer>, x: i32, y: i32) {
        let (id, hx, hy) = match pointer {
            Some(p) => {
                let i = Pointer::ALL.iter().position(|q| q.0 == p).unwrap_or(0);
                (1 + i as u32, Pointer::ALL[i].2, Pointer::ALL[i].3)
            }
            None => (0, 0, 0),
        };
        let (words, n) = command(UPDATE_CURSOR, [0, x.max(0) as u32, y.max(0) as u32, 0, id, hx, hy, 0]);
        self.cursor.send(&words[..n]);
    }

    /// Stop using the card; the plain VGA picture comes back.
    pub fn close(self) {
        self.control.wait();
        self.cursor.wait();
        reset();
    }
}

/// Switch the card back to VGA. Safe to call from a panic: it only writes one
/// register and takes no locks.
pub fn reset() {
    let status = STATUS.swap(0, Ordering::Relaxed);
    if status != 0 {
        // SAFETY: the address was stored by `open` and stays mapped.
        unsafe { (status as *mut u8).write_volatile(0) };
    }
}

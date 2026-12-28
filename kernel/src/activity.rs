//! A record of what the kernel is doing, in plain language.
//!
//! Important moments (a program starts, a file is saved, the CPU blocks an
//! illegal access) are written here, and the Activity app shows them live.
//! `log` can be called from interrupt handlers: it never allocates memory.
//!
//! This file also remembers which thread ran during each of the last timer
//! ticks. The Activity app draws that as a timeline, so you can SEE the
//! scheduler sharing one CPU between several threads.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use spin::Mutex;
use x86_64::instructions::interrupts::without_interrupts;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    System,
    Thread,
    Program,
    Syscall,
    Memory,
    Disk,
    Blocked,
    App,
    Network,
}

const TEXT: usize = 110;
const CAPACITY: usize = 400;

#[derive(Clone, Copy)]
pub struct Entry {
    pub tick: u64,
    pub kind: Kind,
    text: [u8; TEXT],
    len: usize,
}

impl Entry {
    const EMPTY: Entry = Entry { tick: 0, kind: Kind::System, text: [0; TEXT], len: 0 };
    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.text[..self.len]).unwrap_or("")
    }
}

impl Write for Entry {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.bytes().map(|b| if (32..127).contains(&b) { b } else { b' ' }) {
            if self.len < TEXT {
                self.text[self.len] = c;
                self.len += 1;
            }
        }
        Ok(())
    }
}

struct Log {
    entries: [Entry; CAPACITY],
    count: u64, // entries ever written
}

static LOG: Mutex<Log> = Mutex::new(Log { entries: [Entry::EMPTY; CAPACITY], count: 0 });

pub fn log(kind: Kind, args: fmt::Arguments) {
    let mut entry = Entry { tick: crate::interrupts::ticks(), kind, ..Entry::EMPTY };
    let _ = entry.write_fmt(args);
    without_interrupts(|| {
        let mut log = LOG.lock();
        let at = (log.count % CAPACITY as u64) as usize;
        log.entries[at] = entry;
        log.count += 1;
    });
}

/// Total entries so far (to notice new ones cheaply).
pub fn count() -> u64 {
    without_interrupts(|| LOG.lock().count)
}

/// The newest entries, newest first.
pub fn recent(max: usize) -> alloc::vec::Vec<Entry> {
    let mut out = alloc::vec::Vec::with_capacity(max.min(CAPACITY));
    without_interrupts(|| {
        let log = LOG.lock();
        let n = log.count.min(CAPACITY as u64).min(max as u64);
        for i in 0..n {
            out.push(log.entries[((log.count - 1 - i) % CAPACITY as u64) as usize]);
        }
    });
    out
}

// ---------------------------------------------------------------------------
// Which thread had the CPU at each timer tick
// ---------------------------------------------------------------------------

/// Timeline length in ticks (10 ms each).
pub const TIMELINE: usize = 256;
pub const IDLE: u8 = 0xFF;
static RAN: [AtomicU8; TIMELINE] = [const { AtomicU8::new(IDLE) }; TIMELINE];
static TICK: AtomicU64 = AtomicU64::new(0);
static IDLE_TICKS: AtomicU64 = AtomicU64::new(0);

/// Called on every timer tick with the thread that was running.
pub fn ran(thread: u8) {
    let t = TICK.fetch_add(1, Ordering::Relaxed);
    RAN[t as usize % TIMELINE].store(thread, Ordering::Relaxed);
    if thread == IDLE {
        IDLE_TICKS.fetch_add(1, Ordering::Relaxed);
    }
}

/// Thread id (low 8 bits) that ran `ago` ticks ago.
pub fn ran_ago(ago: usize) -> u8 {
    let t = TICK.load(Ordering::Relaxed);
    if (ago as u64) < t { RAN[(t as usize - 1 - ago) % TIMELINE].load(Ordering::Relaxed) } else { IDLE }
}

pub fn idle_ticks() -> u64 {
    IDLE_TICKS.load(Ordering::Relaxed)
}

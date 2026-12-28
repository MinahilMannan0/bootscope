//! Colours of the desktop: dark or light mode and an accent colour.

use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub window: u32,  // window background
    pub title: u32,   // title bar and sidebars
    pub card: u32,    // boxes inside windows
    pub hover: u32,   // a control under the pointer
    pub border: u32,
    pub text: u32,
    pub dim: u32,     // less important text
    pub accent: u32,
    pub on_accent: u32, // text on the accent colour
    pub panel: u32,   // top bar, dock, launcher
}

pub const GREEN: u32 = 0x3ecf8e;
pub const ORANGE: u32 = 0xf5a524;
pub const RED: u32 = 0xf0525f;
pub const BLUE: u32 = 0x4c9aff;
pub const PURPLE: u32 = 0x9b7bff;
pub const PINK: u32 = 0xec5fa8;

pub const ACCENTS: [(&str, u32); 9] =
    [("Blue", 0x3b82f6), ("Violet", 0x7c5cfa), ("Pink", 0xe0559b), ("Orange", 0xe8702a), ("Green", 0x1f9d68), ("Teal", 0x0f8f9c), ("Red", 0xd8404f), ("Gold", 0xa87a10), ("Slate", 0x64748b)];

static DARK: AtomicBool = AtomicBool::new(true);
static ACCENT: AtomicUsize = AtomicUsize::new(0);

pub fn set_dark(dark: bool) {
    DARK.store(dark, Relaxed);
}
pub fn is_dark() -> bool {
    DARK.load(Relaxed)
}
pub fn set_accent(i: usize) {
    ACCENT.store(i.min(ACCENTS.len() - 1), Relaxed);
}
pub fn accent() -> usize {
    ACCENT.load(Relaxed)
}

pub fn get() -> Theme {
    let accent = ACCENTS[accent()].1;
    if is_dark() {
        Theme {
            dark: true, window: 0x191c24, title: 0x13151c, card: 0x232732, hover: 0x2e3340, border: 0x343a48,
            text: 0xeceef3, dim: 0x98a0b0, accent, on_accent: 0xffffff, panel: 0x14161d,
        }
    } else {
        Theme {
            dark: false, window: 0xffffff, title: 0xf1f3f7, card: 0xf4f6f9, hover: 0xe6eaf1, border: 0xdadfe7,
            text: 0x1b2030, dim: 0x667085, accent, on_accent: 0xffffff, panel: 0xf7f8fb,
        }
    }
}

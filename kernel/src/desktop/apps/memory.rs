//! Memory: where all the RAM goes, and the page tables at work.

use super::start_demo;
use crate::desktop::ui::{Field, Ui};
use crate::desktop::{App, Sys};
use crate::fs::size_text;
use crate::gfx::{Font, Rect};
use crate::keyboard::Key;
use crate::memory::{self, indexes, PAGE_SIZE};
use crate::pager::{self, Place};
use crate::{prefs, theme, thread};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use x86_64::structures::paging::PageTableFlags;
use x86_64::VirtAddr;

const TAB: u32 = 1; // 1..=3
const BUDGET: u32 = 10;
const RUN: u32 = 20;
const STOP: u32 = 30;
const ADDRESS: u32 = 40;
const EXAMPLE: u32 = 41;
const PICK: u32 = 100;

const BUDGETS: [u64; 4] = [256, 512, 1024, 2048]; // pages
const PROGRAMS: [(&str, &str); 5] = [
    ("grow", "Use memory slowly"), ("hungry", "Use too much"), ("greedy", "Ask for 1 GB"), ("overflow", "Fill the stack"), ("evil", "Read the kernel"),
];
const PAD: i32 = 18;

pub struct Memory {
    tab: u32,
    picked: u32,
    address: Field,
    last: u64,
}

impl Memory {
    pub fn new() -> Self {
        Memory { tab: 0, picked: 0, address: Field::new(&format!("{:#x}", Memory::new as *const () as u64)), last: 0 }
    }

    fn overview(&self, ui: &mut Ui, sys: &Sys) {
        let t = ui.t;
        let totals = sys.info.memory_totals();
        let (used, free, heap) = crate::allocator::stats();
        let (frames, all) = memory::with(|m| (m.frames.allocated - m.frames.freed, m.frames.total()));
        let ram = totals.usable + totals.bootloader;
        let parts = [
            ("The kernel itself", totals.bootloader, theme::PURPLE),
            ("Kernel data: windows, files, pages", used as u64, t.accent),
            ("Kept ready for the kernel", free as u64, 0x5b7fb8),
            ("Programs and their page tables", frames * PAGE_SIZE, theme::ORANGE),
            ("Free for programs", (all - frames) * PAGE_SIZE, theme::GREEN),
        ];
        let mut y = 62;
        ui.c.text(Font::Bold, PAD, y, &format!("{} of RAM", size_text(ram as usize)), t.text);
        y += 26;
        let bar = Rect::new(PAD, y, ui.w - 2 * PAD, 26);
        ui.c.round(bar, 7, t.border, 255);
        let mut x = bar.x;
        for (i, (_, bytes, color)) in parts.iter().enumerate() {
            let w = if i + 1 == parts.len() { bar.right() - x } else { ((bar.w as u64 * bytes / ram.max(1)) as i32).max(3) };
            ui.c.fill(Rect::new(x, y, w, 26), *color);
            ui.c.fill(Rect::new(x + w - 1, y, 1, 26), t.window);
            x += w;
        }
        y += 38;
        for (i, (name, bytes, color)) in parts.iter().enumerate() {
            let (cx, cy) = (PAD + (i as i32 % 2) * (ui.w / 2), y + (i as i32 / 2) * 24);
            ui.c.round(Rect::new(cx, cy + 3, 12, 12), 3, *color, 255);
            ui.c.text(Font::Body, cx + 20, cy, name, t.text);
            let size = size_text(*bytes as usize);
            ui.c.text(Font::Body, cx + ui.w / 2 - 40 - Font::Body.width(&size), cy, &size, t.dim);
        }
        y += 84;
        let w = (ui.w - 2 * PAD - 24) / 3;
        let (requests, peak) = crate::allocator::history();
        let (slots, has_swap) = pager::swap();
        let in_ram: u64 = pager::processes().iter().map(|p| p.in_ram).sum();
        let cards = [
            ("Kernel data", size_text(used), format!("most so far: {}", size_text(peak)), used as u64 * 1000 / heap.max(1) as u64, t.accent),
            ("Programs in RAM", size_text((in_ram * PAGE_SIZE) as usize), format!("allowed: {}", size_text((pager::budget() * PAGE_SIZE) as usize)),
                in_ram * 1000 / pager::budget(), theme::ORANGE),
            ("Swap on the disk", size_text((slots * PAGE_SIZE) as usize),
                if has_swap { format!("of {}", size_text(pager::SLOTS * PAGE_SIZE as usize)) } else { String::from("no disk space for it") },
                slots * 1000 / pager::SLOTS as u64, theme::PINK),
        ];
        for (i, (name, value, note, part, color)) in cards.iter().enumerate() {
            let r = Rect::new(PAD + i as i32 * (w + 12), y, w, 98);
            ui.card(r);
            ui.label(r.x + 14, r.y + 10, name);
            ui.c.text(Font::Title, r.x + 14, r.y + 28, value, t.text);
            ui.label(r.x + 14, r.y + 56, note);
            ui.meter(Rect::new(r.x + 14, r.y + 79, r.w - 28, 7), *part, *color);
        }
        y += 112;
        let facts = [
            ("Requests for kernel memory", format!("{requests}")),
            ("Page faults that were helped", format!("{}", pager::FAULTS.load(core::sync::atomic::Ordering::Relaxed))),
            ("Pages written to swap", format!("{}", pager::WRITTEN.load(core::sync::atomic::Ordering::Relaxed))),
            ("Pages read back from swap", format!("{}", pager::READ.load(core::sync::atomic::Ordering::Relaxed))),
        ];
        for (i, (name, value)) in facts.iter().enumerate() {
            let (cx, cy) = (PAD + (i as i32 % 2) * (ui.w / 2), y + (i as i32 / 2) * 25);
            ui.c.text(Font::Body, cx, cy, name, t.dim);
            ui.c.text(Font::Body, cx + ui.w / 2 - 40 - Font::Body.width(value), cy, value, t.text);
        }
        y += 64;
        ui.c.text(Font::Body, PAD, y + 5, "RAM that programs may use together", t.text);
        let on = BUDGETS.iter().position(|b| *b == pager::budget()).unwrap_or(9);
        ui.choices(PAD + 270, y, &["1 MB", "2 MB", "4 MB", "8 MB"], on, BUDGET);
        ui.label(PAD, y + 40, "A small number makes the kernel use swap sooner, so you can watch it.");
    }

    fn programs(&mut self, ui: &mut Ui) {
        let t = ui.t;
        let mut x = PAD;
        for (i, (_, label)) in PROGRAMS.iter().enumerate() {
            x = ui.small_button(x, 60, "", label, RUN + i as u32);
        }
        let list = pager::processes();
        if !list.iter().any(|p| p.id == self.picked) {
            self.picked = list.iter().max_by_key(|p| p.reserved).map_or(0, |p| p.id);
        }
        if list.is_empty() {
            let mut y = 130;
            ui.c.text(Font::Title, PAD, y, "No program is running", t.text);
            y += 36;
            ui.c.paragraph(Font::Body, PAD, y, ui.w - 2 * PAD,
                "Press \"Use memory slowly\". The program gets 2 MB of addresses at once, but no real memory. Each small square below is one page of 4 KB. It gets a colour at the moment the program touches it.", t.dim);
            return;
        }
        let names = thread::list();
        let mut y = 104;
        let cols = [PAD + 10, PAD + 170, PAD + 270, PAD + 370, PAD + 470, PAD + 580];
        for (x, head) in cols.iter().zip(["Program", "Asked for", "In RAM", "On the disk", "Page faults", "Came back"]) {
            ui.label(*x, y, head);
        }
        y += 20;
        for p in list.iter().take(4) {
            let r = Rect::new(PAD, y, ui.w - 2 * PAD, 28);
            ui.row(r, p.id == self.picked, PICK + p.id);
            let name = names.iter().find(|t| t.id == p.id).map_or("ending", |t| t.name);
            let kb = |pages: u64| format!("{} KB", pages * 4);
            for (x, text) in cols.iter().zip([format!("{name} #{}", p.id), kb(p.reserved), kb(p.in_ram), kb(p.on_disk), format!("{}", p.faults), format!("{}", p.loaded)]) {
                ui.c.text(Font::Body, *x, y + 5, &text, t.text);
            }
            ui.tool(Rect::new(r.right() - 30, y + 1, 26, 26), "x-16", false, true, STOP);
            y += 30;
        }
        y += 8;
        let mut x = PAD;
        let color = |p: Place| match p {
            Place::Untouched => t.hover,
            Place::Ram => 0xa8741c,
            Place::RecentlyUsed => theme::ORANGE,
            Place::Disk => theme::PINK,
        };
        for (place, name) in [(Place::Untouched, "Never touched"), (Place::RecentlyUsed, "In RAM, used lately"), (Place::Ram, "In RAM"), (Place::Disk, "On the disk")] {
            ui.c.round(Rect::new(x, y + 2, 12, 12), 3, color(place), 255);
            ui.label(x + 18, y, name);
            x += 36 + Font::Small.width(name);
        }
        y += 24;
        let map = pager::map(self.picked);
        if map.is_empty() {
            ui.c.text(Font::Body, PAD, y + 6, "This program did not ask for extra memory.", t.dim);
            return;
        }
        // The largest squares with which all pages fit into the space.
        let (w, h) = (ui.w - 2 * PAD, ui.h - y - 14);
        let size = (4..=14).rev().find(|s| map.len().div_ceil((w / s) as usize) as i32 * s <= h).unwrap_or(4);
        let per_row = w / size;
        for (i, place) in map.iter().enumerate() {
            let r = Rect::new(PAD + i as i32 % per_row * size, y + i as i32 / per_row * size, size - 1, size - 1);
            if r.bottom() < ui.h - 8 {
                ui.c.fill(r, color(*place));
            }
        }
    }

    fn examples(&self) -> [(&'static str, u64); 4] {
        let heap = crate::allocator::stats as *const () as u64;
        let data: &Vec<u8> = &Vec::with_capacity(1);
        let screen = &raw const self.last as u64;
        [("Kernel code", heap), ("Kernel data", data.as_ptr() as u64), ("This app", screen), ("Nothing here", 0x1234_5678_9000 >> 4)]
    }

    fn translator(&self, ui: &mut Ui) {
        let t = ui.t;
        ui.c.text(Font::Body, PAD, 66, "Address", t.text);
        self.address.draw(ui, Rect::new(PAD + 70, 58, 240, 32), ADDRESS, true, "", "0x...");
        let mut x = PAD + 324;
        for (i, (name, _)) in self.examples().iter().enumerate() {
            x = ui.small_button(x, 59, "", name, EXAMPLE + i as u32);
        }
        let text = self.address.text.trim().trim_start_matches("0x").replace('_', "");
        let Ok(address) = u64::from_str_radix(&text, 16) else {
            ui.c.text(Font::Body, PAD, 116, "Type an address in hexadecimal: the digits 0 to 9 and a to f.", t.dim);
            return;
        };
        let Ok(address) = VirtAddr::try_new(address) else {
            ui.c.text(Font::Body, PAD, 116, "Not a possible address: an x86-64 processor uses only 48 of the 64 bits.", theme::ORANGE);
            return;
        };
        let mut y = 112;
        ui.c.text(Font::Bold, PAD, y, "The processor cuts the address into five parts", t.text);
        y += 28;
        let ix = indexes(address);
        let offset = address.as_u64() & 0xFFF;
        let colors = [theme::PURPLE, t.accent, theme::GREEN, theme::ORANGE, theme::PINK];
        let w = (ui.w - 2 * PAD - 4 * 8) / 5;
        for i in 0..5 {
            let r = Rect::new(PAD + i as i32 * (w + 8), y, w, 74);
            ui.card(r);
            ui.c.round(Rect::new(r.x, r.y, r.w, 5), 2, colors[i], 255);
            let (name, value) = if i < 4 { (format!("Table {}", 4 - i), ix[i] as u64) } else { (String::from("Place in the page"), offset) };
            ui.label(r.x + 12, r.y + 13, &name);
            ui.c.text(Font::Title, r.x + 12, r.y + 31, &format!("{value}"), t.text);
            ui.label(r.x + 12, r.y + 56, if i < 4 { "entry of 512" } else { "byte of 4096" });
        }
        y += 92;
        let found = memory::with(|m| m.translate(address));
        let card = Rect::new(PAD, y, ui.w - 2 * PAD, 190);
        ui.card(card);
        let (x, mut y) = (card.x + 18, card.y + 14);
        match found {
            Some((physical, flags, size)) => {
                ui.c.text(Font::Bold, x, y, "It is real memory", theme::GREEN);
                let yes = |on, a, b| String::from(if on { a } else { b });
                let rows = [
                    ("Place in the RAM chips", format!("{:#x}", physical.as_u64())),
                    ("Size of this page", String::from(size)),
                    ("Programs may use it", yes(flags.contains(PageTableFlags::USER_ACCESSIBLE), "yes", "no, only the kernel")),
                    ("It may be changed", yes(flags.contains(PageTableFlags::WRITABLE), "yes", "no, only read")),
                    ("It may hold code", yes(!flags.contains(PageTableFlags::NO_EXECUTE), "yes", "no, the processor refuses to run it")),
                ];
                for (name, value) in rows {
                    y += 28;
                    ui.c.text(Font::Body, x, y, name, t.dim);
                    ui.c.text(Font::Body, x + 220, y, &value, t.text);
                }
            }
            None => {
                ui.c.text(Font::Bold, x, y, "Nothing is there", theme::RED);
                ui.c.paragraph(Font::Body, x, y + 28, card.w - 36,
                    "One of the tables has no entry for this address. If the kernel used it, that would be a page fault. If a program uses it, the kernel first checks if the program asked for that memory. If not, it stops the program.", t.text);
            }
        }
    }
}

impl App for Memory {
    fn title(&self) -> String {
        String::from("Memory")
    }

    fn draw(&mut self, ui: &mut Ui, sys: &mut Sys) {
        ui.choices(PAD, 14, &["Overview", "Programs and pages", "Follow an address"], self.tab as usize, TAB);
        match self.tab {
            0 => self.overview(ui, sys),
            1 => self.programs(ui),
            _ => self.translator(ui),
        }
        self.last = crate::interrupts::ticks();
    }

    fn click(&mut self, id: u32, (x, y): (i32, i32), _double: bool, sys: &mut Sys) {
        match id {
            PICK.. => self.picked = id - PICK,
            EXAMPLE..PICK => {
                let (_, address) = self.examples()[(id - EXAMPLE) as usize];
                self.address.set(&format!("{address:#x}"));
            }
            ADDRESS => self.address.click(x - PAD - 80, 220, crate::keyboard::shift_held()),
            STOP => {
                // The cross in a row: find the program by the height of the click.
                if let Some(p) = pager::processes().get(((y - 124) / 30).max(0) as usize) {
                    let _ = thread::kill(p.id);
                }
            }
            RUN..STOP => start_demo(PROGRAMS[(id - RUN) as usize].0, sys),
            BUDGET..RUN => {
                let pages = BUDGETS[(id - BUDGET) as usize];
                pager::set_budget(pages);
                prefs::set("program-pages", pages as usize);
            }
            _ => self.tab = id - TAB,
        }
    }

    fn key(&mut self, key: &Key, _sys: &mut Sys) -> bool {
        self.tab == 2 && self.address.key(key)
    }

    fn tick(&mut self, now: u64, _sys: &mut Sys) -> bool {
        self.tab < 2 && now - self.last >= if self.tab == 0 { 50 } else { 10 }
    }
}

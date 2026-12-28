//! Activity: watch the kernel work.
//!
//! The top half is a timeline: one row per thread, coloured wherever that
//! thread had the CPU. The bottom half lists events in plain language.

use super::start_demo;
use crate::activity::{self, Kind, IDLE, TIMELINE};
use crate::desktop::ui::Ui;
use crate::desktop::{series_color, App, Request, Sys};
use crate::gfx::{Font, Rect};
use crate::{interrupts, theme, thread};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const PAUSE: u32 = 1;
const SAVE: u32 = 2;
const CLEAR: u32 = 3;
const FILTER: u32 = 20;

/// Buttons that choose which events are listed.
const FILTERS: [(&str, &[Kind]); 7] = [
    ("All", &[]), ("Threads", &[Kind::Thread, Kind::Program]), ("System calls", &[Kind::Syscall]), ("Memory", &[Kind::Memory]), ("Disk", &[Kind::Disk]),
    ("Internet", &[Kind::Network]), ("Blocked", &[Kind::Blocked]),
];
const DEMOS: [(&str, &str, u32); 5] = [
    ("counter", "Busy thread", 10), ("hello", "Program", 11), ("evil", "Rule breaker", 12), ("hungry", "Much memory", 14), ("", "Stop all", 13),
];

pub struct Activity {
    paused: bool,
    snapshot: [u8; TIMELINE],
    scroll: i32,
    filter: usize,
    since: u64, // events before this moment were cleared
}

impl Activity {
    pub fn new() -> Self {
        Activity { paused: false, snapshot: [IDLE; TIMELINE], scroll: 0, filter: 0, since: 0 }
    }

    fn events(&self) -> Vec<activity::Entry> {
        let mut list = activity::recent(1000);
        let kinds = FILTERS[self.filter].1;
        list.retain(|e| e.tick >= self.since && (kinds.is_empty() || kinds.contains(&e.kind)));
        list
    }
}

fn style(kind: Kind) -> (&'static str, u32, &'static str) {
    match kind {
        Kind::System => ("info-16", theme::BLUE, "System"),
        Kind::Thread => ("layers-16", theme::PURPLE, "Thread"),
        Kind::Program => ("play-16", theme::GREEN, "Program"),
        Kind::Syscall => ("bell-16", theme::ORANGE, "System call"),
        Kind::Memory => ("memory-stick-16", 0x39c5cf, "Memory"),
        Kind::Disk => ("hard-drive-16", 0x39c5cf, "Disk"),
        Kind::Blocked => ("shield-alert-16", theme::RED, "Blocked"),
        Kind::App => ("mouse-pointer-16", theme::PINK, "You"),
        Kind::Network => ("globe-16", theme::BLUE, "Internet"),
    }
}

impl App for Activity {
    fn title(&self) -> String {
        String::from("Activity: what the OS is doing right now")
    }

    fn draw(&mut self, ui: &mut Ui, sys: &mut Sys) {
        let t = ui.t;
        let pad = 16;
        // Four live numbers
        let s = sys.stats;
        let numbers = [
            ("CPU in use", format!("{}%", s.cpu_now() / 10)),
            ("Interrupts / s", format!("{}", s.interrupts_per_s)),
            ("Thread switches / s", format!("{}", s.switches_per_s)),
            ("System calls / s", format!("{}", s.syscalls_per_s)),
        ];
        let cw = (ui.w - 2 * pad - 3 * 10) / 4;
        for (i, (label, value)) in numbers.iter().enumerate() {
            let r = Rect::new(pad + i as i32 * (cw + 10), 14, cw, 62);
            ui.card(r);
            ui.label(r.x + 12, r.y + 8, label);
            ui.c.text(Font::Title, r.x + 12, r.y + 28, value, t.text);
        }

        // Timeline
        let mut y = 90;
        ui.c.text(Font::Bold, pad, y, "Who has the CPU", t.text);
        ui.label(pad + 128, y + 2, "last 2.5 seconds, newest on the right");
        y += 24;
        // The threads that had the CPU most often in this picture come first.
        let mut threads = thread::list();
        threads.sort_by_key(|t| (t.id != 0, core::cmp::Reverse(self.snapshot.iter().filter(|s| **s == t.id as u8).count())));
        let rows = threads.len().min(6);
        let area = Rect::new(pad, y, ui.w - 2 * pad, rows as i32 * 20 + 12);
        ui.card(area);
        let (gx, gw) = (area.x + 110, area.w - 120);
        for (row, th) in threads.iter().take(rows).enumerate() {
            let ry = area.y + 6 + row as i32 * 20;
            let color = series_color(th.id as usize);
            let name = if th.id == 0 { "desktop" } else { th.name };
            ui.c.circle(area.x + 16, ry + 10, 4, color);
            ui.c.text_fit(Font::Small, area.x + 28, ry + 3, &format!("{name} #{}", th.id), t.text, 78);
            ui.c.round(Rect::new(gx, ry + 4, gw, 12), 3, t.hover, 160);
            // Draw runs of equal ticks as one block.
            let at = |i: usize| gx + (i as i32 * gw) / TIMELINE as i32;
            let mut i = 0;
            while i < TIMELINE {
                let mut end = i + 1;
                if self.snapshot[i] == th.id as u8 {
                    while end < TIMELINE && self.snapshot[end] == th.id as u8 {
                        end += 1;
                    }
                    ui.c.fill(Rect::new(at(i), ry + 4, (at(end) - at(i)).max(1), 12), color);
                }
                i = end;
            }
        }
        y = area.bottom() + 10;

        // Buttons that make something happen
        let mut x = pad;
        for (_, label, id) in DEMOS {
            x = ui.small_button(x, y, if id == 13 { "circle-stop-16" } else { "play-16" }, label, id);
        }
        y += 42;

        // Events
        ui.c.text(Font::Bold, pad, y, "Events", t.text);
        ui.tool(Rect::new(ui.w - pad - 100, y - 7, 30, 30), if self.paused { "play-16" } else { "pause-16" }, self.paused, true, PAUSE);
        ui.tool(Rect::new(ui.w - pad - 66, y - 7, 30, 30), "save-16", false, true, SAVE);
        ui.tool(Rect::new(ui.w - pad - 32, y - 7, 30, 30), "trash-2-16", false, true, CLEAR);
        let mut x = pad + 62;
        for (i, (name, _)) in FILTERS.iter().enumerate() {
            let r = Rect::new(x, y - 4, Font::Small.width(name) + 18, 24);
            let on = i == self.filter;
            ui.c.round(r, 12, if on { t.accent } else if ui.hovered(r) { t.hover } else { t.card }, 255);
            ui.c.text_center(Font::Small, r, name, if on { t.on_accent } else { t.text });
            ui.hit(r, FILTER + i as u32);
            x = r.right() + 5;
        }
        y += 28;
        let list = Rect::new(pad, y, ui.w - 2 * pad, ui.h - y - 12);
        ui.begin_view(list);
        let events = self.events();
        let content = events.len() as i32 * 26;
        self.scroll = self.scroll.clamp(0, (content - list.h).max(0));
        let mut ey = list.y - self.scroll;
        for e in &events {
            if ey > -26 && ey < list.bottom() {
                let (icon, color, label) = style(e.kind);
                ui.c.round(Rect::new(list.x, ey + 1, 22, 22), 6, color, 40);
                ui.c.icon(icon, list.x + 3, ey + 4, color);
                let sec = e.tick / interrupts::TIMER_HZ;
                ui.label(list.x + 32, ey + 5, &format!("{:02}:{:02}", sec / 60, sec % 60));
                ui.c.text(Font::Small, list.x + 74, ey + 5, label, color);
                ui.c.text_fit(Font::Small, list.x + 150, ey + 5, e.text(), t.text, list.w - 166);
            }
            ey += 26;
        }
        ui.scrollbar(list, self.scroll, content);
        ui.end_view();
    }

    fn click(&mut self, id: u32, _pos: (i32, i32), _double: bool, sys: &mut Sys) {
        match id {
            PAUSE => self.paused = !self.paused,
            13 => {
                for t in thread::list().iter().filter(|t| !t.system) {
                    let _ = thread::kill(t.id);
                }
            }
            SAVE => {
                // Oldest first, like every log file.
                let text: String = self.events().iter().rev()
                    .map(|e| format!("{:>6}.{:02}  {:<12} {}\n", e.tick / interrupts::TIMER_HZ, e.tick % interrupts::TIMER_HZ, style(e.kind).2, e.text())).collect();
                let path = sys.shell.fs().free_path("/Documents", "activity.txt");
                let saved = sys.shell.change_files(|fs| {
                    fs.ensure_home();
                    fs.write(&path, &text, false)
                });
                if saved.is_ok() {
                    sys.ask(Request::Toast("check-20", theme::GREEN, String::from("Events saved"), path));
                }
            }
            CLEAR => self.since = interrupts::ticks(),
            FILTER.. => self.filter = (id - FILTER) as usize,
            _ => {
                if let Some(d) = DEMOS.iter().find(|d| d.2 == id) {
                    start_demo(d.0, sys);
                }
            }
        }
        self.scroll = 0;
    }

    fn wheel(&mut self, steps: i32, _sys: &mut Sys) -> bool {
        self.scroll -= steps * 52;
        true
    }

    fn tick(&mut self, now: u64, _sys: &mut Sys) -> bool {
        // Ten pictures per second look alive and cost little.
        if self.paused || now % 10 >= 5 {
            return false;
        }
        for (i, slot) in self.snapshot.iter_mut().enumerate() {
            *slot = activity::ran_ago(TIMELINE - 1 - i);
        }
        true
    }
}

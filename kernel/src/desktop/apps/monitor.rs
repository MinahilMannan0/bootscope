//! Monitor: graphs of the last minute, and everything that runs.

use super::start_demo;
use crate::desktop::overlay::{item, line};
use crate::desktop::ui::Ui;
use crate::desktop::{series_color, App, AppId, Request, Sys};
use crate::fs::size_text;
use crate::gfx::{Font, Rect};
use crate::thread::{self, State, Summary};
use crate::{interrupts, theme};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

const TAB: u32 = 1; // 1..=2
const START: u32 = 10;
const SORT: u32 = 20; // 20..=24
const PAUSE: u32 = 1000;
const END: u32 = 100_000;
const ROW: u32 = 200_000;
const M_PAUSE: u32 = 1;
const M_END: u32 = 2;
const M_MEMORY: u32 = 3;
const M_START: u32 = 10;
const ROW_H: i32 = 30;

const PROGRAMS: [(&str, &str); 9] = [
    ("counter", "counts without a break (thread)"), ("primes", "looks for prime numbers (thread)"), ("heartbeat", "wakes up once a second (thread)"),
    ("hog", "an endless loop (thread)"), ("count", "prints five lines (program)"), ("spin", "an endless loop (program)"),
    ("grow", "uses more and more memory (program)"), ("hungry", "needs swap (program)"), ("evil", "reads kernel memory (program)"),
];

pub struct Monitor {
    tab: u32,
    last_draw: u64,
    scroll: i32,
    sort: u32,
    picked: u32, // for the right-click menu
}

impl Monitor {
    pub fn new() -> Self {
        Monitor { tab: 0, last_draw: 0, scroll: 0, sort: 0, picked: 0 }
    }

    fn list(&self) -> Vec<Summary> {
        let mut list = thread::list();
        match self.sort {
            1 => list.sort_by_key(|t| t.name),
            2 => list.sort_by_key(|t| !t.user),
            4 => list.sort_by_key(|t| core::cmp::Reverse(t.cpu_ticks)),
            _ => list.sort_by_key(|t| t.id),
        }
        list
    }

    fn graphs(&self, ui: &mut Ui, sys: &mut Sys) {
        let (t, s, pad) = (ui.t, sys.stats, 16);
        let w = (ui.w - 2 * pad - 12) / 2;
        let gh = ((ui.h - 56 - 84 - 12) / 2).max(120);
        let (used, _, total) = crate::allocator::stats();
        // Speeds have no fixed maximum: the highest value fills the picture.
        let scale = |list: &[u64], least: u64| -> Vec<u16> {
            let most = list.iter().copied().max().unwrap_or(0).max(least);
            list.iter().map(|v| (v * 950 / most) as u16).collect()
        };
        let speed = |list: &[u64]| format!("{} / s", size_text(list.last().copied().unwrap_or(0) as usize));
        let cards = [
            ("CPU", format!("{}%", s.cpu_now() / 10), String::from("last 60 seconds"), s.cpu.clone(), t.accent),
            ("Kernel memory", size_text(used), format!("of {}", size_text(total)), s.heap.clone(), theme::GREEN),
            ("Internet", speed(&s.net), format!("most: {} / s", size_text(s.net.iter().copied().max().unwrap_or(0) as usize)), scale(&s.net, 10_000), theme::PURPLE),
            ("Hard disk", speed(&s.disk), format!("most: {} / s", size_text(s.disk.iter().copied().max().unwrap_or(0) as usize)), scale(&s.disk, 10_000), theme::PINK),
        ];
        for (i, (title, value, note, points, color)) in cards.iter().enumerate() {
            let r = Rect::new(pad + (i as i32 % 2) * (w + 12), 54 + (i as i32 / 2) * (gh + 12), w, gh);
            graph_card(ui, r, title, value, note, points, *color);
        }
        let up = interrupts::ticks() / interrupts::TIMER_HZ;
        let y = 54 + 2 * gh + 30;
        let facts = [
            ("Running for", format!("{}:{:02}:{:02}", up / 3600, up / 60 % 60, up % 60)),
            ("Thread switches / s", format!("{}", s.switches_per_s)),
            ("Interrupts / s", format!("{}", s.interrupts_per_s)),
            ("System calls / s", format!("{}", s.syscalls_per_s)),
            ("Time per frame", format!("{}.{} ms", s.frame_us / 1000, s.frame_us % 1000 / 100)),
        ];
        let fw = (ui.w - 2 * pad) / facts.len() as i32;
        for (i, (label, value)) in facts.iter().enumerate() {
            ui.label(pad + i as i32 * fw, y, label);
            ui.c.text(Font::Bold, pad + i as i32 * fw, y + 18, value, t.text);
        }
    }

    fn threads(&mut self, ui: &mut Ui) {
        let (t, pad) = (ui.t, 16);
        ui.small_button(ui.w - pad - 176, 12, "play-16", "Start something", START);
        let all: u64 = thread::list().iter().map(|t| t.cpu_ticks).sum();
        let cols = [pad + 10, pad + 60, pad + 200, pad + 300, pad + 400];
        for (i, (x, head)) in cols.iter().zip(["ID", "Name", "Runs in", "State", "CPU time"]).enumerate() {
            let on = self.sort == i as u32;
            ui.c.text(if on { Font::Bold } else { Font::Small }, *x, 58, head, if on { t.text } else { t.dim });
            if i != 3 {
                ui.hit(Rect::new(x - 6, 52, 90, 26), SORT + i as u32);
            }
        }
        ui.c.fill(Rect::new(pad, 80, ui.w - 2 * pad, 1), t.border);
        let list = self.list();
        let view = Rect::new(0, 84, ui.w, ui.h - 116);
        let content = list.len() as i32 * ROW_H;
        self.scroll = self.scroll.clamp(0, (content - view.h).max(0));
        ui.begin_view(view);
        let mut y = view.y - self.scroll;
        for th in &list {
            let state = match th.state {
                State::Ready => "ready",
                State::Sleeping(_) => "sleeping",
                State::Paused => "paused",
                State::Dead => "ending",
            };
            ui.row(Rect::new(pad, y, ui.w - 2 * pad, ROW_H - 1), false, ROW + th.id);
            let ms = th.cpu_ticks * 1000 / interrupts::TIMER_HZ;
            let ty = y + 6;
            ui.c.text(Font::Body, cols[0], ty, &format!("{}", th.id), t.dim);
            ui.c.circle(cols[1] + 4, ty + 9, 4, series_color(th.id as usize));
            ui.c.text(Font::Body, cols[1] + 16, ty, if th.id == 0 { "desktop" } else { th.name }, t.text);
            let (place, color) = if th.user { ("user mode", theme::ORANGE) } else if th.system { ("the kernel", t.dim) } else { ("kernel", t.dim) };
            ui.c.text(Font::Body, cols[2], ty, place, color);
            ui.c.text(Font::Body, cols[3], ty, state, if th.state == State::Paused { theme::ORANGE } else { t.dim });
            ui.c.text(Font::Body, cols[4], ty, &format!("{}.{} s", ms / 1000, ms % 1000 / 100), t.text);
            if !th.system {
                let paused = th.state == State::Paused;
                ui.tool(Rect::new(ui.w - pad - 66, y + 1, 28, 28), if paused { "play-16" } else { "pause-16" }, false, true, PAUSE + th.id);
                ui.tool(Rect::new(ui.w - pad - 34, y + 1, 28, 28), "x-16", false, true, END + th.id);
            } else {
                ui.meter(Rect::new(ui.w - pad - 100, y + 12, 88, 6), th.cpu_ticks * 1000 / all.max(1), series_color(th.id as usize));
            }
            y += ROW_H;
        }
        ui.scrollbar(view, self.scroll, content);
        ui.end_view();
        ui.label(pad, ui.h - 24, &format!("{} threads. Right-click one for more. Threads of the kernel itself cannot be stopped.", list.len()));
    }
}

fn graph_card(ui: &mut Ui, r: Rect, title: &str, value: &str, note: &str, points: &[u16], color: u32) {
    ui.card(r);
    ui.label(r.x + 14, r.y + 10, title);
    ui.c.text(Font::Title, r.x + 14, r.y + 28, value, ui.t.text);
    let w = Font::Small.width(note);
    ui.label(r.right() - w - 14, r.y + 10, note);
    let g = Rect::new(r.x + 14, r.y + 62, r.w - 28, r.h - 76);
    for i in 0..4 {
        let line = Rect::new(g.x, g.y + g.h * i / 3, g.w, 1);
        let color = ui.t.border;
        ui.c.fill_alpha(line, color, 130);
    }
    ui.c.graph(g, points, 60, color);
}

impl App for Monitor {
    fn title(&self) -> String {
        String::from("System Monitor")
    }

    fn draw(&mut self, ui: &mut Ui, sys: &mut Sys) {
        ui.choices(16, 13, &["Graphs", "Threads and programs"], self.tab as usize, TAB);
        if self.tab == 0 { self.graphs(ui, sys) } else { self.threads(ui) }
        self.last_draw = interrupts::ticks();
    }

    fn click(&mut self, id: u32, _pos: (i32, i32), _double: bool, sys: &mut Sys) {
        match id {
            ROW.. => {}
            END.. => {
                let _ = thread::kill(id - END);
            }
            PAUSE.. => {
                let _ = thread::pause(id - PAUSE);
            }
            START => sys.ask(Request::Menu(
                PROGRAMS.iter().enumerate().map(|(i, p)| item("play-16", &format!("{}: {}", p.0, p.1), "", M_START + i as u32, true)).collect(), None)),
            SORT.. => self.sort = id - SORT,
            _ => (self.tab, self.scroll) = (id - TAB, 0),
        }
    }

    fn context(&mut self, id: Option<u32>, _pos: (i32, i32), sys: &mut Sys) {
        let Some(id) = id.filter(|id| *id >= PAUSE) else { return };
        self.picked = id - if id >= ROW { ROW } else if id >= END { END } else { PAUSE };
        let Some(th) = thread::list().into_iter().find(|t| t.id == self.picked) else { return };
        let paused = th.state == State::Paused;
        sys.ask(Request::Menu(vec![
            item(if paused { "play-16" } else { "pause-16" }, if paused { "Go on" } else { "Pause" }, "", M_PAUSE, !th.system),
            item("circle-stop-16", "Stop", "", M_END, !th.system), line(),
            item("memory-stick-16", "Show its memory", "", M_MEMORY, th.user),
        ], None));
    }

    fn menu(&mut self, id: u32, sys: &mut Sys) {
        match id {
            M_PAUSE => {
                let _ = thread::pause(self.picked);
            }
            M_END => {
                let _ = thread::kill(self.picked);
            }
            M_MEMORY => sys.ask(Request::Open(AppId::Memory)),
            _ => {
                start_demo(PROGRAMS[(id - M_START) as usize].0, sys);
                self.tab = 1;
            }
        }
    }

    fn wheel(&mut self, steps: i32, _sys: &mut Sys) -> bool {
        self.scroll -= steps * 2 * ROW_H;
        self.tab == 1
    }

    fn tick(&mut self, now: u64, _sys: &mut Sys) -> bool {
        now - self.last_draw >= 50
    }
}

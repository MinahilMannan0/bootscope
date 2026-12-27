//! Monitor: CPU and memory graphs, and the list of threads.

use super::start_demo;
use crate::desktop::ui::Ui;
use crate::desktop::{series_color, App, Sys};
use crate::gfx::{Font, Rect};
use crate::{interrupts, theme, thread};
use alloc::format;
use alloc::string::String;

const START: [(&str, u32); 4] = [("counter", 1), ("primes", 2), ("count", 3), ("spin", 4)];
const END: u32 = 100;

pub struct Monitor {
    last_draw: u64,
}

impl Monitor {
    pub fn new() -> Self {
        Monitor { last_draw: 0 }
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
        let (t, s, pad) = (ui.t, sys.stats, 16);
        let w = (ui.w - 2 * pad - 12) / 2;
        let gh = 170;
        graph_card(ui, Rect::new(pad, 14, w, gh), "CPU", &format!("{}%", s.cpu_now() / 10), "last 60 seconds", &s.cpu, t.accent);
        let (used, _, total) = crate::allocator::stats();
        let mib = |n: usize| format!("{}.{}", n / 1048576, n % 1048576 * 10 / 1048576);
        graph_card(ui, Rect::new(pad + w + 12, 14, w, gh), "Kernel memory", &format!("{} MB", mib(used)),
            &format!("of {} MB", total / 1048576), &s.heap, theme::GREEN);

        let up = interrupts::ticks() / interrupts::TIMER_HZ;
        let (frames, all) = crate::memory::with(|m| (m.frames.allocated - m.frames.freed, m.frames.total()));
        let facts = [
            ("Running for", format!("{}:{:02}:{:02}", up / 3600, up / 60 % 60, up % 60)),
            ("Thread switches / s", format!("{}", s.switches_per_s)),
            ("Memory pages", format!("{frames} of {all}")),
            ("Time per frame", format!("{}.{} ms", s.frame_us / 1000, s.frame_us % 1000 / 100)),
        ];
        let fw = (ui.w - 2 * pad) / 4;
        for (i, (label, value)) in facts.iter().enumerate() {
            ui.label(pad + i as i32 * fw, gh + 28, label);
            ui.c.text(Font::Bold, pad + i as i32 * fw, gh + 46, value, t.text);
        }

        let mut y = gh + 80;
        ui.c.text(Font::Bold, pad, y + 6, "Threads and programs", t.text);
        let mut x = ui.w - pad - 4 * 92 + 8;
        ui.label(x - 38, y + 8, "Start");
        for (name, id) in START {
            ui.button(Rect::new(x, y, 84, 28), name, id);
            x += 92;
        }
        y += 38;
        let cols = [pad + 10, pad + 60, pad + 200, pad + 320, pad + 430];
        for (x, head) in cols.iter().zip(["ID", "Name", "Runs in", "State", "CPU time"]) {
            ui.label(*x, y, head);
        }
        y += 20;
        ui.c.fill(Rect::new(pad, y, ui.w - 2 * pad, 1), t.border);
        y += 4;
        for (i, th) in thread::list().iter().enumerate() {
            if y + 28 > ui.h {
                break;
            }
            let state = match th.state {
                thread::State::Ready => "ready",
                thread::State::Sleeping(_) => "sleeping",
                thread::State::Dead => "ending",
            };
            let ms = th.cpu_ticks * 1000 / interrupts::TIMER_HZ;
            let ty = y + 5;
            ui.c.text(Font::Body, cols[0], ty, &format!("{}", th.id), t.dim);
            ui.c.circle(cols[1] + 4, ty + 9, 4, series_color(i));
            ui.c.text(Font::Body, cols[1] + 16, ty, if th.id == 0 { "desktop" } else { th.name }, t.text);
            ui.c.text(Font::Body, cols[2], ty, if th.user { "user mode" } else { "kernel" }, if th.user { theme::ORANGE } else { t.dim });
            ui.c.text(Font::Body, cols[3], ty, state, t.dim);
            ui.c.text(Font::Body, cols[4], ty, &format!("{}.{} s", ms / 1000, ms % 1000 / 100), t.text);
            if th.id != 0 {
                ui.button(Rect::new(ui.w - pad - 64, y + 1, 60, 25), "Stop", END + th.id);
            }
            y += 29;
        }
        self.last_draw = interrupts::ticks();
    }

    fn click(&mut self, id: u32, _pos: (i32, i32), _double: bool, sys: &mut Sys) {
        if id >= END {
            let _ = thread::kill(id - END);
        } else if let Some((name, _)) = START.iter().find(|s| s.1 == id) {
            start_demo(name, sys);
        }
    }

    fn tick(&mut self, now: u64, _sys: &mut Sys) -> bool {
        now - self.last_draw >= 50
    }
}

//! Settings: appearance, and facts about the system.

use crate::desktop::ui::Ui;
use crate::desktop::{App, Request, Sys};
use crate::gfx::{Font, Rect};
use crate::theme::{self, ACCENTS};
use crate::wallpaper::{self, PALETTES};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const TAB: u32 = 1; // 1..=3
const DARK: u32 = 10;
const LIGHT: u32 = 11;
const ACCENT: u32 = 20;
const PAPER: u32 = 30;
const SIDE: i32 = 170;
const THUMB: (i32, i32) = (212, 118);

pub struct Settings {
    tab: u32,
    thumbs: Vec<Vec<u32>>,
}

impl Settings {
    pub fn new() -> Self {
        let thumbs = (0..PALETTES.len()).map(|i| wallpaper::paint(i, THUMB.0 as usize, THUMB.1 as usize)).collect();
        Settings { tab: 0, thumbs }
    }

    fn appearance(&self, ui: &mut Ui, sys: &Sys) {
        let (t, x) = (ui.t, SIDE + 24);
        ui.c.text(Font::Title, x, 20, "Appearance", t.text);
        ui.c.text(Font::Body, x, 66, "Mode", t.dim);
        for (i, (icon, label, id, on)) in [("moon-16", "Dark", DARK, t.dark), ("sun-16", "Light", LIGHT, !t.dark)].into_iter().enumerate() {
            let r = Rect::new(x + 90 + i as i32 * 108, 59, 100, 32);
            ui.c.round(r, 8, if on { t.accent } else { t.card }, 255);
            ui.c.outline(r, 8, t.border, if on { 0 } else { 255 });
            let ink = if on { t.on_accent } else { t.text };
            ui.c.icon(icon, r.x + 18, r.y + 8, ink);
            ui.c.text(Font::Body, r.x + 42, r.y + 7, label, ink);
            ui.hit(r, id);
        }
        ui.c.text(Font::Body, x, 114, "Accent", t.dim);
        for (i, (_, color)) in ACCENTS.iter().enumerate() {
            let (cx, cy) = (x + 104 + i as i32 * 36, 123);
            if i == theme::accent() {
                ui.c.circle(cx, cy, 14, t.text);
                ui.c.circle(cx, cy, 12, t.window);
            }
            ui.c.circle(cx, cy, 10, *color);
            ui.hit(Rect::new(cx - 14, cy - 14, 28, 28), ACCENT + i as u32);
        }
        ui.c.text(Font::Body, x, 158, "Wallpaper", t.dim);
        for (i, thumb) in self.thumbs.iter().enumerate() {
            let r = Rect::new(x + (i as i32 % 2) * 226, 186 + (i as i32 / 2) * 136, THUMB.0, THUMB.1);
            if i == sys.stats.wallpaper {
                ui.c.round(r.grow(3), 12, t.accent, 255);
            }
            ui.c.blit_window(r, 9, thumb, 255);
            ui.c.text(Font::Bold, r.x + 12, r.bottom() - 26, PALETTES[i].name, 0xffffff);
            ui.hit(r, PAPER + i as u32);
        }
    }

    fn facts(&self, ui: &mut Ui, title: &str, rows: &[(&str, String)]) {
        let (t, x) = (ui.t, SIDE + 24);
        ui.c.text(Font::Title, x, 20, title, t.text);
        let card = Rect::new(x, 60, ui.w - x - 24, rows.len() as i32 * 36 + 10);
        ui.card(card);
        for (i, (name, value)) in rows.iter().enumerate() {
            let y = card.y + 13 + i as i32 * 36;
            if i > 0 {
                ui.c.fill(Rect::new(card.x + 14, y - 9, card.w - 28, 1), t.border);
            }
            ui.c.text(Font::Body, card.x + 16, y, name, t.dim);
            ui.c.text_fit(Font::Body, card.x + 160, y, value, t.text, card.w - 176);
        }
    }
}

impl App for Settings {
    fn title(&self) -> String {
        String::from("Settings")
    }

    fn draw(&mut self, ui: &mut Ui, sys: &mut Sys) {
        let t = ui.t;
        ui.c.fill(Rect::new(0, 0, SIDE, ui.h), t.title);
        ui.c.fill(Rect::new(SIDE - 1, 0, 1, ui.h), t.border);
        for (i, (icon, label)) in [("sun-16", "Appearance"), ("monitor-16", "Display"), ("info-16", "About")].into_iter().enumerate() {
            let r = Rect::new(10, 14 + i as i32 * 38, SIDE - 20, 34);
            ui.row(r, self.tab == i as u32, TAB + i as u32);
            ui.c.icon(icon, r.x + 12, r.y + 9, t.text);
            ui.c.text(Font::Body, r.x + 38, r.y + 8, label, t.text);
        }
        let s = sys.stats;
        match self.tab {
            0 => self.appearance(ui, sys),
            1 => self.facts(ui, "Display", &[
                ("Resolution", format!("{} × {}", s.screen.0, s.screen.1)),
                ("Graphics driver", String::from(s.driver)),
                ("Pointer driver", String::from(if crate::virtio::input::present() { "virtio-tablet" } else { "PS/2 mouse" })),
                ("Time per frame", format!("{}.{} ms", s.frame_us / 1000, s.frame_us % 1000 / 100)),
                ("Frames drawn", format!("{}", s.frames)),
            ]),
            _ => {
                let i = sys.info;
                self.facts(ui, "About BootScope", &[
                    ("Version", String::from(crate::OS_VERSION)),
                    ("Made by", String::from("Minahil Mannan")),
                    ("Written in", String::from("Rust, without a standard library")),
                    ("Processor mode", String::from("x86_64, 64-bit")),
                    ("Kernel size", format!("{} KB", i.kernel_len / 1024)),
                    ("Memory", format!("{} MB", i.memory_totals().usable / 1048576)),
                    ("Hard disk", crate::storage::info().map_or(String::from("none"), |(_, n)| format!("{} MB", n / 1048576))),
                ]);
                ui.label(SIDE + 24, ui.h - 44, "Fonts: Inter and JetBrains Mono (OFL). Icons: Lucide (ISC).");
            }
        }
    }

    fn click(&mut self, id: u32, _pos: (i32, i32), _double: bool, sys: &mut Sys) {
        match id {
            DARK | LIGHT => theme::set_dark(id == DARK),
            PAPER.. => return sys.ask(Request::Wallpaper((id - PAPER) as usize)),
            ACCENT.. => theme::set_accent((id - ACCENT) as usize),
            _ => return self.tab = id - TAB,
        }
        sys.ask(Request::ThemeChanged);
    }

    fn tick(&mut self, now: u64, _sys: &mut Sys) -> bool {
        self.tab == 1 && now % 50 < 5
    }
}

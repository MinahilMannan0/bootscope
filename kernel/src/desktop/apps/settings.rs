//! Settings: how the desktop looks and behaves, and facts about the system.

use crate::desktop::overlay::Dialog;
use crate::desktop::ui::Ui;
use crate::desktop::{App, Request, Sys};
use crate::fs::{self, size_text};
use crate::gfx::{Font, Rect};
use crate::theme::{self, ACCENTS};
use crate::wallpaper::{self, PALETTES};
use crate::{net, prefs, storage};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const TAB: u32 = 1; // 1..=6
const DARK: u32 = 10;
const LIGHT: u32 = 11;
const ACCENT: u32 = 20;
const PAPER: u32 = 30;
const SWITCH: u32 = 50;
const NET: u32 = 60;
const SEARCH: u32 = 61;
const EMPTY: u32 = 70;
const RESET: u32 = 71;
const SIDE: i32 = 170;
const THUMB: (i32, i32) = (150, 84);

const TABS: [(&str, &str); 6] = [
    ("sun-16", "Appearance"), ("layout-grid-16", "Desktop"), ("monitor-16", "Display"), ("globe-16", "Internet"), ("hard-drive-16", "Storage"), ("info-16", "About"),
];
/// (name of the setting, what it does, is it on at the start?)
const SWITCHES: [(&str, &str, bool); 5] = [
    ("clock12", "Clock with AM and PM", false),
    ("seconds", "Show the seconds in the clock", false),
    ("animations", "Windows open and close smoothly", true),
    ("welcome", "Open the Learn app when BootScope starts", true),
    ("toasts", "Show messages at the top right", true),
];

pub struct Settings {
    tab: u32,
    thumbs: Vec<Vec<u32>>,
}

impl Settings {
    pub fn new() -> Self {
        let thumbs = (0..wallpaper::count()).map(|i| wallpaper::paint(i, THUMB.0 as usize, THUMB.1 as usize)).collect();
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
            let r = Rect::new(x + (i as i32 % 3) * 160, 184 + (i as i32 / 3) * 96, THUMB.0, THUMB.1);
            if i == sys.stats.wallpaper {
                ui.c.round(r.grow(3), 12, t.accent, 255);
            }
            ui.c.blit_window(r, 9, thumb, 255);
            ui.c.text(Font::Bold, r.x + 10, r.bottom() - 24, PALETTES.get(i).map_or("Your picture", |p| p.name), 0xffffff);
            ui.hit(r, PAPER + i as u32);
        }
        if wallpaper::count() == PALETTES.len() {
            ui.label(x, 184 + 3 * 96 + 4, "Your own picture: draw one in Paint, then choose Image, Use as wallpaper.");
        }
    }

    /// A card with names and values. Returns the y below it.
    fn facts(&self, ui: &mut Ui, top: i32, title: &str, rows: &[(&str, String)]) -> i32 {
        let (t, x) = (ui.t, SIDE + 24);
        ui.c.text(Font::Title, x, top, title, t.text);
        let card = Rect::new(x, top + 40, ui.w - x - 24, rows.len() as i32 * 36 + 10);
        ui.card(card);
        for (i, (name, value)) in rows.iter().enumerate() {
            let y = card.y + 13 + i as i32 * 36;
            if i > 0 {
                ui.c.fill(Rect::new(card.x + 14, y - 9, card.w - 28, 1), t.border);
            }
            ui.c.text(Font::Body, card.x + 16, y, name, t.dim);
            ui.c.text_fit(Font::Body, card.x + 180, y, value, t.text, card.w - 196);
        }
        card.bottom() + 16
    }

    fn desktop(&self, ui: &mut Ui) {
        let (t, x) = (ui.t, SIDE + 24);
        ui.c.text(Font::Title, x, 20, "Desktop", t.text);
        let card = Rect::new(x, 60, ui.w - x - 24, SWITCHES.len() as i32 * 44 + 8);
        ui.card(card);
        for (i, (name, label, default)) in SWITCHES.iter().enumerate() {
            let y = card.y + 18 + i as i32 * 44;
            ui.c.text(Font::Body, card.x + 16, y, label, t.text);
            ui.switch(card.right() - 56, y - 2, prefs::on(name, *default), SWITCH + i as u32);
        }
        ui.small_button(x, card.bottom() + 18, "rotate-ccw-16", "Reset all settings", RESET);
        ui.label(x, card.bottom() + 60, "Settings are saved in the file /settings.txt on the hard disk.");
    }

    fn storage(&self, ui: &mut Ui, sys: &Sys) {
        let (t, x) = (ui.t, SIDE + 24);
        let files = sys.shell.fs().files();
        let count = files.iter().filter(|f| !f.is_dir).count();
        let trash = sys.shell.fs().size_of(fs::TRASH);
        let mut rows = Vec::from([
            ("Files", format!("{count} in {} folders", files.len() - count)),
            ("Size of all files", size_text(sys.shell.fs().total_bytes())),
            ("In the trash", size_text(trash)),
        ]);
        let usage = storage::usage();
        match &usage {
            Some(u) => rows.extend([
                ("Used on the disk", format!("{} of {}", size_text(u.used as usize), size_text(u.total as usize))),
                ("Saves since the start", format!("{}, {} written", u.saves, size_text(u.written as usize))),
            ]),
            None => rows.push(("Hard disk", String::from("none: files are lost when you switch off"))),
        }
        let mut y = self.facts(ui, 20, "Storage", &rows);
        if let Some(u) = usage {
            // The disk from the first to the last sector.
            ui.c.text(Font::Body, x, y, "The hard disk from start to end", t.dim);
            let bar = Rect::new(x, y + 26, ui.w - x - 24, 26);
            ui.c.round(bar, 6, t.card, 255);
            let at = |sector: u64| bar.x + (sector * bar.w as u64 / u.sectors.max(1)) as i32;
            for (first, sectors) in u.areas {
                let end = at(first as u64 + sectors as u64);
                ui.c.fill(Rect::new(at(first as u64), bar.y, (end - at(first as u64)).max(1), bar.h), t.accent);
            }
            let swap = at(u.total / 512);
            ui.c.fill(Rect::new(swap, bar.y, bar.right() - swap, bar.h), theme::PINK);
            ui.c.outline(bar, 6, t.border, 255);
            y += 62;
            for (color, name) in [(t.accent, "Files"), (theme::PINK, "Swap for programs"), (t.card, "Free")].into_iter().scan(x, |x, (c, n)| {
                let here = *x;
                *x += 40 + Font::Small.width(n);
                Some((c, (here, n)))
            }) {
                ui.c.round(Rect::new(name.0, y + 2, 12, 12), 3, color, 255);
                ui.c.outline(Rect::new(name.0, y + 2, 12, 12), 3, t.border, 255);
                ui.label(name.0 + 18, y, name.1);
            }
            y += 28;
        }
        if trash > 0 {
            ui.small_button(x, y, "trash-2-16", "Empty the trash", EMPTY);
        }
    }

    fn internet(&self, ui: &mut Ui) {
        use crate::virtio::net::{BYTES_IN, BYTES_OUT};
        use core::sync::atomic::Ordering::Relaxed;
        let (t, x) = (ui.t, SIDE + 24);
        let i = net::info();
        let or = |s: String| if s.is_empty() { String::from("none yet") } else { s };
        let state = if !net::present() { "no network card" } else if net::online() { "connected" } else if net::enabled() { "waiting for an address" } else { "switched off" };
        let y = self.facts(ui, 20, "Internet", &[
            ("State", String::from(state)),
            ("My address", or(i.address)),
            ("Router", or(i.router)),
            ("Card number (MAC)", or(i.mac)),
            ("Received", size_text(BYTES_IN.load(Relaxed) as usize)),
            ("Sent", size_text(BYTES_OUT.load(Relaxed) as usize)),
            ("Pages loaded", format!("{}, {} of them encrypted", net::LOADED.load(Relaxed), net::SECURED.load(Relaxed))),
        ]);
        if net::present() {
            ui.c.text(Font::Body, x, y + 4, "Internet access", t.text);
            ui.switch(x + 180, y + 2, net::enabled(), NET);
        }
        ui.c.text(Font::Body, x, y + 50, "Search with", t.text);
        ui.choices(x + 180, y + 45, &["Wikipedia", "DuckDuckGo"], prefs::get("search", 0), SEARCH);
    }
}

impl App for Settings {
    fn title(&self) -> String {
        String::from("Settings")
    }

    fn draw(&mut self, ui: &mut Ui, sys: &mut Sys) {
        let t = ui.t;
        if self.thumbs.len() != wallpaper::count() {
            *self = Settings { tab: self.tab, ..Settings::new() };
        }
        ui.c.fill(Rect::new(0, 0, SIDE, ui.h), t.title);
        ui.c.fill(Rect::new(SIDE - 1, 0, 1, ui.h), t.border);
        for (i, (icon, label)) in TABS.into_iter().enumerate() {
            let r = Rect::new(10, 14 + i as i32 * 38, SIDE - 20, 34);
            ui.row(r, self.tab == i as u32, TAB + i as u32);
            ui.c.icon(icon, r.x + 12, r.y + 9, t.text);
            ui.c.text(Font::Body, r.x + 38, r.y + 8, label, t.text);
        }
        let s = sys.stats;
        match self.tab {
            0 => self.appearance(ui, sys),
            1 => self.desktop(ui),
            2 => {
                self.facts(ui, 20, "Display", &[
                    ("Resolution", format!("{} × {}", s.screen.0, s.screen.1)),
                    ("Graphics driver", String::from(s.driver)),
                    ("Pointer driver", String::from(if crate::virtio::input::present() { "virtio-tablet" } else { "PS/2 mouse" })),
                    ("Time per frame", format!("{}.{} ms", s.frame_us / 1000, s.frame_us % 1000 / 100)),
                    ("Frames drawn", format!("{}", s.frames)),
                ]);
            }
            3 => self.internet(ui),
            4 => self.storage(ui, sys),
            _ => {
                let i = sys.info;
                self.facts(ui, 20, "About BootScope", &[
                    ("Version", String::from(crate::OS_VERSION)),
                    ("Made by", String::from("Minahil Mannan")),
                    ("Written in", String::from("Rust, without a standard library")),
                    ("Processor mode", String::from("x86_64, 64-bit")),
                    ("Kernel size", size_text(i.kernel_len as usize)),
                    ("Memory", format!("{} MB", i.memory_totals().usable / 1048576)),
                    ("Hard disk", storage::info().map_or(String::from("none"), |(_, n)| format!("{} MB", n / 1048576))),
                    ("Network card", String::from(if net::present() { "virtio-net" } else { "none" })),
                ]);
                ui.label(SIDE + 24, ui.h - 60, "Fonts: Inter and JetBrains Mono (OFL). Icons: Lucide (ISC).");
                ui.label(SIDE + 24, ui.h - 40, "Network protocols: smoltcp. Encryption: rustls, RustCrypto.");
            }
        }
    }

    fn click(&mut self, id: u32, _pos: (i32, i32), _double: bool, sys: &mut Sys) {
        match id {
            RESET => return sys.ask(Request::Dialog(Dialog::confirm(RESET, "Reset all settings?",
                "Colours, wallpaper, clock and the best scores in Snake go back to how they were at the start. Your files stay.", "Reset"))),
            EMPTY => return sys.ask(Request::Dialog(Dialog::confirm(EMPTY, "Empty the trash?", "The files in it are deleted for good.", "Delete"))),
            SEARCH.. => prefs::set("search", (id - SEARCH) as usize),
            NET => {
                net::enable(!net::enabled());
                prefs::set("internet", net::enabled() as usize);
            }
            SWITCH.. => {
                let (name, _, default) = SWITCHES[(id - SWITCH) as usize];
                prefs::set(name, !prefs::on(name, default) as usize);
            }
            DARK | LIGHT => theme::set_dark(id == DARK),
            PAPER.. => return sys.ask(Request::Wallpaper((id - PAPER) as usize)),
            ACCENT.. => theme::set_accent((id - ACCENT) as usize),
            _ => return self.tab = id - TAB,
        }
        sys.ask(Request::ThemeChanged);
    }

    fn answer(&mut self, tag: u32, _value: String, sys: &mut Sys) {
        if tag == RESET {
            prefs::reset();
            theme::set_dark(true);
            theme::set_accent(0);
            net::enable(true);
            sys.ask(Request::Wallpaper(0));
            sys.ask(Request::ThemeChanged);
        } else {
            let _ = sys.shell.change_files(|fs| fs.empty_trash());
        }
    }

    fn tick(&mut self, now: u64, _sys: &mut Sys) -> bool {
        matches!(self.tab, 2..=4) && now % 50 < 5
    }
}

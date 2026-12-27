//! Terminal: a window onto the shell.

use crate::console::Color;
use crate::desktop::ui::Ui;
use crate::desktop::{App, Sys};
use crate::gfx::{Font, Rect};
use crate::keyboard::Key;
use crate::shell::Kernel;
use crate::terminal::Ink;
use crate::theme;
use crate::virtio::gpu::Pointer;
use alloc::string::String;

const LINE: i32 = 20;
const PAD: i32 = 14;

pub struct Terminal {
    seen: u64,
    back: usize, // lines scrolled up from the bottom
}

impl Terminal {
    pub fn new() -> Self {
        Terminal { seen: 0, back: 0 }
    }
}

impl App for Terminal {
    fn title(&self) -> String {
        String::from("Terminal")
    }

    fn draw(&mut self, ui: &mut Ui, sys: &mut Sys) {
        let t = ui.t;
        let Some(grid) = &mut sys.term.grid else { return };
        let cell = Font::Mono.width("M");
        grid.cols = ((ui.w - 2 * PAD) / cell).max(20) as usize;
        let rows = ((ui.h - 2 * PAD + 8) / LINE).max(1) as usize;
        let count = grid.lines.len();
        self.back = self.back.min(count.saturating_sub(rows));
        let first = count.saturating_sub(rows + self.back);
        if t.dark {
            ui.c.fill(Rect::new(0, 0, ui.w, ui.h), 0x0f1118);
        }
        ui.hit_as(Rect::new(0, 0, ui.w, ui.h), 0, Pointer::Text);
        let mut y = PAD - 4;
        for line in grid.lines.iter().skip(first).take(rows) {
            if line.header {
                ui.c.round(Rect::new(PAD - 6, y, ui.w - 2 * PAD + 12, LINE), 5, t.accent, 38);
            }
            let mut x = PAD;
            for &(ch, ink) in line.cells.iter() {
                let color = match ink {
                    Ink::Text => t.text,
                    Ink::Dim => t.dim,
                    Ink::Accent => if t.dark { 0x7cb7ff } else { 0x1d5fd1 },
                    Ink::Good => if t.dark { theme::GREEN } else { 0x12804f },
                    Ink::Warn => if t.dark { theme::ORANGE } else { 0xa86400 },
                    Ink::Bad => theme::RED,
                };
                if ch != ' ' {
                    let font = if line.header { Font::MonoBold } else { Font::Mono };
                    let mut bytes = [0; 4];
                    ui.c.text(font, x, y + (LINE - font.height()) / 2, ch.encode_utf8(&mut bytes), color);
                }
                x += cell;
            }
            y += LINE;
        }
        if self.back == 0 && grid.cursor {
            let x = PAD + grid.lines.back().map_or(0, |l| l.cells.len()) as i32 * cell;
            ui.c.round(Rect::new(x, y - LINE + 2, 2, LINE - 4), 1, t.accent, 255);
        }
        let content = count as i32 * LINE;
        ui.scrollbar(Rect::new(0, 0, ui.w, ui.h), content - ui.h - self.back as i32 * LINE, content);
        self.seen = grid.version;
    }

    fn key(&mut self, key: &Key, sys: &mut Sys) -> bool {
        self.back = match key {
            Key::PageUp => self.back + 10,
            Key::PageDown => self.back.saturating_sub(10),
            _ => 0,
        };
        let key = match key {
            Key::Char(c) => Key::Char(*c),
            Key::Enter => Key::Enter,
            Key::Backspace => Key::Backspace,
            Key::Up => Key::Up,
            Key::Down => Key::Down,
            Key::Ctrl('l') => {
                sys.term.clear();
                sys.term.set_color(Color::TEXT);
                sys.shell.prompt(sys.term);
                return true;
            }
            _ => return true,
        };
        let mut k = Kernel { console: sys.term, info: sys.info, scheduler: sys.scheduler };
        sys.shell.handle_key(key, &mut k);
        true
    }

    fn wheel(&mut self, steps: i32, _sys: &mut Sys) -> bool {
        self.back = (self.back as i32 + steps * 3).max(0) as usize;
        true
    }

    fn tick(&mut self, _now: u64, sys: &mut Sys) -> bool {
        sys.term.grid.as_ref().is_some_and(|g| g.version != self.seen)
    }
}

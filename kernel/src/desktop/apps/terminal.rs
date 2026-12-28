//! Terminal: a window onto the shell.

use crate::clipboard;
use crate::console::Color;
use crate::desktop::overlay::{item, line};
use crate::desktop::ui::Ui;
use crate::desktop::{App, Request, Sys};
use crate::gfx::{Font, Rect};
use crate::keyboard::Key;
use crate::shell::Kernel;
use crate::terminal::{Grid, Ink};
use crate::theme;
use crate::virtio::gpu::Pointer;
use alloc::string::String;
use alloc::vec;

const LINE: i32 = 20;
const PAD: i32 = 14;

const COPY: u32 = 1;
const PASTE: u32 = 2;
const CLEAR: u32 = 3;
const ALL: u32 = 4;
const SAVE: u32 = 5;
const HELP: u32 = 6;

pub struct Terminal {
    seen: u64,
    back: usize, // lines scrolled up from the bottom
    first: usize, // number of the first visible line
    /// Selected text: (line, column) of both ends. Lines are counted from the
    /// very first one, so the place stays right when old lines disappear.
    selection: Option<((usize, usize), (usize, usize))>,
}

impl Terminal {
    pub fn new() -> Self {
        Terminal { seen: 0, back: 0, first: 0, selection: None }
    }

    fn cell_at(&self, grid: &Grid, (x, y): (i32, i32)) -> (usize, usize) {
        let row = (self.first as i32 + (y - PAD + 4).div_euclid(LINE)).clamp(0, grid.lines.len() as i32 - 1) as usize;
        let cell = Font::Mono.width("M");
        (grid.dropped + row, ((x - PAD + cell / 2).max(0) / cell) as usize)
    }

    fn selected(&self, grid: &Grid) -> String {
        let Some((a, b)) = self.selection.map(|(a, b)| (a.min(b), a.max(b))) else { return String::new() };
        let mut out = String::new();
        for (i, l) in grid.lines.iter().enumerate().map(|(i, l)| (i + grid.dropped, l)).filter(|(i, _)| (a.0..=b.0).contains(i)) {
            if i > a.0 && !l.wrapped {
                out.push('\n');
            }
            let from = if i == a.0 { a.1 } else { 0 };
            let to = if i == b.0 { b.1 } else { usize::MAX };
            out.extend(l.cells.iter().take(to).skip(from).map(|c| c.0));
        }
        out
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
        self.first = count.saturating_sub(rows + self.back);
        if t.dark {
            ui.c.fill(Rect::new(0, 0, ui.w, ui.h), 0x0f1118);
        }
        ui.hit_as(Rect::new(0, 0, ui.w, ui.h), 0, Pointer::Text);
        let selection = self.selection.map(|(a, b)| (a.min(b), a.max(b)));
        let mut y = PAD - 4;
        for (n, line) in grid.lines.iter().enumerate().skip(self.first).take(rows) {
            if line.header {
                ui.c.round(Rect::new(PAD - 6, y, ui.w - 2 * PAD + 12, LINE), 5, t.accent, 38);
            }
            let n = n + grid.dropped;
            if let Some((a, b)) = selection.filter(|(a, b)| (a.0..=b.0).contains(&n)) {
                let from = if n == a.0 { a.1.min(line.cells.len()) } else { 0 } as i32;
                let to = if n == b.0 { b.1.min(line.cells.len()) } else { line.cells.len().max(1) } as i32;
                ui.c.fill_alpha(Rect::new(PAD + from * cell, y, (to - from) * cell, LINE), t.accent, 110);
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
            // The cursor can stand inside the line, even on the wrapped part.
            let (mut rest, mut up) = (grid.caret_back, 0);
            let mut col = 0;
            for l in grid.lines.iter().rev() {
                col = l.cells.len().saturating_sub(rest);
                if rest <= l.cells.len() || !l.wrapped {
                    break;
                }
                rest -= l.cells.len();
                up += 1;
            }
            ui.c.round(Rect::new(PAD + col as i32 * cell, y - (up + 1) * LINE + 2, 2, LINE - 4), 1, t.accent, 255);
        }
        let content = count as i32 * LINE;
        ui.scrollbar(Rect::new(0, 0, ui.w, ui.h), content - ui.h - self.back as i32 * LINE, content);
        self.seen = grid.version;
    }

    fn click(&mut self, _id: u32, pos: (i32, i32), double: bool, sys: &mut Sys) {
        let Some(grid) = &sys.term.grid else { return };
        let at = self.cell_at(grid, pos);
        self.selection = None;
        if double {
            // The word under the pointer.
            if let Some(l) = grid.lines.get(at.0 - grid.dropped) {
                let blank = |i: usize| l.cells.get(i).is_none_or(|c| c.0 == ' ');
                let (mut a, mut b) = (at.1, at.1);
                while a > 0 && !blank(a - 1) {
                    a -= 1;
                }
                while !blank(b) {
                    b += 1;
                }
                self.selection = Some(((at.0, a), (at.0, b)));
            }
        }
    }

    fn drag(&mut self, _id: u32, pos: (i32, i32), sys: &mut Sys) -> bool {
        let Some(grid) = &sys.term.grid else { return false };
        let at = self.cell_at(grid, pos);
        self.selection = Some((self.selection.map_or(at, |s| s.0), at));
        true
    }

    fn context(&mut self, _id: Option<u32>, _pos: (i32, i32), sys: &mut Sys) {
        sys.ask(Request::Menu(vec![
            item("copy-16", "Copy", "Ctrl+C", COPY, self.selection.is_some()),
            item("clipboard-paste-16", "Paste", "Ctrl+V", PASTE, clipboard::text().is_some()), item("list-16", "Select all", "", ALL, true), line(),
            item("save-16", "Save everything as a file", "", SAVE, true), item("eraser-16", "Clear", "Ctrl+L", CLEAR, true),
            item("info-16", "List of commands", "", HELP, true),
        ], None));
    }

    fn menu(&mut self, id: u32, sys: &mut Sys) {
        match id {
            COPY | ALL | SAVE => {
                let Some(grid) = &sys.term.grid else { return };
                if id != COPY {
                    self.selection = Some(((0, 0), (usize::MAX, usize::MAX)));
                }
                let text = self.selected(grid);
                if id == COPY {
                    clipboard::set_text(&text);
                    self.selection = None;
                } else if id == SAVE {
                    self.selection = None;
                    let path = sys.shell.fs().free_path("/Documents", "terminal.txt");
                    let saved = sys.shell.change_files(|fs| {
                        fs.ensure_home();
                        fs.write(&path, &text, false)
                    });
                    if saved.is_ok() {
                        sys.ask(Request::Toast("check-20", theme::GREEN, String::from("Saved"), path));
                    }
                }
            }
            PASTE => {
                self.key(&Key::Ctrl('v'), sys);
            }
            HELP => sys.ask(Request::Command(String::from("help"))),
            _ => {
                self.key(&Key::Ctrl('l'), sys);
            }
        }
    }

    fn key(&mut self, key: &Key, sys: &mut Sys) -> bool {
        self.back = match key {
            Key::PageUp => self.back + 10,
            Key::PageDown => self.back.saturating_sub(10),
            _ => 0,
        };
        match key {
            Key::PageUp | Key::PageDown => return true,
            // Ctrl+C copies if text is selected; otherwise it stops a command.
            Key::Ctrl('c') if self.selection.is_some() => {
                self.menu(COPY, sys);
                return true;
            }
            Key::Ctrl('l') => {
                sys.term.clear();
                sys.term.set_color(Color::TEXT);
                sys.shell.prompt(sys.term);
                return true;
            }
            _ => {}
        }
        self.selection = None;
        let mut k = Kernel { console: sys.term, info: sys.info, scheduler: sys.scheduler };
        sys.shell.handle_key(*key, &mut k);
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

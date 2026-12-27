//! Editor: write and save text files.

use crate::desktop::ui::Ui;
use crate::desktop::{App, Request, Sys};
use crate::gfx::{Font, Rect};
use crate::keyboard::Key;
use crate::theme;
use crate::virtio::gpu::Pointer;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const SAVE: u32 = 1;
const NEW: u32 = 2;
const NAME: u32 = 3;
const TEXT: u32 = 4;
const LINE: i32 = 21;
const LEFT: i32 = 52;
const TOP: i32 = 62;

pub struct Editor {
    path: String,
    text: Vec<u8>, // ASCII, like our keyboard
    cursor: usize,
    first: usize, // first visible line
    cols: usize,
    changed: bool,
    naming: bool, // typing goes into the file name
    follow: bool, // scroll so that the cursor is visible
}

impl Editor {
    pub fn new() -> Self {
        Editor { path: String::from("/untitled.txt"), text: Vec::new(), cursor: 0, first: 0, cols: 60, changed: false, naming: false, follow: true }
    }

    /// Start and end of every line on the screen (long lines are wrapped).
    fn lines(&self) -> Vec<(usize, usize, bool)> {
        let mut out = Vec::new();
        let mut start = 0;
        for line in self.text.split(|&b| b == b'\n') {
            let mut at = 0;
            loop {
                let mut end = (at + self.cols).min(line.len());
                if end < line.len() {
                    // Break after the last space that fits, if there is one.
                    end = line[at..end].iter().rposition(|&b| b == b' ').map_or(end, |i| at + i + 1);
                }
                out.push((start + at, start + end, at == 0));
                if end == line.len() {
                    break;
                }
                at = end;
            }
            start += line.len() + 1;
        }
        out
    }

    fn cursor_line(&self, lines: &[(usize, usize, bool)]) -> usize {
        lines.iter().rposition(|l| l.0 <= self.cursor).unwrap_or(0)
    }

    fn save(&mut self, sys: &mut Sys) {
        let text = String::from_utf8_lossy(&self.text).into_owned();
        let toast = match sys.shell.change_files(|fs| fs.write(&self.path, &text, false)) {
            Ok(()) => {
                self.changed = false;
                Request::Toast("check-20", theme::GREEN, String::from("Saved"), format!("{} is on the disk.", self.path))
            }
            Err(e) => Request::Toast("info-20", theme::ORANGE, String::from("Could not save"), format!("{e}")),
        };
        sys.ask(toast);
    }

    fn move_line(&mut self, by: i32) {
        let lines = self.lines();
        let row = self.cursor_line(&lines);
        let col = self.cursor - lines[row].0;
        let target = lines[(row as i32 + by).clamp(0, lines.len() as i32 - 1) as usize];
        self.cursor = (target.0 + col).min(target.1);
    }
}

impl App for Editor {
    fn title(&self) -> String {
        format!("{}{}", self.path.trim_start_matches('/'), if self.changed { " (not saved)" } else { "" })
    }

    fn draw(&mut self, ui: &mut Ui, _sys: &mut Sys) {
        let t = ui.t;
        ui.c.fill(Rect::new(0, 0, ui.w, 50), t.title);
        ui.c.fill(Rect::new(0, 50, ui.w, 1), t.border);
        let field = Rect::new(14, 10, (ui.w - 210).min(320), 30);
        ui.c.round(field, 7, t.window, 255);
        ui.c.outline(field, 7, if self.naming { t.accent } else { t.border }, 255);
        let end = ui.c.text_fit(Font::Body, field.x + 12, field.y + 6, &self.path, t.text, field.w - 24);
        if self.naming {
            ui.c.fill(Rect::new(end + 1, field.y + 7, 2, 16), t.accent);
        }
        ui.hit_as(field, NAME, Pointer::Text);
        ui.small_button(ui.w - 174, 10, "plus-16", "New", NEW);
        ui.primary(Rect::new(ui.w - 90, 10, 76, 30), "Save", SAVE);

        let cell = Font::Mono.width("M");
        self.cols = ((ui.w - LEFT - 22) / cell).max(10) as usize;
        let rows = ((ui.h - TOP - 34) / LINE).max(1) as usize;
        let lines = self.lines();
        let row = self.cursor_line(&lines);
        if core::mem::take(&mut self.follow) {
            self.first = self.first.clamp((row + 1).saturating_sub(rows), row);
        }
        self.first = self.first.min(lines.len().saturating_sub(1));
        ui.hit_as(Rect::new(0, 51, ui.w, ui.h - 51 - 28), TEXT, Pointer::Text);
        let mut number = lines[..self.first].iter().filter(|l| l.2).count();
        for (i, &(start, end, new)) in lines.iter().enumerate().skip(self.first).take(rows) {
            let y = TOP + (i - self.first) as i32 * LINE;
            if new {
                number += 1;
                let n = format!("{number}");
                ui.label(LEFT - 14 - Font::Small.width(&n), y + 2, &n);
            }
            if i == row && !self.naming {
                ui.c.fill_alpha(Rect::new(LEFT - 6, y - 2, ui.w - LEFT, LINE), t.accent, 22);
                ui.c.fill(Rect::new(LEFT + (self.cursor - start) as i32 * cell, y - 1, 2, LINE - 3), t.accent);
            }
            // Letter by letter, so columns line up exactly.
            for (n, b) in self.text[start..end].iter().enumerate().filter(|(_, b)| **b != b' ') {
                let b = [*b];
                ui.c.text(Font::Mono, LEFT + n as i32 * cell, y, core::str::from_utf8(&b).unwrap_or("?"), t.text);
            }
        }
        ui.scrollbar(Rect::new(0, 51, ui.w, ui.h - 80), self.first as i32 * LINE, lines.len() as i32 * LINE);
        ui.c.fill(Rect::new(0, ui.h - 28, ui.w, 28), t.title);
        let words = self.text.split(|b| b.is_ascii_whitespace()).filter(|w| !w.is_empty()).count();
        ui.label(14, ui.h - 21, &format!("{words} words, {} characters", self.text.len()));
        ui.label(ui.w - 104, ui.h - 21, "Ctrl+S saves");
    }

    fn click(&mut self, id: u32, (x, y): (i32, i32), _double: bool, sys: &mut Sys) {
        self.naming = id == NAME;
        match id {
            SAVE => self.save(sys),
            NEW => {
                // Never throw away typed text: save it first.
                if self.changed && !self.text.is_empty() {
                    self.save(sys);
                }
                *self = Editor::new();
                for n in 1..100 {
                    self.path = format!("/note-{n}.txt");
                    if sys.shell.fs().read(&self.path).is_err() {
                        break;
                    }
                }
            }
            TEXT => {
                let lines = self.lines();
                let row = (self.first + ((y - TOP).max(0) / LINE) as usize).min(lines.len() - 1);
                let col = ((x - LEFT + 4).max(0) / Font::Mono.width("M")) as usize;
                self.cursor = (lines[row].0 + col).min(lines[row].1);
            }
            _ => {}
        }
    }

    fn key(&mut self, key: &Key, sys: &mut Sys) -> bool {
        if let Key::Ctrl('s') = key {
            self.naming = false;
            self.save(sys);
            return true;
        }
        if self.naming {
            match key {
                Key::Char(c) if self.path.len() < 60 && *c != ' ' => self.path.push(*c),
                Key::Backspace if self.path.len() > 1 => {
                    self.path.pop();
                }
                Key::Enter | Key::Escape | Key::Tab => self.naming = false,
                _ => return false,
            }
            self.changed = true;
            return true;
        }
        self.follow = true;
        let n = self.text.len();
        match key {
            Key::Char(c) if c.is_ascii() => {
                self.text.insert(self.cursor, *c as u8);
                self.cursor += 1;
                self.changed = true;
            }
            Key::Enter => {
                self.text.insert(self.cursor, b'\n');
                self.cursor += 1;
                self.changed = true;
            }
            Key::Tab => {
                for _ in 0..4 {
                    self.text.insert(self.cursor, b' ');
                }
                self.cursor += 4;
                self.changed = true;
            }
            Key::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                self.text.remove(self.cursor);
                self.changed = true;
            }
            Key::Delete if self.cursor < n => {
                self.text.remove(self.cursor);
                self.changed = true;
            }
            Key::Left => self.cursor = self.cursor.saturating_sub(1),
            Key::Right => self.cursor = (self.cursor + 1).min(n),
            Key::Up => self.move_line(-1),
            Key::Down => self.move_line(1),
            Key::PageUp => self.move_line(-12),
            Key::PageDown => self.move_line(12),
            Key::Home | Key::End => {
                let lines = self.lines();
                let l = lines[self.cursor_line(&lines)];
                self.cursor = if matches!(key, Key::Home) { l.0 } else { l.1 };
            }
            _ => return false,
        }
        true
    }

    fn wheel(&mut self, steps: i32, _sys: &mut Sys) -> bool {
        self.first = (self.first as i32 - steps * 3).max(0) as usize;
        true
    }

    fn open_file(&mut self, path: &str, sys: &mut Sys) {
        if self.changed && !self.text.is_empty() {
            self.save(sys);
        }
        let text = sys.shell.fs().read(path).unwrap_or("").as_bytes().to_vec();
        *self = Editor { path: String::from(path), text, ..Editor::new() };
    }
}

//! Files: browse folders, create, open and delete.

use crate::desktop::ui::Ui;
use crate::desktop::{App, Request, Sys};
use crate::fs::FsError;
use crate::gfx::{Font, Rect};
use crate::keyboard::Key;
use crate::theme;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const UP: u32 = 1;
const NEW_FILE: u32 = 2;
const NEW_FOLDER: u32 = 3;
const DELETE: u32 = 4;
const OPEN: u32 = 5;
const ROW: u32 = 100;
const ROW_H: i32 = 34;

pub struct Files {
    dir: String,
    selected: Option<String>,
    rows: Vec<(String, bool)>, // path, is it a folder?
    scroll: i32,
}

impl Files {
    pub fn new() -> Self {
        Files { dir: String::from("/"), selected: None, rows: Vec::new(), scroll: 0 }
    }

    fn enter(&mut self, dir: String) {
        self.dir = dir;
        self.selected = None;
        self.scroll = 0;
    }

    fn go_up(&mut self) {
        let end = self.dir.rfind('/').unwrap_or(0).max(1);
        let parent = String::from(&self.dir[..end]);
        self.enter(parent);
    }

    fn open(&mut self, sys: &mut Sys) {
        let Some(path) = self.selected.clone() else { return };
        if self.rows.iter().any(|r| r.0 == path && r.1) {
            self.enter(path);
        } else {
            sys.ask(Request::OpenFile(path));
        }
    }

    /// Create "name-1", "name-2", ... whichever is free.
    fn create(&mut self, folder: bool, sys: &mut Sys) {
        for n in 1..100 {
            let base = if self.dir == "/" { "" } else { &self.dir };
            let path = if folder { format!("{base}/folder-{n}") } else { format!("{base}/note-{n}.txt") };
            match sys.shell.change_files(|fs| if folder { fs.mkdir(&path) } else { fs.create(&path) }) {
                Ok(()) => {
                    self.selected = Some(path);
                    return;
                }
                Err(FsError::AlreadyExists) => continue,
                Err(e) => return complain(sys, e),
            }
        }
    }

    fn delete(&mut self, sys: &mut Sys) {
        if let Some(path) = self.selected.take() {
            if let Err(e) = sys.shell.change_files(|fs| fs.remove(&path)) {
                complain(sys, e);
            }
        }
    }
}

fn complain(sys: &mut Sys, e: FsError) {
    sys.ask(Request::Toast("info-20", theme::ORANGE, String::from("That did not work"), format!("{e}")));
}

impl App for Files {
    fn title(&self) -> String {
        String::from("Files")
    }

    fn draw(&mut self, ui: &mut Ui, sys: &mut Sys) {
        let t = ui.t;
        let fs = sys.shell.fs();
        let Ok(entries) = fs.list(&self.dir) else {
            return self.enter(String::from("/")); // the folder was deleted meanwhile
        };
        self.rows = entries.iter().map(|f| (f.path.clone(), f.is_dir)).collect();
        if self.selected.as_ref().is_some_and(|s| !self.rows.iter().any(|r| &r.0 == s)) {
            self.selected = None;
        }

        // Toolbar
        let mut x = ui.small_button(14, 12, "arrow-up-16", "", UP);
        ui.c.text_fit(Font::Bold, x + 4, 18, if self.dir == "/" { "All files" } else { &self.dir }, t.text, 180);
        x = ui.w - 238;
        x = ui.small_button(x, 12, "plus-16", "File", NEW_FILE);
        x = ui.small_button(x, 12, "plus-16", "Folder", NEW_FOLDER);
        ui.small_button(x, 12, "trash-2-16", "", DELETE);
        ui.c.fill(Rect::new(0, 54, ui.w, 1), t.border);

        // List
        let split = ui.w * 52 / 100;
        let list = Rect::new(8, 62, split - 16, ui.h - 62 - 34);
        self.scroll = self.scroll.clamp(0, (self.rows.len() as i32 * ROW_H - list.h).max(0));
        ui.begin_view(list);
        for (i, f) in entries.iter().enumerate() {
            let r = Rect::new(list.x, list.y + i as i32 * ROW_H - self.scroll, list.w - 8, ROW_H - 2);
            ui.row(r, self.selected.as_ref() == Some(&f.path), ROW + i as u32);
            let (icon, color) = if f.is_dir { ("folder-20", theme::BLUE) } else { ("file-text-20", t.dim) };
            ui.c.icon(icon, r.x + 10, r.y + 6, color);
            ui.c.text_fit(Font::Body, r.x + 40, r.y + 7, f.name(), t.text, r.w - 130);
            let size = if f.is_dir { String::from("folder") } else { format!("{} B", f.data.len()) };
            ui.label(r.right() - Font::Small.width(&size) - 12, r.y + 9, &size);
        }
        ui.scrollbar(list, self.scroll, self.rows.len() as i32 * ROW_H);
        ui.end_view();
        if entries.is_empty() {
            ui.c.text_center(Font::Body, list, "This folder is empty", t.dim);
        }

        // Preview
        ui.c.fill(Rect::new(split, 55, 1, ui.h - 55), t.border);
        let (px, pw) = (split + 18, ui.w - split - 36);
        match self.selected.as_ref().and_then(|s| entries.iter().find(|f| &f.path == s)) {
            Some(f) => {
                ui.c.icon(if f.is_dir { "folder-20" } else { "file-text-20" }, px, 74, t.accent);
                ui.c.text_fit(Font::Bold, px + 30, 75, f.name(), t.text, pw - 30);
                let view = Rect::new(px, 108, pw, ui.h - 108 - 58);
                if f.is_dir {
                    ui.c.paragraph(Font::Body, px, 108, pw, "Double-click to look inside.", t.dim);
                } else {
                    ui.begin_view(view);
                    ui.c.paragraph(Font::Small, px, 108, pw, if f.data.is_empty() { "(empty file)" } else { &f.data }, t.dim);
                    ui.end_view();
                }
                ui.primary(Rect::new(px, ui.h - 46, 100, 32), "Open", OPEN);
            }
            None => ui.c.text_center(Font::Body, Rect::new(px, 55, pw, ui.h - 90), "Select a file to preview it", t.dim),
        }
        let place = if crate::storage::present() { "saved on the hard disk" } else { "in memory only" };
        ui.label(18, ui.h - 24, &format!("{} items, {place}", entries.len()));
    }

    fn click(&mut self, id: u32, _pos: (i32, i32), double: bool, sys: &mut Sys) {
        match id {
            UP => self.go_up(),
            NEW_FILE => self.create(false, sys),
            NEW_FOLDER => self.create(true, sys),
            DELETE => self.delete(sys),
            OPEN => self.open(sys),
            _ => {
                self.selected = self.rows.get((id - ROW) as usize).map(|r| r.0.clone());
                if double {
                    self.open(sys);
                }
            }
        }
    }

    fn key(&mut self, key: &Key, sys: &mut Sys) -> bool {
        let at = self.selected.as_ref().and_then(|s| self.rows.iter().position(|r| &r.0 == s));
        match key {
            Key::Up => self.selected = self.rows.get(at.unwrap_or(1).saturating_sub(1)).map(|r| r.0.clone()),
            Key::Down => self.selected = self.rows.get(at.map_or(0, |i| (i + 1).min(self.rows.len() - 1))).map(|r| r.0.clone()),
            Key::Enter => self.open(sys),
            Key::Backspace => self.go_up(),
            Key::Delete => self.delete(sys),
            _ => return false,
        }
        true
    }

    fn wheel(&mut self, steps: i32, _sys: &mut Sys) -> bool {
        self.scroll -= steps * ROW_H;
        true
    }

    fn tick(&mut self, now: u64, _sys: &mut Sys) -> bool {
        now % 100 < 5 // the Terminal may have changed something
    }
}

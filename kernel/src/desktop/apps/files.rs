//! Files: browse, name, copy, move, search, preview, throw away and restore.

use crate::clipboard::{self, Clip};
use crate::desktop::overlay::{item, line, Dialog, Item};
use crate::desktop::ui::{Field, Ui};
use crate::desktop::{App, Request, Sys};
use crate::fs::{self, File, FsError, RamFs, TRASH};
use crate::gfx::{Font, Rect};
use crate::keyboard::{ctrl_held, shift_held, Key};
use crate::picture::{self, Picture};
use crate::rtc::Time;
use crate::theme;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

// Buttons
const BACK: u32 = 1;
const UP: u32 = 2;
const NEW: u32 = 3;
const VIEW: u32 = 4;
const SEARCH: u32 = 5;
const LIST: u32 = 6; // empty space in the list
const HEAD: u32 = 10; // column titles
const PLACE: u32 = 20;
const PREVIEW_OPEN: u32 = 40;
const ROW: u32 = 1000;

// Lines in the menus
const M_OPEN: u32 = 1;
const M_EDIT: u32 = 2;
const M_RENAME: u32 = 3;
const M_COPY: u32 = 4;
const M_CUT: u32 = 5;
const M_PASTE: u32 = 6;
const M_DUPLICATE: u32 = 7;
const M_TRASH: u32 = 8;
const M_DELETE: u32 = 9;
const M_RESTORE: u32 = 10;
const M_EMPTY: u32 = 11;
const M_FILE: u32 = 12;
const M_FOLDER: u32 = 13;
const M_INFO: u32 = 14;
const M_PATH: u32 = 15;
const M_WALLPAPER: u32 = 90;
const M_ALL: u32 = 16;
const M_PREVIEW: u32 = 17;
const M_HIDDEN: u32 = 18;
const M_SORT: u32 = 20;

const PLACES: [(&str, &str, &str); 5] = [
    ("house-16", "All files", "/"), ("file-text-16", "Documents", "/Documents"), ("image-16", "Pictures", "/Pictures"),
    ("download-16", "Downloads", "/Downloads"), ("trash-2-16", "Trash", TRASH),
];

const SIDE: i32 = 150;
const TOP: i32 = 54;
const HEAD_H: i32 = 28;
const ROW_H: i32 = 32;
const FOOT: i32 = 30;

pub struct Files {
    dir: String,
    back: Vec<String>,
    selected: Vec<String>,
    anchor: usize, // where a Shift selection starts
    rows: Vec<(String, bool)>, // path, is it a folder?
    list: Rect,
    scroll: i32,
    sort: usize, // 0 name, 1 size, 2 date
    down: bool,  // biggest or newest first
    search: Field,
    search_x: i32,
    searching: bool,
    preview: bool,
    hidden: bool,
    drag: Option<((i32, i32), bool)>, // pointer, moved far enough?
    start: (i32, i32),
    thumb: Option<(String, u32, Result<Picture, &'static str>, String)>, // path, date, small picture, size text
}

fn icon_for(f: &File) -> (&'static str, u32) {
    if f.is_dir {
        return ("folder-20", theme::BLUE);
    }
    match fs::extension(&f.path).as_str() {
        "png" | "jpg" | "jpeg" => ("image-20", theme::PINK),
        "htm" | "html" => ("globe-20", theme::GREEN),
        "txt" | "md" => ("file-text-20", theme::get().dim),
        _ => ("file-20", theme::get().dim),
    }
}

fn kind_of(f: &File) -> &'static str {
    if f.is_dir {
        return "Folder";
    }
    match fs::extension(&f.path).as_str() {
        "png" => "PNG picture",
        "jpg" | "jpeg" => "JPEG picture",
        "htm" | "html" => "Web page",
        _ if f.text().is_some() => "Text",
        _ => "Data",
    }
}

pub fn date_text(packed: u32) -> String {
    if packed == 0 {
        return String::from("-");
    }
    let (t, now) = (Time::unpack(packed), crate::rtc::now());
    if (t.year, t.month, t.day) == (now.year, now.month, now.day) {
        format!("Today {:02}:{:02}", t.hour, t.minute)
    } else {
        format!("{} {} {}", t.day, t.month_name(), t.year)
    }
}

fn count_text(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn complain(sys: &mut Sys, e: FsError) {
    sys.ask(Request::Toast("info-20", theme::ORANGE, String::from("That did not work"), format!("{e}")));
}

impl Files {
    pub fn new() -> Self {
        Files {
            dir: String::from("/"), back: Vec::new(), selected: Vec::new(), anchor: 0, rows: Vec::new(), list: Rect::default(), scroll: 0,
            sort: 0, down: false, search: Field::default(), search_x: 0, searching: false, preview: true, hidden: false, drag: None, start: (0, 0), thumb: None,
        }
    }

    fn enter(&mut self, dir: &str) {
        if self.dir != dir {
            self.back.push(core::mem::replace(&mut self.dir, String::from(dir)));
            if self.back.len() > 50 {
                self.back.remove(0);
            }
        }
        self.selected.clear();
        self.search = Field::default();
        self.searching = false;
        self.scroll = 0;
    }

    fn go_up(&mut self) {
        let dir = String::from(fs::parent(&self.dir));
        self.enter(&dir);
    }

    fn in_trash(&self) -> bool {
        fs::inside(&self.dir, TRASH)
    }

    /// What the list shows now, in the chosen order.
    fn entries<'a>(&self, all: &'a RamFs) -> Vec<&'a File> {
        let mut out = if self.search.text.is_empty() { all.list(&self.dir).unwrap_or_default() } else { all.search(&self.dir, &self.search.text) };
        if !self.hidden && !self.in_trash() {
            out.retain(|f| !f.name().starts_with('.'));
        }
        match self.sort {
            1 => out.sort_by_cached_key(|f| all.size_of(&f.path)),
            2 => out.sort_by_key(|f| f.modified),
            _ => {}
        }
        if self.down {
            out.reverse();
        }
        out.sort_by_key(|f| !f.is_dir); // folders stay on top
        out
    }

    fn is_selected(&self, path: &str) -> bool {
        self.selected.iter().any(|s| s == path)
    }

    fn select_row(&mut self, i: usize) {
        let Some(path) = self.rows.get(i).map(|r| r.0.clone()) else { return };
        if shift_held() && !self.selected.is_empty() {
            let (a, b) = (self.anchor.min(i), self.anchor.max(i));
            self.selected = self.rows[a.min(self.rows.len())..=b].iter().map(|r| r.0.clone()).collect();
            return;
        }
        self.anchor = i;
        if ctrl_held() {
            if self.is_selected(&path) {
                self.selected.retain(|s| *s != path);
            } else {
                self.selected.push(path);
            }
        } else {
            self.selected = vec![path];
        }
    }

    fn open(&mut self, sys: &mut Sys) {
        let Some(path) = self.selected.first().cloned() else { return };
        if sys.shell.fs().is_dir(&path) {
            self.enter(&path);
        } else if !self.in_trash() {
            sys.ask(Request::OpenFile(path));
        }
    }

    /// Do something to every path. All of it is saved to disk in one go.
    fn for_each(&mut self, sys: &mut Sys, paths: Vec<String>, mut action: impl FnMut(&mut RamFs, &str) -> Result<Option<String>, FsError>) {
        let result = sys.shell.change_files(|fs| {
            let (mut made, mut problem) = (Vec::new(), None);
            for path in &paths {
                match action(fs, path) {
                    Ok(new) => made.extend(new),
                    Err(e) => problem = Some(e),
                }
            }
            Ok((made, problem))
        });
        match result {
            Ok((made, problem)) => {
                self.selected = made;
                if let Some(e) = problem {
                    complain(sys, e);
                }
            }
            Err(e) => complain(sys, e),
        }
    }

    fn paste(&mut self, sys: &mut Sys) {
        if self.in_trash() {
            return;
        }
        let dir = self.dir.clone();
        match clipboard::get() {
            Clip::Files { paths, cut } => {
                self.for_each(sys, paths, |fs, path| {
                    let to = fs.free_path(&dir, fs::name_of(path));
                    if !cut {
                        fs.copy(path, &to)?;
                    } else if fs::parent(path) != dir {
                        fs.rename(path, &to)?;
                    } else {
                        return Ok(Some(String::from(path))); // it is already here
                    }
                    Ok(Some(to))
                });
                if cut {
                    clipboard::set(Clip::Empty);
                }
            }
            // Copied text or a copied picture becomes a new file.
            Clip::Text(text) => self.make(sys, "pasted.txt", text.into_bytes()),
            Clip::Picture { w, h, px } => self.make(sys, "picture.png", picture::encode_png(w, h, &px)),
            Clip::Empty => {}
        }
    }

    fn make(&mut self, sys: &mut Sys, name: &str, data: Vec<u8>) {
        let path = sys.shell.fs().free_path(&self.dir, name);
        match sys.shell.change_files(|fs| fs.write_bytes(&path, data)) {
            Ok(()) => self.selected = vec![path],
            Err(e) => complain(sys, e),
        }
    }

    fn move_into(&mut self, dir: &str, sys: &mut Sys) {
        let paths = core::mem::take(&mut self.selected);
        let dir = String::from(dir);
        self.for_each(sys, paths, |fs, path| {
            if dir == TRASH {
                return fs.trash(path).map(|_| None);
            }
            if fs::parent(path) != dir && path != dir {
                fs.rename(path, &fs.free_path(&dir, fs::name_of(path)))?;
            }
            Ok(None)
        });
    }

    fn menu_items(&self, all: &RamFs) -> Vec<Item> {
        let n = self.selected.len();
        let one = n == 1;
        if self.in_trash() {
            return vec![
                item("archive-restore-16", "Put back", "", M_RESTORE, n > 0),
                item("trash-2-16", "Delete for good", "", M_DELETE, n > 0), line(),
                item("list-16", "Select all", "Ctrl+A", M_ALL, true), item("info-16", "Properties", "", M_INFO, one), line(),
                item("trash-2-16", "Empty the trash", "", M_EMPTY, all.list(TRASH).is_ok_and(|l| !l.is_empty())),
            ];
        }
        if n == 0 {
            return vec![
                item("file-plus-16", "New file", "Ctrl+N", M_FILE, true), item("folder-plus-16", "New folder", "", M_FOLDER, true), line(),
                item("clipboard-paste-16", "Paste", "Ctrl+V", M_PASTE, !matches!(clipboard::get(), Clip::Empty)),
                item("list-16", "Select all", "Ctrl+A", M_ALL, true), line(),
                item("info-16", "Folder properties", "", M_INFO, true),
            ];
        }
        let text = one && all.get(&self.selected[0]).is_some_and(|f| !f.is_dir && f.text().is_some());
        vec![
            item("folder-open-16", "Open", "Enter", M_OPEN, one), item("pencil-16", "Open in Editor", "", M_EDIT, text), line(),
            item("type-16", "Rename", "F2", M_RENAME, one), item("copy-16", "Copy", "Ctrl+C", M_COPY, true),
            item("scissors-16", "Cut", "Ctrl+X", M_CUT, true), item("clipboard-paste-16", "Paste", "Ctrl+V", M_PASTE, !matches!(clipboard::get(), Clip::Empty)),
            item("layers-16", "Duplicate", "Ctrl+D", M_DUPLICATE, true), line(),
            item("trash-2-16", "Move to trash", "Del", M_TRASH, true), line(),
            item("monitor-16", "Use as wallpaper", "", M_WALLPAPER, one && fs::is_picture(&self.selected[0])),
            item("file-text-16", "Copy the path", "", M_PATH, true), item("info-16", "Properties", "", M_INFO, one),
        ]
    }

    fn properties(&self, sys: &mut Sys) {
        let all = sys.shell.fs();
        let path = self.selected.first().unwrap_or(&self.dir);
        let text = match all.get(path) {
            Some(f) if !f.is_dir => {
                let place = match f.place {
                    Some((sector, _)) if crate::storage::present() && !f.data.is_empty() => format!("sector {sector}, {} sectors", f.data.len().div_ceil(512)),
                    _ => String::from("no sectors used"),
                };
                format!("Kind: {}\nSize: {} ({} bytes)\nChanged: {}\nFolder: {}\nPlace on the disk: {place}",
                    kind_of(f), fs::size_text(f.data.len()), f.data.len(), date_text(f.modified), fs::parent(path))
            }
            _ => {
                let below = all.files().iter().filter(|f| f.path != *path && fs::inside(&f.path, path));
                let (dirs, files) = below.fold((0, 0), |(d, n), f| if f.is_dir { (d + 1, n) } else { (d, n + 1) });
                format!("Kind: Folder\nContains: {}, {}\nSize of everything: {}\nPlace: {path}",
                    count_text(files, "file"), count_text(dirs, "folder"), fs::size_text(all.size_of(path)))
            }
        };
        let name = if path == "/" { "All files" } else { fs::name_of(path) };
        let dialog = Dialog::info(name, &text);
        sys.ask(Request::Dialog(dialog));
    }

    fn draw_side(&self, ui: &mut Ui, all: &RamFs) {
        let t = ui.t;
        ui.c.fill(Rect::new(0, 0, SIDE, ui.h), t.title);
        ui.c.fill(Rect::new(SIDE - 1, 0, 1, ui.h), t.border);
        for (i, (icon, label, path)) in PLACES.iter().enumerate() {
            let r = Rect::new(8, 12 + i as i32 * 36, SIDE - 17, 32);
            ui.row(r, self.dir == *path, PLACE + i as u32);
            ui.c.icon(icon, r.x + 10, r.y + 8, if self.dir == *path { t.text } else { t.dim });
            ui.c.text(Font::Body, r.x + 34, r.y + 7, label, t.text);
            if *path == TRASH {
                let n = all.list(TRASH).map_or(0, |l| l.len());
                if n > 0 {
                    let n = format!("{n}");
                    ui.label(r.right() - Font::Small.width(&n) - 10, r.y + 9, &n);
                }
            }
        }
        let y = ui.h - 62;
        ui.c.icon("hard-drive-16", 14, y - 1, t.dim);
        let (used, total, name) = match crate::storage::usage() {
            Some(u) => (u.used as usize, u.total as usize, "Hard disk"),
            None => (all.total_bytes(), fs::MAX_TOTAL, "Memory only"),
        };
        ui.c.text(Font::Small, 36, y, name, t.text);
        ui.meter(Rect::new(14, y + 20, SIDE - 29, 6), used as u64 * 1000 / total.max(1) as u64, t.accent);
        ui.label(14, y + 32, &format!("{} of {}", fs::size_text(used), fs::size_text(total)));
    }

    fn draw_preview(&mut self, ui: &mut Ui, all: &RamFs, x: i32) {
        let t = ui.t;
        ui.c.fill(Rect::new(x, TOP + 1, 1, ui.h - TOP), t.border);
        let (px, pw) = (x + 16, ui.w - x - 32);
        let area = Rect::new(px, TOP, pw, ui.h - TOP);
        let file = match self.selected.as_slice() {
            [one] => all.get(one),
            [] => return ui.c.text_center(Font::Body, area, "Select a file", t.dim),
            many => {
                let size: usize = many.iter().map(|p| all.size_of(p)).sum();
                ui.c.text_center(Font::Bold, area, &format!("{} selected", many.len()), t.text);
                return ui.c.text_center(Font::Body, area.shift(0, 24), &fs::size_text(size), t.dim);
            }
        };
        let Some(f) = file else { return };
        let (icon, color) = icon_for(f);
        ui.c.icon(icon, px, TOP + 16, color);
        ui.c.text_fit(Font::Bold, px + 28, TOP + 17, f.name(), t.text, pw - 28);
        let view = Rect::new(px, TOP + 48, pw, ui.h - TOP - 48 - 100);
        if fs::is_picture(&f.path) {
            if self.thumb.as_ref().is_none_or(|c| c.0 != f.path || c.1 != f.modified) {
                let result = picture::decode(&f.data).map(|p| {
                    let (w, h) = p.fit(230, 230);
                    (p.describe(), p.scaled(w, h))
                });
                let text = result.as_ref().map(|r| r.0.clone()).unwrap_or_default();
                self.thumb = Some((f.path.clone(), f.modified, result.map(|r| r.1), text));
            }
            match &self.thumb {
                Some((_, _, Ok(p), text)) => {
                    let mut inner = ui.c.clipped(view);
                    inner.blit(px + ((pw - p.w as i32) / 2).max(0), view.y, &p.px, p.w as i32, p.h as i32);
                    ui.label(px, view.bottom() + 6, text);
                }
                Some((_, _, Err(e), _)) => {
                    ui.c.paragraph(Font::Small, px, view.y, pw, e, t.dim);
                }
                None => {}
            }
        } else if f.is_dir {
            let n = all.list(&f.path).map_or(0, |l| l.len());
            ui.c.text(Font::Body, px, view.y, &count_text(n, "item"), t.dim);
        } else {
            let text = match f.text() {
                Some("") => "(empty file)",
                Some(text) => &text[..text.char_indices().nth(1500).map_or(text.len(), |c| c.0)],
                None => "This file does not contain text.",
            };
            ui.begin_view(view);
            ui.c.paragraph(Font::Small, px, view.y, pw, text, t.dim);
            ui.end_view();
        }
        ui.label(px, ui.h - 74, &format!("{}, {}", kind_of(f), fs::size_text(all.size_of(&f.path))));
        if !f.origin.is_empty() {
            ui.c.text_fit(Font::Small, px, ui.h - 56, &format!("Was in {}", fs::parent(&f.origin)), t.dim, pw);
        }
        let label = if self.in_trash() { "Put back" } else { "Open" };
        ui.primary(Rect::new(px, ui.h - 40, 100, 30), label, PREVIEW_OPEN);
    }

    /// The folder under the pointer, as a place to drop files.
    fn drop_target(&self, (x, y): (i32, i32)) -> Option<String> {
        if x < SIDE {
            let i = (y - 12).div_euclid(36);
            return PLACES.get(usize::try_from(i).ok()?).map(|p| String::from(p.2));
        }
        if !self.list.has(x, y) {
            return None;
        }
        let (path, is_dir) = self.rows.get(((y - self.list.y + self.scroll) / ROW_H) as usize)?;
        (*is_dir && !self.is_selected(path)).then(|| path.clone())
    }
}

impl App for Files {
    fn title(&self) -> String {
        let name = PLACES.iter().find(|p| p.2 == self.dir).map_or(fs::name_of(&self.dir), |p| p.1);
        format!("Files: {name}")
    }

    fn draw(&mut self, ui: &mut Ui, sys: &mut Sys) {
        let t = ui.t;
        let all = sys.shell.fs();
        while !all.is_dir(&self.dir) {
            if self.dir == TRASH {
                break; // it appears when something is thrown away
            }
            self.dir = String::from(fs::parent(&self.dir)); // deleted meanwhile
        }
        self.selected.retain(|s| all.exists(s));
        let entries = self.entries(all);
        self.rows = entries.iter().map(|f| (f.path.clone(), f.is_dir)).collect();
        self.draw_side(ui, all);

        // Toolbar
        let x = SIDE + 10;
        ui.tool(Rect::new(x, 12, 30, 30), "arrow-left-16", false, !self.back.is_empty(), BACK);
        ui.tool(Rect::new(x + 32, 12, 30, 30), "arrow-up-16", false, self.dir != "/", UP);
        let find = Rect::new(ui.w - 182, 12, 168, 30);
        self.search_x = find.x;
        let mut right = find.x - 84;
        ui.small_button(right, 12, "list-16", "View", VIEW);
        right -= 82;
        ui.small_button(right, 12, "plus-16", "New", NEW);
        let title = if self.dir == "/" { "All files" } else if self.dir == TRASH { "Trash" } else { &self.dir };
        ui.c.text_fit(Font::Bold, x + 74, 18, title, t.text, right - x - 84);
        self.search.draw(ui, find, SEARCH, self.searching, "search-16", "Search");
        ui.c.fill(Rect::new(SIDE, TOP, ui.w - SIDE, 1), t.border);

        // Column titles
        let with_preview = self.preview && ui.w >= 700;
        let split = if with_preview { ui.w - 240 } else { ui.w };
        let list = Rect::new(SIDE + 8, TOP + HEAD_H, split - SIDE - 16, ui.h - TOP - HEAD_H - FOOT);
        self.list = list;
        let (date_x, size_x) = (list.right() - 110, list.right() - 190);
        for (i, (label, hx, w)) in [("Name", list.x + 10, 90), ("Size", size_x, 70), ("Changed", date_x, 90)].into_iter().enumerate() {
            let end = ui.c.text(Font::Small, hx, TOP + 9, label, if self.sort == i { t.text } else { t.dim });
            if self.sort == i {
                ui.c.text(Font::Small, end + 4, TOP + 9, if self.down { "↓" } else { "↑" }, t.accent);
            }
            ui.hit(Rect::new(hx - 6, TOP + 2, w, HEAD_H - 4), HEAD + i as u32);
        }

        // List
        let content = entries.len() as i32 * ROW_H;
        self.scroll = self.scroll.clamp(0, (content - list.h).max(0));
        let target = self.drag.filter(|d| d.1).and_then(|d| self.drop_target(d.0));
        ui.begin_view(list);
        ui.hit_as(list, LIST, crate::virtio::gpu::Pointer::Arrow);
        for (i, f) in entries.iter().enumerate() {
            let r = Rect::new(list.x, list.y + i as i32 * ROW_H - self.scroll, list.w - 8, ROW_H - 2);
            if r.bottom() < list.y || r.y > list.bottom() {
                continue;
            }
            ui.row(r, self.is_selected(&f.path), ROW + i as u32);
            if target.as_ref() == Some(&f.path) {
                ui.c.outline(r, 7, t.accent, 255);
            }
            let (icon, color) = icon_for(f);
            let cut = clipboard::is_cut(&f.path);
            ui.c.icon_alpha(icon, r.x + 10, r.y + 5, color, if cut { 110 } else { 255 });
            let end = ui.c.text_fit(Font::Body, r.x + 38, r.y + 6, f.name(), if cut { t.dim } else { t.text }, size_x - r.x - 48);
            if !self.search.text.is_empty() {
                ui.c.text_fit(Font::Small, end + 10, r.y + 8, fs::parent(&f.path), t.dim, (size_x - end - 20).max(0));
            }
            let size = if f.is_dir { String::from("-") } else { fs::size_text(f.data.len()) };
            ui.label(size_x, r.y + 8, &size);
            ui.label(date_x, r.y + 8, &date_text(f.modified));
        }
        ui.scrollbar(list, self.scroll, content);
        ui.end_view();
        if entries.is_empty() {
            let text = if !self.search.text.is_empty() { "Nothing found" } else if self.in_trash() { "The trash is empty" } else { "This folder is empty" };
            ui.c.text_center(Font::Body, list, text, t.dim);
        }
        let status = if self.selected.is_empty() { count_text(entries.len(), "item") } else {
            format!("{} of {} selected", self.selected.len(), entries.len())
        };
        ui.label(SIDE + 18, ui.h - 22, &status);
        let hint = "Right-click for all actions";
        ui.label(list.right() - Font::Small.width(hint), ui.h - 22, hint);
        if with_preview {
            self.draw_preview(ui, all, split);
        }
        if let Some(((x, y), true)) = self.drag {
            let text = match &target {
                Some(dir) => format!("Move to {}", PLACES.iter().find(|p| p.2 == dir).map_or(fs::name_of(dir), |p| p.1)),
                None => count_text(self.selected.len(), "item"),
            };
            let r = Rect::new(x + 14, y + 8, Font::Small.width(&text) + 20, 26);
            ui.c.round(r, 7, t.accent, 235);
            ui.c.text_center(Font::Small, r, &text, t.on_accent);
        }
    }

    fn click(&mut self, id: u32, pos: (i32, i32), double: bool, sys: &mut Sys) {
        self.searching = id == SEARCH;
        match id {
            BACK => {
                if let Some(dir) = self.back.pop() {
                    self.enter(&dir);
                    self.back.pop(); // going back is not a new step
                }
            }
            UP => self.go_up(),
            NEW => sys.ask(Request::Menu(vec![item("file-plus-16", "New file", "Ctrl+N", M_FILE, !self.in_trash()),
                item("folder-plus-16", "New folder", "", M_FOLDER, !self.in_trash())], None)),
            VIEW => {
                let mark = |on: bool| if on { "check-16" } else { "" };
                sys.ask(Request::Menu(vec![
                    item(mark(self.sort == 0), "Sort by name", "", M_SORT, true), item(mark(self.sort == 1), "Sort by size", "", M_SORT + 1, true),
                    item(mark(self.sort == 2), "Sort by date", "", M_SORT + 2, true), line(),
                    item(mark(self.preview), "Show the preview", "", M_PREVIEW, true), item(mark(self.hidden), "Show hidden files", "", M_HIDDEN, true),
                ], None));
            }
            SEARCH => {
                let inner = Field::inner(Rect::new(0, 0, 168, 30), "search-16");
                self.search.click(pos.0 - self.search_x - inner.x, inner.w, shift_held());
            }
            LIST => self.selected.clear(),
            PREVIEW_OPEN if self.in_trash() => self.menu(M_RESTORE, sys),
            PREVIEW_OPEN => self.open(sys),
            HEAD..PLACE => {
                let column = (id - HEAD) as usize;
                // Big and new things first is what people usually want.
                (self.sort, self.down) = if self.sort == column { (column, !self.down) } else { (column, column > 0) };
            }
            PLACE..PREVIEW_OPEN => self.enter(PLACES[(id - PLACE) as usize].2),
            _ => {
                let i = (id - ROW) as usize;
                let already = self.rows.get(i).is_some_and(|r| self.is_selected(&r.0));
                // Keep a group together: the user may be about to drag it.
                if !already || ctrl_held() || shift_held() || double {
                    self.select_row(i);
                }
                self.start = pos;
                if double {
                    self.open(sys);
                } else if !self.selected.is_empty() {
                    self.drag = Some((pos, false));
                }
            }
        }
    }

    fn drag(&mut self, id: u32, pos: (i32, i32), _sys: &mut Sys) -> bool {
        if id < ROW {
            return false;
        }
        let Some((at, moved)) = &mut self.drag else { return false };
        *at = pos;
        *moved |= (pos.0 - self.start.0).abs() + (pos.1 - self.start.1).abs() > 8;
        *moved
    }

    fn release(&mut self, id: u32, pos: (i32, i32), sys: &mut Sys) -> bool {
        match self.drag.take() {
            Some((_, true)) => {
                if let Some(dir) = self.drop_target(pos) {
                    self.move_into(&dir, sys);
                }
                true
            }
            Some((_, false)) if !ctrl_held() && !shift_held() && self.selected.len() > 1 => {
                self.select_row((id - ROW) as usize);
                true
            }
            _ => false,
        }
    }

    fn context(&mut self, id: Option<u32>, _pos: (i32, i32), sys: &mut Sys) {
        match id {
            Some(PLACE..PREVIEW_OPEN) => self.enter(PLACES[(id.unwrap_or(PLACE) - PLACE) as usize].2),
            Some(id) if id >= ROW => {
                let i = (id - ROW) as usize;
                if self.rows.get(i).is_some_and(|r| !self.is_selected(&r.0)) {
                    self.anchor = i;
                    self.selected = vec![self.rows[i].0.clone()];
                }
            }
            _ => self.selected.clear(),
        }
        let items = self.menu_items(sys.shell.fs());
        sys.ask(Request::Menu(items, None));
    }

    fn menu(&mut self, id: u32, sys: &mut Sys) {
        let paths = self.selected.clone();
        let first = paths.first().cloned();
        match id {
            M_OPEN => self.open(sys),
            M_EDIT => {
                if let Some(path) = first {
                    sys.ask(Request::EditText(path));
                }
            }
            M_RENAME => {
                if let Some(path) = first {
                    let name = fs::name_of(&path);
                    sys.ask(Request::Dialog(Dialog::ask(M_RENAME, "Rename", "", name, "Rename")));
                }
            }
            M_COPY | M_CUT if !paths.is_empty() => clipboard::set(Clip::Files { paths, cut: id == M_CUT }),
            M_PASTE => self.paste(sys),
            M_DUPLICATE => self.for_each(sys, paths, |fs, path| {
                let to = fs.free_path(fs::parent(path), fs::name_of(path));
                fs.copy(path, &to).map(|_| Some(to))
            }),
            M_TRASH if self.in_trash() => self.menu(M_DELETE, sys),
            M_TRASH => self.for_each(sys, paths, |fs, path| fs.trash(path).map(|_| None)),
            M_RESTORE => self.for_each(sys, paths, |fs, path| fs.restore(path).map(|_| None)),
            M_DELETE if !paths.is_empty() => {
                let what = if let [one] = paths.as_slice() { format!("\"{}\"", fs::name_of(one)) } else { count_text(paths.len(), "item") };
                sys.ask(Request::Dialog(Dialog::confirm(M_DELETE, "Delete for good?", &format!("{what} cannot be brought back after this."), "Delete")));
            }
            M_EMPTY => sys.ask(Request::Dialog(Dialog::confirm(M_EMPTY, "Empty the trash?", "Everything in it will be deleted for good.", "Empty"))),
            M_FILE | M_FOLDER if !self.in_trash() => {
                let (title, name) = if id == M_FILE { ("New file", "note.txt") } else { ("New folder", "New folder") };
                let name = String::from(fs::name_of(&sys.shell.fs().free_path(&self.dir, name)));
                sys.ask(Request::Dialog(Dialog::ask(id, title, "Which name should it have?", &name, "Create")));
            }
            M_INFO => self.properties(sys),
            M_WALLPAPER => {
                if let Some(picture) = first.and_then(|p| sys.shell.fs().get(&p).and_then(|f| crate::picture::decode(&f.data).ok())) {
                    super::use_as_wallpaper(picture, sys);
                }
            }
            M_PATH => clipboard::set_text(&paths.join("\n")),
            M_ALL => self.selected = self.rows.iter().map(|r| r.0.clone()).collect(),
            M_PREVIEW => self.preview = !self.preview,
            M_HIDDEN => self.hidden = !self.hidden,
            M_SORT..=22 => (self.sort, self.down) = ((id - M_SORT) as usize, id > M_SORT),
            _ => {}
        }
    }

    fn answer(&mut self, tag: u32, value: String, sys: &mut Sys) {
        if matches!(tag, M_RENAME | M_FILE | M_FOLDER) && !fs::valid_name(&value) {
            return complain(sys, FsError::InvalidName);
        }
        let to = fs::join(&self.dir, &value);
        let paths = self.selected.clone();
        let result = match tag {
            M_RENAME => {
                let Some(from) = paths.first() else { return };
                let to = fs::join(fs::parent(from), &value);
                sys.shell.change_files(|fs| fs.rename(from, &to)).map(|_| vec![to])
            }
            M_FILE => sys.shell.change_files(|fs| fs.create(&to)).map(|_| vec![to]),
            M_FOLDER => sys.shell.change_files(|fs| fs.mkdir(&to)).map(|_| vec![to]),
            M_EMPTY => sys.shell.change_files(|fs| fs.empty_trash()).map(|_| Vec::new()),
            M_DELETE => return self.for_each(sys, paths, |fs, path| fs.remove_all(path).map(|_| None)),
            _ => return,
        };
        match result {
            Ok(selected) => self.selected = selected,
            Err(e) => complain(sys, e),
        }
    }

    fn key(&mut self, key: &Key, sys: &mut Sys) -> bool {
        if self.searching {
            match key {
                Key::Escape => {
                    self.search = Field::default();
                    self.searching = false;
                }
                Key::Enter | Key::Down => self.searching = false,
                _ => {
                    self.scroll = 0;
                    return self.search.key(key);
                }
            }
            return true;
        }
        let at = self.selected.last().and_then(|s| self.rows.iter().position(|r| &r.0 == s));
        let last = self.rows.len().saturating_sub(1);
        match key {
            Key::Up | Key::Down => {
                let i = match (key, at) {
                    (_, None) => 0,
                    (Key::Up, Some(i)) => i.saturating_sub(1),
                    (_, Some(i)) => (i + 1).min(last),
                };
                self.select_row(i);
                let y = i as i32 * ROW_H;
                self.scroll = self.scroll.clamp(y + ROW_H - self.list.h.max(ROW_H), y);
            }
            Key::Enter => self.open(sys),
            Key::Backspace if self.dir != "/" => self.go_up(),
            Key::F2 => self.menu(M_RENAME, sys),
            Key::Delete if shift_held() => self.menu(M_DELETE, sys),
            Key::Delete => self.menu(M_TRASH, sys),
            Key::Ctrl('c') => self.menu(M_COPY, sys),
            Key::Ctrl('x') => self.menu(M_CUT, sys),
            Key::Ctrl('v') => self.menu(M_PASTE, sys),
            Key::Ctrl('d') => self.menu(M_DUPLICATE, sys),
            Key::Ctrl('a') => self.menu(M_ALL, sys),
            Key::Ctrl('n') => self.menu(M_FILE, sys),
            Key::Ctrl('f') => self.searching = true,
            Key::Escape => self.selected.clear(),
            // Typing a letter jumps to the first name that starts with it.
            Key::Char(c) => match self.rows.iter().position(|r| fs::name_of(&r.0).chars().next().is_some_and(|n| n.eq_ignore_ascii_case(c))) {
                Some(i) => self.selected = vec![self.rows[i].0.clone()],
                None => return false,
            },
            _ => return false,
        }
        true
    }

    fn wheel(&mut self, steps: i32, _sys: &mut Sys) -> bool {
        self.scroll -= steps * ROW_H;
        true
    }

    fn tick(&mut self, now: u64, _sys: &mut Sys) -> bool {
        self.drag.is_none() && now % 100 < 5 // the Terminal may have changed something
    }

    fn open_file(&mut self, path: &str, sys: &mut Sys) {
        if sys.shell.fs().is_dir(path) {
            self.enter(path);
        } else {
            self.enter(fs::parent(path));
            self.selected = vec![String::from(path)];
        }
    }
}

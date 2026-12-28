//! Editor: write text files. Select, copy, undo, find and replace.
//!
//! Every change goes through one function, `replace`: take out some letters
//! at a place, put others in. It also writes the change down, so undoing is
//! the same thing backwards.

use crate::clipboard;
use crate::desktop::overlay::{item, line, Choice, Dialog};
use crate::desktop::ui::{Field, Ui};
use crate::desktop::{App, Request, Sys};
use crate::fs;
use crate::gfx::{Font, Rect};
use crate::keyboard::{ctrl_held, shift_held, Key};
use crate::prefs;
use crate::theme;
use crate::virtio::gpu::Pointer;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

const TEXT: u32 = 4;
const MENUS: u32 = 10; // File, Edit, View
const TOOL: u32 = 20;
const FIND: u32 = 30;
const REPLACE: u32 = 31;
const NEXT: u32 = 32;
const REPLACE_ONE: u32 = 33;
const REPLACE_ALL: u32 = 34;
const CLOSE_FIND: u32 = 35;
const SCROLL: u32 = 36;

const M_NEW: u32 = 1;
const M_OPEN: u32 = 2;
const M_SAVE: u32 = 3;
const M_SAVE_AS: u32 = 4;
const M_UNDO: u32 = 5;
const M_REDO: u32 = 6;
const M_CUT: u32 = 7;
const M_COPY: u32 = 8;
const M_PASTE: u32 = 9;
const M_ALL: u32 = 10;
const M_FIND: u32 = 11;
const M_WRAP: u32 = 12;
const M_NUMBERS: u32 = 13;
const M_COLORS: u32 = 14;
const M_DATE: u32 = 15;
const M_UPPER: u32 = 16;
const M_LOWER: u32 = 17;
const M_SHOW: u32 = 18;
const M_GOTO: u32 = 19;
const M_SORT: u32 = 20;
const M_WEB: u32 = 21;

const LINE: i32 = 21;
const TOP: i32 = 42;
const BOTTOM: i32 = 28;
const MAX: usize = 1_000_000;

struct Edit {
    at: usize,
    out: Vec<char>,
    put: Vec<char>,
}

/// A line on the screen: from, to, and if it begins a real line.
type Row = (usize, usize, bool);

pub struct Editor {
    path: Option<String>,
    text: Vec<char>,
    cursor: usize,
    anchor: usize, // the other end of the selection
    first: usize,  // first visible row
    left: i32,     // scrolled to the right, in letters (without wrapping)
    cols: usize,
    rows: usize,
    changed: bool,
    follow: bool, // scroll so that the cursor is visible
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    find: Option<(Field, Field)>, // (search for, replace with)
    typing: u32,                  // TEXT, FIND or REPLACE
    word_mode: bool,              // a double click selects whole words
}

const KEYWORDS: &str = " fn let mut pub use mod struct enum impl trait for in if else match while loop return break continue const static unsafe \
as ref self Self move type where true false None Some int char void float double long short unsigned signed include define typedef switch case \
def class import from print elif try except with lambda not and or function var new this null async await string bool ";

impl Editor {
    pub fn new() -> Self {
        Editor {
            path: None, text: Vec::new(), cursor: 0, anchor: 0, first: 0, left: 0, cols: 60, rows: 10, changed: false, follow: true,
            undo: Vec::new(), redo: Vec::new(), find: None, typing: TEXT, word_mode: false,
        }
    }

    // --- changing text -----------------------------------------------------------

    fn selection(&self) -> (usize, usize) {
        (self.anchor.min(self.cursor), self.anchor.max(self.cursor))
    }

    fn selected(&self) -> String {
        let (a, b) = self.selection();
        self.text[a..b].iter().collect()
    }

    fn replace(&mut self, from: usize, to: usize, put: Vec<char>) {
        if self.text.len() - (to - from) + put.len() > MAX {
            return;
        }
        let end = from + put.len();
        let out: Vec<char> = self.text.splice(from..to, put.iter().copied()).collect();
        // Letters typed one after the other are undone together, up to a space.
        let joins = self.undo.last().is_some_and(|e| {
            out.is_empty() && put.len() == 1 && !put[0].is_whitespace() && e.out.is_empty() && e.at + e.put.len() == from && e.put.len() < 40
        });
        if joins {
            self.undo.last_mut().expect("just checked").put.extend(put);
        } else {
            self.undo.push(Edit { at: from, out, put });
        }
        if self.undo.len() > 2000 {
            self.undo.remove(0);
        }
        self.redo.clear();
        (self.cursor, self.anchor) = (end, end);
        self.changed = true;
        self.follow = true;
    }

    fn insert(&mut self, text: &str) {
        let (a, b) = self.selection();
        self.replace(a, b, text.chars().filter(|c| *c != '\r').collect());
    }

    fn step(&mut self, back: bool) {
        let Some(e) = (if back { self.undo.pop() } else { self.redo.pop() }) else { return };
        let (out, put) = if back { (&e.put, &e.out) } else { (&e.out, &e.put) };
        self.text.splice(e.at..e.at + out.len(), put.iter().copied());
        self.anchor = e.at;
        self.cursor = e.at + put.len();
        if !back {
            self.anchor = self.cursor;
        }
        (self.changed, self.follow) = (true, true);
        if back { self.redo.push(e) } else { self.undo.push(e) }
    }

    // --- rows ----------------------------------------------------------------------

    /// Every line as it appears on the screen (long lines are wrapped).
    fn lines(&self) -> Vec<Row> {
        let cols = if prefs::on("editor-wrap", true) { self.cols } else { usize::MAX };
        let mut out = Vec::new();
        let mut start = 0;
        for line in self.text.split(|&c| c == '\n') {
            let mut at: usize = 0;
            loop {
                let mut end = at.saturating_add(cols).min(line.len());
                if end < line.len() {
                    // Break after the last space that fits, if there is one.
                    end = line[at..end].iter().rposition(|&c| c == ' ').map_or(end, |i| at + i + 1);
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

    fn row_of(lines: &[Row], at: usize) -> usize {
        lines.partition_point(|l| l.0 <= at).saturating_sub(1)
    }

    fn move_rows(&mut self, by: i32) {
        let lines = self.lines();
        let row = Self::row_of(&lines, self.cursor);
        let col = self.cursor - lines[row].0;
        let to = lines[(row as i32 + by).clamp(0, lines.len() as i32 - 1) as usize];
        self.cursor = (to.0 + col).min(to.1);
    }

    /// Start or end of the word at this place.
    fn word_edge(&self, mut at: usize, forward: bool) -> usize {
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        if forward {
            while at < self.text.len() && !is_word(self.text[at]) {
                at += 1;
            }
            while at < self.text.len() && is_word(self.text[at]) {
                at += 1;
            }
        } else {
            while at > 0 && !is_word(self.text[at - 1]) {
                at -= 1;
            }
            while at > 0 && is_word(self.text[at - 1]) {
                at -= 1;
            }
        }
        at
    }

    fn margin(&self) -> i32 {
        if prefs::on("editor-numbers", true) { 54 } else { 18 }
    }

    fn at_point(&self, (x, y): (i32, i32)) -> usize {
        let lines = self.lines();
        let row = (self.first as i32 + (y - self.top()).div_euclid(LINE)).clamp(0, lines.len() as i32 - 1) as usize;
        let cell = Font::Mono.width("M");
        let col = ((x - self.margin() + cell / 2).max(0) / cell + self.left) as usize;
        (lines[row].0 + col).min(lines[row].1)
    }

    fn top(&self) -> i32 {
        TOP + 8 + if self.find.is_some() { 44 } else { 0 }
    }

    // --- files -----------------------------------------------------------------------

    fn save_to(&mut self, path: String, sys: &mut Sys) {
        let text: String = self.text.iter().collect();
        let result = sys.shell.change_files(|fs| {
            fs.ensure_home();
            fs.write_bytes(&path, text.into_bytes())
        });
        sys.ask(match result {
            Ok(()) => {
                self.changed = false;
                self.path = Some(path.clone());
                Request::Toast("check-20", theme::GREEN, String::from("Saved"), path)
            }
            Err(e) => Request::Toast("info-20", theme::ORANGE, String::from("Could not save"), format!("{e}")),
        });
    }

    fn ask_name(&self, sys: &mut Sys) {
        let name = self.path.clone().unwrap_or_else(|| sys.shell.fs().free_path("/Documents", "untitled.txt"));
        sys.ask(Request::Dialog(Dialog::ask(M_SAVE_AS, "Save the text", "Folder and name:", &name, "Save")));
    }

    /// Never lose typed text: keep it as a file before opening another one.
    fn keep(&mut self, sys: &mut Sys) {
        if self.changed && !self.text.is_empty() {
            let path = self.path.clone().unwrap_or_else(|| sys.shell.fs().free_path("/Documents", "untitled.txt"));
            self.save_to(path, sys);
        }
    }

    // --- find -------------------------------------------------------------------------

    fn matches(&self) -> Vec<usize> {
        let Some((find, _)) = &self.find else { return Vec::new() };
        let what: Vec<char> = find.text.chars().map(|c| c.to_ascii_lowercase()).collect();
        if what.is_empty() {
            return Vec::new();
        }
        self.text.windows(what.len()).enumerate().filter(|(_, w)| w.iter().zip(&what).all(|(a, b)| a.to_ascii_lowercase() == *b))
            .map(|(i, _)| i).collect()
    }

    fn find_next(&mut self) {
        let found = self.matches();
        let len = self.find.as_ref().map_or(0, |f| f.0.text.chars().count());
        let from = self.selection().1;
        if let Some(&at) = found.iter().find(|&&i| i >= from).or(found.first()) {
            (self.anchor, self.cursor, self.follow) = (at, at + len, true);
        }
    }

    fn replace_found(&mut self, all: bool) {
        let Some((find, with)) = &self.find else { return };
        let (len, put) = (find.text.chars().count(), with.text.chars().collect::<Vec<char>>());
        let found = self.matches();
        if all {
            // Build the new text once, so that one "undo" brings back the old one.
            let (mut new, mut at) = (Vec::new(), 0);
            for i in found.into_iter() {
                if i >= at {
                    new.extend_from_slice(&self.text[at..i]);
                    new.extend_from_slice(&put);
                    at = i + len;
                }
            }
            if at > 0 {
                new.extend_from_slice(&self.text[at..]);
                self.replace(0, self.text.len(), new);
            }
        } else {
            let (a, b) = self.selection();
            if b - a == len && found.contains(&a) {
                self.replace(a, b, put);
            }
            self.find_next();
        }
    }

    // --- colours for program code -------------------------------------------------------

    fn is_code(&self) -> bool {
        let ending = self.path.as_ref().map(|p| fs::extension(p)).unwrap_or_default();
        prefs::on("editor-colors", true) && matches!(ending.as_str(), "rs" | "c" | "h" | "cpp" | "py" | "js" | "html" | "htm" | "css" | "java" | "sh")
    }

    /// A colour for every letter of a row, or None for normal text.
    fn colors(row: &[char], t: &theme::Theme) -> Vec<Option<u32>> {
        let (green, orange, purple) = if t.dark { (0x7fd18b, 0xf0b267, 0xb9a2ff) } else { (0x1a7f37, 0xa8560b, 0x6a3fd0) };
        let mut out = vec![None; row.len()];
        let mut i = 0;
        while i < row.len() {
            let c = row[i];
            let start = i;
            if c == '/' && row.get(i + 1) == Some(&'/') || c == '#' && row.get(i + 1) == Some(&' ') {
                out[i..].fill(Some(t.dim));
                break;
            } else if c == '"' {
                i += 1;
                while i < row.len() && row[i] != '"' {
                    i += if row[i] == '\\' { 2 } else { 1 };
                }
                i = (i + 1).min(row.len());
                out[start..i].fill(Some(green));
            } else if c.is_ascii_digit() {
                while i < row.len() && (row[i].is_ascii_alphanumeric() || row[i] == '.') {
                    i += 1;
                }
                out[start..i].fill(Some(orange));
            } else if c.is_alphabetic() || c == '_' {
                while i < row.len() && (row[i].is_alphanumeric() || row[i] == '_') {
                    i += 1;
                }
                let word: String = row[start..i].iter().collect();
                if KEYWORDS.contains(&format!(" {word} ")) {
                    out[start..i].fill(Some(purple));
                }
            } else {
                i += 1;
            }
        }
        out
    }

    fn draw_find(&mut self, ui: &mut Ui) {
        let count = self.matches().len();
        let Some((find, with)) = &self.find else { return };
        let t = ui.t;
        ui.c.fill(Rect::new(0, TOP, ui.w, 44), t.card);
        ui.c.fill(Rect::new(0, TOP + 43, ui.w, 1), t.border);
        let w = ((ui.w - 330) / 2).clamp(90, 220);
        let y = TOP + 7;
        find.draw(ui, Rect::new(10, y, w, 30), FIND, self.typing == FIND, "search-16", "Find");
        with.draw(ui, Rect::new(18 + w, y, w, 30), REPLACE, self.typing == REPLACE, "replace-16", "Replace with");
        let x = ui.small_button(28 + 2 * w, y, "", "Next", NEXT);
        let x = ui.small_button(x, y, "", "Replace", REPLACE_ONE);
        let x = ui.small_button(x, y, "", "All", REPLACE_ALL);
        ui.label(x + 2, y + 8, &format!("{count}"));
        ui.tool(Rect::new(ui.w - 34, y + 1, 28, 28), "x-16", false, true, CLOSE_FIND);
    }
}

const TOOLS: [(&str, u32); 7] = [
    ("file-plus-16", M_NEW), ("folder-open-16", M_OPEN), ("save-16", M_SAVE), ("undo-2-16", M_UNDO), ("redo-2-16", M_REDO), ("search-16", M_FIND),
    ("copy-16", M_COPY),
];

impl App for Editor {
    fn title(&self) -> String {
        let name = self.path.as_ref().map_or("new text", |p| fs::name_of(p));
        format!("Editor: {name}{}", if self.changed { " (not saved)" } else { "" })
    }

    fn draw(&mut self, ui: &mut Ui, _sys: &mut Sys) {
        let t = ui.t;
        ui.c.fill(Rect::new(0, 0, ui.w, TOP), t.title);
        ui.c.fill(Rect::new(0, TOP - 1, ui.w, 1), t.border);
        let mut x = 8;
        for (i, name) in ["File", "Edit", "View"].into_iter().enumerate() {
            x = ui.menu_title(x, 7, name, MENUS + i as u32);
        }
        x += 8;
        let (a, b) = self.selection();
        for (i, (icon, id)) in TOOLS.iter().enumerate() {
            let on = match *id {
                M_UNDO => !self.undo.is_empty(),
                M_REDO => !self.redo.is_empty(),
                M_COPY => a != b,
                _ => true,
            };
            ui.tool(Rect::new(x, 5, 30, 30), icon, false, on, TOOL + i as u32);
            x += 32;
        }
        if self.find.is_some() {
            self.draw_find(ui);
        }

        let (cell, left, top) = (Font::Mono.width("M"), self.margin(), self.top());
        self.cols = ((ui.w - left - 22) / cell).max(10) as usize;
        self.rows = ((ui.h - top - BOTTOM - 4) / LINE).max(1) as usize;
        let lines = self.lines();
        let row = Self::row_of(&lines, self.cursor);
        if core::mem::take(&mut self.follow) {
            self.first = self.first.clamp((row + 1).saturating_sub(self.rows), row);
            let col = (self.cursor - lines[row].0) as i32;
            self.left = if prefs::on("editor-wrap", true) { 0 } else { self.left.clamp((col + 4 - self.cols as i32).max(0), col.max(0)) };
        }
        self.first = self.first.min(lines.len().saturating_sub(self.rows.min(3)));
        ui.hit_as(Rect::new(0, top - 8, ui.w - 12, ui.h - top - BOTTOM + 8), TEXT, Pointer::Text);
        let found = self.matches();
        let found_len = self.find.as_ref().map_or(0, |f| f.0.text.chars().count());
        let code = self.is_code();
        let mut number = lines[..self.first].iter().filter(|l| l.2).count();
        let numbers = prefs::on("editor-numbers", true);
        let col_range = (self.left as usize, self.left as usize + self.cols + 1);
        for (i, &(start, end, new)) in lines.iter().enumerate().skip(self.first).take(self.rows) {
            let y = top + (i - self.first) as i32 * LINE;
            if new {
                number += 1;
                if numbers {
                    let n = format!("{number}");
                    ui.label(left - 14 - Font::Small.width(&n), y + 2, &n);
                }
            }
            let x_of = |at: usize| left + (at.clamp(start, end) as i32 - start as i32 - self.left).max(0) * cell;
            if i == row && a == b {
                ui.c.fill_alpha(Rect::new(left - 6, y - 2, ui.w - left - 8, LINE), t.accent, 18);
            }
            for &f in found[found.partition_point(|&f| f + found_len <= start)..].iter().take_while(|&&f| f < end) {
                ui.c.fill_alpha(Rect::new(x_of(f), y - 2, x_of(f + found_len) - x_of(f), LINE), theme::ORANGE, 90);
            }
            if a < b && a <= end && b > start {
                // A selected line break is shown as a small piece at the end.
                let extra = if b > end && self.text.get(end) == Some(&'\n') { 6 } else { 0 };
                ui.c.fill_alpha(Rect::new(x_of(a), y - 2, x_of(b) - x_of(a) + extra, LINE), t.accent, 100);
            }
            let letters = &self.text[start..end];
            let colors = if code { Self::colors(letters, &t) } else { Vec::new() };
            // Letter by letter, so columns line up exactly.
            for (n, c) in letters.iter().enumerate().take(col_range.1).skip(col_range.0).filter(|(_, c)| !c.is_whitespace()) {
                let color = colors.get(n).copied().flatten().unwrap_or(t.text);
                ui.c.text(Font::Mono, left + (n as i32 - self.left) * cell, y, c.encode_utf8(&mut [0; 4]), color);
            }
            if i == row && self.typing == TEXT {
                ui.c.fill(Rect::new(x_of(self.cursor), y - 1, 2, LINE - 3), t.accent);
            }
        }
        let area = Rect::new(0, top - 8, ui.w, ui.h - top - BOTTOM + 8);
        ui.scrollbar(area, self.first as i32 * LINE, lines.len() as i32 * LINE);
        ui.hit(Rect::new(ui.w - 12, area.y, 12, area.h), SCROLL);

        ui.c.fill(Rect::new(0, ui.h - BOTTOM, ui.w, BOTTOM), t.title);
        let y = ui.h - 21;
        let real = lines[..=row].iter().filter(|l| l.2).count();
        let begin = lines[..=row].iter().rev().find(|l| l.2).map_or(0, |l| l.0);
        ui.label(14, y, &format!("Line {real}, column {}", self.cursor - begin + 1));
        let about = if a < b {
            format!("{} letters selected", b - a)
        } else {
            let words = self.text.split(|c| c.is_whitespace()).filter(|w| !w.is_empty()).count();
            format!("{words} words, {} letters", self.text.len())
        };
        ui.label(ui.w - 14 - Font::Small.width(&about), y, &about);
    }

    fn click(&mut self, id: u32, pos: (i32, i32), double: bool, sys: &mut Sys) {
        match id {
            TEXT => {
                self.typing = TEXT;
                let at = self.at_point(pos);
                self.word_mode = double;
                self.cursor = at;
                if double {
                    let end = self.word_edge(at, true);
                    let start = self.word_edge(end, false);
                    (self.anchor, self.cursor) = if start <= at { (start, end) } else { (at, at) };
                } else if !shift_held() {
                    self.anchor = at;
                }
            }
            FIND | REPLACE => {
                self.typing = id;
                if let Some((find, with)) = &mut self.find {
                    if id == FIND { find.select_all() } else { with.select_all() }
                }
            }
            NEXT => self.find_next(),
            REPLACE_ONE => self.replace_found(false),
            REPLACE_ALL => self.replace_found(true),
            CLOSE_FIND => (self.find, self.typing) = (None, TEXT),
            SCROLL => {
                self.drag(id, pos, sys);
            }
            MENUS => {
                let web = self.path.as_ref().is_some_and(|p| fs::extension(p).starts_with("htm"));
                sys.ask(Request::Menu(vec![
                    item("file-plus-16", "New text", "Ctrl+N", M_NEW, true), item("folder-open-16", "Open", "Ctrl+O", M_OPEN, true), line(),
                    item("save-16", "Save", "Ctrl+S", M_SAVE, true), item("save-16", "Save with a new name", "", M_SAVE_AS, true), line(),
                    item("folder-16", "Show in Files", "", M_SHOW, self.path.is_some()), item("globe-16", "Show as a web page", "", M_WEB, web),
                ], Some((8, TOP - 4))));
            }
            11 => sys.ask(Request::Menu(self.edit_menu(), Some((54, TOP - 4)))),
            12 => {
                let check = |on| if on { "check-16" } else { "" };
                sys.ask(Request::Menu(vec![
                    item(check(prefs::on("editor-wrap", true)), "Wrap long lines", "", M_WRAP, true),
                    item(check(prefs::on("editor-numbers", true)), "Line numbers", "", M_NUMBERS, true),
                    item(check(prefs::on("editor-colors", true)), "Colours in program code", "", M_COLORS, true), line(),
                    item("arrow-right-16", "Go to a line", "Ctrl+G", M_GOTO, true),
                ], Some((100, TOP - 4))));
            }
            _ if (TOOL..FIND).contains(&id) => self.menu(TOOLS[(id - TOOL) as usize].1, sys),
            _ => {}
        }
    }

    fn drag(&mut self, id: u32, pos: (i32, i32), _sys: &mut Sys) -> bool {
        match id {
            TEXT => {
                let at = self.at_point(pos);
                self.cursor = if self.word_mode { self.word_edge(at, at >= self.anchor) } else { at };
                self.follow = true;
                true
            }
            SCROLL => {
                let total = self.lines().len() as i32;
                let height = (self.rows as i32 * LINE).max(1);
                self.first = ((pos.1 - self.top()) * total / height - self.rows as i32 / 2).max(0) as usize;
                true
            }
            _ => false,
        }
    }

    fn context(&mut self, id: Option<u32>, pos: (i32, i32), sys: &mut Sys) {
        if id == Some(TEXT) {
            let (a, b) = self.selection();
            let at = self.at_point(pos);
            if !(a..=b).contains(&at) {
                (self.cursor, self.anchor) = (at, at);
            }
            sys.ask(Request::Menu(self.edit_menu(), None));
        }
    }

    fn menu(&mut self, id: u32, sys: &mut Sys) {
        let (a, b) = self.selection();
        match id {
            M_NEW => {
                self.keep(sys);
                *self = Editor::new();
            }
            M_OPEN => {
                let list = sys.shell.fs().files().iter().filter(|f| !f.is_dir && !fs::inside(&f.path, fs::TRASH) && f.data.len() <= MAX && f.text().is_some())
                    .map(|f| Choice { icon: "file-text-16", label: f.path.clone(), value: f.path.clone() }).collect();
                sys.ask(Request::Dialog(Dialog::pick(M_OPEN, "Open a text file", list, "Open")));
            }
            M_SAVE => match self.path.clone() {
                Some(path) => self.save_to(path, sys),
                None => self.ask_name(sys),
            },
            M_SAVE_AS => self.ask_name(sys),
            M_UNDO => self.step(true),
            M_REDO => self.step(false),
            M_COPY if a < b => clipboard::set_text(&self.selected()),
            M_CUT if a < b => {
                clipboard::set_text(&self.selected());
                self.insert("");
            }
            M_PASTE => {
                if let Some(text) = clipboard::text() {
                    self.insert(&text);
                }
            }
            M_ALL => (self.anchor, self.cursor) = (0, self.text.len()),
            M_FIND => {
                let word = self.selected();
                let (find, _) = self.find.get_or_insert_with(Default::default);
                if !word.is_empty() && !word.contains('\n') {
                    find.set(&word);
                }
                find.select_all();
                self.typing = FIND;
            }
            M_WRAP | M_NUMBERS | M_COLORS => {
                let name = match id { M_WRAP => "editor-wrap", M_NUMBERS => "editor-numbers", _ => "editor-colors" };
                prefs::set(name, !prefs::on(name, true) as usize);
                self.follow = true;
            }
            M_DATE => {
                let n = crate::rtc::now();
                self.insert(&format!("{} {} {} {:02}:{:02}", n.day, n.month_name(), n.year, n.hour, n.minute));
            }
            M_UPPER | M_LOWER | M_SORT if a < b => {
                let text = self.selected();
                let new = match id {
                    M_UPPER => text.to_uppercase(),
                    M_LOWER => text.to_lowercase(),
                    _ => {
                        let mut lines: Vec<&str> = text.split('\n').collect();
                        lines.sort_by(|a, b| fs::compare_names(a, b));
                        lines.join("\n")
                    }
                };
                self.insert(&new);
                self.anchor = a;
            }
            M_GOTO => sys.ask(Request::Dialog(Dialog::ask(M_GOTO, "Go to a line", "Number of the line:", "1", "Go"))),
            M_SHOW => {
                if let Some(p) = &self.path {
                    sys.ask(Request::ShowFolder(String::from(fs::parent(p))));
                }
            }
            M_WEB => {
                self.keep(sys);
                if let Some(p) = &self.path {
                    sys.ask(Request::OpenFile(p.clone()));
                }
            }
            _ => {}
        }
    }

    fn answer(&mut self, tag: u32, value: String, sys: &mut Sys) {
        match tag {
            M_SAVE_AS => {
                let path = if value.starts_with('/') { value } else { fs::join("/Documents", &value) };
                self.save_to(path, sys);
            }
            M_OPEN => self.open_file(&value, sys),
            M_GOTO => {
                let n: usize = value.trim().parse().unwrap_or(1);
                let at = self.text.iter().enumerate().filter(|(_, c)| **c == '\n').nth(n.max(2) - 2).map_or(self.text.len(), |(i, _)| i + 1);
                let at = if n <= 1 { 0 } else { at };
                (self.cursor, self.anchor, self.follow) = (at, at, true);
            }
            _ => {}
        }
    }

    fn key(&mut self, key: &Key, sys: &mut Sys) -> bool {
        let command = match key {
            Key::Ctrl('s') => M_SAVE,
            Key::Ctrl('n') => M_NEW,
            Key::Ctrl('o') => M_OPEN,
            Key::Ctrl('f') => M_FIND,
            Key::Ctrl('g') => M_GOTO,
            Key::Ctrl('z') if shift_held() => M_REDO,
            Key::Ctrl('z') => M_UNDO,
            Key::Ctrl('y') => M_REDO,
            _ => 0,
        };
        if command != 0 {
            self.menu(command, sys);
            return true;
        }
        if self.typing != TEXT {
            match key {
                Key::Escape => (self.find, self.typing) = (None, TEXT),
                Key::Enter if self.typing == FIND => self.find_next(),
                Key::Enter => self.replace_found(false),
                Key::Tab => self.typing = if self.typing == FIND { REPLACE } else { FIND },
                key => {
                    let Some((find, with)) = &mut self.find else { return false };
                    return if self.typing == FIND { find.key(key) } else { with.key(key) };
                }
            }
            return true;
        }
        self.follow = true;
        let (a, b) = self.selection();
        let n = self.text.len();
        match key {
            Key::Char(c) => self.insert(c.encode_utf8(&mut [0; 4])),
            Key::Enter => {
                // Begin the new line as far to the right as this one.
                let start = self.text[..a].iter().rposition(|&c| c == '\n').map_or(0, |i| i + 1);
                let spaces: String = self.text[start..a].iter().take_while(|c| **c == ' ').collect();
                self.insert(&format!("\n{spaces}"));
            }
            Key::Tab => self.insert("    "),
            Key::Backspace if a < b => self.insert(""),
            Key::Delete if a < b => self.insert(""),
            Key::Backspace if a > 0 => {
                let from = if ctrl_held() { self.word_edge(a, false) } else { a - 1 };
                self.replace(from, a, Vec::new());
            }
            Key::Delete if a < n => self.replace(a, a + 1, Vec::new()),
            Key::Ctrl('c') => self.menu(M_COPY, sys),
            Key::Ctrl('x') => self.menu(M_CUT, sys),
            Key::Ctrl('v') => self.menu(M_PASTE, sys),
            Key::Ctrl('a') => self.menu(M_ALL, sys),
            Key::Escape => self.anchor = self.cursor,
            Key::Left | Key::Right | Key::Up | Key::Down | Key::PageUp | Key::PageDown | Key::Home | Key::End => {
                match key {
                    Key::Left if a < b && !shift_held() => self.cursor = a,
                    Key::Right if a < b && !shift_held() => self.cursor = b,
                    Key::Left if ctrl_held() => self.cursor = self.word_edge(self.cursor, false),
                    Key::Right if ctrl_held() => self.cursor = self.word_edge(self.cursor, true),
                    Key::Left => self.cursor = self.cursor.saturating_sub(1),
                    Key::Right => self.cursor = (self.cursor + 1).min(n),
                    Key::Up => self.move_rows(-1),
                    Key::Down => self.move_rows(1),
                    Key::PageUp => self.move_rows(-(self.rows as i32)),
                    Key::PageDown => self.move_rows(self.rows as i32),
                    Key::Home if ctrl_held() => self.cursor = 0,
                    Key::End if ctrl_held() => self.cursor = n,
                    _ => {
                        let lines = self.lines();
                        let l = lines[Self::row_of(&lines, self.cursor)];
                        self.cursor = if *key == Key::Home { l.0 } else { l.1 };
                    }
                }
                if !shift_held() {
                    self.anchor = self.cursor;
                }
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
        self.keep(sys);
        let file = sys.shell.fs().get(path);
        let text: Vec<char> = file.map(|f| String::from_utf8_lossy(&f.data).chars().filter(|c| *c != '\r').take(MAX).collect()).unwrap_or_default();
        if file.is_some_and(|f| f.data.len() > MAX) {
            sys.ask(Request::Toast("info-20", theme::ORANGE, String::from("A very long file"), String::from("Only the first part is shown. Save it under a new name.")));
            *self = Editor { text, ..Editor::new() };
            return;
        }
        *self = Editor { path: Some(String::from(path)), text, ..Editor::new() };
    }
}

impl Editor {
    fn edit_menu(&self) -> Vec<crate::desktop::overlay::Item> {
        let s = self.anchor != self.cursor;
        vec![
            item("undo-2-16", "Undo", "Ctrl+Z", M_UNDO, !self.undo.is_empty()), item("redo-2-16", "Redo", "Ctrl+Y", M_REDO, !self.redo.is_empty()), line(),
            item("scissors-16", "Cut", "Ctrl+X", M_CUT, s), item("copy-16", "Copy", "Ctrl+C", M_COPY, s),
            item("clipboard-paste-16", "Paste", "Ctrl+V", M_PASTE, clipboard::text().is_some()), item("list-16", "Select all", "Ctrl+A", M_ALL, true), line(),
            item("search-16", "Find and replace", "Ctrl+F", M_FIND, true), item("clock-16", "Insert date and time", "", M_DATE, true),
            item("type-16", "To CAPITAL letters", "", M_UPPER, s), item("type-16", "To small letters", "", M_LOWER, s),
            item("list-16", "Sort the lines", "", M_SORT, s),
        ]
    }
}

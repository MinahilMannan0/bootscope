//! Things that appear on top of the windows: menus and dialogs.
//!
//! An app asks for one with a `Request`. When the user has chosen, the desktop
//! tells the app with `App::menu` or `App::answer`. So every app gets the same
//! menus and dialogs without drawing them itself.

use super::ui::Field;
use super::AppId;
use crate::gfx::{Canvas, Font, Rect};
use crate::keyboard::Key;
use crate::theme;
use alloc::string::String;
use alloc::vec::Vec;

pub struct Item {
    pub icon: &'static str,
    pub label: String,
    pub keys: &'static str, // shown on the right, for example "Ctrl+C"
    pub id: u32,
    pub enabled: bool,
}

/// A line in a menu.
pub fn item(icon: &'static str, label: &str, keys: &'static str, id: u32, enabled: bool) -> Item {
    Item { icon, label: String::from(label), keys, id, enabled }
}

/// A thin line between groups.
pub fn line() -> Item {
    item("", "", "", 0, false)
}

pub struct Choice {
    pub icon: &'static str,
    pub label: String,
    pub value: String,
}

/// A question to the user: a text field, a list, or only two buttons.
pub struct Dialog {
    /// Given back to the app with the answer.
    pub tag: u32,
    pub title: String,
    pub text: String,
    pub field: Option<Field>,
    pub list: Option<Vec<Choice>>,
    pub button: &'static str,
    pub danger: bool,
}

impl Dialog {
    pub fn ask(tag: u32, title: &str, text: &str, value: &str, button: &'static str) -> Self {
        let mut field = Field::new(value);
        field.select_stem();
        Dialog { tag, title: String::from(title), text: String::from(text), field: Some(field), list: None, button, danger: false }
    }
    pub fn confirm(tag: u32, title: &str, text: &str, button: &'static str) -> Self {
        Dialog { tag, title: String::from(title), text: String::from(text), field: None, list: None, button, danger: true }
    }
    pub fn info(title: &str, text: &str) -> Self {
        Dialog { tag: 0, title: String::from(title), text: String::from(text), field: None, list: None, button: "OK", danger: false }
    }
    pub fn pick(tag: u32, title: &str, list: Vec<Choice>, button: &'static str) -> Self {
        Dialog { tag, title: String::from(title), text: String::new(), field: Some(Field::default()), list: Some(list), button, danger: false }
    }
}

pub enum Kind {
    Menu(Vec<Item>),
    Dialog(Dialog),
}

pub struct Overlay {
    /// The app that asked, or None for the desktop itself.
    pub owner: Option<AppId>,
    pub kind: Kind,
    pub area: Rect,
    hot: Option<usize>, // menu line, list line, or one of the two buttons
    chosen: usize,      // line in the list
    scroll: usize,
}

pub enum Outcome {
    Nothing,
    Close,
    Menu(u32),
    Answer(u32, String),
}

const ROW: i32 = 30;
const SEPARATOR: i32 = 9;
const LIST_ROWS: usize = 8;
const LIST_ROW: i32 = 32;
const OK: usize = 1000;
const CANCEL: usize = 1001;

impl Overlay {
    pub fn menu(owner: Option<AppId>, items: Vec<Item>, at: (i32, i32), screen: Rect) -> Self {
        let w = items.iter().map(|i| Font::Body.width(&i.label) + if i.keys.is_empty() { 0 } else { Font::Small.width(i.keys) + 24 }).max().unwrap_or(0);
        let w = (w + 64).max(190);
        let h = items.iter().map(|i| if i.label.is_empty() { SEPARATOR } else { ROW }).sum::<i32>() + 12;
        let x = if at.0 + w > screen.w - 4 { (at.0 - w).max(4) } else { at.0 };
        let y = at.1.min(screen.h - h - 4).max(4);
        Overlay { owner, kind: Kind::Menu(items), area: Rect::new(x, y, w, h), hot: None, chosen: 0, scroll: 0 }
    }

    pub fn dialog(owner: Option<AppId>, dialog: Dialog, over: Rect, screen: Rect) -> Self {
        let w = if dialog.list.is_some() { 480 } else { 400 };
        let mut h = 48 + 60;
        if !dialog.text.is_empty() {
            h += text_height(&dialog.text, w - 44) + 10;
        }
        if dialog.field.is_some() {
            h += 46;
        }
        if dialog.list.is_some() {
            h += LIST_ROWS as i32 * LIST_ROW + 8;
        }
        let x = (over.x + (over.w - w) / 2).clamp(8, (screen.w - w - 8).max(8));
        let y = (over.y + (over.h - h) / 2).clamp(40, (screen.h - h - 8).max(40));
        Overlay { owner, kind: Kind::Dialog(dialog), area: Rect::new(x, y, w, h), hot: None, chosen: 0, scroll: 0 }
    }

    fn row(&self, items: &[Item], i: usize) -> Rect {
        let y = items[..i].iter().map(|i| if i.label.is_empty() { SEPARATOR } else { ROW }).sum::<i32>();
        Rect::new(self.area.x + 6, self.area.y + 6 + y, self.area.w - 12, ROW)
    }

    fn button(&self, which: usize) -> Rect {
        let y = self.area.bottom() - 48;
        if which == OK { Rect::new(self.area.right() - 132, y, 112, 32) } else { Rect::new(self.area.right() - 236, y, 96, 32) }
    }

    fn field_area(&self, d: &Dialog) -> Rect {
        let text = if d.text.is_empty() { 0 } else { text_height(&d.text, self.area.w - 44) + 10 };
        Rect::new(self.area.x + 22, self.area.y + 48 + text, self.area.w - 44, 34)
    }

    fn list_row(&self, d: &Dialog, i: usize) -> Rect {
        let top = self.field_area(d).bottom() + 10;
        Rect::new(self.area.x + 18, top + i as i32 * LIST_ROW, self.area.w - 36, LIST_ROW - 2)
    }

    /// Lines of the list that match what was typed.
    fn matches(d: &Dialog) -> Vec<&Choice> {
        let filter = d.field.as_ref().map(|f| f.text.to_ascii_lowercase()).unwrap_or_default();
        d.list.iter().flatten().filter(|c| c.label.to_ascii_lowercase().contains(&filter)).collect()
    }

    fn at(&self, x: i32, y: i32) -> Option<usize> {
        match &self.kind {
            Kind::Menu(items) => (0..items.len()).find(|&i| items[i].enabled && self.row(items, i).has(x, y)),
            Kind::Dialog(d) => {
                if self.button(OK).has(x, y) {
                    return Some(OK);
                }
                if d.tag != 0 && self.button(CANCEL).has(x, y) {
                    return Some(CANCEL);
                }
                d.list.as_ref()?;
                (0..LIST_ROWS).find(|&i| self.list_row(d, i).has(x, y)).map(|i| i + self.scroll).filter(|&i| i < Self::matches(d).len())
            }
        }
    }

    /// Returns true if it must be drawn again.
    pub fn hover(&mut self, x: i32, y: i32) -> bool {
        let hot = self.at(x, y);
        core::mem::replace(&mut self.hot, hot) != hot
    }

    pub fn is_hot(&self) -> bool {
        self.hot.is_some()
    }

    fn accept(&self) -> Outcome {
        let Kind::Dialog(d) = &self.kind else { return Outcome::Close };
        let value = if d.list.is_some() {
            match Self::matches(d).get(self.chosen) {
                Some(c) => c.value.clone(),
                None => return Outcome::Nothing,
            }
        } else {
            d.field.as_ref().map(|f| String::from(f.text.trim())).unwrap_or_default()
        };
        if d.tag == 0 { Outcome::Close } else { Outcome::Answer(d.tag, value) }
    }

    pub fn press(&mut self, x: i32, y: i32, double: bool) -> Outcome {
        let at = self.at(x, y);
        let inside = self.area.has(x, y);
        let area = if let Kind::Dialog(d) = &self.kind { self.field_area(d) } else { Rect::default() };
        match &mut self.kind {
            Kind::Menu(items) => match at {
                Some(i) => Outcome::Menu(items[i].id),
                None if inside => Outcome::Nothing,
                None => Outcome::Close,
            },
            Kind::Dialog(d) => {
                match at {
                    Some(OK) => return self.accept(),
                    Some(CANCEL) => return Outcome::Close,
                    Some(i) => {
                        self.chosen = i;
                        if double {
                            return self.accept();
                        }
                    }
                    None => {}
                }
                if let Some(f) = d.field.as_mut().filter(|_| area.has(x, y)) {
                    f.click(x - area.x - 10, area.w - 22, false);
                }
                Outcome::Nothing
            }
        }
    }

    pub fn wheel(&mut self, steps: i32) {
        if let Kind::Dialog(d) = &self.kind {
            let last = Self::matches(d).len().saturating_sub(LIST_ROWS) as i32;
            self.scroll = (self.scroll as i32 - steps * 2).clamp(0, last) as usize;
        }
    }

    pub fn key(&mut self, key: &Key) -> Outcome {
        if *key == Key::Escape {
            return Outcome::Close;
        }
        match &mut self.kind {
            Kind::Menu(items) => {
                let usable: Vec<usize> = (0..items.len()).filter(|&i| items[i].enabled).collect();
                let at = self.hot.and_then(|h| usable.iter().position(|&i| i == h));
                match key {
                    Key::Enter => return self.hot.map_or(Outcome::Nothing, |i| Outcome::Menu(items[i].id)),
                    Key::Down if !usable.is_empty() => self.hot = Some(usable[at.map_or(0, |i| (i + 1) % usable.len())]),
                    Key::Up if !usable.is_empty() => self.hot = Some(usable[at.map_or(0, |i| i + usable.len() - 1) % usable.len()]),
                    _ => {}
                }
            }
            Kind::Dialog(d) => {
                match key {
                    Key::Enter => return self.accept(),
                    Key::Up if d.list.is_some() => self.chosen = self.chosen.saturating_sub(1),
                    Key::Down if d.list.is_some() => self.chosen += 1,
                    _ => {
                        if d.field.as_mut().is_some_and(|f| f.key(key)) && d.list.is_some() {
                            (self.chosen, self.scroll) = (0, 0);
                        }
                    }
                }
                if d.list.is_some() {
                    self.chosen = self.chosen.min(Self::matches(d).len().saturating_sub(1));
                    self.scroll = self.scroll.clamp((self.chosen + 1).saturating_sub(LIST_ROWS), self.chosen);
                }
            }
        }
        Outcome::Nothing
    }

    pub fn paint(&self, c: &mut Canvas) {
        let (t, a) = (theme::get(), self.area);
        c.round(a, 12, t.window, 255);
        c.outline(a, 12, t.border, 255);
        match &self.kind {
            Kind::Menu(items) => {
                for (i, item) in items.iter().enumerate() {
                    let r = self.row(items, i);
                    if item.label.is_empty() {
                        c.fill(Rect::new(r.x + 6, r.y + SEPARATOR / 2, r.w - 12, 1), t.border);
                        continue;
                    }
                    let hot = self.hot == Some(i);
                    if hot {
                        c.round(r, 7, t.accent, 255);
                    }
                    let ink = if hot { t.on_accent } else { t.text };
                    let alpha = if item.enabled { 255 } else { 100 };
                    c.icon_alpha(item.icon, r.x + 10, r.y + 7, ink, alpha);
                    let y = r.y + (ROW - Font::Body.height()) / 2;
                    c.text(Font::Body, r.x + 36, y, &item.label, if item.enabled { ink } else { t.dim });
                    let w = Font::Small.width(item.keys);
                    c.text(Font::Small, r.right() - w - 10, r.y + (ROW - Font::Small.height()) / 2, item.keys, if hot { ink } else { t.dim });
                }
            }
            Kind::Dialog(d) => {
                c.text_fit(Font::Bold, a.x + 22, a.y + 18, &d.title, t.text, a.w - 44);
                if !d.text.is_empty() {
                    c.paragraph(Font::Body, a.x + 22, a.y + 46, a.w - 44, &d.text, t.dim);
                }
                if let Some(f) = &d.field {
                    let r = self.field_area(d);
                    c.round(r, 7, t.card, 255);
                    c.outline(r, 7, t.accent, 255);
                    f.paint(c, Rect::new(r.x + 10, r.y, r.w - 20, r.h), true, if d.list.is_some() { "Type to search" } else { "" });
                }
                if d.list.is_some() {
                    let found = Self::matches(d);
                    for (line, choice) in found.iter().skip(self.scroll).take(LIST_ROWS).enumerate() {
                        let (r, i) = (self.list_row(d, line), line + self.scroll);
                        if i == self.chosen {
                            c.round(r, 7, t.accent, if t.dark { 110 } else { 55 });
                        } else if self.hot == Some(i) {
                            c.round(r, 7, t.hover, 255);
                        }
                        c.icon(choice.icon, r.x + 10, r.y + 7, t.dim);
                        c.text_fit(Font::Body, r.x + 36, r.y + 6, &choice.label, t.text, r.w - 48);
                    }
                    if found.is_empty() {
                        c.text(Font::Body, a.x + 28, self.list_row(d, 0).y + 6, "Nothing found", t.dim);
                    }
                }
                let (ok, cancel) = (self.button(OK), self.button(CANCEL));
                c.round(ok, 7, if d.danger { theme::RED } else { t.accent }, 255);
                if self.hot == Some(OK) {
                    c.round(ok, 7, 0xffffff, 30);
                }
                c.text_center(Font::Bold, ok, d.button, 0xffffff);
                if d.tag != 0 {
                    c.round(cancel, 7, if self.hot == Some(CANCEL) { t.hover } else { t.card }, 255);
                    c.outline(cancel, 7, t.border, 255);
                    c.text_center(Font::Body, cancel, "Cancel", t.text);
                }
            }
        }
    }
}

/// Height of a wrapped text, measured by drawing it nowhere.
fn text_height(text: &str, width: i32) -> i32 {
    let mut dot = [0u32; 1];
    let mut c = Canvas::new(&mut dot, 1, 1);
    c.restrict(Rect::default());
    c.paragraph(Font::Body, 0, 0, width, text, 0)
}

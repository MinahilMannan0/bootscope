//! Building blocks for windows: buttons, cards, clickable areas.
//!
//! An app draws its whole window each time something changed. While drawing it
//! says which areas can be clicked (`hit`), each with a number of its choice.
//! When the user clicks, the desktop looks up the number and hands it back.

use crate::gfx::{Canvas, Font, Rect};
use crate::theme::Theme;
use crate::virtio::gpu::Pointer;
use crate::clipboard;
use crate::keyboard::{shift_held, Key};
use alloc::string::String;
use alloc::vec::Vec;

pub struct Hit {
    pub area: Rect,
    pub id: u32,
    pub pointer: Pointer,
}

pub struct Ui<'a> {
    pub c: Canvas<'a>,
    pub w: i32,
    pub h: i32,
    pub t: Theme,
    mouse: Option<(i32, i32)>,
    view: Option<Rect>,
    full: Rect,
    hits: &'a mut Vec<Hit>,
}

impl<'a> Ui<'a> {
    pub fn new(c: Canvas<'a>, w: i32, h: i32, mouse: Option<(i32, i32)>, hits: &'a mut Vec<Hit>) -> Self {
        let full = c.clip();
        Ui { c, w, h, t: crate::theme::get(), mouse, view: None, full, hits }
    }

    /// Limit drawing and clicking to `area` (a scrolling list, for example).
    pub fn begin_view(&mut self, area: Rect) {
        self.view = Some(area);
        self.c.restrict(area);
    }
    pub fn end_view(&mut self) {
        self.view = None;
        self.c.set_clip(self.full);
    }

    fn seen(&self, area: Rect) -> Rect {
        self.view.map_or(area, |v| v.intersect(&area))
    }

    pub fn hovered(&self, area: Rect) -> bool {
        self.mouse.is_some_and(|(x, y)| self.seen(area).has(x, y))
    }

    pub fn hit_as(&mut self, area: Rect, id: u32, pointer: Pointer) {
        let area = self.seen(area);
        if !area.is_empty() {
            self.hits.push(Hit { area, id, pointer });
        }
    }
    /// Is the pointer over the area with this number (drawn before)?
    pub fn over(&self, id: u32) -> bool {
        self.mouse.is_some_and(|(x, y)| self.hits.iter().rev().find(|h| h.area.has(x, y)).is_some_and(|h| h.id == id))
    }

    pub fn hit(&mut self, area: Rect, id: u32) {
        self.hit_as(area, id, Pointer::Hand);
    }

    pub fn card(&mut self, r: Rect) {
        self.c.round(r, 10, self.t.card, 255);
        self.c.outline(r, 10, self.t.border, 150);
    }

    /// A normal button.
    pub fn button(&mut self, r: Rect, label: &str, id: u32) {
        let color = if self.hovered(r) { self.t.hover } else { self.t.card };
        self.c.round(r, 7, color, 255);
        self.c.outline(r, 7, self.t.border, 255);
        self.c.text_center(Font::Body, r, label, self.t.text);
        self.hit(r, id);
    }

    /// The button for the main action, in the accent colour.
    pub fn primary(&mut self, r: Rect, label: &str, id: u32) {
        self.c.round(r, 7, self.t.accent, 255);
        if self.hovered(r) {
            self.c.round(r, 7, 0xffffff, 30);
        }
        self.c.text_center(Font::Bold, r, label, self.t.on_accent);
        self.hit(r, id);
    }

    /// A button as wide as its text needs. Returns the x after it.
    pub fn small_button(&mut self, x: i32, y: i32, icon: &str, label: &str, id: u32) -> i32 {
        let iw = if icon.is_empty() { 0 } else { 22 };
        let tw = if label.is_empty() { -6 } else { Font::Body.width(label) };
        let r = Rect::new(x, y, 20 + iw + tw, 30);
        let color = if self.hovered(r) { self.t.hover } else { self.t.card };
        self.c.round(r, 7, color, 255);
        self.c.outline(r, 7, self.t.border, 255);
        if !icon.is_empty() {
            self.c.icon(icon, x + 10, y + 7, self.t.text);
        }
        self.c.text(Font::Body, x + 10 + iw, y + (30 - Font::Body.height()) / 2, label, self.t.text);
        self.hit(r, id);
        r.right() + 8
    }

    /// A row in a list or sidebar.
    pub fn row(&mut self, r: Rect, selected: bool, id: u32) {
        if selected {
            self.c.round(r, 7, self.t.accent, if self.t.dark { 90 } else { 45 });
        } else if self.hovered(r) {
            self.c.round(r, 7, self.t.hover, 255);
        }
        self.hit(r, id);
    }

    /// A thin scroll bar at the right edge of `area`.
    pub fn scrollbar(&mut self, area: Rect, offset: i32, content: i32) {
        if content > area.h {
            let len = (area.h * area.h / content).max(24);
            let y = area.y + (area.h - len) * offset.clamp(0, content - area.h) / (content - area.h);
            self.c.round(Rect::new(area.right() - 7, y + 2, 4, len - 4), 2, self.t.dim, 120);
        }
    }

    pub fn label(&mut self, x: i32, y: i32, text: &str) {
        self.c.text(Font::Small, x, y, text, self.t.dim);
    }
}

/// More controls.
impl Ui<'_> {
    /// A square button with only an icon; `on` = switched on.
    pub fn tool(&mut self, r: Rect, icon: &str, on: bool, enabled: bool, id: u32) {
        if on {
            self.c.round(r, 7, self.t.accent, 255);
        } else if enabled && self.hovered(r) {
            self.c.round(r, 7, self.t.hover, 255);
        }
        let size = if icon.ends_with("20") { 20 } else { 16 };
        let color = if on { self.t.on_accent } else { self.t.text };
        self.c.icon_alpha(icon, r.x + (r.w - size) / 2, r.y + (r.h - size) / 2, color, if enabled { 255 } else { 90 });
        if enabled {
            self.hit(r, id);
        }
    }

    /// A word in a menu bar. Returns the x after it.
    pub fn menu_title(&mut self, x: i32, y: i32, label: &str, id: u32) -> i32 {
        let r = Rect::new(x, y, Font::Body.width(label) + 20, 26);
        if self.hovered(r) {
            self.c.round(r, 6, self.t.hover, 255);
        }
        self.c.text_center(Font::Body, r, label, self.t.text);
        self.hit(r, id);
        r.right() + 2
    }

    /// A row of choices of which one is on. Returns the x after it.
    pub fn choices(&mut self, mut x: i32, y: i32, labels: &[&str], on: usize, first_id: u32) -> i32 {
        for (i, label) in labels.iter().enumerate() {
            let r = Rect::new(x, y, Font::Body.width(label) + 22, 28);
            let color = if i == on { self.t.accent } else if self.hovered(r) { self.t.hover } else { self.t.card };
            self.c.round(r, 7, color, 255);
            if i != on {
                self.c.outline(r, 7, self.t.border, 255);
            }
            self.c.text_center(Font::Body, r, label, if i == on { self.t.on_accent } else { self.t.text });
            self.hit(r, first_id + i as u32);
            x = r.right() + 6;
        }
        x
    }

    /// An on/off switch.
    pub fn switch(&mut self, x: i32, y: i32, on: bool, id: u32) {
        let r = Rect::new(x, y, 40, 22);
        self.c.round(r, 11, if on { self.t.accent } else { self.t.border }, 255);
        self.c.circle(if on { r.right() - 11 } else { r.x + 11 }, r.y + 11, 8, 0xffffff);
        self.hit(r.grow(4), id);
    }

    /// A slider for 0..=max. Use `slider_value` when it is clicked or dragged.
    pub fn slider(&mut self, r: Rect, value: i32, max: i32, id: u32) {
        let y = r.y + r.h / 2;
        let knob = r.x + 7 + (r.w - 14) * value.clamp(0, max) / max.max(1);
        self.c.round(Rect::new(r.x, y - 2, r.w, 4), 2, self.t.border, 255);
        self.c.round(Rect::new(r.x, y - 2, knob - r.x, 4), 2, self.t.accent, 255);
        self.c.circle(knob, y, 7, self.t.accent);
        self.c.circle(knob, y, 4, 0xffffff);
        self.hit(r, id);
    }

    /// A bar that shows how full something is (0..=1000).
    pub fn meter(&mut self, r: Rect, part: u64, color: u32) {
        self.c.round(r, r.h / 2, self.t.border, 255);
        let w = (r.w as i64 * part.min(1000) as i64 / 1000) as i32;
        if w > 1 {
            self.c.round(Rect::new(r.x, r.y, w.max(r.h), r.h), r.h / 2, color, 255);
        }
    }
}

pub fn slider_value(r: Rect, x: i32, max: i32) -> i32 {
    ((x - r.x - 7) * max + (r.w - 14) / 2).div_euclid((r.w - 14).max(1)).clamp(0, max)
}

// ---------------------------------------------------------------------------
// One line of text that can be edited
// ---------------------------------------------------------------------------

#[derive(Default, Clone)]
pub struct Field {
    pub text: String, // ASCII, like our keyboard
    cursor: usize,
    anchor: usize, // the other end of the selection
}

impl Field {
    pub fn new(text: &str) -> Self {
        let text: String = text.chars().filter(|c| (' '..='~').contains(c)).collect();
        Field { cursor: text.len(), anchor: text.len(), text }
    }

    pub fn set(&mut self, text: &str) {
        *self = Field::new(text);
    }

    pub fn select_all(&mut self) {
        (self.anchor, self.cursor) = (0, self.text.len());
    }

    /// Select the name but not its ending, ready to be replaced.
    pub fn select_stem(&mut self) {
        let start = self.text.rfind('/').map_or(0, |i| i + 1);
        let end = self.text[start..].rfind('.').filter(|&i| i > 0).map_or(self.text.len(), |i| start + i);
        (self.anchor, self.cursor) = (start, end);
    }

    fn selection(&self) -> (usize, usize) {
        (self.anchor.min(self.cursor), self.anchor.max(self.cursor))
    }

    fn replace(&mut self, with: &str) {
        let (a, b) = self.selection();
        self.text.replace_range(a..b, with);
        self.cursor = a + with.len();
        self.anchor = self.cursor;
    }

    /// Returns false if the key means nothing here.
    pub fn key(&mut self, key: &Key) -> bool {
        let (a, b) = self.selection();
        let mut to = None;
        match key {
            Key::Char(c) if c.is_ascii() && self.text.len() < 500 => self.replace(c.encode_utf8(&mut [0; 4])),
            Key::Backspace => {
                if a == b {
                    self.anchor = a.saturating_sub(1);
                }
                self.replace("");
            }
            Key::Delete => {
                if a == b {
                    self.cursor = (b + 1).min(self.text.len());
                }
                self.replace("");
            }
            Key::Left => to = Some(if a != b && !shift_held() { a } else { self.cursor.saturating_sub(1) }),
            Key::Right => to = Some(if a != b && !shift_held() { b } else { (self.cursor + 1).min(self.text.len()) }),
            Key::Home | Key::Up => to = Some(0),
            Key::End | Key::Down => to = Some(self.text.len()),
            Key::Ctrl('a') => self.select_all(),
            Key::Ctrl('c') if a != b => clipboard::set_text(&self.text[a..b]),
            Key::Ctrl('x') if a != b => {
                clipboard::set_text(&self.text[a..b]);
                self.replace("");
            }
            Key::Ctrl('v') => {
                let text = clipboard::text().unwrap_or_default();
                let line: String = text.lines().next().unwrap_or("").chars().filter(|c| (' '..='~').contains(c)).take(500).collect();
                self.replace(&line);
            }
            _ => return false,
        }
        if let Some(to) = to {
            self.cursor = to;
            if !shift_held() {
                self.anchor = to;
            }
        }
        true
    }

    /// First letter that is visible in a field of this width.
    fn first(&self, width: i32) -> usize {
        let mut first = 0;
        while first < self.cursor && Font::Body.width(&self.text[first..self.cursor]) > width {
            first += 1;
        }
        first
    }

    /// Put the cursor where the user clicked; `x` counts from the text's start.
    pub fn click(&mut self, x: i32, width: i32, extend: bool) {
        let first = self.first(width);
        let n = (first..self.text.len()).take_while(|&i| Font::Body.width(&self.text[first..=i]) - 4 < x).count();
        self.cursor = first + n;
        if !extend {
            self.anchor = self.cursor;
        }
    }

    /// Draw the text inside `r` (the box itself is drawn by the caller).
    pub fn paint(&self, c: &mut Canvas, r: Rect, focused: bool, hint: &str) {
        let t = crate::theme::get();
        let y = r.y + (r.h - Font::Body.height()) / 2;
        if self.text.is_empty() {
            c.text_fit(Font::Body, r.x, y, hint, t.dim, r.w);
        }
        let first = if focused { self.first(r.w - 4) } else { 0 };
        let x_of = |i: usize| r.x + Font::Body.width(&self.text[first..i.max(first)]);
        let (a, b) = self.selection();
        let mut inner = c.clipped(r);
        if focused && a != b {
            inner.fill_alpha(Rect::new(x_of(a), y - 1, x_of(b) - x_of(a), Font::Body.height() + 2), t.accent, 110);
        }
        inner.text(Font::Body, r.x, y, &self.text[first..], t.text);
        if focused {
            inner.fill(Rect::new(x_of(self.cursor), y, 2, Font::Body.height()), t.accent);
        }
    }

    /// A complete input box inside a window.
    pub fn draw(&self, ui: &mut Ui, r: Rect, id: u32, focused: bool, icon: &str, hint: &str) {
        let t = ui.t;
        ui.c.round(r, 7, t.window, 255);
        ui.c.outline(r, 7, if focused { t.accent } else { t.border }, 255);
        if !icon.is_empty() {
            ui.c.icon(icon, r.x + 9, r.y + (r.h - 16) / 2, t.dim);
        }
        self.paint(&mut ui.c, Self::inner(r, icon), focused, hint);
        ui.hit_as(r, id, Pointer::Text);
    }

    pub fn inner(r: Rect, icon: &str) -> Rect {
        let left = if icon.is_empty() { 10 } else { 32 };
        Rect::new(r.x + left, r.y, r.w - left - 8, r.h)
    }
}

//! Building blocks for windows: buttons, cards, clickable areas.
//!
//! An app draws its whole window each time something changed. While drawing it
//! says which areas can be clicked (`hit`), each with a number of its choice.
//! When the user clicks, the desktop looks up the number and hands it back.

use crate::gfx::{Canvas, Font, Rect};
use crate::theme::Theme;
use crate::virtio::gpu::Pointer;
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

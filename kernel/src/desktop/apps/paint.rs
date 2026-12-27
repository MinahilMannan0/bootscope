//! Paint: draw with the mouse.

use crate::desktop::ui::Ui;
use crate::desktop::{App, Sys};
use crate::gfx::{Canvas, Font, Rect};
use crate::keyboard::Key;
use crate::virtio::gpu::Pointer;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

const COLORS: [u32; 12] = [
    0x1b2030, 0x6b7280, 0xffffff, 0xef4444, 0xf97316, 0xfacc15, 0x22c55e, 0x14b8a6, 0x3b82f6, 0x8b5cf6, 0xec4899, 0x92542a,
];
const SIZES: [i32; 4] = [2, 4, 8, 16]; // radius
const W: usize = 1600;
const H: usize = 1000;
const LEFT: i32 = 64;
const PAPER: u32 = 1;
const ERASER: u32 = 2;
const CLEAR: u32 = 3;
const UNDO: u32 = 4;
const COLOR: u32 = 10;
const SIZE: u32 = 30;

pub struct Paint {
    picture: Vec<u32>,
    before: Vec<u32>, // for undo
    color: usize,
    size: usize,
    eraser: bool,
    last: Option<(i32, i32)>,
}

impl Paint {
    pub fn new() -> Self {
        Paint { picture: vec![0xffffff; W * H], before: Vec::new(), color: 8, size: 1, eraser: false, last: None }
    }

    /// A smooth stroke: round dabs close together.
    fn stroke(&mut self, to: (i32, i32)) {
        let from = self.last.unwrap_or(to);
        let r = SIZES[self.size] * if self.eraser { 2 } else { 1 };
        let color = if self.eraser { 0xffffff } else { COLORS[self.color] };
        let mut c = Canvas::new(&mut self.picture, W, H);
        let steps = ((to.0 - from.0).abs().max((to.1 - from.1).abs()) / (r / 3).max(1)).max(1);
        for i in 0..=steps {
            c.circle(from.0 + (to.0 - from.0) * i / steps, from.1 + (to.1 - from.1) * i / steps, r, color);
        }
        self.last = Some(to);
    }
}

impl App for Paint {
    fn title(&self) -> String {
        String::from("Paint")
    }

    fn draw(&mut self, ui: &mut Ui, _sys: &mut Sys) {
        let t = ui.t;
        ui.c.fill(Rect::new(0, 0, LEFT, ui.h), t.title);
        ui.c.fill(Rect::new(LEFT - 1, 0, 1, ui.h), t.border);
        for (i, &color) in COLORS.iter().enumerate() {
            let (cx, cy) = (20 + (i as i32 % 2) * 24, 24 + (i as i32 / 2) * 25);
            if i == self.color && !self.eraser {
                ui.c.circle(cx, cy, 12, t.text);
                ui.c.circle(cx, cy, 10, t.title);
            }
            ui.c.circle(cx, cy, 8, color);
            ui.hit(Rect::new(cx - 12, cy - 12, 24, 24), COLOR + i as u32);
        }
        ui.c.fill(Rect::new(14, 170, LEFT - 28, 1), t.border);
        for (i, &r) in SIZES.iter().enumerate() {
            let cell = Rect::new(8 + (i as i32 % 2) * 24, 178 + (i as i32 / 2) * 28, 24, 26);
            if i == self.size {
                ui.c.round(cell, 6, t.accent, 90);
            }
            ui.c.circle(cell.x + 12, cell.y + 13, r.min(9), t.text);
            ui.hit(cell, SIZE + i as u32);
        }
        ui.c.fill(Rect::new(14, 240, LEFT - 28, 1), t.border);
        for (i, (icon, id)) in [("eraser-20", ERASER), ("rotate-ccw-20", UNDO), ("trash-2-20", CLEAR)].into_iter().enumerate() {
            let r = Rect::new(12, 250 + i as i32 * 38, 40, 34);
            ui.row(r, id == ERASER && self.eraser, id);
            ui.c.icon(icon, r.x + 10, r.y + 7, t.text);
        }
        // The visible part of the sheet
        let view = Rect::new(LEFT, 0, ui.w - LEFT, ui.h);
        ui.begin_view(view);
        ui.c.blit(LEFT, 0, &self.picture, W as i32, H as i32);
        ui.hit_as(view, PAPER, Pointer::Arrow);
        ui.end_view();
        if self.before.is_empty() {
            ui.c.text_center(Font::Body, view, "Hold the left button and draw", 0x98a0b0);
        }
    }

    fn click(&mut self, id: u32, (x, y): (i32, i32), _double: bool, _sys: &mut Sys) {
        match id {
            PAPER => {
                self.before.clone_from(&self.picture);
                self.last = None;
                self.stroke((x - LEFT, y));
            }
            ERASER => self.eraser = !self.eraser,
            CLEAR => {
                self.before.clone_from(&self.picture);
                self.picture.fill(0xffffff);
            }
            UNDO => {
                if !self.before.is_empty() {
                    core::mem::swap(&mut self.before, &mut self.picture);
                }
            }
            SIZE.. => self.size = (id - SIZE) as usize,
            _ => {
                self.color = (id - COLOR) as usize;
                self.eraser = false;
            }
        }
    }

    fn drag(&mut self, id: u32, (x, y): (i32, i32), _sys: &mut Sys) -> bool {
        if id == PAPER {
            self.stroke((x - LEFT, y));
        }
        id == PAPER
    }

    fn key(&mut self, key: &Key, sys: &mut Sys) -> bool {
        let undo = matches!(key, Key::Ctrl('z'));
        if undo {
            self.click(UNDO, (0, 0), false, sys);
        }
        undo
    }
}

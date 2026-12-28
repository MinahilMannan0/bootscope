//! Paint: brushes, shapes, fill, text, moving parts around, and PNG files.

use crate::clipboard::{self, Clip};
use crate::desktop::overlay::{item, line, Choice, Dialog};
use crate::desktop::ui::{slider_value, Ui};
use crate::desktop::{App, Request, Sys};
use crate::fs;
use crate::gfx::{mix, Canvas, Font, Rect};
use crate::keyboard::{ctrl_held, shift_held, Key};
use crate::picture::{self, Picture};
use crate::theme;
use crate::virtio::gpu::Pointer;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

const COLORS: [u32; 28] = [
    0x000000, 0x374151, 0x6b7280, 0x9ca3af, 0x7f1d1d, 0xef4444, 0xf97316, 0xfacc15, 0x84cc16, 0x16a34a, 0x0d9488, 0x0ea5e9, 0x2563eb, 0x7c3aed,
    0xffffff, 0xe5e7eb, 0xd6b48a, 0x92542a, 0xfca5a5, 0xfdba74, 0xfde68a, 0xd9f99d, 0x86efac, 0x99f6e4, 0xbae6fd, 0x93c5fd, 0xc4b5fd, 0xf0abfc,
];

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Brush, Spray, Eraser, Fill, Picker, Text, Line, Arrow, Box, Ellipse, Triangle, Select,
}

const TOOLS: [(Tool, &str, &str); 12] = [
    (Tool::Brush, "brush-20", "Brush"), (Tool::Spray, "spray-can-20", "Spray can"), (Tool::Eraser, "eraser-20", "Eraser"),
    (Tool::Fill, "paint-bucket-20", "Fill an area"), (Tool::Picker, "pipette-20", "Pick a colour"), (Tool::Text, "type-20", "Text"),
    (Tool::Line, "slash-20", "Line"), (Tool::Arrow, "arrow-up-right-20", "Arrow"), (Tool::Box, "square-20", "Rectangle"),
    (Tool::Ellipse, "circle-20", "Circle"), (Tool::Triangle, "triangle-20", "Triangle"), (Tool::Select, "square-dashed-20", "Select and move"),
];

const PAPER: u32 = 1;
const MENUS: u32 = 10; // File, Edit, Image
const UNDO: u32 = 14;
const REDO: u32 = 15;
const ZOOM_OUT: u32 = 16;
const ZOOM_IN: u32 = 17;
const ZOOM_100: u32 = 18;
const TOOL: u32 = 30;
const COLOR: u32 = 60;
const SLIDERS: u32 = 100; // red, green, blue, size
const FILLED: u32 = 110;

// Lines in the menus
const M_NEW: u32 = 1;
const M_OPEN: u32 = 2;
const M_SAVE: u32 = 3;
const M_SAVE_AS: u32 = 4;
const M_UNDO: u32 = 5;
const M_REDO: u32 = 6;
const M_CUT: u32 = 7;
const M_COPY: u32 = 8;
const M_PASTE: u32 = 9;
const M_DELETE: u32 = 10;
const M_ALL: u32 = 11;
const M_SIZE: u32 = 12;
const M_SCALE: u32 = 13;
const M_CROP: u32 = 14;
const M_ROTATE: u32 = 15;
const M_FLIP_H: u32 = 16;
const M_FLIP_V: u32 = 17;
const M_INVERT: u32 = 18;
const M_GREY: u32 = 19;
const M_CLEAR: u32 = 20;
const M_WALLPAPER: u32 = 21;

const TOP: i32 = 40;
const LEFT: i32 = 88;
const BOTTOM: i32 = 78;
const ZOOMS: [i32; 7] = [25, 50, 75, 100, 200, 400, 800];
const MAX_SIDE: usize = 3000;
/// Memory for undo, in pixels (4 bytes each).
const UNDO_PIXELS: usize = 12_000_000;
const WHITE: u32 = 0xffffff;

pub struct Paint {
    path: Option<String>,
    changed: bool,
    pic: Picture,
    undo: Vec<Picture>,
    redo: Vec<Picture>,
    tool: Tool,
    color: u32,
    size: i32, // radius of the brush
    filled: bool,
    zoom: usize,
    scroll: (i32, i32),
    view: Rect,      // the visible part of the window
    origin: (i32, i32), // where the picture's corner is in the window
    start: (i32, i32),
    last: (i32, i32),
    selection: Option<Rect>,
    moving: bool, // the drag began inside the selection
    floating: Option<Picture>, // selected pixels that were lifted off the paper
    text: Option<((i32, i32), String)>,
    random: u32,
}

/// Row by row, how much of each pixel a shape covers. Every pixel row is
/// sampled four times, which gives smooth edges without slow mathematics.
fn fill_spans(c: &mut Canvas, area: Rect, color: u32, spans: impl Fn(i32) -> [Option<(i32, i32)>; 2]) {
    let (w, clip) = (area.w.max(0) as usize, c.clip());
    let mut cover = vec![0i32; w + 1];
    for y in area.y.max(clip.y)..area.bottom().min(clip.bottom()) {
        cover.fill(0);
        for sub in 0..4 {
            // The first span counts, the second is cut out of it (1/16 pixels).
            for (span, sign) in spans(y * 16 + sub * 4 + 2).into_iter().zip([1, -1]) {
                let Some((l, r)) = span else { continue };
                let (l, r) = ((l - area.x * 16).max(0), (r - area.x * 16).min(area.w * 16));
                let mut x = l;
                while x < r {
                    let end = ((x / 16 + 1) * 16).min(r);
                    cover[(x / 16) as usize] += (end - x) * 4 * sign;
                    x = end;
                }
            }
        }
        for (i, &a) in cover[..w].iter().enumerate().filter(|(_, a)| **a > 0) {
            let x = area.x + i as i32;
            if x >= clip.x && x < clip.right() {
                let p = &mut c.px[y as usize * c.stride + x as usize];
                *p = mix(*p, color, a.min(255) as u32);
            }
        }
    }
}

fn thick_line(c: &mut Canvas, a: (i32, i32), b: (i32, i32), r: i32, color: u32) {
    let steps = ((b.0 - a.0).abs().max((b.1 - a.1).abs()) / (r / 3).max(1)).max(1);
    for i in 0..=steps {
        let (x, y) = (a.0 + (b.0 - a.0) * i / steps, a.1 + (b.1 - a.1) * i / steps);
        if r <= 1 { c.fill(Rect::new(x, y, r + 1, r + 1), color) } else { c.circle(x, y, r, color) }
    }
}

/// The rectangle between two corners, whichever way it was drawn.
fn between(a: (i32, i32), b: (i32, i32)) -> Rect {
    Rect::new(a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs())
}

fn slider_area(i: i32, h: i32) -> Rect {
    if i == 3 { Rect::new(LEFT + 556, h - BOTTOM + 38, 110, 18) } else { Rect::new(LEFT + 396, h - BOTTOM + 11 + i * 20, 100, 18) }
}

impl Paint {
    pub fn new() -> Self {
        Paint {
            path: None, changed: false, pic: Picture { w: 960, h: 600, px: vec![WHITE; 960 * 600] }, undo: Vec::new(), redo: Vec::new(),
            tool: Tool::Brush, color: 0x2563eb, size: 4, filled: false, zoom: 3, scroll: (0, 0), view: Rect::default(), origin: (0, 0),
            start: (0, 0), last: (0, 0), selection: None, moving: false, floating: None, text: None, random: crate::interrupts::ticks() as u32 | 1,
        }
    }

    fn canvas(&mut self) -> Canvas<'_> {
        Canvas::new(&mut self.pic.px, self.pic.w, self.pic.h)
    }

    fn whole(&self) -> Rect {
        Rect::new(0, 0, self.pic.w as i32, self.pic.h as i32)
    }

    fn to_picture(&self, (x, y): (i32, i32)) -> (i32, i32) {
        let z = ZOOMS[self.zoom];
        ((x - self.origin.0) * 100 / z, (y - self.origin.1) * 100 / z)
    }

    // --- undo ------------------------------------------------------------------

    /// Remember the picture as it is now, before changing it.
    fn remember(&mut self) {
        self.undo.push(self.pic.clone());
        self.redo.clear();
        self.changed = true;
        while self.undo.len() > 1 && self.undo.iter().map(|p| p.px.len()).sum::<usize>() > UNDO_PIXELS {
            self.undo.remove(0);
        }
    }

    fn step(&mut self, back: bool) {
        self.text = None;
        if self.floating.take().is_some() && back {
            self.selection = None; // the lifted pixels go back with the undo
        }
        let from = if back { &mut self.undo } else { &mut self.redo };
        if let Some(p) = from.pop() {
            let now = core::mem::replace(&mut self.pic, p);
            if back { self.redo.push(now) } else { self.undo.push(now) }
            self.changed = true;
        }
        self.selection = None;
    }

    // --- selection ---------------------------------------------------------------

    /// Put lifted pixels back onto the paper and finish typing.
    fn settle(&mut self) {
        if let (Some(p), Some(r)) = (self.floating.take(), self.selection) {
            self.canvas().blit(r.x, r.y, &p.px, p.w as i32, p.h as i32);
        }
        if let Some((at, text)) = self.text.take().filter(|t| !t.1.is_empty()) {
            self.remember();
            let (font, color) = (self.font(), self.color);
            self.canvas().text(font, at.0, at.1, &text, color);
        }
    }

    fn cut_out(&self, r: Rect) -> Picture {
        let r = r.intersect(&self.whole());
        let mut px = Vec::with_capacity((r.w * r.h) as usize);
        for y in r.y..r.bottom() {
            let at = y as usize * self.pic.w + r.x as usize;
            px.extend_from_slice(&self.pic.px[at..at + r.w as usize]);
        }
        Picture { w: r.w as usize, h: r.h as usize, px }
    }

    fn lift(&mut self) {
        if self.floating.is_none() {
            if let Some(r) = self.selection {
                self.remember();
                self.floating = Some(self.cut_out(r));
                self.canvas().fill(r, WHITE);
            }
        }
    }

    fn copy(&self) {
        let p = match (&self.floating, self.selection) {
            (Some(p), _) => p.clone(),
            (None, Some(r)) => self.cut_out(r),
            (None, None) => self.pic.clone(),
        };
        clipboard::set(Clip::Picture { w: p.w, h: p.h, px: p.px });
    }

    fn paste(&mut self, sys: &mut Sys) {
        let p = match clipboard::get() {
            Clip::Picture { w, h, px } => Picture { w, h, px },
            Clip::Files { paths, .. } => match paths.first().and_then(|p| sys.shell.fs().get(p)).map(|f| picture::decode(&f.data)) {
                Some(Ok(p)) => p,
                _ => return,
            },
            _ => return,
        };
        self.settle();
        self.remember();
        let (x, y) = self.to_picture((self.view.x + 12, self.view.y + 12));
        self.tool = Tool::Select;
        self.selection = Some(Rect::new(x.max(0), y.max(0), p.w as i32, p.h as i32));
        self.floating = Some(p);
    }

    // --- drawing -------------------------------------------------------------------

    fn font(&self) -> Font {
        match self.size {
            0..=2 => Font::Body,
            3..=5 => Font::Title,
            _ => Font::Huge,
        }
    }

    fn stroke(&mut self, from: (i32, i32), to: (i32, i32)) {
        let (r, color) = if self.tool == Tool::Eraser { (self.size * 2 + 2, WHITE) } else { (self.size, self.color) };
        thick_line(&mut self.canvas(), from, to, r, color);
    }

    fn next_random(&mut self) -> u32 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        self.random
    }

    fn spray(&mut self, (x, y): (i32, i32)) {
        let r = self.size * 4 + 6;
        for _ in 0..r * 2 {
            let (a, b) = (self.next_random(), self.next_random());
            let (dx, dy) = ((a % (2 * r) as u32) as i32 - r, (b % (2 * r) as u32) as i32 - r);
            if dx * dx + dy * dy < r * r {
                let color = self.color;
                self.canvas().fill(Rect::new(x + dx, y + dy, 1, 1), color);
            }
        }
    }

    /// Fill the area of similar colour around a point ("flood fill").
    fn flood(&mut self, (x, y): (i32, i32)) {
        let (w, h) = (self.pic.w, self.pic.h);
        let (start, color) = (self.pic.px[y as usize * w + x as usize], self.color);
        let like = |p: u32| [16, 8, 0].iter().all(|s| (p >> s & 255).abs_diff(start >> s & 255) <= 48);
        let mut done = vec![false; w * h];
        let mut todo = vec![(x as usize, y as usize)];
        while let Some((x, y)) = todo.pop() {
            let row = y * w;
            if done[row + x] {
                continue;
            }
            let (mut l, mut r) = (x, x);
            while l > 0 && !done[row + l - 1] && like(self.pic.px[row + l - 1]) {
                l -= 1;
            }
            while r + 1 < w && !done[row + r + 1] && like(self.pic.px[row + r + 1]) {
                r += 1;
            }
            for i in l..=r {
                done[row + i] = true;
                self.pic.px[row + i] = color;
            }
            for ny in [y.wrapping_sub(1), y + 1].into_iter().filter(|&n| n < h) {
                let mut open = false;
                for i in l..=r {
                    let fits = !done[ny * w + i] && like(self.pic.px[ny * w + i]);
                    if fits && !open {
                        todo.push((i, ny));
                    }
                    open = fits;
                }
            }
        }
    }

    /// Draw the shape between the point where the drag began and `to`.
    fn shape(&mut self, to: (i32, i32)) {
        let (a, mut b) = (self.start, to);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        if shift_held() {
            // Shift keeps squares square and lines straight.
            if matches!(self.tool, Tool::Line | Tool::Arrow) && dx.abs() > dy.abs() * 2 {
                b.1 = a.1;
            } else if matches!(self.tool, Tool::Line | Tool::Arrow) && dy.abs() > dx.abs() * 2 {
                b.0 = a.0;
            } else {
                let n = dx.abs().max(dy.abs());
                b = (a.0 + n * dx.signum(), a.1 + n * dy.signum());
            }
        }
        let (tool, r, color, filled) = (self.tool, self.size, self.color, self.filled);
        let area = between(a, b);
        let mut c = self.canvas();
        match tool {
            Tool::Line => thick_line(&mut c, a, b, r, color),
            Tool::Arrow => {
                thick_line(&mut c, a, b, r, color);
                let (dx, dy) = ((b.0 - a.0) as i64, (b.1 - a.1) as i64);
                let len = ((dx * dx + dy * dy) as u64).isqrt().max(1) as i64;
                let n = (r as i64 * 5 + 10).min(len);
                for side in [-1, 1] {
                    // Back along the line, and a little to the side.
                    let tip = (b.0 as i64 - (dx * 9 - dy * 5 * side) * n / len / 10, b.1 as i64 - (dy * 9 + dx * 5 * side) * n / len / 10);
                    thick_line(&mut c, b, (tip.0 as i32, tip.1 as i32), r, color);
                }
            }
            Tool::Box if filled => c.fill(area, color),
            Tool::Box => {
                let t = (r * 2).max(1);
                for side in [Rect::new(area.x, area.y, area.w, t), Rect::new(area.x, area.bottom() - t, area.w, t),
                             Rect::new(area.x, area.y, t, area.h), Rect::new(area.right() - t, area.y, t, area.h)] {
                    c.fill(side.intersect(&area), color);
                }
            }
            Tool::Ellipse if !area.is_empty() => {
                let (cx, cy) = (area.x * 16 + area.w * 8, area.y * 16 + area.h * 8);
                let (rx, ry) = (area.w as i64 * 8, area.h as i64 * 8);
                let thick = (r as i64 * 2).max(1) * 16;
                let half = |rx: i64, ry: i64, y: i32| -> Option<(i32, i32)> {
                    let dy = (y - cy) as i64;
                    if rx <= 0 || ry <= 0 || dy.abs() >= ry {
                        return None;
                    }
                    let x = (rx * ((ry * ry - dy * dy) as u64).isqrt() as i64 / ry) as i32;
                    Some((cx - x, cx + x))
                };
                fill_spans(&mut c, area, color, |y| [half(rx, ry, y), if filled { None } else { half(rx - thick, ry - thick, y) }]);
            }
            Tool::Triangle if !area.is_empty() => {
                let (top, l, rt) = ((area.x + area.w / 2, area.y), (area.x, area.bottom() - 1), (area.right() - 1, area.bottom() - 1));
                if filled {
                    let h = area.h * 16;
                    fill_spans(&mut c, area, color, |y| {
                        let down = y - area.y * 16;
                        let (mid, half) = (area.x * 16 + area.w * 8, (area.w as i64 * 8 * down as i64 / h as i64) as i32);
                        [Some((mid - half, mid + half)), None]
                    });
                } else {
                    for (a, b) in [(top, l), (l, rt), (rt, top)] {
                        thick_line(&mut c, a, b, r, color);
                    }
                }
            }
            _ => {}
        }
    }

    // --- whole picture ---------------------------------------------------------------

    fn change_all(&mut self, id: u32) {
        self.settle();
        let selected = self.selection.map(|r| r.intersect(&self.whole())).filter(|r| !r.is_empty());
        if id == M_CROP && selected.is_none() {
            return;
        }
        self.remember();
        let (w, h) = (self.pic.w, self.pic.h);
        match id {
            M_CROP => self.pic = self.cut_out(selected.unwrap_or_default()),
            M_ROTATE => {
                let px = (0..w).flat_map(|x| (0..h).rev().map(move |y| (x, y))).map(|(x, y)| self.pic.px[y * w + x]).collect();
                self.pic = Picture { w: h, h: w, px };
            }
            M_FLIP_H => self.pic.px.chunks_mut(w).for_each(|row| row.reverse()),
            M_FLIP_V => {
                self.pic.px.reverse();
                self.pic.px.chunks_mut(w).for_each(|row| row.reverse());
            }
            M_INVERT => self.pic.px.iter_mut().for_each(|p| *p ^= WHITE),
            M_GREY => self.pic.px.iter_mut().for_each(|p| {
                let v = ((*p >> 16 & 255) * 77 + (*p >> 8 & 255) * 150 + (*p & 255) * 29) >> 8;
                *p = v * 0x010101;
            }),
            _ => self.pic.px.fill(WHITE),
        }
        self.selection = None;
    }

    fn save_to(&mut self, path: String, sys: &mut Sys) {
        self.settle();
        let png = picture::encode_png(self.pic.w, self.pic.h, &self.pic.px);
        let size = fs::size_text(png.len());
        let result = sys.shell.change_files(|fs| {
            fs.ensure_home();
            fs.write_bytes(&path, png)
        });
        sys.ask(match result {
            Ok(()) => {
                self.changed = false;
                self.path = Some(path.clone());
                Request::Toast("check-20", theme::GREEN, String::from("Picture saved"), format!("{path} ({size})"))
            }
            Err(e) => Request::Toast("info-20", theme::ORANGE, String::from("Could not save"), format!("{e}")),
        });
    }

    fn save(&mut self, sys: &mut Sys) {
        // We can only write PNG, so a JPEG photo is saved as a new file.
        match self.path.clone().filter(|p| fs::extension(p) == "png") {
            Some(path) => self.save_to(path, sys),
            None => self.ask_name(sys),
        }
    }

    fn ask_name(&self, sys: &mut Sys) {
        let name = match &self.path {
            Some(p) => format!("{}.png", p.rsplit_once('.').map_or(p.as_str(), |s| s.0)),
            None => sys.shell.fs().free_path("/Pictures", "drawing.png"),
        };
        sys.ask(Request::Dialog(Dialog::ask(M_SAVE_AS, "Save the picture", "Folder and name:", &name, "Save")));
    }

    fn load(&mut self, path: &str, sys: &mut Sys) {
        let result = sys.shell.fs().get(path).ok_or("the file is gone").and_then(|f| picture::decode(&f.data));
        match result {
            Ok(pic) => {
                let (tool, color, size) = (self.tool, self.color, self.size);
                *self = Paint { path: Some(String::from(path)), pic, tool, color, size, ..Paint::new() };
                // Large photos start small enough to be seen whole.
                self.zoom = ZOOMS[..4].iter().rposition(|z| self.pic.w as i32 * z <= 80000 && self.pic.h as i32 * z <= 50000).unwrap_or(0);
            }
            Err(e) => sys.ask(Request::Toast("info-20", theme::ORANGE, String::from("Could not open it"), String::from(e))),
        }
    }

    fn set_zoom(&mut self, zoom: usize) {
        // Keep the middle of the view in the middle.
        let mid = (self.view.x + self.view.w / 2, self.view.y + self.view.h / 2);
        let (x, y) = self.to_picture(mid);
        self.zoom = zoom.min(ZOOMS.len() - 1);
        let z = ZOOMS[self.zoom];
        self.scroll = (x * z / 100 - self.view.w / 2, y * z / 100 - self.view.h / 2);
    }

    fn draw_tools(&self, ui: &mut Ui) {
        let t = ui.t;
        ui.c.fill(Rect::new(0, 0, ui.w, TOP), t.title);
        ui.c.fill(Rect::new(0, TOP, LEFT, ui.h - TOP), t.title);
        ui.c.fill(Rect::new(0, ui.h - BOTTOM, ui.w, BOTTOM), t.title);
        ui.c.fill(Rect::new(0, TOP - 1, ui.w, 1), t.border);
        ui.c.fill(Rect::new(0, ui.h - BOTTOM, ui.w, 1), t.border);
        ui.c.fill(Rect::new(LEFT - 1, TOP, 1, ui.h - TOP - BOTTOM), t.border);
        let mut x = 8;
        for (i, name) in ["File", "Edit", "Image"].into_iter().enumerate() {
            x = ui.menu_title(x, 7, name, MENUS + i as u32);
        }
        ui.tool(Rect::new(x + 10, 5, 30, 30), "undo-2-16", false, !self.undo.is_empty(), UNDO);
        ui.tool(Rect::new(x + 42, 5, 30, 30), "redo-2-16", false, !self.redo.is_empty(), REDO);
        let name = TOOLS.iter().find(|t| t.0 == self.tool).map_or("", |t| t.2);
        ui.label(x + 88, 13, name);
        ui.tool(Rect::new(ui.w - 40, 5, 30, 30), "zoom-in-16", false, self.zoom + 1 < ZOOMS.len(), ZOOM_IN);
        let z = Rect::new(ui.w - 92, 7, 52, 26);
        ui.c.text_center(Font::Body, z, &format!("{}%", ZOOMS[self.zoom]), t.text);
        ui.hit(z, ZOOM_100);
        ui.tool(Rect::new(ui.w - 122, 5, 30, 30), "zoom-out-16", false, self.zoom > 0, ZOOM_OUT);
        let size = format!("{} x {}", self.pic.w, self.pic.h);
        ui.label(ui.w - 134 - Font::Small.width(&size), 13, &size);
        for (i, (tool, icon, _)) in TOOLS.iter().enumerate() {
            let r = Rect::new(7 + (i as i32 % 2) * 37, TOP + 8 + (i as i32 / 2) * 37, 35, 35);
            ui.tool(r, icon, self.tool == *tool, true, TOOL + i as u32);
        }

        // Colours
        let y = ui.h - BOTTOM;
        ui.c.round(Rect::new(14, y + 12, LEFT - 28, 54), 9, t.border, 255);
        ui.c.round(Rect::new(15, y + 13, LEFT - 30, 52), 8, self.color, 255);
        for (i, &color) in COLORS.iter().enumerate() {
            let (cx, cy) = (LEFT + 18 + (i as i32 % 14) * 25, y + 26 + (i as i32 / 14) * 27);
            if color == self.color {
                ui.c.circle(cx, cy, 12, t.accent);
                ui.c.circle(cx, cy, 10, t.title);
            } else {
                ui.c.circle(cx, cy, 9, t.border);
            }
            ui.c.circle(cx, cy, 8, color);
            ui.hit(Rect::new(cx - 12, cy - 13, 24, 26), COLOR + i as u32);
        }
        for (i, (name, shift)) in [("R", 16), ("G", 8), ("B", 0)].into_iter().enumerate() {
            let r = slider_area(i as i32, ui.h);
            ui.label(r.x - 16, r.y + 2, name);
            ui.slider(r, (self.color >> shift & 255) as i32, 255, SLIDERS + i as u32);
        }
        let r = slider_area(3, ui.h);
        ui.label(r.x, r.y - 22, &format!("Size {}", self.size));
        ui.slider(r, self.size - 1, 39, SLIDERS + 3);
        if ui.w > LEFT + 750 {
            ui.label(r.right() + 20, r.y - 22, "Filled");
            ui.switch(r.right() + 20, r.y - 2, self.filled, FILLED);
        }
    }
}

impl App for Paint {
    fn title(&self) -> String {
        let name = self.path.as_ref().map_or("new picture", |p| fs::name_of(p));
        format!("Paint: {name}{}", if self.changed { " (not saved)" } else { "" })
    }

    fn draw(&mut self, ui: &mut Ui, _sys: &mut Sys) {
        let t = ui.t;
        self.draw_tools(ui);
        self.view = Rect::new(LEFT, TOP, ui.w - LEFT, ui.h - TOP - BOTTOM);
        let (view, z) = (self.view, ZOOMS[self.zoom]);
        let (w, h) = (self.pic.w as i32 * z / 100, self.pic.h as i32 * z / 100);
        let place = |view: i32, size: i32, scroll: &mut i32| {
            *scroll = (*scroll).clamp(0, (size + 24 - view).max(0));
            if size + 24 <= view { (view - size) / 2 } else { 12 - *scroll }
        };
        self.origin = (view.x + place(view.w, w, &mut self.scroll.0), view.y + place(view.h, h, &mut self.scroll.1));
        let (ox, oy) = self.origin;
        ui.begin_view(view);
        ui.c.fill(view, if t.dark { 0x2a2e39 } else { 0xd5dae3 });
        ui.c.fill(Rect::new(ox + 3, oy + 3, w, h), if t.dark { 0x1d2028 } else { 0xb9c0cc });
        ui.c.blit_scaled(Rect::new(ox, oy, w, h), &self.pic.px, self.pic.w as i32, self.pic.h as i32);
        let on_screen = |r: Rect| Rect::new(ox + r.x * z / 100, oy + r.y * z / 100, r.w * z / 100, r.h * z / 100);
        if let Some(r) = self.selection {
            let s = on_screen(r);
            if let Some(p) = &self.floating {
                ui.c.blit_scaled(s, &p.px, p.w as i32, p.h as i32);
            }
            // A dashed frame is visible on every colour.
            for i in (0..(s.w + s.h) * 2).step_by(4) {
                let (x, y) = if i < s.w { (s.x + i, s.y) } else if i < s.w + s.h { (s.right(), s.y + i - s.w) }
                    else if i < 2 * s.w + s.h { (s.x + i - s.w - s.h, s.bottom()) } else { (s.x, s.y + i - 2 * s.w - s.h) };
                ui.c.fill(Rect::new(x, y, 3, 3), if i / 4 % 2 == 0 { 0x111111 } else { WHITE });
            }
        }
        if let Some((at, text)) = &self.text {
            let font = self.font();
            let (x, y) = (ox + at.0 * z / 100, oy + at.1 * z / 100);
            let end = ui.c.text(font, x, y, text, self.color);
            ui.c.fill(Rect::new(end + 1, y, 2, font.height()), t.accent);
            if text.is_empty() {
                ui.c.text(Font::Small, x + 8, y + 4, "Type, then press Enter", 0x8a93a5);
            }
        }
        ui.hit_as(view, PAPER, if self.tool == Tool::Text { Pointer::Text } else { Pointer::Arrow });
        ui.end_view();
        if self.undo.is_empty() && self.path.is_none() && self.text.is_none() {
            ui.c.text_center(Font::Body, view, "Hold the left button and draw", 0x98a0b0);
        }
    }

    fn click(&mut self, id: u32, pos: (i32, i32), _double: bool, sys: &mut Sys) {
        match id {
            PAPER => {
                let at = self.to_picture(pos);
                let on_paper = self.whole().has(at.0, at.1);
                (self.start, self.last) = (at, at);
                self.moving = self.tool == Tool::Select && self.selection.is_some_and(|r| r.has(at.0, at.1));
                if !self.moving {
                    self.settle();
                    self.selection = None;
                }
                match self.tool {
                    Tool::Brush | Tool::Eraser => {
                        self.remember();
                        self.stroke(at, at);
                    }
                    Tool::Spray => {
                        self.remember();
                        self.spray(at);
                    }
                    Tool::Fill if on_paper => {
                        self.remember();
                        self.flood(at);
                    }
                    Tool::Picker if on_paper => self.color = self.pic.px[at.1 as usize * self.pic.w + at.0 as usize],
                    Tool::Text => self.text = Some(((at.0, at.1 - self.font().height() / 2), String::new())),
                    Tool::Line | Tool::Arrow | Tool::Box | Tool::Ellipse | Tool::Triangle => self.remember(),
                    _ => {}
                }
            }
            MENUS => sys.ask(Request::Menu(vec![
                item("file-plus-16", "New picture", "Ctrl+N", M_NEW, true), item("folder-open-16", "Open", "Ctrl+O", M_OPEN, true), line(),
                item("save-16", "Save", "Ctrl+S", M_SAVE, true), item("save-16", "Save with a new name", "", M_SAVE_AS, true),
            ], Some((8, TOP - 4)))),
            11 => {
                let s = self.selection.is_some();
                sys.ask(Request::Menu(vec![
                    item("undo-2-16", "Undo", "Ctrl+Z", M_UNDO, !self.undo.is_empty()), item("redo-2-16", "Redo", "Ctrl+Y", M_REDO, !self.redo.is_empty()), line(),
                    item("scissors-16", "Cut", "Ctrl+X", M_CUT, s), item("copy-16", "Copy", "Ctrl+C", M_COPY, true),
                    item("clipboard-paste-16", "Paste", "Ctrl+V", M_PASTE, clipboard::has_picture() || clipboard::has_files()),
                    item("trash-2-16", "Delete the selection", "Del", M_DELETE, s), line(), item("square-dashed-16", "Select all", "Ctrl+A", M_ALL, true),
                ], Some((54, TOP - 4))));
            }
            12 => sys.ask(Request::Menu(vec![
                item("square-16", "Paper size", "", M_SIZE, true), item("zoom-in-16", "Scale the picture", "", M_SCALE, true),
                item("crop-16", "Crop to the selection", "", M_CROP, self.selection.is_some()), line(),
                item("rotate-cw-16", "Turn right", "Ctrl+R", M_ROTATE, true), item("flip-horizontal-16", "Mirror left and right", "", M_FLIP_H, true),
                item("arrow-up-16", "Mirror up and down", "", M_FLIP_V, true), line(),
                item("sun-16", "Invert the colours", "", M_INVERT, true), item("moon-16", "Black and white", "", M_GREY, true), line(),
                item("monitor-16", "Use as wallpaper", "", M_WALLPAPER, true),
                item("trash-2-16", "Clear everything", "", M_CLEAR, true),
            ], Some((100, TOP - 4)))),
            UNDO => self.menu(M_UNDO, sys),
            REDO => self.menu(M_REDO, sys),
            ZOOM_IN => self.set_zoom(self.zoom + 1),
            ZOOM_OUT => self.set_zoom(self.zoom.saturating_sub(1)),
            ZOOM_100 => self.set_zoom(3),
            TOOL..COLOR => {
                self.settle();
                self.selection = None;
                self.tool = TOOLS[(id - TOOL) as usize].0;
            }
            COLOR..SLIDERS => self.color = COLORS[(id - COLOR) as usize],
            FILLED => self.filled = !self.filled,
            _ => {
                self.drag(id, pos, sys);
            }
        }
    }

    fn drag(&mut self, id: u32, pos: (i32, i32), _sys: &mut Sys) -> bool {
        if (SLIDERS..FILLED).contains(&id) {
            let i = (id - SLIDERS) as i32;
            let r = slider_area(i, self.view.bottom() + BOTTOM);
            if i == 3 {
                self.size = slider_value(r, pos.0, 39) + 1;
            } else {
                let shift = 16 - i * 8;
                self.color = self.color & !(255 << shift) | (slider_value(r, pos.0, 255) as u32) << shift;
            }
            return true;
        }
        if id != PAPER {
            return false;
        }
        let at = self.to_picture(pos);
        match self.tool {
            Tool::Brush | Tool::Eraser => self.stroke(self.last, at),
            Tool::Spray => self.spray(at),
            Tool::Picker if self.whole().has(at.0, at.1) => self.color = self.pic.px[at.1 as usize * self.pic.w + at.0 as usize],
            Tool::Line | Tool::Arrow | Tool::Box | Tool::Ellipse | Tool::Triangle => {
                // Start again from the picture without the shape.
                if let Some(clean) = self.undo.last() {
                    self.pic.px.copy_from_slice(&clean.px);
                }
                self.shape(at);
            }
            Tool::Select => match self.selection {
                Some(r) if self.moving => {
                    self.lift();
                    self.selection = Some(r.shift(at.0 - self.last.0, at.1 - self.last.1));
                }
                _ => self.selection = Some(between(self.start, at).intersect(&self.whole())).filter(|r| !r.is_empty()),
            },
            _ => return false,
        }
        self.last = at;
        true
    }

    fn context(&mut self, id: Option<u32>, pos: (i32, i32), sys: &mut Sys) {
        if id == Some(PAPER) {
            self.click(11, pos, false, sys);
            if let Some(Request::Menu(_, at)) = sys.requests.last_mut() {
                *at = None; // at the pointer instead of below "Edit"
            }
        }
    }

    fn menu(&mut self, id: u32, sys: &mut Sys) {
        match id {
            M_WALLPAPER => {
                self.settle();
                super::use_as_wallpaper(self.pic.clone(), sys);
            }
            M_NEW if self.changed => sys.ask(Request::Dialog(Dialog::confirm(M_NEW, "Start a new picture?", "The current picture is not saved.", "Throw away"))),
            M_NEW => *self = Paint { tool: self.tool, color: self.color, size: self.size, ..Paint::new() },
            M_OPEN => {
                let list = sys.shell.fs().search("/", ".").iter().filter(|f| fs::is_picture(&f.path))
                    .map(|f| Choice { icon: "image-16", label: f.path.clone(), value: f.path.clone() }).collect();
                sys.ask(Request::Dialog(Dialog::pick(M_OPEN, "Open a picture", list, "Open")));
            }
            M_SAVE => self.save(sys),
            M_SAVE_AS => self.ask_name(sys),
            M_UNDO => self.step(true),
            M_REDO => self.step(false),
            M_COPY => self.copy(),
            M_CUT | M_DELETE => {
                if id == M_CUT {
                    self.copy();
                }
                self.lift(); // leaves white paper behind
                (self.floating, self.selection) = (None, None);
            }
            M_PASTE => self.paste(sys),
            M_ALL => {
                self.settle();
                self.tool = Tool::Select;
                self.selection = Some(self.whole());
            }
            M_SIZE | M_SCALE => {
                let title = if id == M_SIZE { "Paper size" } else { "Scale the picture" };
                sys.ask(Request::Dialog(Dialog::ask(id, title, "Width x height, in pixels:", &format!("{} x {}", self.pic.w, self.pic.h), "Change")));
            }
            _ => self.change_all(id),
        }
    }

    fn answer(&mut self, tag: u32, value: String, sys: &mut Sys) {
        match tag {
            M_NEW => {
                self.changed = false;
                self.menu(M_NEW, sys);
            }
            M_OPEN => self.open_file(&value, sys),
            M_SAVE_AS => {
                let mut path = if value.starts_with('/') { value } else { fs::join("/Pictures", &value) };
                if fs::extension(&path) != "png" {
                    path += ".png";
                }
                self.save_to(path, sys);
            }
            _ => {
                let mut n = value.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse::<usize>().unwrap_or(0));
                let (Some(w @ 1..=MAX_SIDE), Some(h @ 1..=MAX_SIDE)) = (n.next(), n.next()) else {
                    return sys.ask(Request::Toast("info-20", theme::ORANGE, String::from("That size does not work"), format!("Type two numbers up to {MAX_SIDE}, for example 800 x 600.")));
                };
                self.settle();
                self.remember();
                self.selection = None;
                self.pic = if tag == M_SCALE { self.pic.scaled(w, h) } else {
                    let mut new = Picture { w, h, px: vec![WHITE; w * h] };
                    Canvas::new(&mut new.px, w, h).blit(0, 0, &self.pic.px, self.pic.w as i32, self.pic.h as i32);
                    new
                };
            }
        }
    }

    fn key(&mut self, key: &Key, sys: &mut Sys) -> bool {
        if let Some((_, text)) = &mut self.text {
            match key {
                Key::Char(c) if text.len() < 200 => text.push(*c),
                Key::Backspace => {
                    text.pop();
                }
                Key::Escape => self.text = None,
                Key::Enter => self.settle(),
                _ => return false,
            }
            return true;
        }
        let command = match key {
            Key::Ctrl('z') if shift_held() => M_REDO,
            Key::Ctrl('z') => M_UNDO,
            Key::Ctrl('y') => M_REDO,
            Key::Ctrl('n') => M_NEW,
            Key::Ctrl('o') => M_OPEN,
            Key::Ctrl('s') => M_SAVE,
            Key::Ctrl('x') if self.selection.is_some() => M_CUT,
            Key::Ctrl('c') => M_COPY,
            Key::Ctrl('v') => M_PASTE,
            Key::Ctrl('a') => M_ALL,
            Key::Ctrl('r') => M_ROTATE,
            Key::Delete | Key::Backspace if self.selection.is_some() => M_DELETE,
            Key::Escape => {
                self.settle();
                self.selection = None;
                return true;
            }
            Key::Char('+' | '=') => return { self.set_zoom(self.zoom + 1); true },
            Key::Char('-') => return { self.set_zoom(self.zoom.saturating_sub(1)); true },
            Key::Char('[') => return { self.size = (self.size - 1).max(1); true },
            Key::Char(']') => return { self.size = (self.size + 1).min(40); true },
            // Arrow keys move the selection pixel by pixel.
            Key::Left | Key::Right | Key::Up | Key::Down if self.selection.is_some() => {
                self.lift();
                let (dx, dy) = match key { Key::Left => (-1, 0), Key::Right => (1, 0), Key::Up => (0, -1), _ => (0, 1) };
                self.selection = self.selection.map(|r| r.shift(dx, dy));
                return true;
            }
            _ => return false,
        };
        self.menu(command, sys);
        true
    }

    fn wheel(&mut self, steps: i32, _sys: &mut Sys) -> bool {
        if ctrl_held() {
            self.set_zoom(if steps > 0 { self.zoom + 1 } else { self.zoom.saturating_sub(1) });
        } else if shift_held() {
            self.scroll.0 -= steps * 60;
        } else {
            self.scroll.1 -= steps * 60;
        }
        true
    }

    fn open_file(&mut self, path: &str, sys: &mut Sys) {
        // Never lose a drawing: keep it as a file first.
        if self.changed {
            let old = self.path.clone().filter(|p| fs::extension(p) == "png")
                .unwrap_or_else(|| sys.shell.fs().free_path("/Pictures", "drawing.png"));
            self.save_to(old, sys);
        }
        self.load(path, sys);
    }
}

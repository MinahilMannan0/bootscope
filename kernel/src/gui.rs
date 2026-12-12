//! The desktop: a small windowing system drawn by the kernel.
//!
//! How it works:
//! * Everything is drawn into a BACK BUFFER (one u32 per pixel, 0xRRGGBB) in
//!   the heap, then copied to the screen in one go. Drawing straight to the
//!   screen would flicker, because you would see half-finished frames.
//! * Windows are kept in a list; the last one is on top and has the focus
//!   ("z-order"). Drawing goes from first to last, so the top one wins.
//! * The mouse (mouse.rs) moves the pointer. Clicking a title bar starts a
//!   drag, the x closes a window, desktop icons and taskbar buttons open or
//!   raise windows.
//! * The Terminal window runs the real shell: it gets its own `Console` whose
//!   "framebuffer" is a buffer in the heap, which we copy into the window.
//!
//! Esc (or the "Text mode" icon) returns to the full-screen shell.

use crate::console::{Color, Console};
use crate::keyboard::{Key, Keyboard};
use crate::shell::{Kernel, Shell};
use crate::sysinfo::SystemInfo;
use crate::task::Scheduler;
use crate::{interrupts, mouse, thread};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use bootloader_api::info::{FrameBufferInfo, PixelFormat};
use noto_sans_mono_bitmap::{get_raster, get_raster_width, FontWeight, RasterHeight};

const FONT: RasterHeight = RasterHeight::Size16;
const FONT_H: usize = 16;
const TITLE_H: usize = 28;
const TASKBAR_H: usize = 36;
const BORDER: usize = 1;

// Theme (0xRRGGBB)
const DESK_TOP: u32 = 0x0f2027;
const DESK_BOTTOM: u32 = 0x2c5364;
const PANEL: u32 = 0x16202e;
const WINDOW_BG: u32 = 0x1b2635;
const TITLE_ACTIVE: u32 = 0x2b6f8f;
const TITLE_INACTIVE: u32 = 0x2a3444;
const TEXT: u32 = 0xdce0e6;
const DIM: u32 = 0x8c96a5;
const ACCENT: u32 = 0x50c8e6;
const OK: u32 = 0x5ad278;
const WARN: u32 = 0xebbe50;
const ERROR: u32 = 0xeb5f5f;

fn char_w(bold: bool) -> usize {
    get_raster_width(if bold { FontWeight::Bold } else { FontWeight::Regular }, FONT)
}

// ---------------------------------------------------------------------------
// Canvas: the back buffer and drawing primitives
// ---------------------------------------------------------------------------

struct Canvas {
    w: usize,
    h: usize,
    px: Vec<u32>,
}

impl Canvas {
    fn fill(&mut self, x: i32, y: i32, w: usize, h: usize, c: u32) {
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let x1 = ((x + w as i32).max(0) as usize).min(self.w);
        let y1 = ((y + h as i32).max(0) as usize).min(self.h);
        if x0 >= x1 {
            return;
        }
        for row in y0..y1 {
            self.px[row * self.w + x0..row * self.w + x1].fill(c);
        }
    }

    fn frame(&mut self, x: i32, y: i32, w: usize, h: usize, c: u32) {
        self.fill(x, y, w, 1, c);
        self.fill(x, y + h as i32 - 1, w, 1, c);
        self.fill(x, y, 1, h, c);
        self.fill(x + w as i32 - 1, y, 1, h, c);
    }

    fn put(&mut self, x: i32, y: i32, c: u32) {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            self.px[y as usize * self.w + x as usize] = c;
        }
    }

    /// Draw text, blending each glyph pixel with what is already there.
    /// Stops at `max_x` so text never spills out of its window.
    fn text(&mut self, x: i32, y: i32, s: &str, c: u32, bold: bool, max_x: i32) -> i32 {
        let weight = if bold { FontWeight::Bold } else { FontWeight::Regular };
        let cw = char_w(bold) as i32;
        let mut cx = x;
        for ch in s.chars() {
            if cx + cw > max_x {
                break;
            }
            let glyph = get_raster(ch, weight, FONT).or_else(|| get_raster('?', weight, FONT));
            if let Some(g) = glyph {
                for (row, line) in g.raster().iter().enumerate() {
                    for (col, &a) in line.iter().enumerate() {
                        if a == 0 {
                            continue;
                        }
                        let (px, py) = (cx + col as i32, y + row as i32);
                        if px >= 0 && py >= 0 && (px as usize) < self.w && (py as usize) < self.h {
                            let i = py as usize * self.w + px as usize;
                            self.px[i] = blend(c, self.px[i], a);
                        }
                    }
                }
            }
            cx += cw;
        }
        cx
    }

    /// Copy a 4-bytes-per-pixel RGB buffer (the terminal's console) into the canvas.
    fn blit_rgb(&mut self, x: i32, y: i32, w: usize, h: usize, src: &[u8]) {
        for row in 0..h {
            let py = y + row as i32;
            if py < 0 || py as usize >= self.h {
                continue;
            }
            for col in 0..w {
                let px = x + col as i32;
                if px < 0 || px as usize >= self.w {
                    continue;
                }
                let o = (row * w + col) * 4;
                self.px[py as usize * self.w + px as usize] =
                    (src[o] as u32) << 16 | (src[o + 1] as u32) << 8 | src[o + 2] as u32;
            }
        }
    }

    fn line(&mut self, (x0, y0): (i32, i32), (x1, y1): (i32, i32), c: u32, size: i32) {
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
        for i in 0..=steps {
            let x = x0 + (x1 - x0) * i / steps;
            let y = y0 + (y1 - y0) * i / steps;
            self.fill(x - size / 2, y - size / 2, size as usize, size as usize, c);
        }
    }
}

fn blend(fg: u32, bg: u32, a: u8) -> u32 {
    let a = a as u32;
    let ch = |s: u32| -> u32 { (((fg >> s) & 0xFF) * a + ((bg >> s) & 0xFF) * (255 - a)) / 255 };
    ch(16) << 16 | ch(8) << 8 | ch(0)
}

fn shade(c: u32, pct: u32) -> u32 {
    let ch = |s: u32| -> u32 { (((c >> s) & 0xFF) * pct / 100).min(255) };
    ch(16) << 16 | ch(8) << 8 | ch(0)
}

/// Copy the back buffer to the real screen, converting the pixel format.
fn present(canvas: &Canvas, console: &mut Console) {
    let (fb, info) = console.raw();
    let bpp = info.bytes_per_pixel;
    let rgb = matches!(info.pixel_format, PixelFormat::Rgb);
    for y in 0..canvas.h.min(info.height) {
        let row = &canvas.px[y * canvas.w..(y + 1) * canvas.w];
        let start = y * info.stride * bpp;
        let Some(dst) = fb.get_mut(start..start + canvas.w.min(info.width) * bpp) else { break };
        for (px, out) in row.iter().zip(dst.chunks_exact_mut(bpp)) {
            let (r, g, b) = ((px >> 16) as u8, (px >> 8) as u8, *px as u8);
            if rgb {
                out[0] = r;
                out[1] = g;
                out[2] = b;
            } else {
                out[0] = b;
                out[1] = g;
                out[2] = r;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Windows and apps
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum App {
    Terminal,
    Monitor,
    Files,
    Paint,
    About,
}

const APPS: [(App, &str, &str, u32); 5] = [
    (App::Terminal, "Terminal", ">_", 0x2f3e52),
    (App::Monitor, "Monitor", "%", 0x2b6f8f),
    (App::Files, "Files", "[]", 0x8a6d2b),
    (App::Paint, "Paint", "~", 0x7a3b6b),
    (App::About, "About", "i", 0x2f6b4a),
];

fn app_info(app: App) -> (&'static str, usize, usize) {
    match app {
        App::Terminal => ("Terminal - BootScope shell", 760, 430),
        App::Monitor => ("System Monitor", 520, 470),
        App::Files => ("Files", 600, 380),
        App::Paint => ("Paint", 520, 400),
        App::About => ("About BootScope", 470, 330),
    }
}

struct Window {
    app: App,
    x: i32,
    y: i32,
    w: usize, // client area size
    h: usize,
}

impl Window {
    fn outer(&self) -> (i32, i32, usize, usize) {
        (self.x, self.y, self.w + 2 * BORDER, self.h + TITLE_H + 2 * BORDER)
    }
    fn client(&self) -> (i32, i32) {
        (self.x + BORDER as i32, self.y + (TITLE_H + BORDER) as i32)
    }
    fn contains(&self, mx: i32, my: i32) -> bool {
        let (x, y, w, h) = self.outer();
        mx >= x && my >= y && mx < x + w as i32 && my < y + h as i32
    }
    fn in_title(&self, mx: i32, my: i32) -> bool {
        self.contains(mx, my) && my < self.y + TITLE_H as i32
    }
    fn close_box(&self) -> (i32, i32) {
        let (x, y, w, _) = self.outer();
        (x + w as i32 - 26, y + 5)
    }
    fn in_close(&self, mx: i32, my: i32) -> bool {
        let (cx, cy) = self.close_box();
        mx >= cx && mx < cx + 20 && my >= cy && my < cy + 18
    }
}

const PAINT_COLORS: [u32; 8] = [0x111111, 0xeb5f5f, 0xebbe50, 0x5ad278, 0x50c8e6, 0x6b5fe6, 0xe65fc8, 0xffffff];
const TERM_W: usize = 760;
const TERM_H: usize = 430;

struct Desktop {
    canvas: Canvas,
    background: Vec<u32>,
    windows: Vec<Window>,
    mouse: (i32, i32),
    buttons: u8,
    drag: Option<(i32, i32)>,
    // apps' state
    paint: Vec<u32>,
    paint_size: (usize, usize),
    paint_color: u32,
    paint_last: Option<(i32, i32)>,
    files_selected: usize,
    cpu_history: Vec<u8>,
    last_sample: (u64, u64), // (ticks, busy ticks)
}

impl Desktop {
    fn new(w: usize, h: usize) -> Self {
        let mut background = vec![0u32; w * h];
        for y in 0..h {
            let t = (y * 255 / h.max(1)) as u8;
            let c = blend(DESK_BOTTOM, DESK_TOP, t);
            background[y * w..(y + 1) * w].fill(c);
        }
        // A subtle dot grid, for texture.
        for y in (0..h).step_by(24) {
            for x in (0..w).step_by(24) {
                background[y * w + x] = shade(background[y * w + x], 140);
            }
        }
        let paint_size = (500, 330);
        let mut d = Desktop {
            canvas: Canvas { w, h, px: vec![0; w * h] },
            background,
            windows: Vec::new(),
            mouse: (w as i32 / 2, h as i32 / 2),
            buttons: 0,
            drag: None,
            paint: vec![0xffffff; paint_size.0 * paint_size.1],
            paint_size,
            paint_color: PAINT_COLORS[1],
            paint_last: None,
            files_selected: 0,
            cpu_history: Vec::new(),
            last_sample: (interrupts::ticks(), busy_ticks()),
        };
        d.open(App::Monitor);
        d.open(App::Terminal);
        d
    }

    /// Open an app, or bring its window to the front if it is already open.
    fn open(&mut self, app: App) {
        if let Some(i) = self.windows.iter().position(|w| w.app == app) {
            let win = self.windows.remove(i);
            self.windows.push(win);
            return;
        }
        let (_, w, h) = app_info(app);
        let n = self.windows.len() as i32;
        let x = (130 + n * 40).min(self.canvas.w as i32 - w as i32 - 10).max(0);
        let y = (20 + n * 30).min(self.canvas.h as i32 - h as i32 - 80).max(0);
        self.windows.push(Window { app, x, y, w, h });
    }

    fn focused(&self) -> Option<App> {
        self.windows.last().map(|w| w.app)
    }

    /// Handle mouse movement and clicks. Returns false to leave the desktop.
    fn mouse_input(&mut self, dx: i32, dy: i32, buttons: u8, fs: &crate::fs::RamFs) -> bool {
        let (w, h) = (self.canvas.w as i32, self.canvas.h as i32);
        self.mouse = ((self.mouse.0 + dx).clamp(0, w - 1), (self.mouse.1 + dy).clamp(0, h - 1));
        let (mx, my) = self.mouse;
        let pressed = buttons & 1 != 0 && self.buttons & 1 == 0;
        let held = buttons & 1 != 0;
        self.buttons = buttons;

        if !held {
            self.drag = None;
            self.paint_last = None;
        }
        if let Some((ox, oy)) = self.drag {
            if let Some(win) = self.windows.last_mut() {
                win.x = (mx - ox).clamp(-(win.w as i32) + 60, w - 60);
                win.y = (my - oy).clamp(0, h - TASKBAR_H as i32 - TITLE_H as i32);
            }
            return true;
        }
        if held && !pressed {
            // Painting while the button is held down.
            if let Some(win) = self.windows.last() {
                if win.app == App::Paint {
                    self.paint_at(mx, my);
                }
            }
            return true;
        }
        if !pressed {
            return true;
        }

        // A new click: windows first (top-most first), then taskbar, then icons.
        if let Some(i) = self.windows.iter().rposition(|win| win.contains(mx, my)) {
            if self.windows[i].in_close(mx, my) {
                self.windows.remove(i);
                return true;
            }
            let win = self.windows.remove(i);
            let in_title = win.in_title(mx, my);
            let (wx, wy) = (win.x, win.y);
            self.windows.push(win);
            if in_title {
                self.drag = Some((mx - wx, my - wy));
            } else {
                self.click_client(mx, my, fs);
            }
            return true;
        }
        if my >= h - TASKBAR_H as i32 {
            return self.click_taskbar(mx);
        }
        for (i, (app, ..)) in APPS.iter().enumerate() {
            let (ix, iy) = icon_pos(i);
            if mx >= ix && mx < ix + 80 && my >= iy && my < iy + 76 {
                self.open(*app);
            }
        }
        let (ix, iy) = icon_pos(APPS.len());
        if mx >= ix && mx < ix + 80 && my >= iy && my < iy + 76 {
            return false; // "Text mode" icon
        }
        true
    }

    fn click_taskbar(&mut self, mx: i32) -> bool {
        if mx < 120 {
            return false; // the "Exit" button
        }
        let mut x = 130;
        for i in 0..self.windows.len() {
            if mx >= x && mx < x + 150 {
                let app = self.windows[i].app;
                self.open(app);
                return true;
            }
            x += 156;
        }
        true
    }

    fn click_client(&mut self, mx: i32, my: i32, fs: &crate::fs::RamFs) {
        let Some(win) = self.windows.last() else { return };
        let (cx, cy) = win.client();
        let (lx, ly) = (mx - cx, my - cy);
        match win.app {
            App::Paint => {
                if ly < 34 {
                    let i = (lx - 10) / 30;
                    if (0..PAINT_COLORS.len() as i32).contains(&i) && (lx - 10) % 30 < 24 {
                        self.paint_color = PAINT_COLORS[i as usize];
                    } else if lx > win.w as i32 - 80 {
                        self.paint.fill(0xffffff);
                    }
                } else {
                    self.paint_at(mx, my);
                }
            }
            App::Files => {
                let row = (ly - 30) / (FONT_H as i32 + 4);
                if lx < 260 && row >= 0 && (row as usize) < fs.files().len() {
                    self.files_selected = row as usize;
                }
            }
            _ => {}
        }
    }

    fn paint_at(&mut self, mx: i32, my: i32) {
        let Some(win) = self.windows.last() else { return };
        let (cx, cy) = win.client();
        let (ox, oy) = (cx + 10, cy + 40);
        let (pw, ph) = self.paint_size;
        let p = (mx - ox, my - oy);
        if p.0 < 0 || p.1 < 0 || p.0 >= pw as i32 || p.1 >= ph as i32 {
            self.paint_last = None;
            return;
        }
        let from = self.paint_last.unwrap_or(p);
        let mut tmp = Canvas { w: pw, h: ph, px: core::mem::take(&mut self.paint) };
        tmp.line(from, p, self.paint_color, 5);
        self.paint = tmp.px;
        self.paint_last = Some(p);
    }

    /// Record CPU use once per second for the monitor's graph.
    fn sample_cpu(&mut self) {
        let now = interrupts::ticks();
        if now - self.last_sample.0 < interrupts::TIMER_HZ {
            return;
        }
        let busy = busy_ticks();
        let pct = ((busy - self.last_sample.1) * 100 / (now - self.last_sample.0).max(1)).min(100);
        self.cpu_history.push(pct as u8);
        if self.cpu_history.len() > 60 {
            self.cpu_history.remove(0);
        }
        self.last_sample = (now, busy);
    }

    // -----------------------------------------------------------------------
    // Drawing
    // -----------------------------------------------------------------------

    fn draw(&mut self, term: &[u8], fs: &crate::fs::RamFs, info: &SystemInfo) {
        self.canvas.px.copy_from_slice(&self.background);
        self.draw_icons();
        let count = self.windows.len();
        for i in 0..count {
            self.draw_window(i, i + 1 == count, term, fs, info);
        }
        self.draw_taskbar();
        self.draw_pointer();
    }

    fn draw_icons(&mut self) {
        for (i, (_, name, glyph, color)) in APPS.iter().enumerate() {
            let (x, y) = icon_pos(i);
            self.icon(x, y, name, glyph, *color);
        }
        let (x, y) = icon_pos(APPS.len());
        self.icon(x, y, "Text mode", "Esc", 0x5a3030);
    }

    fn icon(&mut self, x: i32, y: i32, name: &str, glyph: &str, color: u32) {
        let c = &mut self.canvas;
        c.fill(x + 16 + 3, y + 3, 48, 48, shade(DESK_TOP, 60)); // shadow
        c.fill(x + 16, y, 48, 48, color);
        c.frame(x + 16, y, 48, 48, shade(color, 150));
        let gw = (glyph.len() * char_w(true)) as i32;
        c.text(x + 40 - gw / 2, y + 16, glyph, 0xffffff, true, x + 80);
        let tw = (name.len() * char_w(false)) as i32;
        c.text(x + 40 - tw / 2, y + 54, name, TEXT, false, x + 100);
    }

    fn draw_window(&mut self, i: usize, active: bool, term: &[u8], fs: &crate::fs::RamFs, info: &SystemInfo) {
        let win = &self.windows[i];
        let (x, y, w, h) = win.outer();
        let (cx, cy) = win.client();
        let (app, cw, ch) = (win.app, win.w, win.h);
        let (close_x, close_y) = win.close_box();
        let (title, ..) = app_info(app);
        let c = &mut self.canvas;
        c.fill(x + 6, y + 6, w, h, shade(DESK_TOP, 50)); // drop shadow
        c.fill(x, y, w, h, WINDOW_BG);
        c.fill(x, y, w, TITLE_H, if active { TITLE_ACTIVE } else { TITLE_INACTIVE });
        c.frame(x, y, w, h, if active { ACCENT } else { 0x3a4658 });
        c.text(x + 10, y + 6, title, if active { 0xffffff } else { DIM }, true, x + w as i32 - 30);
        c.fill(close_x, close_y, 20, 18, if active { 0xc0504d } else { 0x4a5568 });
        c.text(close_x + 6, close_y + 1, "x", 0xffffff, true, close_x + 20);
        let right = cx + cw as i32;
        match app {
            App::Terminal => c.blit_rgb(cx, cy, TERM_W.min(cw), TERM_H.min(ch), term),
            App::Monitor => self.draw_monitor(cx, cy, cw, ch, info),
            App::Files => draw_files(c, cx, cy, cw, ch, fs, self.files_selected),
            App::Paint => self.draw_paint(cx, cy, cw),
            App::About => draw_about(c, cx, cy, right),
        }
    }

    fn draw_monitor(&mut self, x: i32, y: i32, w: usize, h: usize, _info: &SystemInfo) {
        use core::sync::atomic::Ordering::Relaxed;
        let c = &mut self.canvas;
        let right = x + w as i32 - 10;
        let line = FONT_H as i32 + 4;
        let mut ty = y + 10;
        let up = interrupts::ticks() / interrupts::TIMER_HZ;
        let (heap_used, _, heap_total) = crate::allocator::stats();
        let (frames_used, frames_total) = crate::memory::with(|m| (m.frames.allocated - m.frames.freed, m.frames.total()));
        let rows = [
            ("Uptime", format!("{}:{:02}:{:02}", up / 3600, up / 60 % 60, up % 60)),
            ("Context switches", format!("{}", thread::CONTEXT_SWITCHES.load(Relaxed))),
            ("System calls", format!("{}", crate::process::SYSCALLS.load(Relaxed))),
            ("Heap", format!("{} KiB of {} MiB", heap_used / 1024, heap_total / (1024 * 1024))),
            ("Page frames", format!("{} of {} in use", frames_used, frames_total)),
        ];
        for (name, value) in rows {
            c.text(x + 12, ty, name, DIM, false, right);
            c.text(x + 190, ty, &value, TEXT, false, right);
            ty += line;
        }

        // CPU graph: share of time spent in threads other than the shell/idle.
        ty += 6;
        c.text(x + 12, ty, "CPU busy (last 60 s)", ACCENT, true, right);
        ty += line;
        let (gx, gy, gw, gh) = (x + 12, ty, w - 24, 80usize);
        c.fill(gx, gy, gw, gh, 0x111925);
        c.frame(gx, gy, gw, gh, 0x2a3444);
        let bar = (gw / 60).max(1);
        for (i, &pct) in self.cpu_history.iter().enumerate() {
            let bh = (gh - 2) * pct as usize / 100;
            let color = if pct > 80 { ERROR } else if pct > 40 { WARN } else { OK };
            c.fill(gx + 1 + (i * bar) as i32, gy + (gh - 1 - bh) as i32, bar.saturating_sub(1).max(1), bh, color);
        }
        let last = self.cpu_history.last().copied().unwrap_or(0);
        c.text(gx + gw as i32 - 50, gy + 4, &format!("{last:>3}%"), TEXT, true, gx + gw as i32);
        ty += gh as i32 + 10;

        // Thread table
        c.text(x + 12, ty, "ID  NAME        MODE    STATE      CPU ms", ACCENT, true, right);
        ty += line;
        for t in thread::list() {
            if ty + line > y + h as i32 {
                break;
            }
            let state = match t.state {
                thread::State::Ready => "ready",
                thread::State::Sleeping(_) => "sleeping",
                thread::State::Dead => "exiting",
            };
            let row = format!("{:<3} {:<11} {:<7} {:<10} {:>6}", t.id, t.name,
                if t.user { "ring 3" } else { "kernel" }, state, t.cpu_ticks * 1000 / interrupts::TIMER_HZ);
            c.text(x + 12, ty, &row, if t.user { WARN } else { TEXT }, false, right);
            ty += line;
        }
    }

    fn draw_paint(&mut self, x: i32, y: i32, w: usize) {
        let c = &mut self.canvas;
        for (i, &color) in PAINT_COLORS.iter().enumerate() {
            let px = x + 10 + i as i32 * 30;
            c.fill(px, y + 6, 24, 24, color);
            c.frame(px, y + 6, 24, 24, if color == self.paint_color { 0xffffff } else { 0x3a4658 });
            if color == self.paint_color {
                c.frame(px - 2, y + 4, 28, 28, ACCENT);
            }
        }
        let bx = x + w as i32 - 80;
        c.fill(bx, y + 6, 70, 24, 0x2a3444);
        c.text(bx + 14, y + 10, "Clear", TEXT, false, bx + 70);
        let (pw, ph) = self.paint_size;
        let (ox, oy) = (x + 10, y + 40);
        for row in 0..ph {
            let dst = (oy as usize + row) * c.w + ox as usize;
            if oy as usize + row < c.h && ox >= 0 && ox as usize + pw <= c.w {
                c.px[dst..dst + pw].copy_from_slice(&self.paint[row * pw..(row + 1) * pw]);
            }
        }
    }

    fn draw_taskbar(&mut self) {
        let (w, h) = (self.canvas.w, self.canvas.h);
        let y = (h - TASKBAR_H) as i32;
        let c = &mut self.canvas;
        c.fill(0, y, w, TASKBAR_H, PANEL);
        c.fill(0, y, w, 1, ACCENT);
        c.fill(8, y + 5, 108, TASKBAR_H - 10, 0x5a3030);
        c.text(18, y + 10, "Exit (Esc)", TEXT, true, 116);
        let focused = self.windows.last().map(|w| w.app);
        let mut x = 130;
        for win in &self.windows {
            let (title, ..) = app_info(win.app);
            let active = Some(win.app) == focused;
            c.fill(x, y + 5, 150, TASKBAR_H - 10, if active { TITLE_ACTIVE } else { TITLE_INACTIVE });
            let name = title.split(" - ").next().unwrap_or(title);
            c.text(x + 10, y + 10, name, TEXT, false, x + 145);
            x += 156;
        }
        let t = crate::rtc::now();
        let up = interrupts::ticks() / interrupts::TIMER_HZ;
        let clock = format!("{:02}:{:02}:{:02}   up {}:{:02}", t.hour, t.minute, t.second, up / 60, up % 60);
        let cw = (clock.len() * char_w(false)) as i32;
        c.text(w as i32 - cw - 14, y + 10, &clock, TEXT, false, w as i32);
    }

    fn draw_pointer(&mut self) {
        // A classic arrow, drawn from rows of (start, length).
        const ARROW: [&str; 16] = [
            "X", "XX", "X.X", "X..X", "X...X", "X....X", "X.....X", "X......X", "X.......X",
            "X........X", "X.....XXXX", "X..X..X", "X.X X..X", "XX  X..X", "X    X..X", "      XX",
        ];
        let (mx, my) = self.mouse;
        for (row, line) in ARROW.iter().enumerate() {
            for (col, ch) in line.chars().enumerate() {
                match ch {
                    'X' => self.canvas.put(mx + col as i32, my + row as i32, 0x000000),
                    '.' => self.canvas.put(mx + col as i32, my + row as i32, 0xffffff),
                    _ => {}
                }
            }
        }
    }
}

fn icon_pos(i: usize) -> (i32, i32) {
    (16, 20 + i as i32 * 90)
}

fn busy_ticks() -> u64 {
    thread::list().iter().filter(|t| t.id != 0).map(|t| t.cpu_ticks).sum()
}

fn draw_files(c: &mut Canvas, x: i32, y: i32, w: usize, h: usize, fs: &crate::fs::RamFs, selected: usize) {
    let line = FONT_H as i32 + 4;
    let right = x + w as i32 - 10;
    c.text(x + 12, y + 8, "Path", ACCENT, true, x + 250);
    c.fill(x + 262, y, 1, h, 0x2a3444);
    let mut entries: Vec<&crate::fs::File> = fs.files().iter().collect();
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let mut ty = y + 30;
    for (i, f) in entries.iter().enumerate() {
        if ty + line > y + h as i32 {
            break;
        }
        if i == selected {
            c.fill(x + 4, ty - 2, 254, line as usize, TITLE_ACTIVE);
        }
        let depth = f.path.matches('/').count() as i32 - 1;
        let name = if f.is_dir { format!("{}/", f.name()) } else { String::from(f.name()) };
        c.text(x + 12 + depth * 14, ty, &name, if f.is_dir { WARN } else { TEXT }, false, x + 258);
        ty += line;
    }
    // Preview of the selected file.
    if let Some(f) = entries.get(selected) {
        c.text(x + 274, y + 8, &f.path, ACCENT, true, right);
        let mut ty = y + 34;
        if f.is_dir {
            c.text(x + 274, ty, "(directory)", DIM, false, right);
        } else {
            let cols = ((right - x - 274) / char_w(false) as i32).max(1) as usize;
            for para in f.data.split('\n') {
                let chars: Vec<char> = para.chars().collect();
                for chunk in chars.chunks(cols).take(14) {
                    let s: String = chunk.iter().collect();
                    c.text(x + 274, ty, &s, TEXT, false, right);
                    ty += line;
                }
            }
            c.text(x + 274, y + h as i32 - 24, &format!("{} bytes", f.data.len()), DIM, false, right);
        }
    }
}

fn draw_about(c: &mut Canvas, x: i32, y: i32, right: i32) {
    let line = FONT_H as i32 + 5;
    c.text(x + 16, y + 14, concat!("BootScope v", env!("CARGO_PKG_VERSION")), ACCENT, true, right);
    let lines = [
        ("A teaching operating system written in Rust.", TEXT),
        ("", TEXT),
        ("x86_64 long mode, booted by bootloader 0.11", DIM),
        ("4-level paging with a frame allocator", DIM),
        ("Preemptive threads, 10 ms time slices", DIM),
        ("Ring-3 processes with their own page tables", DIM),
        ("System calls through int 0x80", DIM),
        ("ATA disk driver and a file system with folders", DIM),
        ("PS/2 keyboard and mouse, this desktop", DIM),
        ("Serial console for tests and the AI copilot", DIM),
        ("", TEXT),
        ("Esc returns to the full-screen shell.", OK),
    ];
    let mut ty = y + 14 + line + 6;
    for (text, color) in lines {
        c.text(x + 16, ty, text, color, false, right);
        ty += line;
    }
}

// ---------------------------------------------------------------------------
// The desktop loop
// ---------------------------------------------------------------------------

/// Run the desktop until the user leaves it. Runs on the shell thread.
pub fn run(console: &mut Console, shell: &mut Shell, scheduler: &mut Scheduler,
           info: &SystemInfo, keyboard: &mut Keyboard) {
    let (_, fb) = console.raw();
    let mut desk = Desktop::new(fb.width, fb.height);

    // The terminal's console draws into this buffer instead of the screen.
    let term_info = FrameBufferInfo {
        byte_len: TERM_W * TERM_H * 4,
        width: TERM_W,
        height: TERM_H,
        pixel_format: PixelFormat::Rgb,
        bytes_per_pixel: 4,
        stride: TERM_W,
    };
    let mut term_buf = vec![0u8; term_info.byte_len];
    let mut term = Console::new(&mut term_buf, term_info);
    term.clear_all();
    term.set_color(Color::ACCENT);
    let _ = core::fmt::Write::write_str(&mut term, "Desktop terminal: the full shell, in a window.\n\n");
    term.set_color(Color::TEXT);
    shell.prompt(&mut term);
    crate::serial_println!("\nDESKTOP STARTED");

    let mut last_draw = 0u64;
    let mut ps2_buttons = 0u8;
    let mut dirty = true;
    'outer: loop {
        // Keyboard: Esc leaves; other keys go to the terminal if it is on top.
        while let Some(scancode) = interrupts::pop_scancode() {
            if let Some(key) = keyboard.handle_scancode(scancode) {
                if matches!(key, Key::Escape) {
                    break 'outer;
                }
                if desk.focused() == Some(App::Terminal) {
                    let mut kernel = Kernel { console: &mut term, info, scheduler };
                    shell.handle_key(key, &mut kernel);
                    shell.desktop_request = false; // already here
                }
                dirty = true;
            }
        }
        let (dx, dy, buttons) = mouse::take();
        // Compare with the PS/2 mouse's own last state, so it does not undo
        // button presses that came from the host link.
        if dx != 0 || dy != 0 || buttons != ps2_buttons {
            ps2_buttons = buttons;
            if !desk.mouse_input(dx, dy, buttons, shell.fs()) {
                break;
            }
            dirty = true;
        }
        // The host (web dashboard, tests) can place the pointer exactly.
        while let Some(event) = crate::hostlink::poll() {
            match event {
                crate::hostlink::HostEvent::Mouse { x, y, buttons } => {
                    let (dx, dy) = (x - desk.mouse.0, y - desk.mouse.1);
                    if !desk.mouse_input(dx, dy, buttons, shell.fs()) {
                        break 'outer;
                    }
                    dirty = true;
                }
                other => {
                    let mut kernel = Kernel { console: &mut term, info, scheduler };
                    shell.host_event(other, &mut kernel);
                }
            }
        }
        scheduler.run_once(&mut term);
        shell.background_work(&mut term);
        shell.check_ask_timeout(&mut term);
        desk.sample_cpu();

        // Redraw on input (at most ~50 times a second) and 4 times a second
        // anyway, for the clock, the monitor and terminal output.
        let now = interrupts::ticks();
        if (dirty && now - last_draw >= 2) || now - last_draw >= 25 {
            desk.draw(term_buf_view(&mut term), shell.fs(), info);
            present(&desk.canvas, console);
            last_draw = now;
            dirty = false;
        }
        if !scheduler.needs_cpu() {
            interrupts::wait_for_interrupt();
        }
    }

    crate::serial_println!("\nDESKTOP CLOSED");
    console.clear_all();
    console.set_color(Color::ACCENT);
    let _ = core::fmt::Write::write_str(console, "Back in text mode. Type 'desktop' to return.\n\n");
    console.set_color(Color::TEXT);
    shell.prompt(console);
}

/// The terminal console's pixels (borrowed for drawing).
fn term_buf_view<'a>(term: &'a mut Console) -> &'a [u8] {
    let (buf, _) = term.raw();
    buf
}

//! 2D graphics: rectangles, rounded corners, shadows, text and icons.
//!
//! Everything on the desktop is drawn by the CPU into ordinary memory, one
//! `u32` (0x00RRGGBB) per pixel. Two ideas make it look modern:
//!
//! * ANTI-ALIASING: a pixel on the edge of a curve is only partly covered, so
//!   we mix the shape's colour with what is behind it in that proportion.
//! * CLIPPING: a `Canvas` has a clip rectangle and never touches pixels
//!   outside it. The compositor uses this to redraw only what changed.
//!
//! Fonts and icons are prepared on the host by tools/assets/build_assets.py.

use spin::Lazy;

// ---------------------------------------------------------------------------
// Rectangles
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Rect { x, y, w, h }
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    pub fn area(&self) -> i64 {
        if self.is_empty() { 0 } else { self.w as i64 * self.h as i64 }
    }
    pub fn has(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let r = Rect::new(x, y, self.right().min(o.right()) - x, self.bottom().min(o.bottom()) - y);
        // No width or no height: nothing at all, so no loop runs over it.
        if r.is_empty() { Rect::default() } else { r }
    }
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect::new(x, y, self.right().max(o.right()) - x, self.bottom().max(o.bottom()) - y)
    }
    pub fn contains(&self, o: &Rect) -> bool {
        o.x >= self.x && o.y >= self.y && o.right() <= self.right() && o.bottom() <= self.bottom()
    }
    /// Grow (or shrink, if negative) by `n` on every side.
    pub fn grow(&self, n: i32) -> Rect {
        Rect::new(self.x - n, self.y - n, self.w + 2 * n, self.h + 2 * n)
    }
    pub fn shift(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }
}

// ---------------------------------------------------------------------------
// Colours
// ---------------------------------------------------------------------------

/// Mix `fg` over `bg`; `a` = 0 keeps `bg`, 255 gives `fg`. Red and blue are
/// computed together in one multiplication, which halves the work.
#[inline(always)]
pub fn mix(bg: u32, fg: u32, a: u32) -> u32 {
    let a = a + (a >> 7); // 0..=256
    let inv = 256 - a;
    let rb = ((fg & 0xFF00FF) * a + (bg & 0xFF00FF) * inv) >> 8 & 0xFF00FF;
    let g = ((fg & 0x00FF00) * a + (bg & 0x00FF00) * inv) >> 8 & 0x00FF00;
    rb | g
}

/// Coverage (0-255) of the pixel (dx, dy) away from a corner circle's centre.
#[inline]
fn corner(dx: i32, dy: i32, r: i32) -> u32 {
    let (px, py) = ((2 * dx + 1) as u32, (2 * dy + 1) as u32);
    let d16 = ((px * px + py * py) * 64).isqrt() as i32; // 16 * distance
    ((r * 16 + 8 - d16) * 255 / 16).clamp(0, 255) as u32
}

// ---------------------------------------------------------------------------
// Fonts
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
#[repr(usize)]
pub enum Font {
    Small,
    Body,
    Bold,
    Title,
    Huge,
    Clock,
    Mono,
    MonoBold,
}

static FONT_DATA: &[u8] = include_bytes!("../assets/fonts.bin");
static ICON_DATA: &[u8] = include_bytes!("../assets/icons.bin");

#[derive(Clone, Copy, Default)]
struct FontInfo {
    count: usize,
    height: i32,
    table: usize,  // offset of the glyph table in FONT_DATA
    pixels: usize, // offset of the coverage pixels
}

struct Glyph {
    advance: i32, // in 1/64 pixel
    entry: usize,
}

const GLYPH_SIZE: usize = 8 + 4 * 8;

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}
fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

static FONTS: Lazy<[FontInfo; 8]> = Lazy::new(|| {
    let mut fonts = [FontInfo::default(); 8];
    let mut at = 4;
    for f in fonts.iter_mut() {
        let count = u32_at(FONT_DATA, at) as usize;
        let table = at + 16;
        let pixels = table + count * GLYPH_SIZE;
        *f = FontInfo { count, height: u32_at(FONT_DATA, at + 8) as i32, table, pixels };
        at = pixels + u32_at(FONT_DATA, at + 12) as usize;
    }
    fonts
});

impl Font {
    pub fn height(self) -> i32 {
        FONTS[self as usize].height
    }

    fn glyph(self, ch: char) -> Glyph {
        let f = &FONTS[self as usize];
        // Plain letters stand at the start of the table, in order.
        if (' '..='~').contains(&ch) && self != Font::Clock {
            let entry = f.table + (ch as usize - 32) * GLYPH_SIZE;
            return Glyph { advance: u16_at(FONT_DATA, entry + 4) as i32, entry };
        }
        let (mut lo, mut hi) = (0, f.count);
        let mut found = None;
        while lo < hi {
            let mid = (lo + hi) / 2;
            let cp = u32_at(FONT_DATA, f.table + mid * GLYPH_SIZE);
            match cp.cmp(&(ch as u32)) {
                core::cmp::Ordering::Equal => {
                    found = Some(mid);
                    break;
                }
                core::cmp::Ordering::Less => lo = mid + 1,
                core::cmp::Ordering::Greater => hi = mid,
            }
        }
        match found {
            Some(i) => {
                let entry = f.table + i * GLYPH_SIZE;
                Glyph { advance: u16_at(FONT_DATA, entry + 4) as i32, entry }
            }
            None if ch != '?' && self != Font::Clock => self.glyph('?'),
            None => Glyph { advance: 0, entry: f.table },
        }
    }

    /// Width in 1/64 pixels. Adding these up gives no rounding errors.
    pub fn advance(self, s: &str) -> i32 {
        s.chars().map(|c| self.glyph(c).advance).sum()
    }

    /// Width of `s` in pixels.
    pub fn width(self, s: &str) -> i32 {
        (s.chars().map(|c| self.glyph(c).advance).sum::<i32>() + 63) / 64
    }
}

// ---------------------------------------------------------------------------
// Icons
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct Icon {
    pub size: i32,
    color: bool,
    data: &'static [u8],
}

impl Icon {
    /// RGBA bytes (only for colour icons; used for the mouse pointer).
    pub fn rgba(&self) -> &'static [u8] {
        self.data
    }
}

pub fn icon(name: &str) -> Option<Icon> {
    let count = u32_at(ICON_DATA, 0) as usize;
    let pixels = 4 + count * 28;
    (0..count).map(|i| 4 + i * 28).find_map(|at| {
        let raw = &ICON_DATA[at..at + 20];
        let len = raw.iter().position(|&b| b == 0).unwrap_or(20);
        if &raw[..len] != name.as_bytes() {
            return None;
        }
        let size = u16_at(ICON_DATA, at + 20) as usize;
        let channels = u16_at(ICON_DATA, at + 22) as usize;
        let start = pixels + u32_at(ICON_DATA, at + 24) as usize;
        Some(Icon { size: size as i32, color: channels == 4, data: &ICON_DATA[start..start + size * size * channels] })
    })
}

// ---------------------------------------------------------------------------
// Canvas
// ---------------------------------------------------------------------------

/// A drawing target: pixels, an origin that is added to all coordinates, and
/// a clip rectangle (in pixel-buffer coordinates).
pub struct Canvas<'a> {
    pub px: &'a mut [u32],
    pub stride: usize,
    ox: i32,
    oy: i32,
    clip: Rect,
}

impl<'a> Canvas<'a> {
    pub fn new(px: &'a mut [u32], w: usize, h: usize) -> Self {
        assert!(px.len() >= w * h);
        Canvas { px, stride: w, ox: 0, oy: 0, clip: Rect::new(0, 0, w as i32, h as i32) }
    }

    /// A canvas for part of this one: (0, 0) is the corner of `area`, and
    /// nothing can be drawn outside it.
    pub fn sub(&mut self, area: Rect) -> Canvas<'_> {
        let r = area.shift(self.ox, self.oy);
        Canvas { stride: self.stride, ox: r.x, oy: r.y, clip: self.clip.intersect(&r), px: self.px }
    }

    /// Same coordinates, smaller clip.
    pub fn clipped(&mut self, area: Rect) -> Canvas<'_> {
        let r = area.shift(self.ox, self.oy);
        Canvas { stride: self.stride, ox: self.ox, oy: self.oy, clip: self.clip.intersect(&r), px: self.px }
    }

    /// The clip rectangle, to restore it later with `set_clip`.
    pub fn clip(&self) -> Rect {
        self.clip
    }
    pub fn set_clip(&mut self, clip: Rect) {
        self.clip = clip;
    }
    /// Only draw inside `area` from now on.
    pub fn restrict(&mut self, area: Rect) {
        self.clip = self.visible(area);
    }

    /// Visible part of `r`, in buffer coordinates.
    fn visible(&self, r: Rect) -> Rect {
        r.shift(self.ox, self.oy).intersect(&self.clip)
    }

    pub fn is_visible(&self, r: Rect) -> bool {
        !self.visible(r).is_empty()
    }

    #[inline]
    fn row(&mut self, y: i32, x0: i32, x1: i32) -> &mut [u32] {
        let start = y as usize * self.stride;
        &mut self.px[start + x0 as usize..start + x1 as usize]
    }

    pub fn fill(&mut self, r: Rect, color: u32) {
        let v = self.visible(r);
        for y in v.y..v.bottom() {
            self.row(y, v.x, v.right()).fill(color);
        }
    }

    pub fn fill_alpha(&mut self, r: Rect, color: u32, a: u32) {
        let v = self.visible(r);
        for y in v.y..v.bottom() {
            for p in self.row(y, v.x, v.right()) {
                *p = mix(*p, color, a);
            }
        }
    }

    /// Rounded rectangle with smooth corners.
    pub fn round(&mut self, r: Rect, radius: i32, color: u32, a: u32) {
        let radius = radius.min(r.w / 2).min(r.h / 2).max(0);
        let v = self.visible(r);
        let b = r.shift(self.ox, self.oy);
        for y in v.y..v.bottom() {
            let dy = if y < b.y + radius { b.y + radius - 1 - y } else if y >= b.bottom() - radius { y - (b.bottom() - radius) } else { -1 };
            if dy < 0 {
                let row = self.row(y, v.x, v.right());
                if a >= 255 {
                    row.fill(color);
                } else {
                    row.iter_mut().for_each(|p| *p = mix(*p, color, a));
                }
                continue;
            }
            let (l, rr) = (b.x + radius, b.right() - radius);
            for (i, p) in self.row(y, v.x, v.right()).iter_mut().enumerate() {
                let x = v.x + i as i32;
                let dx = if x < l { l - 1 - x } else if x >= rr { x - rr } else { -1 };
                let cov = if dx < 0 { 255 } else { corner(dx, dy, radius) };
                match cov * a / 255 {
                    0 => {}
                    255 => *p = color,
                    c => *p = mix(*p, color, c),
                }
            }
        }
    }

    /// One-pixel outline of a rounded rectangle.
    pub fn outline(&mut self, r: Rect, radius: i32, color: u32, a: u32) {
        let radius = radius.min(r.w / 2).min(r.h / 2).max(0);
        self.fill_alpha(Rect::new(r.x + radius, r.y, r.w - 2 * radius, 1), color, a);
        self.fill_alpha(Rect::new(r.x + radius, r.bottom() - 1, r.w - 2 * radius, 1), color, a);
        self.fill_alpha(Rect::new(r.x, r.y + radius, 1, r.h - 2 * radius), color, a);
        self.fill_alpha(Rect::new(r.right() - 1, r.y + radius, 1, r.h - 2 * radius), color, a);
        for dy in 0..radius {
            for dx in 0..radius {
                let inner = if dx + 1 >= radius || dy + 1 >= radius { 0 } else { corner(dx, dy, radius - 1) };
                let cov = (corner(dx, dy, radius) - inner.min(corner(dx, dy, radius))) * a / 255;
                if cov == 0 {
                    continue;
                }
                let (l, rt) = (r.x + radius - 1 - dx, r.right() - radius + dx);
                let (t, b) = (r.y + radius - 1 - dy, r.bottom() - radius + dy);
                for (x, y) in [(l, t), (rt, t), (l, b), (rt, b)] {
                    self.fill_alpha(Rect::new(x, y, 1, 1), color, cov);
                }
            }
        }
    }

    pub fn circle(&mut self, cx: i32, cy: i32, r: i32, color: u32) {
        self.round(Rect::new(cx - r, cy - r, 2 * r, 2 * r), r, color, 255);
    }

    /// Soft shadow around `r` (nothing is drawn under `r` itself).
    pub fn shadow(&mut self, r: Rect, shadow: &Shadow) {
        let s = SHADOW as i32;
        let base = r.shift(0, 6); // the light comes from above
        let v = self.visible(base.grow(s));
        let (b, own) = (base.shift(self.ox, self.oy), r.shift(self.ox, self.oy));
        let c = 12; // corner rounding of the shadow shape
        for y in v.y..v.bottom() {
            let dy = (b.y + c - y).max(y - (b.bottom() - 1 - c)).max(0) as usize;
            let covered = y >= own.y + 14 && y < own.bottom() - 14;
            let mut x = v.x;
            while x < v.right() {
                if covered && x >= own.x && x < own.right() {
                    x = own.right(); // hidden behind the window
                    continue;
                }
                let dx = (b.x + c - x).max(x - (b.right() - 1 - c)).max(0) as usize;
                let a = shadow.table[dy.min(SHADOW_TABLE - 1) * SHADOW_TABLE + dx.min(SHADOW_TABLE - 1)] as u32;
                if a > 0 {
                    let i = y as usize * self.stride + x as usize;
                    self.px[i] = mix(self.px[i], 0, a);
                }
                x += 1;
            }
        }
    }

    /// Draw text with its line box starting at (x, y). Returns the end x.
    pub fn text(&mut self, font: Font, x: i32, y: i32, s: &str, color: u32) -> i32 {
        let info = FONTS[font as usize];
        let mut pen = (x + self.ox) * 64;
        let top = y + self.oy;
        if top >= self.clip.bottom() || top + info.height + 4 < self.clip.y {
            return x + font.width(s);
        }
        for ch in s.chars() {
            let g = font.glyph(ch);
            let phase = ((pen & 63) >> 4) as usize;
            let e = g.entry + 8 + phase * 8;
            let (gx, gy) = (FONT_DATA[e] as i8 as i32, FONT_DATA[e + 1] as i8 as i32);
            let (gw, gh) = (FONT_DATA[e + 2] as i32, FONT_DATA[e + 3] as i32);
            let data = info.pixels + u32_at(FONT_DATA, e + 4) as usize;
            let at = Rect::new((pen >> 6) + gx, top + gy, gw, gh);
            let v = at.intersect(&self.clip);
            for yy in v.y..v.bottom() {
                let src = data + ((yy - at.y) * gw + (v.x - at.x)) as usize;
                let cover = &FONT_DATA[src..src + v.w as usize];
                for (p, &a) in self.row(yy, v.x, v.right()).iter_mut().zip(cover) {
                    if a != 0 {
                        *p = mix(*p, color, a as u32);
                    }
                }
            }
            pen += g.advance;
        }
        ((pen + 63) >> 6) - self.ox
    }

    /// Text cut off with "…" if it is wider than `max`.
    pub fn text_fit(&mut self, font: Font, x: i32, y: i32, s: &str, color: u32, max: i32) -> i32 {
        if font.width(s) <= max {
            return self.text(font, x, y, s, color);
        }
        let room = (max - font.width("…")) * 64;
        let (mut used, mut end) = (0, 0);
        for (i, ch) in s.char_indices() {
            used += font.glyph(ch).advance;
            if used > room {
                break;
            }
            end = i + ch.len_utf8();
        }
        let x = self.text(font, x, y, &s[..end], color);
        self.text(font, x, y, "…", color)
    }

    pub fn text_center(&mut self, font: Font, r: Rect, s: &str, color: u32) {
        let (w, h) = (font.width(s), font.height());
        self.text(font, r.x + (r.w - w) / 2, r.y + (r.h - h) / 2, s, color);
    }

    /// Word-wrapped text. Returns the height used.
    pub fn paragraph(&mut self, font: Font, x: i32, y: i32, width: i32, s: &str, color: u32) -> i32 {
        let line = font.height() + 5;
        let mut ty = y;
        for para in s.split('\n') {
            let mut start = 0;
            let (mut end, mut w) = (0, 0); // end of the words that fit
            let space = font.width(" ");
            for word in para.split(' ') {
                let ww = font.width(word);
                if w > 0 && w + space + ww > width {
                    self.text(font, x, ty, &para[start..end], color);
                    ty += line;
                    start = end + 1;
                    end = start + word.len();
                    w = ww;
                } else {
                    end += word.len() + if w > 0 || end > start { 1 } else { 0 };
                    w += ww + if w > 0 { space } else { 0 };
                }
            }
            self.text(font, x, ty, &para[start..end.min(para.len())], color);
            ty += line;
        }
        ty - y
    }

    /// Draw an icon by name. `color` only matters for one-colour icons.
    pub fn icon(&mut self, name: &str, x: i32, y: i32, color: u32) {
        self.icon_alpha(name, x, y, color, 255);
    }

    pub fn icon_alpha(&mut self, name: &str, x: i32, y: i32, color: u32, alpha: u32) {
        let Some(icon) = icon(name) else { return };
        let v = self.visible(Rect::new(x, y, icon.size, icon.size));
        let (bx, by) = (x + self.ox, y + self.oy);
        for yy in v.y..v.bottom() {
            for xx in v.x..v.right() {
                let i = ((yy - by) * icon.size + (xx - bx)) as usize;
                let (c, a) = if icon.color {
                    let p = &icon.data[i * 4..i * 4 + 4];
                    ((p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32, p[3] as u32)
                } else {
                    (color, icon.data[i] as u32)
                };
                let a = a * alpha / 255;
                if a != 0 {
                    let at = yy as usize * self.stride + xx as usize;
                    self.px[at] = mix(self.px[at], c, a);
                }
            }
        }
    }

    /// Copy a picture whose top-left corner goes to (x, y).
    pub fn blit(&mut self, x: i32, y: i32, src: &[u32], w: i32, h: i32) {
        let v = self.visible(Rect::new(x, y, w, h));
        let (bx, by) = (x + self.ox, y + self.oy);
        for yy in v.y..v.bottom() {
            let s = ((yy - by) * w + (v.x - bx)) as usize;
            self.row(yy, v.x, v.right()).copy_from_slice(&src[s..s + v.w as usize]);
        }
    }

    /// Copy a picture, stretched or shrunk to fill `r`.
    pub fn blit_scaled(&mut self, r: Rect, src: &[u32], w: i32, h: i32) {
        if (r.w, r.h) == (w, h) {
            return self.blit(r.x, r.y, src, w, h);
        }
        let v = self.visible(r);
        let b = r.shift(self.ox, self.oy);
        for yy in v.y..v.bottom() {
            let line = ((yy - b.y) * h / r.h * w) as usize;
            let line = &src[line..line + w as usize];
            for (i, p) in self.row(yy, v.x, v.right()).iter_mut().enumerate() {
                *p = line[((v.x + i as i32 - b.x) * w / r.w) as usize];
            }
        }
    }

    /// Copy a window's picture: rounded corners and overall opacity.
    pub fn blit_window(&mut self, r: Rect, radius: i32, src: &[u32], a: u32) {
        let v = self.visible(r);
        let b = r.shift(self.ox, self.oy);
        for yy in v.y..v.bottom() {
            let s = ((yy - b.y) * r.w + (v.x - b.x)) as usize;
            let line = &src[s..s + v.w as usize];
            if a < 255 {
                for (p, &c) in self.row(yy, v.x, v.right()).iter_mut().zip(line) {
                    *p = mix(*p, c, a);
                }
                continue;
            }
            let dy = if yy < b.y + radius { b.y + radius - 1 - yy } else if yy >= b.bottom() - radius { yy - (b.bottom() - radius) } else { -1 };
            if dy < 0 {
                self.row(yy, v.x, v.right()).copy_from_slice(line);
                continue;
            }
            let (l, rr) = (b.x + radius, b.right() - radius);
            for (i, p) in self.row(yy, v.x, v.right()).iter_mut().enumerate() {
                let x = v.x + i as i32;
                let dx = if x < l { l - 1 - x } else if x >= rr { x - rr } else { -1 };
                let cov = if dx < 0 { 255 } else { corner(dx, dy, radius) };
                *p = if cov == 255 { line[i] } else { mix(*p, line[i], cov) };
            }
        }
    }

    /// Smooth line graph of `points` (0-1000) with a filled area below it.
    pub fn graph(&mut self, r: Rect, points: &[u16], slots: usize, color: u32) {
        if points.len() < 2 {
            return;
        }
        let first = slots.saturating_sub(points.len()) as i32;
        let y_of = |p: u16| (1000 - p.min(1000) as i32) * (r.h - 4) * 16 / 1000 + 32; // 1/16 pixel
        for x in 0..r.w {
            let pos = x * 256 * (slots as i32 - 1) / (r.w - 1).max(1) - first * 256;
            if pos < 0 {
                continue;
            }
            let i = (pos / 256) as usize;
            let (a, b) = (y_of(points[i.min(points.len() - 1)]), y_of(points[(i + 1).min(points.len() - 1)]));
            let y = a + (b - a) * (pos % 256) / 256;
            let steep = ((b - a).abs() * (slots as i32) / r.w.max(1)).min(r.h * 16); // rise per pixel column
            let (top, bottom) = (y - 14 - steep / 2, y + 14 + steep / 2);
            for yy in (top / 16).max(0)..r.h {
                let (t, b) = (yy * 16, yy * 16 + 16);
                let line = ((b.min(bottom) - t.max(top)).max(0) * 255 / 16) as u32;
                let fill = if t >= y { (90 * (r.h - yy) / r.h.max(1)) as u32 } else { 0 };
                let cov = line.max(fill);
                if cov > 0 {
                    self.fill_alpha(Rect::new(r.x + x, r.y + yy, 1, 1), color, cov.min(255));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Shadow table
// ---------------------------------------------------------------------------

/// How far a window shadow reaches, in pixels.
pub const SHADOW: usize = 28;
const SHADOW_TABLE: usize = SHADOW + 13;

/// Darkness for every (dy, dx) distance from the shadow's rounded core.
pub struct Shadow {
    table: [u8; SHADOW_TABLE * SHADOW_TABLE],
}

impl Shadow {
    pub fn new(strength: u32) -> Self {
        let mut table = [0u8; SHADOW_TABLE * SHADOW_TABLE];
        for y in 0..SHADOW_TABLE {
            for x in 0..SHADOW_TABLE {
                let d = ((x * x + y * y) as u32 * 256).isqrt() as i32 - 12 * 16; // 1/16 pixel
                let reach = SHADOW as i32 * 16;
                let t = ((reach - d.max(0)) * 256 / reach).max(0) as u32; // 256 near, 0 far
                table[y * SHADOW_TABLE + x] = (strength * t * t / 65536 * t / 256) as u8;
            }
        }
        Shadow { table }
    }
}

//! Wallpapers, painted by the kernel at any resolution: a sky, a sun or moon,
//! and five layers of hills that get darker the closer they are.

use crate::gfx::mix;
use alloc::vec;
use alloc::vec::Vec;
use crate::picture::Picture;
use spin::Mutex;

pub struct Palette {
    pub name: &'static str,
    sky: [u32; 3], // top, middle, horizon
    glow: u32,
    far: u32, // colour of the farthest hills
    near: u32,
}

pub const PALETTES: [Palette; 8] = [
    Palette { name: "Dusk", sky: [0x1b1b4b, 0x6a3d8f, 0xf39a7c], glow: 0xffd9a8, far: 0x9a5a8c, near: 0x150f2b },
    Palette { name: "Lagoon", sky: [0x0b2a4a, 0x1f6f9c, 0xa5e0dc], glow: 0xf1fff2, far: 0x4f9fb0, near: 0x061a2c },
    Palette { name: "Forest", sky: [0x12302e, 0x3d7a62, 0xe4e3a6], glow: 0xfffbd6, far: 0x6fa27c, near: 0x08201c },
    Palette { name: "Midnight", sky: [0x05070f, 0x0f1a36, 0x31456f], glow: 0xcfdcff, far: 0x24345a, near: 0x04060d },
    Palette { name: "Desert", sky: [0x5a2a3c, 0xc9683f, 0xffd9a0], glow: 0xfff0c8, far: 0xb8694a, near: 0x2a1016 },
    Palette { name: "Blossom", sky: [0x6b4a8a, 0xd98bb5, 0xffe3e8], glow: 0xffffff, far: 0xc58bb0, near: 0x2c1838 },
    Palette { name: "Glacier", sky: [0x3f6fa0, 0x9cc9e6, 0xf2fbff], glow: 0xffffff, far: 0xa9cbe0, near: 0x16324c },
    Palette { name: "Aurora", sky: [0x04121a, 0x0d5a55, 0x7be0a8], glow: 0xd8ffe8, far: 0x1d6a62, near: 0x03100f },
];

const LAYERS: usize = 5;

/// The user's own picture is kept here; it is wallpaper number PALETTES.len().
pub const FILE: &str = "/wallpaper.png";
static OWN: Mutex<Option<Picture>> = Mutex::new(None);

pub fn set_own(picture: Option<Picture>) {
    *OWN.lock() = picture;
}

/// How many wallpapers there are to choose from.
pub fn count() -> usize {
    PALETTES.len() + OWN.lock().is_some() as usize
}

/// Fill the screen with a picture: scale it up to cover, cut off the rest.
fn cover(p: &Picture, w: usize, h: usize) -> Vec<u32> {
    let wide = p.w * h > w * p.h;
    let (sw, sh) = if wide { ((p.w * h).div_ceil(p.h), h) } else { (w, (p.h * w).div_ceil(p.w)) };
    let big = p.scaled(sw, sh);
    let (left, top) = ((sw - w) / 2, (sh - h) / 2);
    (0..h).flat_map(|y| big.px[(top + y) * sw + left..][..w].iter().copied()).collect()
}

/// Sine from a parabola: angle 0..65536 is one turn, result -4096..4096.
fn sin(angle: i32) -> i32 {
    let a = angle & 0xFFFF;
    let half = a & 0x7FFF;
    let p = (half as i64 * (0x8000 - half) as i64 * 4 * 4096 / (0x8000i64 * 0x8000)) as i32;
    if a >= 0x8000 { -p } else { p }
}

/// Height of a hill layer's edge at `x` (in 1/16 pixel from the top).
fn ridge(layer: usize, x: i32, w: i32, h: i32) -> i32 {
    let l = layer as i32;
    let t = (x as i64 * 65536 / h as i64) as i32; // same shape at every width
    let _ = w;
    let wave = |freq: i32, phase: i32| sin(((t as i64 * freq as i64) / 100) as i32 + phase);
    // Far layers are sharp mountains, near ones are soft hills.
    let peaks = 4096 - (wave(38 + l * 9, 9000 + l * 14321)).abs() * 2;
    let hills = wave(31 + l * 7, l * 21001 + 3000) + wave(83 + l * 11, l * 9973) / 3 + wave(211, l * 4001) / 9;
    let sharp = (4 - l).max(0);
    let shape = (peaks * sharp + hills * (4 - sharp) + wave(397, l * 77) * sharp / 14) / 4;
    let base = h * 16 * (55 + l * 10) / 100;
    base - shape * (h * 16 / 100 * (11 - l)) / 4096
}

fn lerp3(sky: &[u32; 3], t: u32) -> [u32; 3] {
    // 8.8 fixed point per channel, so that dithering can hide colour steps.
    let (a, b, f) = if t < 512 { (sky[0], sky[1], t) } else { (sky[1], sky[2], t - 512) };
    [16, 8, 0].map(|s| ((a >> s & 0xFF) * (512 - f) + (b >> s & 0xFF) * f) / 2)
}

fn dither(c: [u32; 3], n: u32) -> u32 {
    let q = |v: u32| ((v + n) >> 8).min(255);
    q(c[0]) << 16 | q(c[1]) << 8 | q(c[2])
}

const BAYER: [[u32; 4]; 4] = [[8, 136, 40, 168], [200, 72, 232, 104], [56, 184, 24, 152], [248, 120, 216, 88]];

pub fn paint(index: usize, w: usize, h: usize) -> Vec<u32> {
    if index == PALETTES.len() {
        if let Some(p) = OWN.lock().as_ref().filter(|p| p.w > 0 && p.h > 0) {
            return cover(p, w, h);
        }
    }
    let pal = &PALETTES[index % PALETTES.len()];
    let mut px = vec![0u32; w * h];
    let (wi, hi) = (w as i32, h as i32);
    let edges: Vec<Vec<i32>> = (0..LAYERS).map(|l| (0..wi).map(|x| ridge(l, x, wi, hi)).collect()).collect();
    let (sx, sy) = (wi * 68 / 100, hi * 40 / 100); // sun
    let disc = hi * 6 / 100;
    let reach = (hi * 62 / 100) as i64;
    let night = matches!(pal.name, "Midnight" | "Aurora");

    for y in 0..hi {
        let bayer = &BAYER[(y & 3) as usize];
        // Colours that are constant along the row, with 4 dither variants.
        let sky = lerp3(&pal.sky, (y * 1024 / (hi * 72 / 100).max(1)).min(1023) as u32);
        let mut layer_color = [[0u32; 4]; LAYERS];
        for (l, colors) in layer_color.iter_mut().enumerate() {
            let base = mix(pal.far, pal.near, (l * 255 / (LAYERS - 1)) as u32);
            let top = hi * (44 + l as i32 * 10) / 100;
            // Mist: each layer fades a little towards the horizon colour lower down.
            let mist = ((y - top).clamp(0, hi / 3) * (120 - l as i32 * 28).max(0) / (hi / 3).max(1)) as u32;
            let c = [16, 8, 0].map(|s| (base >> s & 0xFF) * (256 - mist) + (pal.sky[2] >> s & 0xFF) * mist);
            for (v, out) in colors.iter_mut().enumerate() {
                *out = dither(c, bayer[v]);
            }
        }
        let row = &mut px[y as usize * w..(y as usize + 1) * w];
        for (x, out) in row.iter_mut().enumerate() {
            let xi = x as i32;
            let n = bayer[x & 3];
            let y16 = y * 16;
            // The nearest layer that covers this pixel completely wins.
            let mut from = 0;
            for l in (0..LAYERS).rev() {
                if edges[l][x] <= y16 {
                    from = l + 1;
                    break;
                }
            }
            let mut c = if from == 0 {
                let (dx, dy) = ((xi - sx) as i64, (y - sy) as i64);
                let d2 = dx * dx + dy * dy;
                let mut s = sky;
                if d2 < reach * reach {
                    let f = 1024 - d2 * 1024 / (reach * reach);
                    let a = (f * f / 1024 * f / 1024 * if night { 34 } else { 58 } / 100) as u32; // 0..1024
                    for (ch, shift) in s.iter_mut().zip([16, 8, 0]) {
                        *ch = (*ch * (1024 - a) + (pal.glow >> shift & 0xFF) * 256 * a) / 1024;
                    }
                }
                let mut c = dither(s, n);
                if d2 < ((disc + 1) * (disc + 1)) as i64 {
                    let d16 = ((d2 * 256) as u64).isqrt() as i32;
                    c = mix(c, pal.glow, ((disc * 16 + 8 - d16) * 255 / 16).clamp(0, 235) as u32);
                } else if night {
                    // Stars: a cheap hash decides which pixels are one.
                    let hash = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA6B);
                    let hash = (hash ^ hash >> 15).wrapping_mul(0x2C1B_3C6D);
                    if hash >> 21 == 7 && y < hi / 2 {
                        c = mix(c, 0xffffff, 60 + (hash & 127));
                    }
                }
                c
            } else {
                layer_color[from - 1][x & 3]
            };
            // Smooth the edge of the next layer in front.
            for l in from..LAYERS {
                let cover = y16 + 16 - edges[l][x];
                if cover > 0 {
                    c = mix(c, layer_color[l][x & 3], (cover * 16).min(255) as u32);
                }
            }
            *out = c;
        }
    }
    px
}

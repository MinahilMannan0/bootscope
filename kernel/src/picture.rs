//! Pictures: reading PNG and JPEG files, writing PNG files.
//!
//! PNG is lossless: every row of pixels is stored as the difference to its
//! neighbours ("filters") and then compressed. We undo both steps here. JPEG
//! needs much more mathematics, so a library (zune-jpeg) does that.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone)]
pub struct Picture {
    pub w: usize,
    pub h: usize,
    /// 0x00RRGGBB
    pub px: Vec<u32>,
}

/// Bigger pictures would fill the kernel's memory.
const MAX_PIXELS: usize = 12_000_000;
const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 13, 10, 26, 10];

type Result<T> = core::result::Result<T, &'static str>;

pub fn decode(data: &[u8]) -> Result<Picture> {
    if data.starts_with(&SIGNATURE) {
        decode_png(data)
    } else if data.starts_with(&[0xFF, 0xD8]) {
        decode_jpeg(data)
    } else {
        Err("only PNG and JPEG pictures can be shown")
    }
}

fn decode_jpeg(data: &[u8]) -> Result<Picture> {
    use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    let options = DecoderOptions::default().set_max_width(8000).set_max_height(8000).jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(data), options);
    decoder.decode_headers().map_err(|_| "this JPEG picture is damaged")?;
    let (w, h) = decoder.dimensions().ok_or("this JPEG picture is damaged")?;
    if w * h > MAX_PIXELS {
        return Err("the picture is too large");
    }
    let rgb = decoder.decode().map_err(|_| "this JPEG picture is damaged")?;
    if rgb.len() < w * h * 3 {
        return Err("this JPEG picture is damaged");
    }
    let px = rgb.chunks_exact(3).map(|p| (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32).collect();
    Ok(Picture { w, h, px })
}

fn be32(b: &[u8]) -> usize {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize
}

const DAMAGED: &str = "this PNG picture is damaged";

fn decode_png(data: &[u8]) -> Result<Picture> {
    let (mut header, mut packed, mut palette, mut clear) = (None, Vec::new(), &[][..], &[][..]);
    let mut at = SIGNATURE.len();
    // A PNG file is a list of chunks: length, name, content, checksum.
    while let Some(head) = data.get(at..at + 8) {
        let len = be32(head);
        let Some(body) = data.get(at + 8..(at + 8).saturating_add(len)) else { break };
        match &head[4..8] {
            b"IHDR" if len >= 13 => header = Some((be32(body), be32(&body[4..]), body[8], body[9], body[12])),
            b"PLTE" => palette = body,
            b"tRNS" => clear = body,
            b"IDAT" => packed.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        at += len + 12;
    }
    let (w, h, depth, kind, interlaced) = header.ok_or(DAMAGED)?;
    let channels = match kind {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return Err(DAMAGED),
    };
    if w == 0 || h == 0 || !matches!(depth, 1 | 2 | 4 | 8 | 16) || (channels > 1 && depth < 8) {
        return Err(DAMAGED);
    }
    if w > 20000 || h > 20000 || w * h > MAX_PIXELS {
        return Err("the picture is too large");
    }
    let bits = channels * depth as usize;
    let limit = (w * bits / 8 + 2) * h * 2 + 65536;
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&packed, limit).map_err(|_| DAMAGED)?;

    let mut px = vec![0xFFFFFFu32; w * h];
    let color = |row: &[u8], x: usize| -> u32 {
        let sample = |i: usize| -> usize {
            match depth {
                8 => row[i] as usize,
                16 => row[i * 2] as usize,
                _ => row[i * depth as usize / 8] as usize >> (8 - depth as usize - i * depth as usize % 8) & ((1 << depth) - 1),
            }
        };
        let (r, g, b, a) = match kind {
            0 => {
                let v = if depth < 8 { sample(x) * 255 / ((1 << depth) - 1) } else { sample(x) };
                let hidden = clear.len() >= 2 && depth <= 8 && clear[1] as usize == sample(x);
                (v, v, v, if hidden { 0 } else { 255 })
            }
            2 => (sample(x * 3), sample(x * 3 + 1), sample(x * 3 + 2), 255),
            3 => {
                let i = sample(x);
                let p = palette.get(i * 3..i * 3 + 3).unwrap_or(&[0, 0, 0]);
                (p[0] as usize, p[1] as usize, p[2] as usize, clear.get(i).copied().unwrap_or(255) as usize)
            }
            4 => (sample(x * 2), sample(x * 2), sample(x * 2), sample(x * 2 + 1)),
            _ => (sample(x * 4), sample(x * 4 + 1), sample(x * 4 + 2), sample(x * 4 + 3)),
        };
        // See-through parts become white, like paper.
        crate::gfx::mix(0xFFFFFF, (r << 16 | g << 8 | b) as u32, a as u32)
    };

    // An interlaced picture is seven small pictures, each filling in more.
    const PASSES: [(usize, usize, usize, usize); 7] =
        [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)];
    let passes: &[_] = if interlaced == 1 { &PASSES } else { &[(0, 0, 1, 1)] };
    let step = bits.div_ceil(8);
    let mut at = 0;
    for &(x0, y0, dx, dy) in passes {
        let (pw, ph) = (w.saturating_sub(x0).div_ceil(dx), h.saturating_sub(y0).div_ceil(dy));
        if pw == 0 || ph == 0 {
            continue;
        }
        let bytes = (pw * bits).div_ceil(8);
        let mut above = vec![0u8; bytes];
        for y in 0..ph {
            let filter = *raw.get(at).ok_or(DAMAGED)?;
            let mut row = raw.get(at + 1..at + 1 + bytes).ok_or(DAMAGED)?.to_vec();
            at += 1 + bytes;
            for i in 0..bytes {
                let left = if i >= step { row[i - step] } else { 0 };
                let up = above[i];
                let corner = if i >= step { above[i - step] } else { 0 };
                let guess = match filter {
                    0 => 0,
                    1 => left,
                    2 => up,
                    3 => ((left as u16 + up as u16) / 2) as u8,
                    4 => {
                        let p = left as i16 + up as i16 - corner as i16;
                        let (a, b, c) = ((p - left as i16).abs(), (p - up as i16).abs(), (p - corner as i16).abs());
                        if a <= b && a <= c { left } else if b <= c { up } else { corner }
                    }
                    _ => return Err(DAMAGED),
                };
                row[i] = row[i].wrapping_add(guess);
            }
            for x in 0..pw {
                px[(y0 + y * dy) * w + x0 + x * dx] = color(&row, x);
            }
            above = row;
        }
    }
    Ok(Picture { w, h, px })
}

fn crc(parts: [&[u8]; 2]) -> u32 {
    let mut c = !0u32;
    for b in parts.into_iter().flatten() {
        c ^= *b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

pub fn encode_png(w: usize, h: usize, px: &[u32]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((w * 3 + 1) * h);
    for y in 0..h {
        // Filter 2: store the difference to the row above. Empty paper
        // becomes all zeros, which compresses to almost nothing.
        raw.push(if y == 0 { 0 } else { 2 });
        for x in 0..w {
            let [b, g, r, _] = px[y * w + x].to_le_bytes();
            let [ub, ug, ur, _] = if y == 0 { [0; 4] } else { px[(y - 1) * w + x].to_le_bytes() };
            raw.extend_from_slice(&[r.wrapping_sub(ur), g.wrapping_sub(ug), b.wrapping_sub(ub)]);
        }
    }
    let packed = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 4);
    let mut out = SIGNATURE.to_vec();
    let mut chunk = |name: &[u8], body: &[u8]| {
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(body);
        out.extend_from_slice(&crc([name, body]).to_be_bytes());
    };
    let mut header = Vec::new();
    header.extend_from_slice(&(w as u32).to_be_bytes());
    header.extend_from_slice(&(h as u32).to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(b"IHDR", &header);
    chunk(b"IDAT", &packed);
    chunk(b"IEND", &[]);
    out
}

impl Picture {
    /// A copy with another size. Shrinking averages the pixels, so that small
    /// pictures stay smooth.
    pub fn scaled(&self, w: usize, h: usize) -> Picture {
        let (w, h) = (w.max(1), h.max(1));
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            let (y0, y1) = (y * self.h / h, ((y + 1) * self.h / h).max(y * self.h / h + 1));
            for x in 0..w {
                let (x0, x1) = (x * self.w / w, ((x + 1) * self.w / w).max(x * self.w / w + 1));
                let (mut r, mut g, mut b, mut n) = (0, 0, 0, 0);
                // At most 4 x 4 samples per pixel: enough, and fast.
                for yy in (y0..y1).step_by((y1 - y0).div_ceil(4)) {
                    for xx in (x0..x1).step_by((x1 - x0).div_ceil(4)) {
                        let p = self.px[yy * self.w + xx];
                        r += p >> 16 & 255;
                        g += p >> 8 & 255;
                        b += p & 255;
                        n += 1;
                    }
                }
                px.push((r / n) << 16 | (g / n) << 8 | b / n);
            }
        }
        Picture { w, h, px }
    }

    /// The largest size with the same shape that fits into (w, h).
    pub fn fit(&self, w: usize, h: usize) -> (usize, usize) {
        if self.w <= w && self.h <= h {
            return (self.w, self.h);
        }
        if self.w * h > self.h * w { (w, (self.h * w / self.w).max(1)) } else { ((self.w * h / self.h).max(1), h) }
    }

    pub fn describe(&self) -> String {
        alloc::format!("{} x {} pixels", self.w, self.h)
    }
}

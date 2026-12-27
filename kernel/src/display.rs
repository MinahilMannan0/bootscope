//! The screen, as the desktop sees it.
//!
//! The desktop draws into `Display::px` and then calls `present` with the
//! rectangles that changed. Two ways to get them onto the screen:
//! * the virtio graphics card (fast, hardware pointer, any resolution),
//! * the plain framebuffer the bootloader set up (works everywhere).

use crate::console::Console;
use crate::gfx::Rect;
use crate::virtio::gpu::{Gpu, Pointer};
use alloc::vec;
use alloc::vec::Vec;
use bootloader_api::info::{FrameBufferInfo, PixelFormat};

const MAX_W: usize = 2560;
const MAX_H: usize = 1600;

pub struct Display {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>,
    gpu: Option<Gpu>,
    pointer: Option<Option<Pointer>>, // what the hardware shows now
}

impl Display {
    pub fn open(console: &mut Console) -> Display {
        if let Some(mut gpu) = Gpu::open() {
            let (w, h) = usable(gpu.display_size().unwrap_or((1280, 720)));
            let px = vec![0u32; w * h];
            gpu.show(&px, w, h);
            return Display { w, h, px, gpu: Some(gpu), pointer: None };
        }
        let (_, info) = console.raw();
        let (w, h) = (info.width, info.height);
        Display { w, h, px: vec![0; w * h], gpu: None, pointer: None }
    }

    pub fn driver(&self) -> &'static str {
        if self.gpu.is_some() { "virtio-gpu" } else { "VESA framebuffer" }
    }

    pub fn has_hardware_pointer(&self) -> bool {
        self.gpu.is_some()
    }

    pub fn set_pointer(&mut self, pointer: Option<Pointer>, x: i32, y: i32) {
        if self.pointer != Some(pointer) {
            if let Some(gpu) = &mut self.gpu {
                gpu.set_pointer(pointer, x, y);
                self.pointer = Some(pointer);
            }
        }
    }

    /// The previous frame is still on its way: better not start another.
    pub fn busy(&self) -> bool {
        self.gpu.as_ref().is_some_and(|g| g.busy())
    }

    /// If the window was resized, switch to the new size. True if it changed.
    pub fn follow_window(&mut self) -> bool {
        let Some(gpu) = &mut self.gpu else { return false };
        if !gpu.size_changed() {
            return false;
        }
        let Some(size) = gpu.display_size() else { return false };
        let (w, h) = usable(size);
        if (w, h) == (self.w, self.h) {
            return false;
        }
        let px = vec![0u32; w * h];
        gpu.show(&px, w, h); // the old picture is released before `px` is dropped
        (self.w, self.h, self.px) = (w, h, px);
        self.pointer = None;
        true
    }

    pub fn present(&mut self, rects: &[Rect], console: &mut Console) {
        let screen = Rect::new(0, 0, self.w as i32, self.h as i32);
        for r in rects {
            let r = r.intersect(&screen);
            if r.is_empty() {
                continue;
            }
            match &mut self.gpu {
                Some(gpu) => gpu.update(r),
                None => self.copy(r, console),
            }
        }
    }

    fn copy(&self, r: Rect, console: &mut Console) {
        let (fb, info) = console.raw();
        copy_pixels(fb, &info, &self.px, self.w, r, (r.x, r.y));
    }

    pub fn close(self) {
        if let Some(gpu) = self.gpu {
            gpu.close();
        }
    }
}

fn usable((w, h): (usize, usize)) -> (usize, usize) {
    (w.clamp(800, MAX_W) & !3, h.clamp(600, MAX_H))
}

/// Copy the rectangle `r` of a picture to (x, y) on a plain framebuffer,
/// converting to whatever pixel format the screen uses.
pub fn copy_pixels(fb: &mut [u8], info: &FrameBufferInfo, px: &[u32], stride: usize, r: Rect, (x, y): (i32, i32)) {
    let bpp = info.bytes_per_pixel;
    let rgb = matches!(info.pixel_format, PixelFormat::Rgb);
    for i in 0..r.h as usize {
        let from = (r.y as usize + i) * stride + r.x as usize;
        let row = &px[from..from + r.w as usize];
        let start = ((y as usize + i) * info.stride + x as usize) * bpp;
        let Some(dst) = fb.get_mut(start..start + row.len() * bpp) else { return };
        for (p, out) in row.iter().zip(dst.chunks_exact_mut(bpp)) {
            let [b, g, r, _] = p.to_le_bytes();
            match bpp {
                1 => out[0] = ((r as u16 + g as u16 + b as u16) / 3) as u8,
                4 if !rgb => out.copy_from_slice(&p.to_le_bytes()),
                _ if rgb => out[..3].copy_from_slice(&[r, g, b]),
                _ => out[..3].copy_from_slice(&[b, g, r]),
            }
        }
    }
}

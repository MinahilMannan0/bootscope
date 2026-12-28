//! The clipboard: one thing that was copied, shared by all apps.

use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

#[derive(Clone)]
pub enum Clip {
    Empty,
    Text(String),
    /// Paths; `cut` = move them instead of copying.
    Files { paths: Vec<String>, cut: bool },
    Picture { w: usize, h: usize, px: Vec<u32> },
}

static CLIP: Mutex<Clip> = Mutex::new(Clip::Empty);

pub fn set(clip: Clip) {
    *CLIP.lock() = clip;
}

pub fn get() -> Clip {
    CLIP.lock().clone()
}

pub fn set_text(text: &str) {
    set(Clip::Text(String::from(text)));
}

/// The clipboard as text. Copied files give their paths, one per line.
pub fn text() -> Option<String> {
    match &*CLIP.lock() {
        Clip::Text(t) => Some(t.clone()),
        Clip::Files { paths, .. } => Some(paths.join("\n")),
        _ => None,
    }
}

pub fn has_files() -> bool {
    matches!(&*CLIP.lock(), Clip::Files { .. })
}

pub fn has_picture() -> bool {
    matches!(&*CLIP.lock(), Clip::Picture { .. })
}

/// Files that were cut and wait to be pasted are drawn paler.
pub fn is_cut(path: &str) -> bool {
    matches!(&*CLIP.lock(), Clip::Files { paths, cut: true } if paths.iter().any(|p| p == path))
}

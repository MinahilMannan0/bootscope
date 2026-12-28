//! Small settings that survive a restart: "name=number" lines in a file.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

pub const FILE: &str = "/settings.txt";

static VALUES: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());
static CHANGED: AtomicBool = AtomicBool::new(false);

pub fn load(text: &str) {
    let mut values = VALUES.lock();
    values.clear();
    for (name, value) in text.lines().filter_map(|l| l.split_once('=')) {
        if let Ok(n) = value.trim().parse() {
            values.insert(String::from(name.trim()), n);
        }
    }
}

pub fn get(name: &str, default: usize) -> usize {
    VALUES.lock().get(name).copied().unwrap_or(default)
}

pub fn on(name: &str, default: bool) -> bool {
    get(name, default as usize) != 0
}

pub fn set(name: &str, value: usize) {
    if VALUES.lock().insert(String::from(name), value) != Some(value) {
        CHANGED.store(true, Ordering::Relaxed);
    }
}

pub fn reset() {
    VALUES.lock().clear();
    CHANGED.store(true, Ordering::Relaxed);
}

/// The text to save, if something changed since the last call.
pub fn take_changes() -> Option<String> {
    CHANGED.swap(false, Ordering::Relaxed)
        .then(|| VALUES.lock().iter().map(|(name, value)| format!("{name}={value}\n")).collect())
}

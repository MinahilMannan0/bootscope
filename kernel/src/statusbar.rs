//! The status bar at the top of the screen.
//!
//! In text mode, the clock task redraws it
//! every second with live information: date, time, uptime, tasks and heap use.

use crate::allocator;
use crate::console::{Color, Console, CHAR_WIDTH, MARGIN, STATUS_BAR_HEIGHT};
use crate::rtc::Time;
use alloc::format;

const TITLE: &str = concat!("BootScope v", env!("CARGO_PKG_VERSION"));
const TEXT_Y: usize = 5;
const MIDDLE_X: usize = 260;

fn draw_background(console: &mut Console) {
    let width = console.width();
    console.fill_rect(0, 0, width, STATUS_BAR_HEIGHT, Color::PANEL);
    console.fill_rect(0, STATUS_BAR_HEIGHT - 2, width, 2, Color::ACCENT); // bottom line
    console.draw_text_at(MARGIN, TEXT_Y, TITLE, Color::ACCENT, Color::PANEL, true);
}

/// Live status bar, redrawn once per second by the clock task.
pub fn draw_live(console: &mut Console, now: Time, up: u64, task_count: usize) {
    if console.is_window() {
        return; // the desktop has its own top bar
    }
    draw_background(console);

    // The middle part only fits on a wide screen (not in the desktop's terminal).
    if console.width() >= 1000 {
        let (heap_used, _, _) = allocator::stats();
        let middle = format!("tasks: {}   heap: {} KiB used", task_count, heap_used / 1024);
        console.draw_text_at(MIDDLE_X, TEXT_Y, &middle, Color::TEXT, Color::PANEL, false);
    }

    let right = format!(
        "{:04}-{:02}-{:02}  {:02}:{:02}:{:02}   up {}:{:02}:{:02}",
        now.year, now.month, now.day, now.hour, now.minute, now.second,
        up / 3600, (up / 60) % 60, up % 60
    );
    let x = console.width().saturating_sub(MARGIN + right.len() * CHAR_WIDTH);
    console.draw_text_at(x, TEXT_Y, &right, Color::TEXT, Color::PANEL, false);
}

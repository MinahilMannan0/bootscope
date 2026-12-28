//! The text behind the desktop's Terminal window.
//!
//! The shell writes to a `Console`. In the desktop that console stores letters
//! in this grid instead of drawing pixels, so the window can be resized and
//! you can scroll back to older output.

use crate::console::Color;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

const SCROLLBACK: usize = 2000;

#[derive(Default)]
pub struct Line {
    pub cells: Vec<(char, Ink)>,
    pub header: bool,
    pub wrapped: bool, // continues the line above
}

/// What the text means; the theme decides the actual colour.
#[derive(Clone, Copy, PartialEq)]
pub enum Ink {
    Text,
    Dim,
    Accent,
    Good,
    Warn,
    Bad,
}

pub struct Grid {
    pub lines: VecDeque<Line>,
    pub cols: usize,
    pub cursor: bool,
    /// How many letters the cursor stands before the end of the text.
    pub caret_back: usize,
    /// Lines that were thrown away at the top (so a selection stays in place).
    pub dropped: usize,
    /// Goes up with every change, so the window knows when to redraw.
    pub version: u64,
}

impl Grid {
    pub fn new() -> Self {
        let mut lines = VecDeque::new();
        lines.push_back(Line::default());
        Grid { lines, cols: 80, cursor: true, caret_back: 0, dropped: 0, version: 0 }
    }

    pub fn clear(&mut self) {
        self.dropped += self.lines.len();
        self.lines.clear();
        self.new_line(false);
    }

    fn new_line(&mut self, wrapped: bool) {
        if self.lines.len() >= SCROLLBACK {
            self.lines.pop_front();
            self.dropped += 1;
        }
        self.lines.push_back(Line { wrapped, ..Line::default() });
        self.version += 1;
    }

    fn last(&mut self) -> &mut Line {
        if self.lines.is_empty() {
            self.lines.push_back(Line::default());
        }
        self.lines.back_mut().expect("just made sure there is one")
    }

    pub fn write(&mut self, s: &str, color: Color) {
        self.caret_back = 0;
        let ink = match color {
            Color::DIM => Ink::Dim,
            Color::ACCENT => Ink::Accent,
            Color::OK => Ink::Good,
            Color::WARN => Ink::Warn,
            Color::ERROR => Ink::Bad,
            _ => Ink::Text,
        };
        for c in s.chars() {
            if c == '\n' {
                self.new_line(false);
                continue;
            }
            if self.last().cells.len() >= self.cols {
                self.new_line(true);
            }
            self.last().cells.push((c, ink));
        }
        self.version += 1;
    }

    pub fn header(&mut self, title: &str) {
        if !self.last().cells.is_empty() {
            self.new_line(false);
        }
        self.last().header = true;
        self.write(title, Color::ACCENT);
        self.new_line(false);
    }

    pub fn backspace(&mut self) {
        self.caret_back = 0;
        if self.last().cells.pop().is_none() && self.last().wrapped {
            self.lines.pop_back();
            self.last().cells.pop();
        }
        self.version += 1;
    }

    pub fn set_cursor(&mut self, visible: bool) {
        if self.cursor != visible {
            self.cursor = visible;
            self.version += 1;
        }
    }
}

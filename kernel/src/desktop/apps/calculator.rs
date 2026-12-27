//! Calculator.

use crate::desktop::ui::Ui;
use crate::desktop::{App, Sys};
use crate::gfx::{Font, Rect};
use crate::keyboard::Key;
use alloc::format;
use alloc::string::String;

const KEYS: [&str; 20] = ["C", "±", "%", "÷", "7", "8", "9", "×", "4", "5", "6", "−", "1", "2", "3", "+", "0", ".", "←", "="];

pub struct Calculator {
    entry: String,
    stored: f64,
    op: Option<char>,
    fresh: bool, // the next digit starts a new number
    history: String,
}

impl Calculator {
    pub fn new() -> Self {
        Calculator { entry: String::from("0"), stored: 0.0, op: None, fresh: true, history: String::new() }
    }

    fn value(&self) -> f64 {
        self.entry.parse().unwrap_or(0.0)
    }

    fn show(v: f64) -> String {
        if !v.is_finite() {
            return String::from("Cannot divide by 0");
        }
        if !(-1e12..1e12).contains(&v) {
            return format!("{v:e}").chars().take(14).collect();
        }
        let s = format!("{v:.8}");
        String::from(match s.trim_end_matches('0').trim_end_matches('.') {
            "" | "-0" => "0",
            s => s,
        })
    }

    fn finish(&mut self) {
        if let Some(op) = self.op.take() {
            let b = self.value();
            let r = match op {
                '+' => self.stored + b,
                '−' => self.stored - b,
                '×' => self.stored * b,
                _ => self.stored / b,
            };
            self.history = format!("{} {op} {} =", Self::show(self.stored), Self::show(b));
            self.entry = Self::show(r);
        }
        self.fresh = true;
    }

    fn press(&mut self, key: &str) {
        match key {
            "C" => *self = Self::new(),
            "±" => self.entry = Self::show(-self.value()),
            "%" => self.entry = Self::show(self.value() / 100.0),
            "←" => {
                self.entry.pop();
                if self.entry.is_empty() || self.entry == "-" || self.value() == 0.0 && !self.entry.contains('.') {
                    self.entry = String::from("0");
                }
            }
            "=" => self.finish(),
            "+" | "−" | "×" | "÷" => {
                if !self.fresh {
                    self.finish();
                }
                self.stored = self.value();
                self.op = key.chars().next();
                self.history = format!("{} {key}", Self::show(self.stored));
                self.fresh = true;
            }
            "." => {
                if core::mem::take(&mut self.fresh) {
                    self.entry = String::from("0");
                }
                if !self.entry.contains('.') {
                    self.entry.push('.');
                }
            }
            digit => {
                if core::mem::take(&mut self.fresh) || self.entry == "0" {
                    self.entry.clear();
                }
                if self.entry.len() < 14 {
                    self.entry.push_str(digit);
                }
            }
        }
    }
}

impl App for Calculator {
    fn title(&self) -> String {
        String::from("Calculator")
    }

    fn draw(&mut self, ui: &mut Ui, _sys: &mut Sys) {
        let t = ui.t;
        let hw = Font::Body.width(&self.history);
        ui.c.text(Font::Body, ui.w - 20 - hw, 14, &self.history, t.dim);
        let font = if Font::Huge.width(&self.entry) < ui.w - 36 { Font::Huge } else { Font::Title };
        ui.c.text(font, ui.w - 20 - font.width(&self.entry), 38 + (40 - font.height()) / 2, &self.entry, t.text);
        let (top, gap) = (98, 8);
        let (w, h) = ((ui.w - 28 - 3 * gap) / 4, (ui.h - top - 14 - 4 * gap) / 5);
        for (i, key) in KEYS.iter().enumerate() {
            let r = Rect::new(14 + (i as i32 % 4) * (w + gap), top + (i as i32 / 4) * (h + gap), w, h);
            let special = i % 4 == 3;
            ui.c.round(r, 10, if special { t.accent } else if i < 3 { t.hover } else { t.card }, if special { 255 } else { 230 });
            if ui.hovered(r) {
                ui.c.round(r, 10, if t.dark { 0xffffff } else { 0 }, 22);
            }
            ui.c.text_center(Font::Title, r, key, if special { t.on_accent } else { t.text });
            ui.hit(r, i as u32);
        }
    }

    fn click(&mut self, id: u32, _pos: (i32, i32), _double: bool, _sys: &mut Sys) {
        self.press(KEYS[id as usize]);
    }

    fn key(&mut self, key: &Key, _sys: &mut Sys) -> bool {
        let name = match key {
            Key::Char('*') | Key::Char('x') => "×",
            Key::Char('/') => "÷",
            Key::Char('-') => "−",
            Key::Char('=') | Key::Enter => "=",
            Key::Char(',') => ".",
            Key::Backspace => "←",
            Key::Escape | Key::Char('c') => "C",
            Key::Char(c) => match KEYS.iter().find(|k| k.starts_with(*c)) {
                Some(k) => k,
                None => return false,
            },
            _ => return false,
        };
        self.press(name);
        true
    }
}

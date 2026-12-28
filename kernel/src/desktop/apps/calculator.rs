//! Calculator: everyday sums, science, numbers of programmers, and units.
//! The working out is done in calc.rs, which the shell command `calc` uses too.

use crate::calc;
use crate::clipboard;
use crate::desktop::overlay::{item, line};
use crate::desktop::ui::{Field, Ui};
use crate::desktop::{App, Request, Sys};
use crate::gfx::{Font, Rect};
use crate::keyboard::{shift_held, Key};
use crate::theme;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

const MODES: u32 = 1; // 1..=4
const HISTORY: u32 = 5;
const FIELD: u32 = 6;
const RESULT: u32 = 7;
const CLEAR_HISTORY: u32 = 8;
const BASES: u32 = 10; // 10..=13
const KIND: u32 = 20;
const FROM: u32 = 21;
const TO: u32 = 22;
const SWAP: u32 = 23;
const KEYS: u32 = 100;
const OLD: u32 = 200; // history lines

const M_COPY: u32 = 1;
const M_PASTE: u32 = 2;
const M_COPY_FORMULA: u32 = 3;
const M_KIND: u32 = 20;
const M_FROM: u32 = 40;
const M_TO: u32 = 60;

const PAD: [&str; 20] = ["C", "(", ")", "÷", "7", "8", "9", "×", "4", "5", "6", "−", "1", "2", "3", "+", "0", ".", "←", "="];
const MEMORY: [&str; 6] = ["MC", "MR", "M+", "M−", "%", "√"];
const SCIENCE: [&str; 18] =
    ["sin", "cos", "tan", "asin", "acos", "atan", "ln", "log", "exp", "x²", "x^y", "n!", "π", "e", "Ans", "abs", "1/x", "Deg"];
const PROGRAMMER: [&str; 12] = ["A", "B", "C ", "D", "E", "F", "and", "or", "xor", "not", "<<", ">>"];
const BASE: [(&str, u32); 4] = [("HEX", 16), ("DEC", 10), ("OCT", 8), ("BIN", 2)];

/// A unit: its name, and how many of the group's first unit it is.
type Units = &'static [(&'static str, f64)];
const KINDS: [(&str, Units); 8] = [
    ("Length", &[("metres", 1.0), ("kilometres", 1000.0), ("centimetres", 0.01), ("millimetres", 0.001), ("miles", 1609.344), ("yards", 0.9144),
        ("feet", 0.3048), ("inches", 0.0254), ("sea miles", 1852.0)]),
    ("Weight", &[("kilograms", 1.0), ("grams", 0.001), ("milligrams", 1e-6), ("tonnes", 1000.0), ("pounds", 0.45359237), ("ounces", 0.028349523125), ("tola", 0.0116638038)]),
    ("Temperature", &[("°C", 1.0), ("°F", 1.0), ("kelvin", 1.0)]),
    ("Area", &[("square metres", 1.0), ("square kilometres", 1e6), ("hectares", 1e4), ("acres", 4046.8564224), ("square feet", 0.09290304),
        ("marla (272.25 sq ft)", 25.29285264), ("kanal (20 marla)", 505.8570528)]),
    ("Volume", &[("litres", 1.0), ("millilitres", 0.001), ("cubic metres", 1000.0), ("US gallons", 3.785411784), ("UK gallons", 4.54609), ("US cups", 0.2365882365)]),
    ("Time", &[("seconds", 1.0), ("minutes", 60.0), ("hours", 3600.0), ("days", 86400.0), ("weeks", 604800.0), ("years (365 days)", 31536000.0), ("milliseconds", 0.001)]),
    ("Speed", &[("km per hour", 1.0), ("metres per second", 3.6), ("miles per hour", 1.609344), ("knots", 1.852)]),
    ("Data", &[("bytes", 1.0), ("KB (1024)", 1024.0), ("MB", 1048576.0), ("GB", 1073741824.0), ("TB", 1099511627776.0), ("bits", 0.125), ("pages (4 KB)", 4096.0)]),
];

pub struct Calculator {
    mode: u32,
    field: Field,
    fresh: bool, // the field shows a result: the next digit starts a new formula
    last: f64,
    whole: i64, // the same for programmers: a 64-bit number
    memory: f64,
    degrees: bool,
    base: u32,
    error: Option<&'static str>,
    history: Vec<(String, String)>,
    show_history: bool,
    kind: usize,
    from: usize,
    to: usize,
}

fn in_base(v: i64, base: u32) -> String {
    match base {
        16 => format!("{v:X}"),
        8 => format!("{v:o}"),
        2 => format!("{v:b}"),
        _ => format!("{v}"),
    }
}

impl Calculator {
    pub fn new() -> Self {
        Calculator {
            mode: 0, field: Field::default(), fresh: false, last: 0.0, whole: 0, memory: 0.0, degrees: true, base: 10, error: None,
            history: Vec::new(), show_history: false, kind: 0, from: 0, to: 6,
        }
    }

    /// The value of what is typed so far, if it is a complete formula.
    fn preview(&self) -> Result<String, &'static str> {
        if self.mode == 2 {
            return calc::whole(&self.field.text, self.base, self.whole).map(|v| in_base(v, self.base));
        }
        calc::work_out(&self.field.text, self.degrees, self.last).map(calc::show)
    }

    fn finish(&mut self) {
        if self.field.text.trim().is_empty() {
            return;
        }
        match self.preview() {
            Ok(text) => {
                if self.mode == 2 {
                    self.whole = calc::whole(&self.field.text, self.base, self.whole).unwrap_or(0);
                } else {
                    self.last = calc::work_out(&self.field.text, self.degrees, self.last).unwrap_or(0.0);
                }
                if self.field.text != text {
                    self.history.insert(0, (self.field.text.clone(), text.clone()));
                    self.history.truncate(60);
                }
                self.field.set(&text);
                (self.fresh, self.error) = (true, None);
            }
            Err(why) => self.error = Some(why),
        }
    }

    fn insert(&mut self, text: &str) {
        self.error = None;
        // After a result, "+" goes on with it, but "7" begins again.
        let first = text.chars().next().unwrap_or(' ');
        if core::mem::take(&mut self.fresh) && (first.is_ascii_alphanumeric() || first == '(' || first == '.' || first == '~') && !(self.mode == 2 && first.is_ascii_lowercase()) {
            self.field.set("");
        }
        for c in text.chars() {
            self.field.key(&Key::Char(c));
        }
    }

    fn press(&mut self, key: &str) {
        let text = match key {
            "C" => return (self.field, self.fresh, self.error) = (Field::default(), false, None),
            "=" => return self.finish(),
            "←" => {
                self.fresh = false;
                self.field.key(&Key::Backspace);
                return self.error = None;
            }
            "MC" => return self.memory = 0.0,
            "M+" | "M−" => {
                let v = calc::work_out(&self.field.text, self.degrees, self.last).unwrap_or(0.0);
                return self.memory += if key == "M+" { v } else { -v };
            }
            "Deg" => return self.degrees = !self.degrees,
            "MR" => &calc::show(self.memory),
            "÷" => "/",
            "×" => "*",
            "−" => "-",
            "√" => "sqrt(",
            "x²" => "^2",
            "x^y" => "^",
            "n!" => "!",
            "1/x" => "1/(",
            "π" => "pi",
            "Ans" => "ans",
            "C " => "C",
            "and" => " & ",
            "or" => " | ",
            "xor" => " ^ ",
            "not" => "~",
            "<<" => " << ",
            ">>" => " >> ",
            "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "ln" | "log" | "exp" | "abs" => &format!("{key}("),
            other => other,
        };
        let text = String::from(text);
        self.insert(&text);
    }

    fn convert(&self) -> Option<f64> {
        let v = calc::work_out(&self.field.text, self.degrees, self.last).ok()?;
        let units = KINDS[self.kind].1;
        if KINDS[self.kind].0 == "Temperature" {
            let celsius = match self.from { 0 => v, 1 => (v - 32.0) * 5.0 / 9.0, _ => v - 273.15 };
            return Some(match self.to { 0 => celsius, 1 => celsius * 9.0 / 5.0 + 32.0, _ => celsius + 273.15 });
        }
        Some(v * units[self.from].1 / units[self.to].1)
    }

    /// The keys of this mode: rows of small ones, then the big pad.
    fn small_keys(&self) -> Vec<&'static str> {
        match self.mode {
            0 => MEMORY.to_vec(),
            1 => [&SCIENCE[..], &MEMORY].concat(),
            2 => PROGRAMMER.to_vec(),
            _ => Vec::new(),
        }
    }

    fn unit_button(&self, ui: &mut Ui, y: i32, name: &str, id: u32) {
        let r = Rect::new(14, y, ui.w - 28, 32);
        ui.button(r, "", id);
        ui.c.text(Font::Body, r.x + 14, y + 7, name, ui.t.text);
        ui.c.icon("chevron-right-16", r.right() - 26, y + 8, ui.t.dim);
    }

    fn draw_history(&self, ui: &mut Ui, top: i32) {
        let t = ui.t;
        if self.history.is_empty() {
            ui.c.text(Font::Body, 20, top + 6, "Your results will be listed here.", t.dim);
            return;
        }
        let mut y = top;
        for (i, (formula, result)) in self.history.iter().enumerate() {
            if y + 90 > ui.h {
                break;
            }
            let r = Rect::new(12, y, ui.w - 24, 46);
            ui.row(r, false, OLD + i as u32);
            ui.c.text_fit(Font::Small, r.x + 10, y + 5, formula, t.dim, r.w - 20);
            ui.c.text_fit(Font::Bold, r.x + 10, y + 22, result, t.text, r.w - 20);
            y += 48;
        }
        ui.small_button(14, ui.h - 40, "trash-2-16", "Clear the list", CLEAR_HISTORY);
    }
}

impl App for Calculator {
    fn title(&self) -> String {
        String::from("Calculator")
    }

    fn draw(&mut self, ui: &mut Ui, _sys: &mut Sys) {
        let t = ui.t;
        ui.choices(12, 10, &["Basic", "Science", "Bits", "Units"], self.mode as usize, MODES);
        ui.tool(Rect::new(ui.w - 42, 9, 30, 30), "clock-16", self.show_history, true, HISTORY);
        self.field.draw(ui, Rect::new(12, 48, ui.w - 24, 38), FIELD, true, "", if self.mode == 3 { "Type a number" } else { "Type a formula, like 2+3*4" });
        if self.mode != 3 {
            let (text, color) = match (self.error, self.preview()) {
                (Some(e), _) => (String::from(e), theme::ORANGE),
                (_, Ok(v)) => (v, t.text),
                _ => (String::from("0"), t.dim),
            };
            let text = if self.error.is_none() && self.mode != 2 { format!("= {text}") } else { text };
            let font = [Font::Huge, Font::Title, Font::Body].into_iter().find(|f| f.width(&text) < ui.w - 40).unwrap_or(Font::Small);
            let font = if self.error.is_some() { Font::Bold } else { font };
            ui.c.text(font, ui.w - 20 - font.width(&text), 94 + (40 - font.height()) / 2, &text, color);
            ui.hit(Rect::new(12, 92, ui.w - 24, 44), RESULT);
            if self.memory != 0.0 && self.mode < 2 {
                ui.label(16, 108, &format!("M = {}", calc::show(self.memory)));
            }
        }
        let mut top = 142;
        if self.show_history {
            return self.draw_history(ui, top);
        }
        if self.mode == 2 {
            let value = calc::whole(&self.field.text, self.base, self.whole);
            for (i, (name, base)) in BASE.iter().enumerate() {
                let r = Rect::new(12, top - 4, ui.w - 24, 25);
                ui.row(r, self.base == *base, BASES + i as u32);
                ui.c.text(Font::Small, r.x + 8, r.y + 5, name, t.dim);
                let text = value.map_or(String::from("-"), |v| in_base(v, *base));
                let font = if Font::Mono.width(&text) < r.w - 60 { Font::Mono } else { Font::Small };
                // A long binary number is cut in the front: the end matters more.
                let mut shown = &text[..];
                while font.width(shown) > r.w - 60 {
                    shown = &shown[1..];
                }
                ui.c.text(font, r.right() - 8 - font.width(shown), r.y + 4, shown, t.text);
                top += 26;
            }
            top += 4;
        }
        if self.mode == 3 {
            let (name, units) = KINDS[self.kind];
            self.unit_button(ui, 94, name, KIND);
            self.unit_button(ui, 132, units[self.from].0, FROM);
            ui.small_button(14, 170, "refresh-cw-16", "Swap", SWAP);
            self.unit_button(ui, 206, units[self.to].0, TO);
            let text = self.convert().map_or(String::from("0"), calc::show);
            let font = if Font::Huge.width(&text) < ui.w - 40 { Font::Huge } else { Font::Title };
            ui.c.text(font, ui.w - 20 - font.width(&text), 244, &text, t.text);
            ui.hit(Rect::new(12, 242, ui.w - 24, 40), RESULT);
            top = 288;
        }
        let small = self.small_keys();
        let gap = 6;
        let w = (ui.w - 24 - 5 * gap) / 6;
        for (i, key) in small.iter().enumerate() {
            let r = Rect::new(12 + (i as i32 % 6) * (w + gap), top + (i as i32 / 6) * 32, w, 28);
            ui.c.round(r, 7, if ui.hovered(r) { t.hover } else { t.card }, 255);
            let label = if *key == "Deg" && !self.degrees { "Rad" } else { key.trim() };
            // Digits that this base does not have cannot be used.
            let off = self.mode == 2 && i < 6 && self.base != 16;
            ui.c.text_center(Font::Body, r, label, if off { t.border } else if *key == "Deg" { t.accent } else { t.text });
            if !off {
                ui.hit(r, KEYS + 20 + i as u32);
            }
        }
        top += small.len().div_ceil(6) as i32 * 32 + 4;
        let gap = 7;
        let (w, h) = ((ui.w - 24 - 3 * gap) / 4, (ui.h - top - 12 - 4 * gap) / 5);
        for (i, key) in PAD.iter().enumerate() {
            let r = Rect::new(12 + (i as i32 % 4) * (w + gap), top + (i as i32 / 4) * (h + gap), w, h);
            let special = i % 4 == 3;
            ui.c.round(r, 10, if special { t.accent } else if i < 3 { t.hover } else { t.card }, if special { 255 } else { 230 });
            if ui.hovered(r) {
                ui.c.round(r, 10, if t.dark { 0xffffff } else { 0 }, 22);
            }
            ui.c.text_center(Font::Title, r, key, if special { t.on_accent } else { t.text });
            ui.hit(r, KEYS + i as u32);
        }
    }

    fn click(&mut self, id: u32, (x, _): (i32, i32), double: bool, sys: &mut Sys) {
        let names = |units: Units, first: u32| Request::Menu(units.iter().enumerate().map(|(i, u)| item("", u.0, "", first + i as u32, true)).collect(), None);
        match id {
            OLD.. => {
                if let Some((formula, _)) = self.history.get((id - OLD) as usize) {
                    self.field.set(formula);
                    (self.show_history, self.fresh, self.error) = (false, false, None);
                }
            }
            KEYS.. => {
                let i = (id - KEYS) as usize;
                let small = self.small_keys();
                if let Some(key) = PAD.get(i).or_else(|| small.get(i.wrapping_sub(20))) {
                    self.press(key);
                }
            }
            HISTORY => self.show_history = !self.show_history,
            CLEAR_HISTORY => self.history.clear(),
            FIELD if double => self.field.select_all(),
            FIELD => {
                self.fresh = false;
                self.field.click(x - 22, 1000, shift_held());
            }
            RESULT => self.menu(M_COPY, sys),
            KIND => sys.ask(Request::Menu(KINDS.iter().enumerate().map(|(i, k)| item("", k.0, "", M_KIND + i as u32, true)).collect(), None)),
            FROM => sys.ask(names(KINDS[self.kind].1, M_FROM)),
            TO => sys.ask(names(KINDS[self.kind].1, M_TO)),
            SWAP => (self.from, self.to) = (self.to, self.from),
            BASES..KIND => {
                // Keep the number, write it in the new base.
                let new = BASE[(id - BASES) as usize].1;
                if let Ok(v) = calc::whole(&self.field.text, self.base, self.whole) {
                    self.field.set(&in_base(v, new));
                }
                (self.base, self.fresh, self.error) = (new, false, None);
            }
            _ => {
                let mode = id - MODES;
                if (mode == 2) != (self.mode == 2) {
                    (self.field, self.fresh) = (Field::default(), false);
                }
                (self.mode, self.error, self.show_history) = (mode, None, false);
            }
        }
    }

    fn context(&mut self, _id: Option<u32>, _pos: (i32, i32), sys: &mut Sys) {
        sys.ask(Request::Menu(vec![
            item("copy-16", "Copy the result", "", M_COPY, true), item("copy-16", "Copy the formula", "", M_COPY_FORMULA, !self.field.text.is_empty()), line(),
            item("clipboard-paste-16", "Paste", "Ctrl+V", M_PASTE, clipboard::text().is_some()),
        ], None));
    }

    fn menu(&mut self, id: u32, sys: &mut Sys) {
        match id {
            M_COPY => {
                let text = if self.mode == 3 { self.convert().map(calc::show) } else { self.preview().ok() };
                if let Some(text) = text {
                    clipboard::set_text(&text);
                    sys.ask(Request::Toast("copy-20", theme::GREEN, String::from("Copied"), text));
                }
            }
            M_COPY_FORMULA => clipboard::set_text(&self.field.text),
            M_PASTE => {
                self.fresh = false;
                self.field.key(&Key::Ctrl('v'));
            }
            M_TO.. => self.to = (id - M_TO) as usize,
            M_FROM.. => self.from = (id - M_FROM) as usize,
            _ => (self.kind, self.from, self.to) = ((id - M_KIND) as usize, 0, 1),
        }
    }

    fn key(&mut self, key: &Key, _sys: &mut Sys) -> bool {
        match key {
            Key::Enter | Key::Char('=') => self.finish(),
            Key::Escape => self.press("C"),
            Key::Backspace if self.fresh => self.press("C"),
            Key::Char(',') => self.insert("."),
            Key::Char(c) => self.insert(c.encode_utf8(&mut [0; 4])),
            _ => {
                self.fresh = false;
                return self.field.key(key);
            }
        }
        true
    }
}

//! Puts a web page on the screen: decides where every word, picture and
//! button goes ("layout") and draws the part that is visible.
//!
//! Layout walks through the tree from html.rs. Words fill a line from left to
//! right until it is full; blocks (paragraphs, headings, lists) start on a new
//! line; tables first measure their cells and then share out the width. The
//! result is a flat list of PIECES with fixed places, so scrolling only draws.
//!
//! We use our own colours and fonts, not those of the page: always readable,
//! and it fits dark mode.

use super::ui::{Field, Ui};
use crate::gfx::{Font, Rect};
use crate::html::{self, Document};
use crate::picture::Picture;
use crate::virtio::gpu::Pointer;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

/// First click number of links and of form controls.
pub const LINK: u32 = 1_000_000;
pub const CONTROL: u32 = 2_000_000;

#[derive(Clone, Copy, PartialEq)]
enum Ink { Text, Dim, Link }

enum What {
    Text { text: String, font: Font, ink: Ink, link: Option<u32>, strike: bool },
    Picture { index: usize, link: Option<u32> },
    Box, // a card behind code
    Line, // thin line of a table, <hr>
    Bar, // at the left of a quotation
    Control(usize),
}

pub struct Piece {
    area: Rect,
    what: What,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind { Text, Password, Button, Check, Radio, Choice, Hidden }

/// Something in a form.
pub struct Control {
    pub node: usize,
    pub form: usize, // node of the <form>, 0 = none
    pub kind: Kind,
    pub name: String,
    pub value: Field,
    pub hint: String,
    pub on: bool,
    pub options: Vec<(String, String)>, // (shown, sent)
}

pub struct Image {
    pub address: String,
    pub picture: Option<Picture>,
    pub failed: bool,
}

pub struct Page {
    pub doc: Document,
    pub controls: Vec<Control>,
    pub images: Vec<Image>,
    pub links: Vec<String>,
    pub main: Option<usize>, // the node with the real content, if marked
    pub only_main: bool,
    pieces: Vec<Piece>,
    marks: Vec<(String, i32)>, // places that "#name" links lead to
    pub height: i32,
    width: i32,
    pub selected: Option<(usize, usize)>, // pieces
}

#[derive(Clone, Copy)]
struct Style {
    font: Font,
    ink: Ink,
    link: Option<u32>,
    pre: bool,
    strike: bool,
    raise: i32,
    center: bool,
    right: bool,
    form: usize,
}

const PLAIN: Style = Style { font: Font::Body, ink: Ink::Text, link: None, pre: false, strike: false, raise: 0, center: false, right: false, form: 0 };

/// A column of text while it is being filled.
struct Flow<'a> {
    page: &'a mut Page,
    pieces: Vec<Piece>,
    x: i32,
    w: i32,
    pen: i32, // next free place in the line, in 1/64 pixels from x
    y: i32,
    line: usize,  // first piece of the current line
    space: bool,  // a space is due before the next word
    gap: i32,     // empty space due before the next line
    center: bool,
    right: bool,
    tables: u32,  // tables around us
    measuring: bool, // do not break long words, their width matters
}

impl Page {
    pub fn new(doc: Document) -> Page {
        let find = |f: &dyn Fn(&html::Node) -> bool| doc.nodes.iter().position(f);
        let main = find(&|n| n.tag == "main" || n.attr("role") == Some("main"))
            .or_else(|| find(&|n| n.tag == "article").filter(|_| doc.nodes.iter().filter(|n| n.tag == "article").count() == 1));
        // Some pages mark an empty part and fill it with JavaScript.
        let main = main.filter(|&m| count_text(&doc, m) > 400);
        let mut page = Page {
            doc, controls: Vec::new(), images: Vec::new(), links: Vec::new(), only_main: main.is_some(), main, pieces: Vec::new(),
            marks: Vec::new(), height: 0, width: 0, selected: None,
        };
        page.collect(0, 0);
        page
    }

    /// Make the list of form controls. They keep what the user types.
    fn collect(&mut self, n: usize, form: usize) {
        let form = if self.doc.nodes[n].tag == "form" { n } else { form };
        let node = &self.doc.nodes[n];
        let attr = |name| node.attr(name).unwrap_or("").to_string();
        let kind = match (node.tag.as_str(), attr("type").as_str()) {
            ("input", "hidden") => Some(Kind::Hidden),
            // Buttons outside a form only start JavaScript.
            ("input", "button" | "reset") | ("button", "button" | "reset") => None,
            ("input", "submit" | "image") | ("button", _) if form == 0 => None,
            ("input", "submit" | "image") | ("button", _) => Some(Kind::Button),
            ("input", "checkbox") => Some(Kind::Check),
            ("input", "radio") => Some(Kind::Radio),
            ("input", "file") => None,
            ("input", "password") => Some(Kind::Password),
            ("input", _) | ("textarea", _) => Some(Kind::Text),
            ("select", _) => Some(Kind::Choice),
            _ => None,
        };
        if let Some(kind) = kind {
            let mut value = attr("value");
            let mut options = Vec::new();
            let mut hint = attr("placeholder");
            match node.tag.as_str() {
                "textarea" => value = node.text.clone(),
                "button" => hint = html::tidy(&self.words(n)),
                "select" => {
                    let mut chosen = None;
                    self.options(n, &mut options, &mut chosen);
                    value = options.get(chosen.unwrap_or(0)).map(|o| o.1.clone()).unwrap_or_default();
                }
                _ if kind == Kind::Button => hint = if value.is_empty() { String::from("OK") } else { value.clone() },
                _ if matches!(kind, Kind::Check | Kind::Radio) && value.is_empty() => value = String::from("on"),
                _ => {}
            }
            let on = node.attr("checked").is_some();
            let name = attr("name");
            self.controls.push(Control { node: n, form, kind, name, value: Field::new(&value), hint, on, options });
        }
        for c in self.doc.nodes[n].children.clone() {
            self.collect(c, form);
        }
    }

    fn options(&self, n: usize, out: &mut Vec<(String, String)>, chosen: &mut Option<usize>) {
        for &c in &self.doc.nodes[n].children {
            let node = &self.doc.nodes[c];
            if node.tag == "option" {
                let shown = html::tidy(&self.words(c));
                if node.attr("selected").is_some() {
                    *chosen = Some(out.len());
                }
                let sent = node.attr("value").map_or_else(|| shown.clone(), String::from);
                out.push((shown, sent));
            } else {
                self.options(c, out, chosen);
            }
        }
    }

    /// All text inside a node.
    pub fn words(&self, n: usize) -> String {
        let mut out = self.doc.nodes[n].text.clone();
        for &c in &self.doc.nodes[n].children {
            out += &self.words(c);
        }
        out
    }

    /// Work out the places for a window of this width.
    pub fn arrange(&mut self, width: i32) {
        self.width = width;
        self.links.clear();
        self.marks.clear();
        self.selected = None;
        let known = core::mem::take(&mut self.images);
        let root = self.main.filter(|_| self.only_main).unwrap_or(0);
        // Long lines are hard to read.
        let w = (width - 48).clamp(100, 860);
        let x = ((width - w) / 2).max(24);
        let mut flow = Flow {
            page: self, pieces: Vec::new(), x, w, pen: 0, y: 18, line: 0, space: false, gap: 0, center: false, right: false, tables: 0, measuring: false,
        };
        flow.node(root, PLAIN, &known);
        flow.end_line();
        let (pieces, height) = (flow.pieces, flow.y + 30);
        self.pieces = pieces;
        self.height = height;
        // Pictures that were loaded before stay loaded.
        for old in known {
            if let Some(new) = self.images.iter_mut().find(|i| i.address == old.address && i.picture.is_none()) {
                (new.picture, new.failed) = (old.picture, old.failed);
            }
        }
    }

    pub fn fits(&self, width: i32) -> bool {
        self.width == width
    }

    pub fn place_of(&self, mark: &str) -> Option<i32> {
        self.marks.iter().find(|m| m.0 == mark).map(|m| m.1)
    }

    /// Draw the visible part. `scroll` is the height that is above the window.
    pub fn draw(&self, ui: &mut Ui, view: Rect, scroll: i32, focus: Option<usize>, found: &str) {
        let t = ui.t;
        let link = if t.dark { 0x7cb7ff } else { 0x1d5fd1 };
        for (n, p) in self.pieces.iter().enumerate() {
            let r = p.area.shift(view.x, view.y - scroll);
            if r.bottom() < view.y || r.y > view.bottom() {
                continue;
            }
            if self.selected.is_some_and(|(a, b)| (a.min(b)..=a.max(b)).contains(&n)) && matches!(p.what, What::Text { .. }) {
                ui.c.fill_alpha(r, t.accent, 90);
            }
            match &p.what {
                What::Text { text, font, ink, link: to, strike } => {
                    if !found.is_empty() {
                        let small = text.to_lowercase();
                        for (i, _) in small.match_indices(found).filter(|_| small.len() == text.len()) {
                            let (a, b) = (font.width(&text[..i]), font.width(&text[..i + found.len()]));
                            ui.c.fill_alpha(Rect::new(r.x + a, r.y, b - a, r.h), crate::theme::ORANGE, 130);
                        }
                    }
                    let color = match ink { Ink::Text => t.text, Ink::Dim => t.dim, Ink::Link => link };
                    ui.c.text(*font, r.x, r.y, text, color);
                    if *strike {
                        ui.c.fill(Rect::new(r.x, r.y + r.h / 2, r.w, 1), color);
                    }
                    if let Some(to) = to {
                        if ui.hovered(r) {
                            ui.c.fill(Rect::new(r.x, r.bottom() - 1, r.w, 1), color);
                        }
                        ui.hit(r, LINK + to);
                    }
                }
                What::Picture { index, link } => {
                    match &self.images[*index].picture {
                        Some(p) => ui.c.blit_scaled(r, &p.px, p.w as i32, p.h as i32),
                        None => {
                            ui.c.round(r, 6, t.card, 255);
                            ui.c.outline(r, 6, t.border, 255);
                            if r.w > 30 && r.h > 24 {
                                ui.c.icon("image-16", r.x + (r.w - 16) / 2, r.y + (r.h - 16) / 2, t.dim);
                            }
                        }
                    }
                    if let Some(to) = link {
                        ui.hit(r, LINK + to);
                    }
                }
                What::Box => ui.c.round(r, 6, t.card, 255),
                What::Line => ui.c.fill(r, t.border),
                What::Bar => ui.c.round(r, 1, t.accent, 160),
                What::Control(i) => self.draw_control(ui, r, *i, focus == Some(*i)),
            }
        }
    }

    fn draw_control(&self, ui: &mut Ui, r: Rect, i: usize, focused: bool) {
        let (c, t, id) = (&self.controls[i], ui.t, CONTROL + i as u32);
        match c.kind {
            Kind::Text => c.value.draw(ui, r, id, focused, "", &c.hint),
            Kind::Password => Field::new(&"*".repeat(c.value.text.len())).draw(ui, r, id, focused, "", &c.hint),
            Kind::Button => ui.button(r, &c.hint, id),
            Kind::Check | Kind::Radio => {
                let radius = if c.kind == Kind::Check { 4 } else { 8 };
                ui.c.round(r, radius, if c.on { t.accent } else { t.window }, 255);
                ui.c.outline(r, radius, if c.on { t.accent } else { t.dim }, 255);
                if c.on && c.kind == Kind::Check {
                    ui.c.icon("check-16", r.x, r.y, t.on_accent);
                } else if c.on {
                    ui.c.circle(r.x + 8, r.y + 8, 3, t.on_accent);
                }
                ui.hit(r.grow(3), id);
            }
            Kind::Choice => {
                let shown = c.options.iter().find(|o| o.1 == c.value.text).or(c.options.first()).map_or("", |o| &o.0);
                ui.button(r, "", id);
                ui.c.text_fit(Font::Body, r.x + 10, r.y + (r.h - Font::Body.height()) / 2, shown, t.text, r.w - 34);
                ui.c.icon("chevron-right-16", r.right() - 21, r.y + 6, t.dim);
            }
            Kind::Hidden => {}
        }
    }

    /// Where a control is, relative to the page (to put the cursor in it).
    pub fn control_area(&self, i: usize) -> Option<Rect> {
        self.pieces.iter().find(|p| matches!(p.what, What::Control(n) if n == i)).map(|p| p.area)
    }

    /// The text piece nearest to a point (to select text).
    pub fn piece_at(&self, x: i32, y: i32) -> Option<usize> {
        let text = self.pieces.iter().enumerate().filter(|(_, p)| matches!(p.what, What::Text { .. }));
        text.min_by_key(|(_, p)| {
            let dy = (p.area.y - y).max(y - p.area.bottom()).max(0);
            let dx = (p.area.x - x).max(x - p.area.right()).max(0);
            dy * 1000 + dx
        }).map(|(i, _)| i)
    }

    /// The selected text, or all of it.
    pub fn text(&self, all: bool) -> String {
        let (a, b) = match self.selected {
            Some((a, b)) if !all => (a.min(b), a.max(b)),
            _ if all => (0, self.pieces.len().saturating_sub(1)),
            _ => return String::new(),
        };
        let (mut out, mut y) = (String::new(), None);
        for p in self.pieces.iter().take(b + 1).skip(a) {
            if let What::Text { text, .. } = &p.what {
                match y {
                    Some(y) if p.area.y > y + 40 => out += "\n\n",
                    Some(y) if p.area.y > y + 6 => out += "\n",
                    Some(_) => out += " ",
                    None => {}
                }
                y = Some(p.area.y);
                out += text;
            }
        }
        out
    }

    /// Height of the next place after `from` that contains the text.
    pub fn find(&self, text: &str, from: i32) -> Option<i32> {
        let places = self.pieces.iter().filter(|p| matches!(&p.what, What::Text { text: t, .. } if t.to_lowercase().contains(text))).map(|p| p.area.y);
        places.clone().filter(|&y| y > from).min().or_else(|| places.min())
    }
}

fn count_text(doc: &Document, n: usize) -> usize {
    doc.nodes[n].text.trim().len() + doc.nodes[n].children.iter().map(|&c| count_text(doc, c)).sum::<usize>()
}

impl Flow<'_> {
    // --- lines ---------------------------------------------------------------

    /// Finish the current line and go to the next one.
    fn end_line(&mut self) {
        self.space = false;
        self.pen = 0;
        if self.line == self.pieces.len() {
            return;
        }
        let line = &mut self.pieces[self.line..];
        let height = line.iter().map(|p| p.area.h).max().unwrap_or(0);
        let end = line.iter().map(|p| p.area.right()).max().unwrap_or(0);
        let room = (self.x + self.w - end).max(0);
        let dx = if self.center { room / 2 } else if self.right { room } else { 0 };
        for p in line {
            // Everything stands on the same ground line.
            p.area = p.area.shift(dx, height - p.area.h);
        }
        self.y += height + 5;
        self.line = self.pieces.len();
    }

    /// Ask for empty space before what comes next.
    fn space_above(&mut self, gap: i32) {
        self.end_line();
        self.gap = self.gap.max(gap);
    }

    fn use_gap(&mut self) {
        if self.line == self.pieces.len() {
            self.y += core::mem::take(&mut self.gap);
        }
    }

    /// Put something of this size into the line.
    fn place(&mut self, w: i32, h: i32, what: What) {
        let space = if self.space && self.line != self.pieces.len() { 5 * 64 } else { 0 };
        if self.pen > 0 && self.pen + space + w * 64 > self.w * 64 {
            self.end_line();
        } else {
            self.pen += space;
        }
        self.space = false;
        self.use_gap();
        self.pieces.push(Piece { area: Rect::new(self.x + self.pen / 64, self.y, w, h), what });
        self.pen += w * 64;
    }

    fn text(&mut self, text: &str, s: Style) {
        if s.pre {
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    if self.line == self.pieces.len() {
                        self.use_gap();
                        self.y += s.font.height() + 3; // an empty line
                    }
                    self.end_line();
                }
                let line = line.trim_end_matches('\r').replace('\t', "    ");
                // Code may be longer than the window, so it is cut into parts.
                let per_line = ((self.w * 64 / s.font.advance("M").max(1)) as usize).max(4);
                let chars: Vec<char> = line.chars().collect();
                for part in chars.chunks(per_line) {
                    self.word(&part.iter().collect::<String>(), s);
                }
            }
            return;
        }
        if text.starts_with(|c: char| c.is_ascii_whitespace()) {
            self.space = true;
        }
        for word in text.split_ascii_whitespace() {
            self.word(word, s);
            self.space = true;
        }
        if !text.ends_with(|c: char| c.is_ascii_whitespace()) {
            self.space = false;
        }
    }

    fn word(&mut self, word: &str, s: Style) {
        // Signs that no font has, or that are not meant to be seen.
        let clean: String;
        let word = if word.is_ascii() { word } else {
            clean = word.chars().filter_map(|c| match c {
                '\u{a0}' | '\u{2002}'..='\u{200a}' | '\u{202f}' => Some(' '),
                '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' => None,
                '\u{1f000}'..='\u{1ffff}' | '\u{e000}'..='\u{f8ff}' => None, // emoji and private signs
                '\u{2010}' | '\u{2011}' => Some('-'),
                c => Some(c),
            }).collect();
            &clean
        };
        if word.is_empty() {
            return;
        }
        let width = s.font.advance(word);
        let space = if self.space && self.line != self.pieces.len() { s.font.advance(" ") } else { 0 };
        if self.pen > 0 && self.pen + space + width > self.w * 64 {
            self.end_line();
        } else if width > self.w * 64 && !self.measuring && word.chars().count() > 1 {
            // One word is wider than the page: break it where it ends.
            let mut used = 0;
            let cut = word.char_indices().skip(1).find(|&(i, _)| {
                used = s.font.advance(&word[..i]);
                used + s.font.advance("M") > self.w * 64
            }).map(|(i, _)| i);
            if let Some(cut) = cut {
                self.word(&word[..cut], s);
                self.end_line();
                return self.word(&word[cut..], s);
            }
        }
        let first = self.line == self.pieces.len();
        self.use_gap();
        let height = s.font.height() + s.raise;
        let space = if first { 0 } else { space };
        // Words that look the same become one piece.
        if let Some(Piece { area, what: What::Text { text, font, ink, link, strike } }) = self.pieces.last_mut().filter(|_| !first) {
            if (*font, *ink, *link, *strike, area.h) == (s.font, s.ink, s.link, s.strike, height) {
                if space > 0 {
                    text.push(' ');
                }
                text.push_str(word);
                self.pen += space + width;
                area.w = (self.pen + 63) / 64 - (area.x - self.x);
                self.space = false;
                return;
            }
        }
        self.pen += space;
        let area = Rect::new(self.x + self.pen / 64, self.y, (width + 63) / 64, height);
        self.pieces.push(Piece { area, what: What::Text { text: String::from(word), font: s.font, ink: s.ink, link: s.link, strike: s.strike } });
        self.pen += width;
        self.space = false;
    }

    // --- the tree --------------------------------------------------------------

    fn children(&mut self, n: usize, s: Style, known: &[Image]) {
        for i in 0..self.page.doc.nodes[n].children.len() {
            self.node(self.page.doc.nodes[n].children[i], s, known);
        }
    }

    /// Do something with less width, for example inside a list.
    fn inside(&mut self, left: i32, right: i32, f: impl FnOnce(&mut Self)) {
        self.end_line();
        let (x, w) = (self.x, self.w);
        self.x += left;
        self.w = (w - left - right).max(40);
        f(self);
        self.end_line();
        (self.x, self.w) = (x, w);
    }

    fn node(&mut self, n: usize, mut s: Style, known: &[Image]) {
        let node = &self.page.doc.nodes[n];
        if node.tag.is_empty() && n != 0 {
            if !node.text.is_empty() {
                let text = node.text.clone();
                self.text(&text, s);
            }
            return;
        }
        if html::is_hidden(node) {
            return;
        }
        if let Some(id) = node.attr("id").or(if node.tag == "a" { node.attr("name") } else { None }) {
            let place = (id.to_string(), self.y);
            self.page.marks.push(place);
        }
        let node = &self.page.doc.nodes[n];
        let tag = node.tag.clone();
        let (center, right) = (self.center, self.right);
        match node.attr("align") {
            Some("center") => s.center = true,
            Some("right") => s.right = true,
            _ => {}
        }
        if tag == "center" || node.attr("style").is_some_and(|s| s.replace(' ', "").contains("text-align:center")) {
            s.center = true;
        }
        if html::is_block(&tag) {
            self.end_line();
            (self.center, self.right) = (s.center, s.right);
        }
        let node = &self.page.doc.nodes[n];
        let bold = |f: Font| match f { Font::Mono => Font::MonoBold, Font::Body | Font::Small => Font::Bold, f => f };
        let mut gap = 0;
        match tag.as_str() {
            "br" => {
                if self.line == self.pieces.len() {
                    self.use_gap();
                    self.y += s.font.height() / 2 + 5;
                }
                return self.end_line();
            }
            "hr" => {
                self.space_above(10);
                self.use_gap();
                self.pieces.push(Piece { area: Rect::new(self.x, self.y, self.w, 1), what: What::Line });
                self.line = self.pieces.len();
                self.y += 1;
                self.gap = 10;
                return;
            }
            "h1" => (s.font, gap) = (Font::Huge, 18),
            "h2" => (s.font, gap) = (Font::Title, 20),
            "h3" | "h4" => (s.font, gap) = (Font::Bold, 14),
            "h5" | "h6" | "dt" | "legend" | "summary" => s.font = bold(s.font),
            "p" | "figure" | "fieldset" | "dl" => gap = 11,
            "caption" => s.font = bold(s.font),
            "figcaption" => (s.font, s.ink) = (Font::Small, Ink::Dim),
            "b" | "strong" | "em" | "i" | "cite" | "dfn" | "var" => s.font = bold(s.font),
            "small" => s.font = if s.font == Font::Body { Font::Small } else { s.font },
            "sup" => (s.font, s.raise) = (Font::Small, 5),
            "sub" => s.font = Font::Small,
            "s" | "del" | "strike" => s.strike = true,
            "code" | "kbd" | "samp" | "tt" => s.font = if s.font == Font::Bold { Font::MonoBold } else { Font::Mono },
            "a" => {
                if let Some(to) = node.attr("href") {
                    let to = to.to_string();
                    s.link = Some(self.page.links.len() as u32);
                    s.ink = Ink::Link;
                    self.page.links.push(to);
                }
            }
            "pre" => {
                self.space_above(10);
                self.use_gap();
                let (top, at) = (self.y, self.pieces.len());
                self.pieces.push(Piece { area: Rect::default(), what: What::Box });
                self.line = self.pieces.len();
                self.y += 9;
                s.font = Font::Mono;
                s.pre = true;
                self.inside(12, 12, |f| f.children(n, s, known));
                self.y += 6;
                self.pieces[at].area = Rect::new(self.x, top, self.w, self.y - top);
                self.gap = 10;
                return;
            }
            "blockquote" => {
                self.space_above(10);
                self.use_gap();
                let top = self.y;
                s.ink = Ink::Dim;
                self.inside(18, 0, |f| f.children(n, s, known));
                self.pieces.push(Piece { area: Rect::new(self.x, top, 3, self.y - top - 4), what: What::Bar });
                self.line = self.pieces.len();
                self.gap = 10;
                return;
            }
            "ul" | "ol" | "menu" => return self.list(n, s, known),
            "dd" => return self.inside(24, 0, |f| f.children(n, s, known)),
            "table" => {
                if self.tables < 3 {
                    self.table(n, s, known);
                } else {
                    self.children(n, s, known); // too deep: as normal text
                }
                (self.center, self.right) = (center, right);
                return;
            }
            "td" | "th" => self.space = true,
            "img" => return self.image(n, s, known),
            "form" => s.form = n,
            "button" if !self.page.controls.iter().any(|c| c.node == n) => {}
            "input" | "button" | "select" | "textarea" => return self.control(n),
            _ => {}
        }
        if gap > 0 {
            self.space_above(gap);
        }
        self.children(n, s, known);
        if html::is_block(&tag) {
            self.end_line();
            self.gap = self.gap.max(if gap > 11 { 8 } else { gap });
            (self.center, self.right) = (center, right);
        }
    }

    fn list(&mut self, n: usize, s: Style, known: &[Image]) {
        let node = &self.page.doc.nodes[n];
        let numbers = node.tag == "ol";
        let mut number: i32 = node.attr("start").and_then(|s| s.parse().ok()).unwrap_or(1);
        self.space_above(6);
        for i in 0..self.page.doc.nodes[n].children.len() {
            let c = self.page.doc.nodes[n].children[i];
            if self.page.doc.nodes[c].tag != "li" {
                self.node(c, s, known);
                continue;
            }
            if html::is_hidden(&self.page.doc.nodes[c]) {
                continue;
            }
            self.end_line();
            let before = self.pieces.len();
            self.inside(24, 0, |f| f.node(c, s, known));
            // The bullet belongs next to the first line.
            if let Some(first) = self.pieces.get(before).map(|p| p.area) {
                let label = if numbers { format!("{number}.") } else { String::from("•") };
                let w = Font::Body.width(&label);
                let y = first.y + (first.h - Font::Body.height()).max(0);
                self.pieces.push(Piece {
                    area: Rect::new(first.x - 6 - w, y, w, Font::Body.height()),
                    what: What::Text { text: label, font: Font::Body, ink: Ink::Dim, link: None, strike: false },
                });
                self.line = self.pieces.len();
            }
            number += 1;
        }
        self.gap = self.gap.max(6);
    }

    fn image(&mut self, n: usize, s: Style, known: &[Image]) {
        let node = &self.page.doc.nodes[n];
        let size = |name| node.attr(name).and_then(|v| v.trim_end_matches("px").parse::<i32>().ok()).filter(|&v| v > 0);
        let (mut w, mut h) = (size("width"), size("height"));
        // Pages that load pictures late keep the address somewhere else.
        let address = node.attr("data-src").or(node.attr("src")).unwrap_or("").to_string();
        let alt = node.attr("alt").unwrap_or("").to_string();
        if w.is_some_and(|w| w < 3) || h.is_some_and(|h| h < 3) || address.starts_with("data:") {
            return; // an invisible picture that only counts visitors
        }
        let old = known.iter().find(|i| i.address == address);
        let real = old.and_then(|i| i.picture.as_ref()).map(|p| (p.w as i32, p.h as i32));
        let index = self.page.images.len();
        let failed = old.is_some_and(|i| i.failed);
        self.page.images.push(Image { address, picture: None, failed });
        if let Some((pw, ph)) = real {
            (w, h) = match (w, h) {
                (Some(w), _) => (Some(w), Some(w * ph / pw.max(1))),
                (None, Some(h)) => (Some(h * pw / ph.max(1)), Some(h)),
                _ => (Some(pw), Some(ph)),
            };
        }
        match (w, h) {
            (Some(mut w), Some(mut h)) if !failed => {
                if w > self.w {
                    (w, h) = (self.w, (h as i64 * self.w as i64 / w as i64) as i32);
                }
                self.place(w, h.clamp(1, 4000), What::Picture { index, link: s.link });
            }
            // Nothing to show (yet): the description.
            _ if !alt.trim().is_empty() => self.text(&alt, Style { ink: if s.link.is_some() { s.ink } else { Ink::Dim }, ..s }),
            _ => {}
        }
    }

    fn control(&mut self, n: usize) {
        let Some(i) = self.page.controls.iter().position(|c| c.node == n) else { return };
        let c = &self.page.controls[i];
        let (w, h) = match c.kind {
            Kind::Hidden => return,
            Kind::Check | Kind::Radio => (16, 16),
            Kind::Button if c.hint.is_empty() => return, // only a picture we cannot show
            Kind::Button => (Font::Body.width(&c.hint) + 24, 28),
            Kind::Choice => (c.options.iter().map(|o| Font::Body.width(&o.0)).max().unwrap_or(0).clamp(60, 260) + 40, 28),
            _ => (260, 30),
        };
        self.space = true;
        self.place(w.min(self.w), h, What::Control(i));
        self.space = true;
    }

    // --- tables ----------------------------------------------------------------

    fn rows(&self, n: usize, out: &mut Vec<usize>, captions: &mut Vec<usize>) {
        for &c in &self.page.doc.nodes[n].children {
            let node = &self.page.doc.nodes[c];
            match node.tag.as_str() {
                _ if html::is_hidden(node) => {}
                "tr" => out.push(c),
                "caption" => captions.push(c),
                "thead" | "tbody" | "tfoot" => self.rows(c, out, captions),
                _ => {}
            }
        }
    }

    /// Lay out a cell on its own, starting at (0, 0). Returns pieces and height.
    fn cell(&mut self, n: usize, s: Style, w: i32, known: &[Image]) -> (Vec<Piece>, i32) {
        let (links, images, marks) = (self.page.links.len(), self.page.images.len(), self.page.marks.len());
        let mut flow = Flow {
            page: self.page, pieces: Vec::new(), x: 0, w, pen: 0, y: 0, line: 0, space: false, gap: 0,
            center: s.center, right: s.right, tables: self.tables + 1, measuring: w == MEASURE || w == 1,
        };
        flow.children(n, s, known);
        flow.end_line();
        let result = (flow.pieces, (flow.y - 5).max(0));
        if w == MEASURE || w == 1 {
            // Only a measurement: forget the links it counted.
            self.page.links.truncate(links);
            self.page.images.truncate(images);
            self.page.marks.truncate(marks);
        }
        result
    }

    fn table(&mut self, n: usize, s: Style, known: &[Image]) {
        let (mut rows, mut captions) = (Vec::new(), Vec::new());
        self.rows(n, &mut rows, &mut captions);
        let node = &self.page.doc.nodes[n];
        let class = node.attr("class").unwrap_or("");
        // Old pages use tables only to place things; real ones get lines.
        let lines = node.attr("border").is_some_and(|b| b != "0") || class.contains("table") || class.contains("infobox")
            || rows.iter().any(|&r| self.page.doc.nodes[r].children.iter().any(|&c| self.page.doc.nodes[c].tag == "th"));
        self.space_above(if self.tables == 0 { 10 } else { 0 });
        for c in captions {
            self.node(c, s, known);
        }
        struct Cell { node: usize, col: usize, span: usize, style: Style }
        let (px, py) = if lines { (8, 5) } else { (4, 2) };
        let mut table: Vec<Vec<Cell>> = Vec::new();
        let mut taken: Vec<usize> = Vec::new(); // rows that a tall cell still covers, for every column
        for &r in rows.iter().take(3000) {
            let mut row = Vec::new();
            let mut col = 0;
            for &c in &self.page.doc.nodes[r].children {
                let node = &self.page.doc.nodes[c];
                if !matches!(node.tag.as_str(), "td" | "th") || html::is_hidden(node) {
                    continue;
                }
                while taken.get(col).is_some_and(|t| *t > 0) {
                    col += 1;
                }
                let number = |name| node.attr(name).and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).max(1);
                let span = number("colspan").min(30);
                if col + span > 40 {
                    break;
                }
                if taken.len() < col + span {
                    taken.resize(col + span, 0);
                }
                taken[col..col + span].fill(number("rowspan").min(500));
                let mut style = s;
                if node.tag == "th" {
                    style.font = Font::Bold;
                }
                match node.attr("align") {
                    Some("right") => style.right = true,
                    Some("center") => style.center = true,
                    _ => {}
                }
                row.push(Cell { node: c, col, span, style });
                col += span;
            }
            taken.iter_mut().for_each(|t| *t = t.saturating_sub(1));
            table.push(row);
        }
        let cols = taken.len();
        if cols == 0 {
            return;
        }
        // How wide does every column want to be, and how narrow can it get?
        let (mut want, mut need) = (vec![0; cols], vec![0; cols]);
        for cell in table.iter().take(200).flatten().filter(|c| c.span == 1) {
            let widest = |p: &[Piece]| p.iter().map(|p| p.area.right()).max().unwrap_or(0) + 2 * px;
            let one_line = widest(&self.cell(cell.node, Style { center: false, right: false, ..cell.style }, MEASURE, known).0);
            want[cell.col] = one_line.max(want[cell.col]);
            // Measuring the longest word is only necessary if space is short.
            need[cell.col] = widest(&self.cell(cell.node, Style { center: false, right: false, ..cell.style }, 1, known).0).min(one_line).max(need[cell.col]);
        }
        let (all_want, all_need): (i32, i32) = (want.iter().sum(), need.iter().sum());
        let widths: Vec<i32> = if all_want <= self.w {
            want
        } else if all_need < self.w {
            (0..cols).map(|c| need[c] + ((want[c] - need[c]) as i64 * (self.w - all_need) as i64 / (all_want - all_need).max(1) as i64) as i32).collect()
        } else {
            need.iter().map(|n| (*n as i64 * self.w as i64 / all_need.max(1) as i64) as i32).collect()
        };
        let mut widths = widths;
        // Cells that go over several columns may need more.
        for cell in table.iter().take(200).flatten().filter(|c| c.span > 1) {
            let have: i32 = widths[cell.col..cell.col + cell.span].iter().sum();
            if have < 60 {
                widths[cell.col + cell.span - 1] += (60 - have).min(self.w - widths.iter().sum::<i32>()).max(0);
            }
        }
        self.use_gap();
        let total: i32 = widths.iter().sum();
        let left = self.x + if s.center { (self.w - total).max(0) / 2 } else { 0 };
        for row in &table {
            let top = self.y;
            let mut height = 0;
            for cell in row {
                let x = left + widths[..cell.col].iter().sum::<i32>() + px;
                let w = widths[cell.col..cell.col + cell.span].iter().sum::<i32>() - 2 * px;
                let (pieces, h) = self.cell(cell.node, cell.style, w.max(2), known);
                height = height.max(h);
                self.pieces.extend(pieces.into_iter().map(|p| Piece { area: p.area.shift(x, top + py), ..p }));
            }
            self.y = top + height + 2 * py;
            if lines {
                self.pieces.push(Piece { area: Rect::new(left, self.y, total, 1), what: What::Line });
                self.y += 1;
            }
            self.line = self.pieces.len();
        }
        self.gap = if self.tables == 0 { 10 } else { 2 };
    }
}

/// Width for finding out how wide something wants to be.
const MEASURE: i32 = 4000;

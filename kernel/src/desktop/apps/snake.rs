//! Snake. The kernel's timer interrupt sets the pace.

use crate::desktop::ui::Ui;
use crate::desktop::{App, Sys};
use crate::gfx::{mix, Font, Rect};
use crate::interrupts;
use crate::keyboard::Key;
use crate::theme;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;

const COLS: i32 = 24;
const ROWS: i32 = 17;
const START: u32 = 1;

pub struct Snake {
    body: VecDeque<(i32, i32)>,
    dir: (i32, i32),
    turns: VecDeque<(i32, i32)>,
    food: (i32, i32),
    running: bool,
    over: bool,
    score: u32,
    best: u32,
    last_step: u64,
    random: u32,
}

impl Snake {
    pub fn new() -> Self {
        let mut s = Snake {
            body: VecDeque::new(), dir: (1, 0), turns: VecDeque::new(), food: (0, 0), running: false, over: false,
            score: 0, best: 0, last_step: 0, random: interrupts::ticks() as u32 | 1,
        };
        s.restart();
        s
    }

    fn restart(&mut self) {
        self.body = (0..4).map(|i| (8 - i, ROWS / 2)).collect();
        self.dir = (1, 0);
        self.turns.clear();
        self.score = 0;
        self.over = false;
        self.place_food();
    }

    fn place_food(&mut self) {
        loop {
            // xorshift: a tiny random number generator
            self.random ^= self.random << 13;
            self.random ^= self.random >> 17;
            self.random ^= self.random << 5;
            self.food = ((self.random % COLS as u32) as i32, (self.random / 97 % ROWS as u32) as i32);
            if !self.body.contains(&self.food) {
                return;
            }
        }
    }

    fn step(&mut self) {
        if let Some(d) = self.turns.pop_front() {
            self.dir = d;
        }
        let head = (self.body[0].0 + self.dir.0, self.body[0].1 + self.dir.1);
        let hit_wall = head.0 < 0 || head.1 < 0 || head.0 >= COLS || head.1 >= ROWS;
        if hit_wall || self.body.iter().take(self.body.len() - 1).any(|b| *b == head) {
            self.running = false;
            self.over = true;
            self.best = self.best.max(self.score);
            return;
        }
        self.body.push_front(head);
        if head == self.food {
            self.score += 1;
            self.place_food();
        } else {
            self.body.pop_back();
        }
    }
}

impl App for Snake {
    fn title(&self) -> String {
        String::from("Snake")
    }

    fn draw(&mut self, ui: &mut Ui, _sys: &mut Sys) {
        let t = ui.t;
        ui.c.text(Font::Bold, 20, 12, &format!("Score {}", self.score), t.text);
        ui.c.text(Font::Body, 110, 12, &format!("Best {}", self.best), t.dim);
        let hint = "Arrow keys steer, space pauses";
        ui.label(ui.w - 20 - Font::Small.width(hint), 14, hint);
        let s = ((ui.w - 24) / COLS).min((ui.h - 54) / ROWS);
        let board = Rect::new((ui.w - s * COLS) / 2, 42, s * COLS, s * ROWS);
        for y in 0..ROWS {
            for x in 0..COLS {
                let c = if (x + y) % 2 == 0 { t.card } else { mix(t.card, t.hover, 110) };
                ui.c.fill(Rect::new(board.x + x * s, board.y + y * s, s, s), c);
            }
        }
        ui.c.circle(board.x + self.food.0 * s + s / 2, board.y + self.food.1 * s + s / 2, s / 2 - 2, theme::RED);
        let n = self.body.len() as u32;
        for (i, (x, y)) in self.body.iter().enumerate() {
            let color = mix(theme::GREEN, 0x0f7a52, i as u32 * 200 / n);
            ui.c.round(Rect::new(board.x + x * s + 1, board.y + y * s + 1, s - 2, s - 2), 6, color, 255);
        }
        let (hx, hy) = self.body[0];
        let (cx, cy) = (board.x + hx * s + s / 2, board.y + hy * s + s / 2);
        for side in [-1, 1] {
            ui.c.circle(cx + self.dir.0 * 3 + self.dir.1 * 4 * side, cy + self.dir.1 * 3 + self.dir.0 * 4 * side, 2, 0x10131a);
        }
        if !self.running {
            ui.c.fill_alpha(board, t.window, 170);
            let mid = board.y + board.h / 2;
            let title = if self.over { "Game over" } else { "Ready?" };
            ui.c.text_center(Font::Huge, Rect::new(board.x, mid - 70, board.w, 40), title, t.text);
            ui.primary(Rect::new(board.x + board.w / 2 - 70, mid, 140, 38), if self.over { "Play again" } else { "Play" }, START);
        }
    }

    fn click(&mut self, id: u32, _pos: (i32, i32), _double: bool, _sys: &mut Sys) {
        if id == START {
            if self.over {
                self.restart();
            }
            self.running = true;
        }
    }

    fn key(&mut self, key: &Key, sys: &mut Sys) -> bool {
        let dir = match key {
            Key::Up | Key::Char('w') => (0, -1),
            Key::Down | Key::Char('s') => (0, 1),
            Key::Left | Key::Char('a') => (-1, 0),
            Key::Right | Key::Char('d') => (1, 0),
            Key::Enter | Key::Char(' ') => {
                if self.running {
                    self.running = false;
                } else {
                    self.click(START, (0, 0), false, sys);
                }
                return true;
            }
            _ => return false,
        };
        let last = self.turns.back().copied().unwrap_or(self.dir);
        if last.0 + dir.0 != 0 || last.1 + dir.1 != 0 {
            if self.turns.len() < 3 && last != dir {
                self.turns.push_back(dir);
            }
        }
        false
    }

    fn tick(&mut self, now: u64, _sys: &mut Sys) -> bool {
        if !self.running || now - self.last_step < 10 {
            return false;
        }
        self.last_step = now;
        self.step();
        true
    }
}

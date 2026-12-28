//! Snake. The kernel's timer interrupt sets the pace.

use crate::desktop::ui::Ui;
use crate::desktop::{App, Sys};
use crate::gfx::{mix, Font, Rect};
use crate::interrupts;
use crate::keyboard::Key;
use crate::prefs;
use crate::theme;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const COLS: i32 = 24;
const ROWS: i32 = 17;
const START: u32 = 1;
const PAUSE: u32 = 2;
const SPEED: u32 = 10;
const EDGES: u32 = 20;
const MAZE: u32 = 30;

const SPEEDS: [u64; 3] = [16, 11, 7]; // ticks per step: slow, normal, fast
const FOOD_PER_LEVEL: u32 = 5;
const BONUS_TIME: u64 = 6 * interrupts::TIMER_HZ;

pub struct Snake {
    body: VecDeque<(i32, i32)>,
    dir: (i32, i32),
    turns: VecDeque<(i32, i32)>,
    food: (i32, i32),
    /// A golden fruit: more points, but only for a short time.
    bonus: Option<((i32, i32), u64)>,
    walls: Vec<(i32, i32)>,
    running: bool,
    over: bool,
    new_best: bool,
    score: u32,
    eaten: u32,
    last_step: u64,
    random: u32,
}

fn maze(kind: usize) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    match kind {
        1 => {
            // Four corners
            for i in 0..4 {
                for (x, y) in [(4 + i, 4), (4, 4 + i), (COLS - 5 - i, 4), (COLS - 5, 4 + i), (4 + i, ROWS - 5), (4, ROWS - 5 - i),
                    (COLS - 5 - i, ROWS - 5), (COLS - 5, ROWS - 5 - i)] {
                    if !out.contains(&(x, y)) {
                        out.push((x, y));
                    }
                }
            }
        }
        2 => {
            // Two long walls
            out.extend((4..COLS - 4).filter(|x| *x != COLS / 2 && *x != COLS / 2 - 1).flat_map(|x| [(x, 5), (x, ROWS - 6)]));
        }
        _ => {}
    }
    out
}

impl Snake {
    pub fn new() -> Self {
        let mut s = Snake {
            body: VecDeque::new(), dir: (1, 0), turns: VecDeque::new(), food: (0, 0), bonus: None, walls: Vec::new(), running: false, over: false,
            new_best: false, score: 0, eaten: 0, last_step: 0, random: interrupts::ticks() as u32 | 1,
        };
        s.restart();
        s
    }

    /// Every combination of speed, edges and maze has its own best score.
    fn best_name() -> String {
        format!("snake-best-{}{}{}", prefs::get("snake-speed", 1), prefs::get("snake-edges", 0), prefs::get("snake-maze", 0))
    }

    fn restart(&mut self) {
        self.body = (0..4).map(|i| (8 - i, ROWS / 2)).collect();
        self.dir = (1, 0);
        self.turns.clear();
        self.walls = maze(prefs::get("snake-maze", 0));
        (self.score, self.eaten, self.over, self.new_best, self.bonus) = (0, 0, false, false, None);
        self.food = self.free_place();
    }

    fn level(&self) -> u32 {
        1 + self.eaten / FOOD_PER_LEVEL
    }

    fn next_random(&mut self) -> u32 {
        // xorshift: a tiny random number generator
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        self.random
    }

    fn free_place(&mut self) -> (i32, i32) {
        let taken = |s: &Self, p| s.body.contains(&p) || s.walls.contains(&p) || p == s.food;
        for _ in 0..1000 {
            let r = self.next_random();
            let p = ((r % COLS as u32) as i32, (r / 97 % ROWS as u32) as i32);
            if !taken(self, p) {
                return p;
            }
        }
        // Nearly full: take the first free place, if there is one.
        (0..COLS * ROWS).map(|i| (i % COLS, i / COLS)).find(|p| !taken(self, *p)).unwrap_or(self.food)
    }

    fn step(&mut self, now: u64) {
        if let Some(d) = self.turns.pop_front() {
            self.dir = d;
        }
        let mut head = (self.body[0].0 + self.dir.0, self.body[0].1 + self.dir.1);
        let outside = head.0 < 0 || head.1 < 0 || head.0 >= COLS || head.1 >= ROWS;
        if outside && prefs::on("snake-edges", false) {
            head = (head.0.rem_euclid(COLS), head.1.rem_euclid(ROWS));
        } else if outside {
            return self.lose();
        }
        if self.walls.contains(&head) || self.body.iter().take(self.body.len() - 1).any(|b| *b == head) {
            return self.lose();
        }
        self.body.push_front(head);
        if head == self.food {
            self.score += self.level();
            self.eaten += 1;
            self.food = self.free_place();
            if self.eaten % FOOD_PER_LEVEL == 0 {
                self.bonus = Some((self.free_place(), now + BONUS_TIME));
            }
        } else {
            self.body.pop_back();
        }
        if let Some((place, until)) = self.bonus {
            if head == place {
                self.score += 5 * self.level();
            }
            if head == place || now > until {
                self.bonus = None;
            }
        }
    }

    fn lose(&mut self) {
        (self.running, self.over) = (false, true);
        let name = Self::best_name();
        self.new_best = self.score as usize > prefs::get(&name, 0);
        if self.new_best {
            prefs::set(&name, self.score as usize);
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
        ui.c.text(Font::Body, 120, 12, &format!("Level {}", self.level()), t.dim);
        ui.c.text(Font::Body, 205, 12, &format!("Best {}", prefs::get(&Self::best_name(), 0)), t.dim);
        let hint = "Arrow keys steer, space pauses";
        ui.label(ui.w - 54 - Font::Small.width(hint), 14, hint);
        ui.tool(Rect::new(ui.w - 44, 6, 30, 30), if self.running { "pause-16" } else { "play-16" }, false, true, PAUSE);
        let s = ((ui.w - 24) / COLS).min((ui.h - 54) / ROWS);
        let board = Rect::new((ui.w - s * COLS) / 2, 42, s * COLS, s * ROWS);
        for y in 0..ROWS {
            for x in 0..COLS {
                let c = if (x + y) % 2 == 0 { t.card } else { mix(t.card, t.hover, 110) };
                ui.c.fill(Rect::new(board.x + x * s, board.y + y * s, s, s), c);
            }
        }
        for (x, y) in &self.walls {
            ui.c.round(Rect::new(board.x + x * s + 1, board.y + y * s + 1, s - 2, s - 2), 4, t.dim, 255);
        }
        ui.c.circle(board.x + self.food.0 * s + s / 2, board.y + self.food.1 * s + s / 2, s / 2 - 2, theme::RED);
        if let Some(((x, y), until)) = self.bonus {
            // It becomes smaller while its time runs out.
            let left = until.saturating_sub(interrupts::ticks()) as i32;
            let r = (s / 2 - 1) * left / BONUS_TIME as i32;
            ui.c.circle(board.x + x * s + s / 2, board.y + y * s + s / 2, r.max(2), 0xffd84d);
        }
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
        if self.running {
            return;
        }
        ui.c.fill_alpha(board, t.window, 235);
        let mid = board.y + board.h / 2 - 60;
        let playing = !self.over && self.last_step > 0 && self.body[0] != (8, ROWS / 2);
        let title = if self.new_best { "New best score!" } else if self.over { "Game over" } else if playing { "Paused" } else { "Ready?" };
        ui.c.text_center(Font::Huge, Rect::new(board.x, mid - 60, board.w, 40), title, t.text);
        ui.primary(Rect::new(board.x + board.w / 2 - 70, mid, 140, 38), if self.over { "Play again" } else if playing { "Go on" } else { "Play" }, START);
        let x = board.x + board.w / 2 - 170;
        for (i, (name, choices, pref, default, id)) in [
            ("Speed", &["Slow", "Normal", "Fast"][..], "snake-speed", 1, SPEED), ("Edges", &["Stop you", "Walk through"], "snake-edges", 0, EDGES),
            ("Maze", &["None", "Corners", "Tunnels"], "snake-maze", 0, MAZE),
        ].into_iter().enumerate() {
            let y = mid + 58 + i as i32 * 38;
            ui.c.text(Font::Body, x, y + 5, name, t.dim);
            ui.choices(x + 80, y, choices, prefs::get(pref, default), id);
        }
    }

    fn click(&mut self, id: u32, _pos: (i32, i32), _double: bool, _sys: &mut Sys) {
        match id {
            START | PAUSE => {
                if self.over {
                    self.restart();
                }
                self.running = id == START || !self.running;
            }
            SPEED..EDGES => {
                prefs::set("snake-speed", (id - SPEED) as usize);
                self.restart();
            }
            EDGES..MAZE => {
                prefs::set("snake-edges", (id - EDGES) as usize);
                self.restart();
            }
            _ => {
                prefs::set("snake-maze", (id - MAZE) as usize);
                self.restart();
            }
        }
    }

    fn key(&mut self, key: &Key, sys: &mut Sys) -> bool {
        let dir = match key {
            Key::Up | Key::Char('w') => (0, -1),
            Key::Down | Key::Char('s') => (0, 1),
            Key::Left | Key::Char('a') => (-1, 0),
            Key::Right | Key::Char('d') => (1, 0),
            Key::Enter | Key::Char(' ') => {
                self.click(PAUSE, (0, 0), false, sys);
                return true;
            }
            _ => return false,
        };
        let last = self.turns.back().copied().unwrap_or(self.dir);
        if (last.0 + dir.0 != 0 || last.1 + dir.1 != 0) && self.turns.len() < 3 && last != dir {
            self.turns.push_back(dir);
        }
        false
    }

    fn tick(&mut self, now: u64, _sys: &mut Sys) -> bool {
        // Each level is a little faster.
        let pace = SPEEDS[prefs::get("snake-speed", 1).min(2)].saturating_sub(self.level() as u64 / 2).max(4);
        if !self.running || now - self.last_step < pace {
            return false;
        }
        self.last_step = now;
        self.step(now);
        true
    }
}

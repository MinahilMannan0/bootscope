//! The desktop: windows, top bar, dock, launcher and notifications.
//!
//! How it stays fast
//! -----------------
//! * Every window keeps a finished PICTURE of itself. Moving a window only
//!   copies that picture; the app redraws it only when its content changed.
//! * DAMAGE: we remember which rectangles of the screen changed and redraw
//!   only those. A blinking cursor costs a few pixels, not a million.
//! * The mouse pointer belongs to the graphics card (virtio/gpu.rs), so moving
//!   it costs the kernel nothing at all.
//! * No busy waiting: when nothing changes, the CPU sleeps.
//!
//! The parts of a frame are painted back to front: wallpaper, windows from
//! bottom to top (each with its shadow), top bar, dock, launcher, messages.

mod apps;
mod overlay;
mod page;
mod ui;

use crate::activity;
use crate::console::Console;
use crate::display::Display;
use crate::gfx::{Canvas, Font, Rect, Shadow, SHADOW};
use crate::hostlink::HostEvent;
use crate::keyboard::{Key, Keyboard};
use crate::shell::{Kernel, Shell};
use crate::sysinfo::SystemInfo;
use crate::task::Scheduler;
use crate::virtio::gpu::Pointer;
use crate::virtio::input;
use crate::{fs, interrupts, mouse, prefs, theme, thread, wallpaper};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use overlay::{item, line, Dialog, Item, Outcome, Overlay};
use ui::{Hit, Ui};

const BAR: i32 = 32; // top bar
const TITLE: i32 = 38; // window title bar
const RADIUS: i32 = 11;
const DOCK_ICON: i32 = 48;
const DOCK_STEP: i32 = 60;
const DOCK_H: i32 = 66;
const DOCK_SPACE: i32 = DOCK_H + 14;
const ANIMATION: u64 = 12; // ticks
const TOAST_TICKS: u64 = 550;

// Numbers of the buttons that belong to the desktop, not to an app.
const HIT_CLOSE: u32 = u32::MAX;
const HIT_MAX: u32 = u32::MAX - 1;
const HIT_MIN: u32 = u32::MAX - 2;

// Lines of the desktop's own menus. Apps use smaller numbers.
const DESKTOP_MENU: u32 = 0xF000_0000;
const WINDOW_MENU: u32 = 0xF100_0000;
const DOCK_MENU: u32 = 0xF200_0000;

// ---------------------------------------------------------------------------
// Apps, as the desktop sees them
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum AppId {
    Learn,
    Activity,
    Terminal,
    Files,
    Editor,
    Paint,
    Internet,
    Monitor,
    Memory,
    Calculator,
    Snake,
    Settings,
}

pub struct AppInfo {
    pub id: AppId,
    pub name: &'static str,
    pub icon: &'static str,
    size: (i32, i32),
    min: (i32, i32),
}

const fn app(id: AppId, name: &'static str, icon: &'static str, size: (i32, i32), min: (i32, i32)) -> AppInfo {
    AppInfo { id, name, icon, size, min }
}

pub const APPS: [AppInfo; 12] = [
    app(AppId::Learn, "Learn", "learn", (760, 560), (680, 540)),
    app(AppId::Activity, "Activity", "activity", (700, 520), (560, 420)),
    app(AppId::Terminal, "Terminal", "terminal", (760, 480), (420, 240)),
    app(AppId::Files, "Files", "files", (860, 500), (700, 360)),
    app(AppId::Editor, "Editor", "editor", (700, 500), (520, 300)),
    app(AppId::Paint, "Paint", "paint", (900, 580), (640, 480)),
    app(AppId::Internet, "Internet", "internet", (900, 580), (520, 320)),
    app(AppId::Monitor, "Monitor", "monitor", (720, 560), (640, 500)),
    app(AppId::Memory, "Memory", "memory", (780, 580), (720, 550)),
    app(AppId::Calculator, "Calculator", "calc", (390, 590), (360, 540)),
    app(AppId::Snake, "Snake", "snake", (600, 560), (560, 540)),
    app(AppId::Settings, "Settings", "settings", (720, 560), (700, 540)),
];

pub fn app_info(id: AppId) -> &'static AppInfo {
    APPS.iter().find(|a| a.id == id).expect("every app is in the table")
}

/// Things an app can ask the desktop to do.
pub enum Request {
    Open(AppId),
    OpenFile(String),
    /// Type a command into the Terminal and run it.
    Command(String),
    Toast(&'static str, u32, String, String),
    /// Show a menu at a place in the window (or at the pointer).
    Menu(Vec<Item>, Option<(i32, i32)>),
    Dialog(Dialog),
    /// Open a file in the Editor, whatever kind it is.
    EditText(String),
    /// Show a folder in the Files app.
    ShowFolder(String),
    /// Open a web address in the browser.
    Browse(String),
    Screenshot,
    ThemeChanged,
    Wallpaper(usize),
    TextMode,
    Restart,
    PowerOff,
}

/// Live numbers, measured once per second.
#[derive(Default)]
pub struct Stats {
    pub cpu: Vec<u16>, // last 60 seconds, 0-1000
    pub heap: Vec<u16>,
    pub net: Vec<u64>, // bytes per second, both directions
    pub disk: Vec<u64>,
    pub switches_per_s: u64,
    pub syscalls_per_s: u64,
    pub interrupts_per_s: u64,
    pub frame_us: u64,
    pub frames: u64,
    pub screen: (usize, usize),
    pub driver: &'static str,
    pub wallpaper: usize,
    last: [u64; 7],
}

impl Stats {
    pub fn cpu_now(&self) -> u16 {
        self.cpu.last().copied().unwrap_or(0)
    }

    fn sample(&mut self) {
        use core::sync::atomic::Ordering::Relaxed;
        let ticks = interrupts::ticks();
        let now = [
            ticks, activity::idle_ticks(), thread::CONTEXT_SWITCHES.load(Relaxed), crate::process::SYSCALLS.load(Relaxed),
            ticks + interrupts::keyboard_irqs() + input::IRQS.load(Relaxed),
            crate::virtio::net::BYTES_IN.load(Relaxed) + crate::virtio::net::BYTES_OUT.load(Relaxed),
            crate::ata::MOVED.load(Relaxed) * crate::ata::SECTOR_SIZE as u64,
        ];
        let d: [u64; 7] = core::array::from_fn(|i| now[i] - self.last[i]);
        self.last = now;
        let elapsed = d[0].max(1);
        let per_second = |n: u64| n * interrupts::TIMER_HZ / elapsed;
        self.switches_per_s = per_second(d[2]);
        self.syscalls_per_s = per_second(d[3]);
        self.interrupts_per_s = per_second(d[4]);
        for (list, v) in [(&mut self.net, per_second(d[5])), (&mut self.disk, per_second(d[6]))] {
            if list.len() >= 60 {
                list.remove(0);
            }
            list.push(v);
        }
        let (used, _, total) = crate::allocator::stats();
        for (list, v) in [
            (&mut self.cpu, 1000 - (d[1] * 1000 / elapsed).min(1000)),
            (&mut self.heap, used as u64 * 1000 / total.max(1) as u64),
        ] {
            if list.len() >= 60 {
                list.remove(0);
            }
            list.push(v as u16);
        }
    }
}

/// What an app may use.
pub struct Sys<'a> {
    pub shell: &'a mut Shell,
    pub scheduler: &'a mut Scheduler,
    pub info: &'a SystemInfo,
    pub term: &'a mut Console<'static>,
    pub stats: &'a Stats,
    pub requests: &'a mut Vec<Request>,
}

impl Sys<'_> {
    pub fn ask(&mut self, r: Request) {
        self.requests.push(r);
    }
}

pub trait App {
    /// Text for the title bar.
    fn title(&self) -> String;
    /// Draw the window content.
    fn draw(&mut self, ui: &mut Ui, sys: &mut Sys);
    /// The user clicked the area with number `id` at (x, y).
    fn click(&mut self, _id: u32, _pos: (i32, i32), _double: bool, _sys: &mut Sys) {}
    /// The mouse moved while the button is held.
    fn drag(&mut self, _id: u32, _pos: (i32, i32), _sys: &mut Sys) -> bool {
        false
    }
    /// A key was pressed. Return false if it means nothing to this app.
    fn key(&mut self, _key: &Key, _sys: &mut Sys) -> bool {
        false
    }
    fn wheel(&mut self, _steps: i32, _sys: &mut Sys) -> bool {
        false
    }
    /// Called 20 times per second. Return true if the window must be redrawn.
    fn tick(&mut self, _now: u64, _sys: &mut Sys) -> bool {
        false
    }
    /// The mouse button was released after a click or drag that began at `id`.
    fn release(&mut self, _id: u32, _pos: (i32, i32), _sys: &mut Sys) -> bool {
        false
    }
    /// The right button was pressed; most apps then ask for a menu.
    fn context(&mut self, _id: Option<u32>, _pos: (i32, i32), _sys: &mut Sys) {}
    /// The user chose a line of the menu that this app asked for.
    fn menu(&mut self, _id: u32, _sys: &mut Sys) {}
    /// The user answered the dialog with this tag.
    fn answer(&mut self, _tag: u32, _value: String, _sys: &mut Sys) {}
    fn open_file(&mut self, _path: &str, _sys: &mut Sys) {}
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Motion {
    Opening,
    Closing,
    Minimizing,
}

struct Window {
    id: AppId,
    app: Box<dyn App>,
    area: Rect,
    restore: Option<Rect>, // size before maximizing
    hidden: bool,
    picture: Vec<u32>,
    size: (i32, i32), // of the picture
    hits: Vec<Hit>,
    hot: Option<u32>, // clickable area under the pointer
    dirty: bool,
    motion: Option<(Motion, u64)>,
}

impl Window {
    /// Everything this window touches on the screen, shadow included.
    fn reach(&self) -> Rect {
        self.area.grow(SHADOW as i32 + 6)
    }

    fn hit_at(&self, x: i32, y: i32) -> Option<&Hit> {
        let (x, y) = (x - self.area.x, y - self.area.y);
        self.hits.iter().rev().find(|h| h.area.has(x, y))
    }

    fn in_corner(&self, x: i32, y: i32) -> bool {
        self.area.has(x, y) && x >= self.area.right() - 14 && y >= self.area.bottom() - 14
    }

    fn render(&mut self, active: bool, mouse: (i32, i32), sys: &mut Sys) {
        let (w, h) = (self.area.w, self.area.h);
        if self.size != (w, h) {
            self.picture = vec![0; (w * h) as usize];
            self.size = (w, h);
        }
        self.hits.clear();
        let local = (mouse.0 - self.area.x, mouse.1 - self.area.y);
        let t = theme::get();
        let mut c = Canvas::new(&mut self.picture, w as usize, h as usize);
        c.fill(Rect::new(0, 0, w, TITLE), t.title);
        c.fill(Rect::new(0, TITLE, w, h - TITLE), t.window);
        c.fill(Rect::new(0, TITLE - 1, w, 1), t.border);
        c.icon(&format!("app-{}-20", app_info(self.id).icon), 12, 9, 0);
        let color = if active { t.text } else { t.dim };
        c.text_fit(Font::Bold, 40, (TITLE - Font::Bold.height()) / 2, &self.app.title(), color, w - 160);
        for (i, (icon, id)) in [("x-16", HIT_CLOSE), ("square-16", HIT_MAX), ("minus-16", HIT_MIN)].into_iter().enumerate() {
            let r = Rect::new(w - 36 - i as i32 * 34, 5, 30, 28);
            let over = r.has(local.0, local.1);
            if over {
                c.round(r, 7, if id == HIT_CLOSE { theme::RED } else { t.hover }, 255);
            }
            let ink = if over && id == HIT_CLOSE { 0xffffff } else { color };
            c.icon(icon, r.x + 7, r.y + 6, ink);
            self.hits.push(Hit { area: r, id, pointer: Pointer::Arrow });
        }
        {
            let client = c.sub(Rect::new(0, TITLE, w, h - TITLE));
            let inside = (local.0 >= 0 && local.1 >= TITLE && local.0 < w && local.1 < h).then_some((local.0, local.1 - TITLE));
            let mut hits = Vec::new();
            let mut ui = Ui::new(client, w, h - TITLE, inside, &mut hits);
            self.app.draw(&mut ui, sys);
            self.hits.extend(hits.into_iter().map(|h| Hit { area: h.area.shift(0, TITLE), ..h }));
        }
        c.outline(Rect::new(0, 0, w, h), RADIUS, t.border, 255);
        self.dirty = false;
        self.hot = self.hit_at(mouse.0, mouse.1).map(|h| h.id);
    }
}

struct Toast {
    icon: &'static str,
    color: u32,
    title: String,
    body: String,
    since: u64,
}

struct Launcher {
    query: String,
}

/// What the held mouse button is doing.
enum Grab {
    None,
    Move { dx: i32, dy: i32 },
    Resize { w: i32, h: i32 }, // distance from the pointer to the corner
    App(u32),
    Ignore,
}

/// Something in the desktop itself that the pointer can be over.
#[derive(Clone, Copy, PartialEq)]
enum Spot {
    Dock(usize),
    Menu,
    ThemeToggle,
    LauncherApp(usize),
    LauncherAction(usize),
}

struct Desktop {
    screen: Rect,
    wallpaper: Vec<u32>,
    shadow: Shadow,
    soft_shadow: Shadow,
    windows: Vec<Window>, // last = in front
    parked: Vec<(AppId, Box<dyn App>)>, // closed apps keep their state
    launcher: Option<Launcher>,
    toasts: Vec<Toast>,
    overlay: Option<Overlay>, // an open menu or dialog
    snap: Option<Rect>, // where a dragged window would land
    mouse: (i32, i32),
    buttons: u8,
    soft_pointer: bool, // draw the pointer ourselves
    grab: Grab,
    spot: Option<Spot>,
    last_click: (u64, u32, i32, i32),
    damage: Vec<Rect>,
    stats: Stats,
    seen_activity: u64,
    last_minute: u8,
}

impl Desktop {
    fn new(display: &Display) -> Self {
        let mut d = Desktop {
            screen: Rect::new(0, 0, display.w as i32, display.h as i32),
            wallpaper: Vec::new(),
            shadow: Shadow::new(0),
            soft_shadow: Shadow::new(0),
            windows: Vec::new(),
            parked: Vec::new(),
            launcher: None,
            toasts: Vec::new(),
            overlay: None,
            snap: None,
            mouse: (display.w as i32 / 2, display.h as i32 / 2),
            buttons: 0,
            soft_pointer: !display.has_hardware_pointer(),
            grab: Grab::None,
            spot: None,
            last_click: (0, 0, 0, 0),
            damage: Vec::new(),
            stats: Stats::default(),
            seen_activity: activity::count(),
            last_minute: 99,
        };
        d.stats.driver = display.driver();
        d.stats.sample();
        d
    }

    fn resize(&mut self, display: &Display) {
        self.screen = Rect::new(0, 0, display.w as i32, display.h as i32);
        self.stats.screen = (display.w, display.h);
        self.wallpaper = wallpaper::paint(self.stats.wallpaper, display.w, display.h);
        let space = self.workspace();
        for w in &mut self.windows {
            if w.restore.is_some() {
                w.area = space;
            } else {
                w.area.w = w.area.w.min(space.w);
                w.area.h = w.area.h.min(space.h);
                w.area.x = w.area.x.clamp(80 - w.area.w, space.right() - 80);
                w.area.y = w.area.y.clamp(space.y, space.bottom() - 60);
            }
            w.dirty = true;
        }
        self.redraw_all();
    }

    /// The part of the screen that a maximized window fills.
    fn workspace(&self) -> Rect {
        Rect::new(0, BAR, self.screen.w, self.screen.h - BAR - DOCK_SPACE)
    }

    // --- damage -----------------------------------------------------------

    fn redraw_all(&mut self) {
        self.damage.clear();
        self.damage.push(self.screen);
        // Dark shadows look dirty next to white windows.
        let strength = if theme::is_dark() { 125 } else { 70 };
        self.shadow = Shadow::new(strength);
        self.soft_shadow = Shadow::new(strength / 2);
    }

    /// Remember that `r` must be redrawn. Overlapping rectangles are merged
    /// when that does not add many extra pixels.
    fn touch(&mut self, r: Rect) {
        let mut r = r.intersect(&self.screen);
        if r.is_empty() {
            return;
        }
        let mut i = 0;
        while i < self.damage.len() {
            let u = r.union(&self.damage[i]);
            if u.area() <= (r.area() + self.damage[i].area()) * 5 / 4 {
                r = u;
                self.damage.swap_remove(i);
                i = 0;
            } else {
                i += 1;
            }
        }
        self.damage.push(r);
        if self.damage.len() > 12 {
            let all = self.damage.iter().fold(Rect::default(), |a, b| a.union(b));
            self.damage.clear();
            self.damage.push(all);
        }
    }

    // --- windows ----------------------------------------------------------

    fn find(&self, id: AppId) -> Option<usize> {
        self.windows.iter().position(|w| w.id == id && !matches!(w.motion, Some((Motion::Closing, _))))
    }

    /// Index of the window that gets the keyboard.
    fn focused(&self) -> Option<usize> {
        self.windows.iter().rposition(|w| !w.hidden && !matches!(w.motion, Some((Motion::Closing | Motion::Minimizing, _))))
    }

    fn raise(&mut self, i: usize) {
        let before = self.focused();
        let w = self.windows.remove(i);
        self.windows.push(w);
        if before != self.focused() || i + 1 != self.windows.len() {
            for w in &mut self.windows {
                w.dirty = true; // title colours changed
            }
            let r = self.windows.last().map(|w| w.reach());
            self.touch(r.unwrap_or_default());
            self.touch(self.dock().grow(4));
            self.touch(Rect::new(0, 0, self.screen.w, BAR));
        }
    }

    fn open(&mut self, id: AppId, at: Option<(i32, i32)>) {
        let now = interrupts::ticks();
        if let Some(i) = self.find(id) {
            if self.windows[i].hidden {
                self.windows[i].hidden = false;
                self.windows[i].motion = Some((Motion::Opening, now));
            }
            self.raise(i);
            return;
        }
        // If it is still fading out, finish that first.
        while let Some(i) = self.windows.iter().position(|w| w.id == id) {
            self.remove(i);
        }
        let info = app_info(id);
        let space = self.workspace();
        let (w, h) = (info.size.0.min(space.w - 16), info.size.1.min(space.h - 8));
        let n = self.windows.len() as i32;
        let (x, y) = at.unwrap_or(((space.w - w) / 2 + (n % 5 - 2) * 36, space.y + (space.h - h) / 2 + (n % 5 - 2) * 14));
        let area = Rect::new(x.clamp(0, (space.w - w).max(0)), y.clamp(space.y, (space.bottom() - h).max(space.y)), w, h);
        let app = match self.parked.iter().position(|p| p.0 == id) {
            Some(i) => self.parked.swap_remove(i).1,
            None => apps::create(id),
        };
        activity::log(activity::Kind::App, format_args!("You opened {}", info.name));
        // Tests and the dashboard use this line to find the window.
        crate::serial_println!("\nWINDOW {} {} {} {} {}", info.name, area.x, area.y, area.w, area.h);
        self.windows.push(Window {
            id, app, area, restore: None, hidden: false, picture: Vec::new(), size: (0, 0), hits: Vec::new(),
            hot: None, dirty: true, motion: Some((Motion::Opening, now)),
        });
        let last = self.windows.len() - 1;
        self.raise(last);
        self.touch(self.windows[last].reach());
        for w in &mut self.windows {
            w.dirty = true;
        }
        self.touch(self.dock().grow(4));
        self.touch(Rect::new(0, 0, self.screen.w, BAR));
    }

    /// Take a window off the screen for good (its app state is kept).
    fn remove(&mut self, i: usize) {
        let w = self.windows.remove(i);
        self.touch(w.reach());
        self.parked.push((w.id, w.app));
        self.after_focus_change();
    }

    fn open_with(&mut self, id: AppId, path: &str, sys: &mut Sys) {
        self.open(id, None);
        if let Some(i) = self.find(id) {
            self.windows[i].app.open_file(path, sys);
            self.windows[i].dirty = true;
        }
    }

    fn after_focus_change(&mut self) {
        if let Some(i) = self.focused() {
            self.windows[i].dirty = true;
        }
        self.touch(self.dock().grow(4));
        self.touch(Rect::new(0, 0, self.screen.w, BAR));
    }

    fn start_motion(&mut self, i: usize, motion: Motion) {
        self.windows[i].motion = Some((motion, interrupts::ticks()));
        self.after_focus_change();
    }

    fn place(&mut self, i: usize, area: Rect, restore: Option<Rect>) {
        self.touch(self.windows[i].reach());
        let w = &mut self.windows[i];
        if (w.area.w, w.area.h) != (area.w, area.h) {
            w.dirty = true;
        }
        w.area = area;
        w.restore = restore;
        let r = w.reach();
        self.touch(r);
    }

    fn toggle_maximize(&mut self, i: usize) {
        match self.windows[i].restore {
            Some(r) => self.place(i, r, None),
            None => self.place(i, self.workspace(), Some(self.windows[i].area)),
        }
    }

    // --- layout of the desktop's own parts ----------------------------------

    fn dock(&self) -> Rect {
        let w = APPS.len() as i32 * DOCK_STEP + 10;
        Rect::new((self.screen.w - w) / 2, self.screen.h - DOCK_H - 8, w, DOCK_H)
    }
    fn dock_item(&self, i: usize) -> Rect {
        let d = self.dock();
        Rect::new(d.x + 5 + i as i32 * DOCK_STEP, d.y, DOCK_STEP, DOCK_H)
    }
    fn menu_button(&self) -> Rect {
        Rect::new(6, 3, 118, BAR - 6)
    }
    fn theme_button(&self) -> Rect {
        Rect::new(self.screen.w - 36, 3, 30, BAR - 6)
    }
    fn launcher_area(&self) -> Rect {
        let (w, h) = (664, 384);
        Rect::new((self.screen.w - w) / 2, ((self.screen.h - h) / 2 - 20).max(BAR + 4), w, h)
    }
    fn launcher_app(&self, i: usize) -> Rect {
        let a = self.launcher_area();
        Rect::new(a.x + 20 + (i as i32 % 6) * 104, a.y + 76 + (i as i32 / 6) * 118, 104, 114)
    }
    fn launcher_action(&self, i: usize) -> Rect {
        let a = self.launcher_area();
        Rect::new(a.right() - 20 - (3 - i as i32) * 116, a.bottom() - 48, 110, 34)
    }
    fn launcher_matches(&self) -> Vec<&'static AppInfo> {
        let q = self.launcher.as_ref().map(|l| l.query.to_ascii_lowercase()).unwrap_or_default();
        APPS.iter().filter(|a| a.name.to_ascii_lowercase().contains(&q)).collect()
    }
    fn toast_area(&self, i: usize, now: u64) -> Rect {
        let age = now.saturating_sub(self.toasts[i].since).min(14) as i32;
        let slide = (14 - age) * (14 - age) * 2; // fast first, then slower
        Rect::new(self.screen.w - 356 + slide, BAR + 12 + i as i32 * 88, 344, 78)
    }

    fn toggle_launcher(&mut self) {
        self.touch(self.launcher_area().grow(SHADOW as i32 + 6));
        self.launcher = match self.launcher {
            Some(_) => None,
            None => Some(Launcher { query: String::new() }),
        };
        self.touch(self.menu_button());
    }

    fn toast(&mut self, icon: &'static str, color: u32, title: String, body: String) {
        if !prefs::on("toasts", true) {
            return;
        }
        if self.toasts.len() >= 3 {
            self.toasts.remove(0);
        }
        self.toasts.push(Toast { icon, color, title, body, since: interrupts::ticks() });
        self.touch_toasts();
    }

    fn touch_toasts(&mut self) {
        self.touch(Rect::new(self.screen.w - 390, BAR, 390, 330));
    }

    fn spot_at(&self, x: i32, y: i32) -> Option<Spot> {
        if self.launcher.is_some() && self.launcher_area().has(x, y) {
            let apps = self.launcher_matches().len();
            return (0..apps).find(|&i| self.launcher_app(i).has(x, y)).map(Spot::LauncherApp)
                .or((0..3).find(|&i| self.launcher_action(i).has(x, y)).map(Spot::LauncherAction));
        }
        if self.dock().has(x, y) {
            return (0..APPS.len()).find(|&i| self.dock_item(i).has(x, y)).map(Spot::Dock);
        }
        if self.menu_button().has(x, y) {
            return Some(Spot::Menu);
        }
        self.theme_button().has(x, y).then_some(Spot::ThemeToggle)
    }

    fn touch_spot(&mut self, spot: Option<Spot>) {
        match spot {
            Some(Spot::Dock(i)) => {
                let r = self.dock_item(i);
                self.touch(Rect::new(r.x - 40, r.y - 40, r.w + 80, r.h + 40)); // with its label
            }
            Some(Spot::Menu) => self.touch(self.menu_button()),
            Some(Spot::ThemeToggle) => self.touch(self.theme_button()),
            Some(Spot::LauncherApp(i)) => self.touch(self.launcher_app(i)),
            Some(Spot::LauncherAction(i)) => self.touch(self.launcher_action(i)),
            None => {}
        }
    }

    // --- input --------------------------------------------------------------

    fn window_at(&self, x: i32, y: i32) -> Option<usize> {
        self.windows.iter().rposition(|w| !w.hidden && w.area.has(x, y) && !matches!(w.motion, Some((Motion::Closing | Motion::Minimizing, _))))
    }

    fn mouse_event(&mut self, x: i32, y: i32, buttons: u8, sys: &mut Sys) {
        let (x, y) = (x.clamp(0, self.screen.w - 1), y.clamp(0, self.screen.h - 1));
        let moved = (x, y) != self.mouse;
        if moved && self.soft_pointer {
            self.touch(pointer_area(self.mouse));
            self.touch(pointer_area((x, y)));
        }
        self.mouse = (x, y);
        let right = buttons & 2 != 0 && self.buttons & 2 == 0;
        let pressed = buttons & 1 != 0 && self.buttons & 1 == 0;
        let released = buttons & 1 == 0 && self.buttons & 1 != 0;
        self.buttons = buttons;

        if right && self.buttons & 1 == 0 {
            self.right_click(x, y, sys);
        } else if pressed {
            self.press(x, y, sys);
        } else if released {
            self.release(sys);
        } else if moved && buttons & 1 != 0 {
            self.dragged(x, y, sys);
        }
        if buttons & 1 == 0 {
            self.hover(x, y);
        }
    }

    /// Highlight what is under the pointer.
    fn hover(&mut self, x: i32, y: i32) {
        if let Some(o) = &mut self.overlay {
            if o.hover(x, y) {
                let r = o.area;
                self.touch(r);
            }
            return;
        }
        let spot = self.spot_at(x, y);
        if spot != self.spot {
            self.touch_spot(self.spot);
            self.touch_spot(spot);
            self.spot = spot;
        }
        let over = if spot.is_some() { None } else { self.window_at(x, y) };
        for i in 0..self.windows.len() {
            let hot = if over == Some(i) { self.windows[i].hit_at(x, y).map(|h| h.id) } else { None };
            if self.windows[i].hot != hot {
                self.windows[i].hot = hot;
                self.windows[i].dirty = true;
            }
        }
    }

    fn pointer(&self) -> Pointer {
        let (x, y) = self.mouse;
        if matches!(self.grab, Grab::Resize { .. }) {
            return Pointer::Resize;
        }
        if let Some(o) = &self.overlay {
            return if o.is_hot() { Pointer::Hand } else { Pointer::Arrow };
        }
        if self.spot.is_some() {
            return Pointer::Hand;
        }
        if self.launcher.is_some() && self.launcher_area().has(x, y) {
            return Pointer::Arrow;
        }
        match self.window_at(x, y) {
            Some(i) if self.windows[i].in_corner(x, y) => Pointer::Resize,
            Some(i) => self.windows[i].hit_at(x, y).map_or(Pointer::Arrow, |h| h.pointer),
            None => Pointer::Arrow,
        }
    }

    fn press(&mut self, x: i32, y: i32, sys: &mut Sys) {
        self.grab = Grab::Ignore;
        if self.overlay.is_some() {
            let now = interrupts::ticks();
            let double = now - self.last_click.0 < 40 && (y - self.last_click.3).abs() < 6;
            self.last_click = (now, 0, x, y);
            let outcome = self.overlay.as_mut().map_or(Outcome::Nothing, |o| o.press(x, y, double));
            return self.settle(outcome, sys);
        }
        let spot = self.spot_at(x, y);
        if self.launcher.is_some() {
            match spot {
                Some(Spot::LauncherApp(i)) => {
                    let id = self.launcher_matches()[i].id;
                    self.toggle_launcher();
                    self.open(id, None);
                }
                Some(Spot::LauncherAction(i)) => {
                    self.toggle_launcher();
                    sys.ask([Request::TextMode, Request::Restart, Request::PowerOff].into_iter().nth(i).expect("three actions"));
                }
                _ if self.launcher_area().has(x, y) => {}
                _ => self.toggle_launcher(),
            }
            return;
        }
        match spot {
            Some(Spot::Dock(i)) => {
                let id = APPS[i].id;
                // Clicking the icon of the front window hides it, like on other systems.
                match self.find(id) {
                    Some(w) if self.focused() == Some(w) => self.start_motion(w, Motion::Minimizing),
                    _ => self.open(id, None),
                }
                return;
            }
            Some(Spot::Menu) => return self.toggle_launcher(),
            Some(Spot::ThemeToggle) => {
                theme::set_dark(!theme::is_dark());
                return sys.ask(Request::ThemeChanged);
            }
            _ => {}
        }
        let now = interrupts::ticks();
        if let Some(i) = (0..self.toasts.len()).find(|&i| self.toast_area(i, now).has(x, y)) {
            self.toasts.remove(i);
            return self.touch_toasts();
        }
        let Some(i) = self.window_at(x, y) else { return };
        self.raise(i);
        let i = self.windows.len() - 1;
        let w = &mut self.windows[i];
        let id = w.hit_at(x, y).map(|h| h.id);
        let double = now - self.last_click.0 < 40 && self.last_click.1 == id.unwrap_or(0)
            && (x - self.last_click.2).abs() < 6 && (y - self.last_click.3).abs() < 6;
        self.last_click = if double { (0, 0, 0, 0) } else { (now, id.unwrap_or(0), x, y) };
        if w.restore.is_none() && w.in_corner(x, y) {
            self.grab = Grab::Resize { w: w.area.right() - x, h: w.area.bottom() - y };
            return;
        }
        match id {
            Some(HIT_CLOSE) => self.start_motion(i, Motion::Closing),
            Some(HIT_MIN) => self.start_motion(i, Motion::Minimizing),
            Some(HIT_MAX) => self.toggle_maximize(i),
            Some(id) => {
                let pos = (x - w.area.x, y - w.area.y - TITLE);
                w.app.click(id, pos, double, sys);
                w.dirty = true;
                self.grab = Grab::App(id);
            }
            None if y < w.area.y + TITLE => {
                if double {
                    self.toggle_maximize(i);
                } else {
                    self.grab = Grab::Move { dx: x - w.area.x, dy: y - w.area.y };
                }
            }
            None => {}
        }
    }

    fn dragged(&mut self, x: i32, y: i32, sys: &mut Sys) {
        if self.windows.is_empty() {
            return;
        }
        let i = self.windows.len() - 1;
        let space = self.workspace();
        match self.grab {
            Grab::Move { dx, dy } => {
                let mut area = self.windows[i].area;
                let mut grip = dx;
                if let Some(old) = self.windows[i].restore {
                    // Pulling a maximized window gives it its old size back.
                    grip = dx * old.w / area.w.max(1);
                    area = Rect::new(x - grip, y - dy, old.w, old.h);
                    self.grab = Grab::Move { dx: grip, dy };
                }
                area.x = (x - grip).clamp(80 - area.w, space.right() - 80);
                area.y = (y - dy).clamp(space.y, self.screen.h - TITLE);
                self.place(i, area, None);
                let snap = if y <= BAR + 2 {
                    Some(space)
                } else if x <= 2 {
                    Some(Rect::new(0, space.y, space.w / 2, space.h))
                } else if x >= self.screen.w - 3 {
                    Some(Rect::new(space.w / 2, space.y, space.w - space.w / 2, space.h))
                } else {
                    None
                };
                if snap != self.snap {
                    for r in [snap, self.snap].into_iter().flatten() {
                        self.touch(r);
                    }
                    self.snap = snap;
                }
            }
            Grab::Resize { w, h } => {
                let info = app_info(self.windows[i].id);
                let mut area = self.windows[i].area;
                area.w = (x + w - area.x).clamp(info.min.0, self.screen.w);
                area.h = (y + h - area.y).clamp(info.min.1, self.screen.h);
                self.place(i, area, None);
            }
            Grab::App(id) => {
                let w = &mut self.windows[i];
                let pos = (x - w.area.x, y - w.area.y - TITLE);
                if w.app.drag(id, pos, sys) {
                    w.dirty = true;
                }
            }
            Grab::None | Grab::Ignore => {}
        }
    }

    fn release(&mut self, sys: &mut Sys) {
        if let (Grab::App(id), Some(w)) = (&self.grab, self.windows.last_mut()) {
            let pos = (self.mouse.0 - w.area.x, self.mouse.1 - w.area.y - TITLE);
            w.dirty |= w.app.release(*id, pos, sys);
        }
        self.grab = Grab::None;
        if let Some(target) = self.snap.take() {
            self.touch(target);
            if let Some(i) = self.focused() {
                let old = self.windows[i].area;
                let old = Rect::new(old.x.max(20), old.y.max(BAR + 20), old.w, old.h);
                self.place(i, target, Some(old));
            }
        }
    }

    // --- menus and dialogs ----------------------------------------------------

    fn show_overlay(&mut self, overlay: Overlay) {
        self.close_overlay();
        self.touch(overlay.area.grow(SHADOW as i32 + 6));
        self.overlay = Some(overlay);
        self.touch_spot(self.spot);
        self.spot = None;
    }

    fn close_overlay(&mut self) {
        if let Some(o) = self.overlay.take() {
            self.touch(o.area.grow(SHADOW as i32 + 6));
        }
    }

    /// Act on what the user did in a menu or dialog.
    fn settle(&mut self, outcome: Outcome, sys: &mut Sys) {
        let Some(o) = &self.overlay else { return };
        let (owner, area) = (o.owner, o.area);
        if matches!(outcome, Outcome::Nothing) {
            return self.touch(area);
        }
        self.close_overlay();
        let window = owner.and_then(|id| self.find(id));
        match (outcome, window) {
            (Outcome::Menu(id), _) if id >= DESKTOP_MENU => self.desktop_menu(id, sys),
            (Outcome::Menu(id), Some(i)) => {
                self.windows[i].app.menu(id, sys);
                self.windows[i].dirty = true;
            }
            (Outcome::Answer(tag, value), Some(i)) => {
                self.windows[i].app.answer(tag, value, sys);
                self.windows[i].dirty = true;
            }
            _ => {}
        }
    }

    fn right_click(&mut self, x: i32, y: i32, sys: &mut Sys) {
        self.close_overlay();
        if self.launcher.is_some() {
            return self.toggle_launcher();
        }
        if let Some(Spot::Dock(i)) = self.spot_at(x, y) {
            let info = &APPS[i];
            let open = self.find(info.id).is_some();
            let id = DOCK_MENU + i as u32 * 2;
            let items = vec![item("arrow-up-right-16", if open { "Show" } else { "Open" }, "", id, true), item("x-16", "Close", "", id + 1, open)];
            return self.show_overlay(Overlay::menu(None, items, (x, y - 80), self.screen));
        }
        let Some(i) = self.window_at(x, y) else {
            if y > BAR && self.spot_at(x, y).is_none() {
                let items = vec![
                    item("file-text-16", "New note", "", DESKTOP_MENU, true), item("folder-16", "Open Files", "", DESKTOP_MENU + 1, true),
                    item("terminal-16", "Open Terminal", "", DESKTOP_MENU + 2, true), line(),
                    item("image-16", "Next wallpaper", "", DESKTOP_MENU + 3, true),
                    item("copy-16", "Save a screenshot", "PrtSc", DESKTOP_MENU + 4, true), line(),
                    item("x-16", "Close all windows", "", DESKTOP_MENU + 5, !self.windows.is_empty()),
                    item("sliders-horizontal-16", "Settings", "", DESKTOP_MENU + 6, true),
                ];
                self.show_overlay(Overlay::menu(None, items, (x, y), self.screen));
            }
            return;
        };
        self.raise(i);
        let i = self.windows.len() - 1;
        let w = &mut self.windows[i];
        if y < w.area.y + TITLE {
            let items = vec![
                item("square-16", if w.restore.is_some() { "Normal size" } else { "Maximize" }, "", WINDOW_MENU, true),
                item("arrow-left-16", "Left half", "", WINDOW_MENU + 1, true), item("arrow-right-16", "Right half", "", WINDOW_MENU + 2, true),
                item("minus-16", "Minimize", "", WINDOW_MENU + 3, true), line(), item("x-16", "Close", "Ctrl+W", WINDOW_MENU + 4, true),
            ];
            return self.show_overlay(Overlay::menu(None, items, (x, y), self.screen));
        }
        let id = w.hit_at(x, y).map(|h| h.id);
        w.app.context(id, (x - w.area.x, y - w.area.y - TITLE), sys);
        w.dirty = true;
    }

    /// A line in one of the desktop's own menus.
    fn desktop_menu(&mut self, id: u32, sys: &mut Sys) {
        if id >= DOCK_MENU {
            let app = APPS[((id - DOCK_MENU) / 2) as usize].id;
            match self.find(app) {
                Some(w) if (id - DOCK_MENU) % 2 == 1 => self.start_motion(w, Motion::Closing),
                _ => self.open(app, None),
            }
        } else if id >= WINDOW_MENU {
            let (Some(i), space) = (self.focused(), self.workspace()) else { return };
            let half = Rect::new(0, space.y, space.w / 2, space.h);
            let normal = self.windows[i].restore.unwrap_or(self.windows[i].area);
            match id - WINDOW_MENU {
                0 => self.toggle_maximize(i),
                1 => self.place(i, half, Some(normal)),
                2 => self.place(i, half.shift(space.w / 2, 0), Some(normal)),
                3 => self.start_motion(i, Motion::Minimizing),
                _ => self.start_motion(i, Motion::Closing),
            }
        } else {
            match id - DESKTOP_MENU {
                0 => {
                    let path = sys.shell.fs().free_path("/Documents", "note.txt");
                    if sys.shell.change_files(|fs| fs.create(&path)).is_ok() {
                        sys.ask(Request::OpenFile(path));
                    }
                }
                1 => self.open(AppId::Files, None),
                2 => self.open(AppId::Terminal, None),
                3 => sys.ask(Request::Wallpaper((self.stats.wallpaper + 1) % wallpaper::count())),
                4 => sys.ask(Request::Screenshot),
                5 => (0..self.windows.len()).for_each(|i| self.start_motion(i, Motion::Closing)),
                _ => self.open(AppId::Settings, None),
            }
        }
    }

    fn wheel(&mut self, steps: i32, sys: &mut Sys) {
        if let Some(o) = &mut self.overlay {
            o.wheel(steps);
            let r = o.area;
            return self.touch(r);
        }
        if let Some(i) = self.window_at(self.mouse.0, self.mouse.1) {
            if self.windows[i].app.wheel(steps, sys) {
                self.windows[i].dirty = true;
            }
        }
    }

    fn key(&mut self, key: Key, sys: &mut Sys) {
        match key {
            Key::F12 => return sys.ask(Request::TextMode),
            Key::PrintScreen => return sys.ask(Request::Screenshot),
            _ => {}
        }
        if let Some(o) = &mut self.overlay {
            let outcome = o.key(&key);
            return self.settle(outcome, sys);
        }
        match key {
            Key::Super | Key::Ctrl(' ') => return self.toggle_launcher(),
            Key::Ctrl('\t') => {
                // Bring the window at the back to the front.
                if let Some(i) = self.windows.iter().position(|w| !w.hidden) {
                    self.raise(i);
                }
                return;
            }
            Key::Ctrl('w') => {
                if let Some(i) = self.focused() {
                    self.start_motion(i, Motion::Closing);
                }
                return;
            }
            _ => {}
        }
        if let Some(l) = &mut self.launcher {
            match key {
                Key::Escape => self.toggle_launcher(),
                Key::Char(c) if l.query.len() < 20 => l.query.push(c),
                Key::Backspace => {
                    l.query.pop();
                }
                Key::Enter => {
                    if let Some(id) = self.launcher_matches().first().map(|a| a.id) {
                        self.toggle_launcher();
                        self.open(id, None);
                    }
                }
                _ => {}
            }
            return self.touch(self.launcher_area());
        }
        if let Some(i) = self.focused() {
            if self.windows[i].app.key(&key, sys) {
                self.windows[i].dirty = true;
            }
        }
    }

    // --- things that happen by themselves -------------------------------------

    fn every_tick(&mut self, now: u64) {
        let mut i = 0;
        while i < self.windows.len() {
            if let Some((motion, since)) = self.windows[i].motion {
                self.touch(self.windows[i].reach());
                if now - since >= ANIMATION || !prefs::on("animations", true) {
                    self.windows[i].motion = None;
                    match motion {
                        Motion::Closing => {
                            self.remove(i);
                            continue;
                        }
                        Motion::Minimizing => {
                            self.windows[i].hidden = true;
                            self.after_focus_change();
                        }
                        Motion::Opening => {}
                    }
                }
            }
            i += 1;
        }
        if self.toasts.iter().any(|t| now - t.since < 18) {
            self.touch_toasts();
        }
        let before = self.toasts.len();
        self.toasts.retain(|t| now - t.since < TOAST_TICKS);
        if before != self.toasts.len() {
            self.touch_toasts();
        }
    }

    fn every_second(&mut self) {
        self.stats.sample();
        self.touch(Rect::new(self.screen.w - 260, 0, 260, BAR));
        let minute = crate::rtc::now().minute;
        if minute != self.last_minute || prefs::on("seconds", false) {
            self.last_minute = minute;
            self.touch(Rect::new(self.screen.w / 2 - 120, 0, 240, BAR));
        }
        // Tell the user when the CPU stopped a program.
        let count = activity::count();
        let new = (count - self.seen_activity).min(20) as usize;
        self.seen_activity = count;
        for e in activity::recent(new).iter().rev().filter(|e| e.kind == activity::Kind::Blocked) {
            self.toast("shield-alert-20", theme::RED, String::from("Blocked by the kernel"), String::from(e.text()));
        }
    }

    // --- painting -------------------------------------------------------------

    /// Is this window finished and opaque, so that it hides what is behind it?
    fn hides(w: &Window) -> bool {
        !w.hidden && w.motion.is_none() && w.size == (w.area.w, w.area.h)
    }

    /// Cut a damaged rectangle into pieces, so that a piece behind the middle
    /// of a window does not get everything under that window painted first.
    fn split(&self, area: Rect) -> Vec<Rect> {
        let (mut open, mut done) = (vec![area], Vec::new());
        for w in self.windows.iter().rev().filter(|w| Self::hides(w)) {
            let solid = w.area.grow(-RADIUS);
            let mut rest = Vec::new();
            for r in open {
                let i = r.intersect(&solid);
                if i.area() < 6000 {
                    rest.push(r); // too small to be worth a cut
                    continue;
                }
                done.push(i);
                let around = [
                    Rect::new(r.x, r.y, r.w, i.y - r.y),
                    Rect::new(r.x, i.bottom(), r.w, r.bottom() - i.bottom()),
                    Rect::new(r.x, i.y, i.x - r.x, i.h),
                    Rect::new(i.right(), i.y, r.right() - i.right(), i.h),
                ];
                rest.extend(around.into_iter().filter(|p| !p.is_empty()));
            }
            open = rest;
        }
        done.extend(open);
        done
    }

    /// Paint one damaged rectangle, back to front.
    fn paint(&self, px: &mut [u32], area: Rect, now: u64) {
        let t = theme::get();
        let (sw, sh) = (self.screen.w, self.screen.h);
        let mut c = Canvas::new(px, sw as usize, sh as usize);
        c.restrict(area);

        // Skip everything hidden behind a window that covers the whole area.
        let first = self.windows.iter().rposition(|w| Self::hides(w) && w.area.grow(-RADIUS).contains(&area));
        if first.is_none() {
            c.blit(0, 0, &self.wallpaper, sw, sh);
        }
        let focused = self.focused();
        for (i, w) in self.windows.iter().enumerate().skip(first.unwrap_or(0)) {
            if w.hidden || w.size != (w.area.w, w.area.h) || !c.is_visible(w.reach()) {
                continue;
            }
            let (mut r, mut alpha) = (w.area, 255);
            if let Some((motion, since)) = w.motion {
                // Ease: quick at first, then settling.
                let left = ANIMATION.saturating_sub(now - since) as i32;
                let k = left * left * 255 / (ANIMATION * ANIMATION) as i32;
                let gone = if motion == Motion::Opening { k } else { 255 - k };
                alpha = (255 - gone) as u32;
                r.y += gone * if motion == Motion::Minimizing { 30 } else { 12 } / 255;
            }
            if alpha > 200 {
                c.shadow(r, if focused == Some(i) { &self.shadow } else { &self.soft_shadow });
            }
            c.blit_window(r, RADIUS, &w.picture, alpha);
        }
        if let Some(r) = self.snap {
            let r = r.grow(-6);
            c.round(r, RADIUS, t.accent, 70);
            c.outline(r, RADIUS, t.accent, 255);
        }
        self.paint_bar(&mut c);
        self.paint_dock(&mut c);
        if self.launcher.is_some() {
            self.paint_launcher(&mut c);
        }
        for (i, toast) in self.toasts.iter().enumerate() {
            let r = self.toast_area(i, now);
            if c.is_visible(r.grow(40)) {
                c.shadow(r, &self.soft_shadow);
                c.round(r, 12, t.window, 255);
                c.outline(r, 12, t.border, 255);
                c.round(Rect::new(r.x + 14, r.y + 19, 40, 40), 20, toast.color, 45);
                c.icon(toast.icon, r.x + 24, r.y + 29, toast.color);
                c.text_fit(Font::Bold, r.x + 66, r.y + 10, &toast.title, t.text, r.w - 80);
                let mut text = c.clipped(Rect::new(r.x, r.y, r.w - 12, r.h - 6));
                text.paragraph(Font::Small, r.x + 66, r.y + 31, r.w - 84, &toast.body, t.dim);
            }
        }
        if let Some(o) = &self.overlay {
            if c.is_visible(o.area.grow(40)) {
                c.shadow(o.area, &self.shadow);
                o.paint(&mut c);
            }
        }
        if self.soft_pointer {
            let (name, hx, hy) = self.pointer().icon_name();
            c.icon(name, self.mouse.0 - hx as i32, self.mouse.1 - hy as i32, 0);
        }
    }

    fn paint_bar(&self, c: &mut Canvas) {
        let t = theme::get();
        let bar = Rect::new(0, 0, self.screen.w, BAR);
        if !c.is_visible(bar) {
            return;
        }
        c.fill_alpha(bar, t.panel, 225);
        let y = (BAR - Font::Body.height()) / 2;
        if self.spot == Some(Spot::Menu) || self.launcher.is_some() {
            c.round(self.menu_button(), 7, t.text, 30);
        }
        c.icon("logo-20", 13, 6, 0);
        c.text(Font::Bold, 40, y, "BootScope", t.text);
        if let Some(i) = self.focused() {
            c.text(Font::Body, 138, y, app_info(self.windows[i].id).name, t.dim);
        }
        let now = crate::rtc::now();
        let mut clock = format!("{} {} {}   ", now.weekday(), now.day, now.month_name());
        let twelve = prefs::on("clock12", false);
        clock += &if twelve { format!("{}:{:02}", (now.hour + 11) % 12 + 1, now.minute) } else { format!("{:02}:{:02}", now.hour, now.minute) };
        if prefs::on("seconds", false) {
            clock += &format!(":{:02}", now.second);
        }
        if twelve {
            clock += if now.hour < 12 { " AM" } else { " PM" };
        }
        c.text_center(Font::Bold, bar, &clock, t.text);

        let r = self.theme_button();
        if self.spot == Some(Spot::ThemeToggle) {
            c.round(r, 7, t.text, 30);
        }
        c.icon(if t.dark { "sun-16" } else { "moon-16" }, r.x + 7, 8, t.text);
        let heap = self.stats.heap.last().copied().unwrap_or(0) / 10;
        c.icon("memory-stick-16", r.x - 78, 8, t.dim);
        c.text(Font::Body, r.x - 56, y, &format!("{heap}%"), t.text);
        c.icon("cpu-16", r.x - 158, 8, t.dim);
        c.text(Font::Body, r.x - 136, y, &format!("{}%", self.stats.cpu_now() / 10), t.text);
        c.icon(if crate::net::online() { "wifi-16" } else { "wifi-off-16" }, r.x - 190, 8, if crate::net::online() { t.text } else { t.dim });
    }

    fn paint_dock(&self, c: &mut Canvas) {
        let t = theme::get();
        let dock = self.dock();
        if !c.is_visible(Rect::new(dock.x, dock.y - 40, dock.w, dock.h + 40)) {
            return;
        }
        c.round(dock, 18, t.panel, 200);
        c.outline(dock, 18, if t.dark { 0xffffff } else { 0x000000 }, 36);
        for (i, info) in APPS.iter().enumerate() {
            let r = self.dock_item(i);
            let hover = self.spot == Some(Spot::Dock(i));
            let lift = if hover { 4 } else { 0 };
            c.icon(&format!("app-{}-48", info.icon), r.x + (DOCK_STEP - DOCK_ICON) / 2, r.y + 6 - lift, 0);
            if let Some(w) = self.find(info.id) {
                let active = self.focused() == Some(w);
                let w = if active { 16 } else { 5 };
                c.round(Rect::new(r.x + (r.w - w) / 2, r.bottom() - 8, w, 4), 2, if active { t.accent } else { t.dim }, 255);
            }
            if hover {
                let w = Font::Bold.width(info.name) + 22;
                let label = Rect::new(r.x + (r.w - w) / 2, r.y - 36, w, 28);
                c.round(label, 8, t.panel, 240);
                c.outline(label, 8, t.border, 255);
                c.text_center(Font::Bold, label, info.name, t.text);
            }
        }
    }

    fn paint_launcher(&self, c: &mut Canvas) {
        let t = theme::get();
        let a = self.launcher_area();
        if !c.is_visible(a.grow(40)) {
            return;
        }
        c.shadow(a, &self.shadow);
        c.round(a, 16, t.window, 250);
        c.outline(a, 16, t.border, 255);
        let field = Rect::new(a.x + 20, a.y + 18, a.w - 40, 40);
        c.round(field, 10, t.card, 255);
        c.outline(field, 10, t.accent, 255);
        c.icon("search-16", field.x + 13, field.y + 12, t.dim);
        let query = self.launcher.as_ref().map_or("", |l| l.query.as_str());
        let ty = field.y + (40 - Font::Body.height()) / 2;
        if query.is_empty() {
            c.text(Font::Body, field.x + 40, ty, "Type to search, Enter to open", t.dim);
        } else {
            let end = c.text(Font::Body, field.x + 40, ty, query, t.text);
            c.fill(Rect::new(end + 1, field.y + 11, 2, 18), t.accent);
        }
        for (i, info) in self.launcher_matches().iter().enumerate() {
            let r = self.launcher_app(i);
            if self.spot == Some(Spot::LauncherApp(i)) || (i == 0 && !query.is_empty()) {
                c.round(r, 12, t.hover, 255);
            }
            c.icon(&format!("app-{}-64", info.icon), r.x + (r.w - 64) / 2, r.y + 12, 0);
            c.text_center(Font::Body, Rect::new(r.x, r.y + 82, r.w, 22), info.name, t.text);
        }
        c.fill(Rect::new(a.x + 1, a.bottom() - 62, a.w - 2, 1), t.border);
        c.text(Font::Small, a.x + 22, a.bottom() - 39, &format!("BootScope {}", crate::OS_VERSION), t.dim);
        for (i, (icon, label)) in [("terminal-16", "Text mode"), ("rotate-ccw-16", "Restart"), ("power-16", "Power off")].into_iter().enumerate() {
            let r = self.launcher_action(i);
            c.round(r, 8, if self.spot == Some(Spot::LauncherAction(i)) { t.hover } else { t.card }, 255);
            let w = 24 + Font::Body.width(label);
            c.icon(icon, r.x + (r.w - w) / 2, r.y + 9, t.text);
            c.text(Font::Body, r.x + (r.w - w) / 2 + 24, r.y + (r.h - Font::Body.height()) / 2, label, t.text);
        }
    }
}

fn pointer_area((x, y): (i32, i32)) -> Rect {
    Rect::new(x - 14, y - 14, 40, 44)
}

// ---------------------------------------------------------------------------
// Settings file
// ---------------------------------------------------------------------------

fn load_settings(shell: &Shell) -> usize {
    prefs::load(shell.fs().read(prefs::FILE).unwrap_or(""));
    theme::set_dark(prefs::on("dark", true));
    theme::set_accent(prefs::get("accent", 0));
    crate::net::enable(prefs::on("internet", true));
    crate::pager::set_budget(prefs::get("program-pages", 512) as u64);
    let own = shell.fs().get(wallpaper::FILE).and_then(|f| crate::picture::decode(&f.data).ok());
    wallpaper::set_own(own);
    prefs::get("wallpaper", 0) % wallpaper::count()
}

/// Remember the look; `prefs` writes it to disk within a second.
fn save_settings(paper: usize) {
    prefs::set("dark", theme::is_dark() as usize);
    prefs::set("accent", theme::accent());
    prefs::set("wallpaper", paper);
}

/// Save a picture of the screen. Returns the file's path.
fn screenshot(shell: &mut Shell, display: &Display) -> Result<String, fs::FsError> {
    let png = crate::picture::encode_png(display.w, display.h, &display.px);
    let path = shell.fs().free_path("/Pictures", "screenshot.png");
    shell.change_files(|fs| {
        fs.ensure_home();
        fs.write_bytes(&path, png)
    })?;
    Ok(path)
}

fn tsc() -> u64 {
    // SAFETY: reading the time-stamp counter has no side effects.
    unsafe { core::arch::x86_64::_rdtsc() }
}

// ---------------------------------------------------------------------------
// The main loop of the desktop
// ---------------------------------------------------------------------------

enum Exit {
    TextMode,
    Restart,
    PowerOff,
}

/// Run the desktop until the user leaves it. Runs on the shell thread.
pub fn run(console: &mut Console, shell: &mut Shell, scheduler: &mut Scheduler, info: &SystemInfo, keyboard: &mut Keyboard) {
    let mut display = Display::open(console);
    let mut desk = Desktop::new(&display);
    desk.stats.wallpaper = load_settings(shell);
    desk.resize(&display);

    let (_, fb) = console.raw();
    let mut term = Console::window(fb);
    term.set_color(crate::console::Color::DIM);
    let _ = core::fmt::Write::write_str(&mut term, "This is the real BootScope shell. Type help and press Enter.\n\n");
    shell.prompt(&mut term);

    // First thing people see: the guide, and a live view of the kernel.
    if prefs::on("welcome", true) {
        let wide = display.w >= 1240;
        desk.open(AppId::Activity, wide.then_some((display.w as i32 - 716, BAR + 60)));
        desk.open(AppId::Learn, wide.then_some((24, BAR + 22)));
    }
    crate::serial_println!("\nDESKTOP STARTED {}x{} {}", display.w, display.h, display.driver());

    let mut requests: Vec<Request> = Vec::new();
    let (tsc0, tick0) = (tsc(), interrupts::ticks());
    let (mut last_tick, mut last_app_tick, mut last_second) = (0, 0, 0);
    let mut ps2_buttons = 0;

    let exit = 'desktop: loop {
        let stats = core::mem::take(&mut desk.stats);
        let mut sys = Sys { shell, scheduler, info, term: &mut term, stats: &stats, requests: &mut requests };

        // 1. Input
        while let Some(scancode) = interrupts::pop_scancode() {
            if let Some(key) = keyboard.handle_scancode(scancode) {
                desk.key(key, &mut sys);
            }
        }
        while let Some(event) = input::poll() {
            match event {
                input::Event::Pointer { x, y, buttons } => {
                    if desk.soft_pointer && display.has_hardware_pointer() {
                        desk.soft_pointer = false; // a real mouse again
                        desk.touch(pointer_area(desk.mouse));
                    }
                    let (w, h) = (desk.screen.w as u32, desk.screen.h as u32);
                    desk.mouse_event((x * w / 0x8000) as i32, (y * h / 0x8000) as i32, buttons, &mut sys);
                }
                input::Event::Wheel(steps) => desk.wheel(steps, &mut sys),
            }
        }
        let (dx, dy, buttons) = mouse::take();
        if dx != 0 || dy != 0 || buttons != ps2_buttons {
            ps2_buttons = buttons;
            desk.mouse_event(desk.mouse.0 + dx, desk.mouse.1 + dy, buttons, &mut sys);
        }
        let mut bench = false;
        while let Some(event) = crate::hostlink::poll() {
            match event {
                HostEvent::Mouse { x, y, buttons } => {
                    // Remote control: screenshots must show the pointer.
                    desk.soft_pointer = true;
                    desk.mouse_event(x, y, buttons, &mut sys);
                }
                HostEvent::Wheel(steps) => desk.wheel(steps, &mut sys),
                HostEvent::Open(name) => {
                    if let Some(a) = APPS.iter().find(|a| a.name.eq_ignore_ascii_case(&name)) {
                        desk.open(a.id, None);
                    }
                }
                HostEvent::Bench => bench = true,
                other => {
                    let mut k = Kernel { console: sys.term, info, scheduler: sys.scheduler };
                    sys.shell.host_event(other, &mut k);
                }
            }
        }

        // 2. Background work of the kernel
        sys.scheduler.run_once(sys.term);
        sys.shell.background_work(sys.term);
        sys.shell.check_ask_timeout(sys.term);

        // 3. Things that change with time
        let now = interrupts::ticks();
        if now != last_tick {
            last_tick = now;
            desk.every_tick(now);
        }
        if now - last_app_tick >= 5 {
            last_app_tick = now;
            for w in desk.windows.iter_mut().filter(|w| !w.hidden) {
                w.dirty |= w.app.tick(now, &mut sys);
            }
        }
        if let Some(what) = sys.shell.open_request.take() {
            // The shell command `open`: a file, a web address or an app.
            sys.ask(if what == "*screenshot" {
                Request::Screenshot
            } else if let Some(a) = APPS.iter().find(|a| a.name.eq_ignore_ascii_case(&what)) {
                Request::Open(a.id)
            } else if what.starts_with('/') {
                Request::OpenFile(what)
            } else if what.contains('.') {
                Request::Browse(what)
            } else {
                Request::Toast("info-20", theme::ORANGE, String::from("Cannot open it"), format!("There is no file or app called {what}."))
            });
        }
        if core::mem::take(&mut sys.shell.textmode_request) {
            sys.ask(Request::TextMode);
        }
        sys.shell.desktop_request = false; // already here
        desk.stats = stats;

        // 4. What the apps asked for
        for request in core::mem::take(&mut requests) {
            match request {
                Request::Open(id) => desk.open(id, None),
                Request::OpenFile(path) => {
                    let app = match shell.fs().get(&path) {
                        Some(f) if f.is_dir => AppId::Files,
                        _ if fs::is_picture(&path) => AppId::Paint,
                        Some(f) if matches!(fs::extension(&path).as_str(), "htm" | "html") && f.text().is_some() => AppId::Internet,
                        Some(f) if f.text().is_none() => {
                            desk.toast("info-20", theme::ORANGE, String::from("Cannot open this file"), String::from("No app here understands this kind of file."));
                            continue;
                        }
                        _ => AppId::Editor,
                    };
                    let mut sys = Sys { shell, scheduler, info, term: &mut term, stats: &Stats::default(), requests: &mut requests };
                    desk.open_with(app, &path, &mut sys);
                }
                Request::EditText(path) => {
                    let mut sys = Sys { shell, scheduler, info, term: &mut term, stats: &Stats::default(), requests: &mut requests };
                    desk.open_with(AppId::Editor, &path, &mut sys);
                }
                Request::ShowFolder(path) => {
                    let mut sys = Sys { shell, scheduler, info, term: &mut term, stats: &Stats::default(), requests: &mut requests };
                    desk.open_with(AppId::Files, &path, &mut sys);
                }
                Request::Browse(address) => {
                    let mut sys = Sys { shell, scheduler, info, term: &mut term, stats: &Stats::default(), requests: &mut requests };
                    desk.open_with(AppId::Internet, &address, &mut sys);
                }
                Request::Menu(items, at) => {
                    if let Some(i) = desk.focused() {
                        let a = desk.windows[i].area;
                        let at = at.map_or(desk.mouse, |(x, y)| (a.x + x, a.y + TITLE + y));
                        desk.show_overlay(Overlay::menu(Some(desk.windows[i].id), items, at, desk.screen));
                    }
                }
                Request::Dialog(dialog) => {
                    if let Some(i) = desk.focused() {
                        let a = desk.windows[i].area;
                        desk.show_overlay(Overlay::dialog(Some(desk.windows[i].id), dialog, a, desk.screen));
                    }
                }
                Request::Screenshot => match screenshot(shell, &display) {
                    Ok(path) => desk.toast("image-20", theme::GREEN, String::from("Screenshot saved"), path),
                    Err(e) => desk.toast("info-20", theme::ORANGE, String::from("No screenshot"), format!("{e}")),
                },
                Request::Command(command) => {
                    desk.open(AppId::Terminal, None);
                    let mut k = Kernel { console: &mut term, info, scheduler };
                    shell.type_command(&command, &mut k);
                }
                Request::Toast(icon, color, title, body) => desk.toast(icon, color, title, body),
                Request::ThemeChanged => {
                    save_settings(desk.stats.wallpaper);
                    desk.windows.iter_mut().for_each(|w| w.dirty = true);
                    desk.redraw_all();
                }
                Request::Wallpaper(paper) => {
                    desk.stats.wallpaper = paper;
                    save_settings(desk.stats.wallpaper);
                    desk.resize(&display);
                }
                Request::TextMode => break 'desktop Exit::TextMode,
                Request::Restart => break 'desktop Exit::Restart,
                Request::PowerOff => break 'desktop Exit::PowerOff,
            }
        }
        if now - last_second >= interrupts::TIMER_HZ {
            last_second = now;
            desk.every_second();
            if let Some(text) = prefs::take_changes() {
                let _ = shell.change_files(|fs| fs.write(prefs::FILE, &text, false));
            }
            if display.follow_window() {
                desk.resize(&display);
            }
        }

        // 5. Draw what changed
        if bench {
            for i in 0..desk.windows.len() {
                let stats = core::mem::take(&mut desk.stats);
                let mut sys = Sys { shell, scheduler, info, term: &mut term, stats: &stats, requests: &mut requests };
                let start = tsc();
                desk.windows[i].render(false, (-9999, -9999), &mut sys);
                let per_us = (tsc() - tsc0) / ((interrupts::ticks() - tick0).max(1) * 10_000);
                crate::serial_println!("BENCH redraw {:?}: {} us", desk.windows[i].id, (tsc() - start) / per_us.max(1));
                desk.stats = stats;
            }
            benchmark(&mut desk, &mut display, console, tsc0, tick0);
        }
        if !display.busy() {
            let start = tsc();
            let stats = core::mem::take(&mut desk.stats);
            let focused = desk.focused();
            for i in 0..desk.windows.len() {
                if desk.windows[i].dirty && !desk.windows[i].hidden {
                    let mut sys = Sys { shell, scheduler, info, term: &mut term, stats: &stats, requests: &mut requests };
                    let mouse = desk.mouse;
                    let over = desk.window_at(mouse.0, mouse.1) == Some(i);
                    desk.windows[i].render(focused == Some(i), if over { mouse } else { (-9999, -9999) }, &mut sys);
                    desk.touch(desk.windows[i].area);
                }
            }
            desk.stats = stats;
            if show(&mut desk, &mut display, console) {
                let per_us = (tsc() - tsc0) / ((interrupts::ticks() - tick0).max(1) * 10_000);
                let us = (tsc() - start) / per_us.max(1);
                desk.stats.frame_us = (desk.stats.frame_us * 7 + us) / 8;
                desk.stats.frames += 1;
            }
        }
        let pointer = if desk.soft_pointer { None } else { Some(desk.pointer()) };
        display.set_pointer(pointer, desk.mouse.0, desk.mouse.1);

        // 6. Sleep until the next interrupt
        if requests.is_empty() && !scheduler.needs_cpu() {
            interrupts::wait_for_interrupt();
        }
    };

    if let Some(text) = prefs::take_changes() {
        let _ = shell.change_files(|fs| fs.write(prefs::FILE, &text, false));
    }
    display.close();
    console.muted = false;
    console.clear_all();
    crate::serial_println!("\nDESKTOP CLOSED");
    match exit {
        Exit::Restart => crate::power::reboot(),
        Exit::PowerOff => crate::power::shutdown(),
        Exit::TextMode => {
            console.set_color(crate::console::Color::ACCENT);
            let _ = core::fmt::Write::write_str(console, "Full-screen text mode. Type 'desktop' to go back.\n\n");
            shell.prompt(console);
        }
    }
}

/// Paint all damaged rectangles and send them to the screen.
fn show(desk: &mut Desktop, display: &mut Display, console: &mut Console) -> bool {
    if desk.damage.is_empty() {
        return false;
    }
    let damage = core::mem::take(&mut desk.damage);
    let now = interrupts::ticks();
    for &r in &damage {
        for piece in desk.split(r.intersect(&desk.screen)) {
            desk.paint(&mut display.px, piece, now);
        }
    }
    display.present(&damage, console);
    true
}

/// Drag the front window around and measure the time per frame.
fn benchmark(desk: &mut Desktop, display: &mut Display, console: &mut Console, tsc0: u64, tick0: u64) {
    let Some(i) = desk.focused() else { return };
    const FRAMES: u64 = 100;
    let home = desk.windows[i].area;
    let (mut draw, begin) = (0, tsc());
    for n in 0..FRAMES as i32 {
        let step = if n % 20 < 10 { n % 10 } else { 10 - n % 10 };
        desk.place(i, home.shift(step * 6, step * 3), None);
        let start = tsc();
        show(desk, display, console);
        draw += tsc() - start;
        while display.busy() {
            core::hint::spin_loop();
        }
    }
    let total = tsc() - begin;
    desk.place(i, home, None);
    let per_us = ((tsc() - tsc0) / ((interrupts::ticks() - tick0).max(1) * 10_000)).max(1);
    crate::serial_println!("\nBENCH drag window: {} us to draw, {} us per frame including the display",
        draw / per_us / FRAMES, total / per_us / FRAMES);
    let start = tsc();
    for _ in 0..20 {
        desk.redraw_all();
        show(desk, display, console);
        while display.busy() {
            core::hint::spin_loop();
        }
    }
    crate::serial_println!("BENCH full screen: {} us per frame", (tsc() - start) / per_us / 20);
}

/// A colour between two others, for lists of threads and programs.
pub fn series_color(i: usize) -> u32 {
    [theme::BLUE, theme::ORANGE, theme::GREEN, theme::PINK, theme::PURPLE, 0x39c5cf, theme::RED, 0xc0ca33][i % 8]
}

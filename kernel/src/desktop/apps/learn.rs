//! Learn: a guide to operating systems, inside the operating system. Every
//! chapter has buttons that make the real thing happen.

use super::start_demo;
use crate::desktop::ui::Ui;
use crate::desktop::{App, AppId, Request, Sys};
use crate::gfx::{Font, Rect};
use crate::keyboard::Key;
use alloc::format;
use alloc::string::String;

enum Try {
    Open(AppId),
    Command(&'static str),
    Start(&'static str),
}

struct Chapter {
    icon: &'static str,
    title: &'static str,
    idea: &'static str,
    here: &'static str,
    code: &'static str,
    buttons: &'static [(&'static str, Try)],
}

const CHAPTERS: [Chapter; 12] = [
    Chapter {
        icon: "layout-grid", title: "Welcome",
        idea: "An operating system is the program that runs first and looks after everything else: the processor, the memory, the disk, the screen and the mouse. Other programs have to ask it for help.",
        here: "BootScope is a real one. There is no Windows or Linux underneath it. Every window, letter and pointer you see is drawn by our own kernel.",
        code: "main.rs",
        buttons: &[("Watch it work", Try::Open(AppId::Activity)), ("Open the Terminal", Try::Open(AppId::Terminal))],
    },
    Chapter {
        icon: "power", title: "Starting up",
        idea: "When a computer is switched on, a tiny program called the bootloader copies the kernel from disk into memory and jumps to it.",
        here: "Our kernel then prepares itself in 18 steps: interrupts, clock, memory, disk, pointer, and at last this desktop. The progress bar at start showed those steps.",
        code: "main.rs, splash.rs",
        buttons: &[("Show system info", Try::Command("info"))],
    },
    Chapter {
        icon: "zap", title: "Interrupts",
        idea: "An interrupt is a tap on the shoulder. The mouse moves, the hardware taps the processor, and the processor pauses its work to look. Without interrupts it would have to ask every device all the time.",
        here: "A clock taps our processor 100 times per second. Moving the mouse or pressing a key adds more. Move the mouse and watch the number in Activity rise.",
        code: "interrupts.rs",
        buttons: &[("Count interrupts", Try::Command("irq")), ("Watch them live", Try::Open(AppId::Activity))],
    },
    Chapter {
        icon: "layers", title: "Multitasking",
        idea: "One processor can only do one thing at a time. The scheduler gives each thread a turn of 10 milliseconds, then moves on. The turns are so short that everything seems to run together.",
        here: "Start a busy thread, then look at the coloured rows in Activity. Each colour is a thread having its turn. The desktop stays quick because it gets every second turn.",
        code: "thread.rs",
        buttons: &[("Start a busy thread", Try::Start("counter")), ("See the turns", Try::Open(AppId::Activity))],
    },
    Chapter {
        icon: "memory-stick", title: "Memory",
        idea: "Memory is divided into pages of 4 KB. A table tells the processor where each page really is. So every program can have its own private memory, even if they use the same addresses.",
        here: "The demo takes a free page, puts it at a new address, writes a sentence there, reads it back and returns the page.",
        code: "memory.rs, allocator.rs",
        buttons: &[("Run the demo", Try::Command("vm demo")), ("Open the Memory app", Try::Open(AppId::Memory))],
    },
    Chapter {
        icon: "database", title: "Paging and swap",
        idea: "Programs often ask for more memory than they use. A clever kernel says yes at once, but gives a real page only when the program touches it. If RAM is full, pages that nobody used lately move to the disk. That is called swap.",
        here: "The program 'hungry' fills 4 MB, but all programs together may keep only 2 MB in RAM. Watch in the Memory app how pages turn pink when they move to the disk, and come back when they are needed.",
        code: "pager.rs",
        buttons: &[("Run 'hungry'", Try::Start("hungry")), ("Watch its pages", Try::Open(AppId::Memory))],
    },
    Chapter {
        icon: "shield-alert", title: "Protection",
        idea: "Programs run in user mode, where the processor refuses dangerous actions. Only the kernel runs in kernel mode. A broken or evil program can be stopped without harming the rest.",
        here: "The program 'evil' tries to read the kernel's memory. The processor notices, the kernel stops it, and you get a message at the top right. The desktop does not even blink.",
        code: "process.rs, gdt.rs",
        buttons: &[("Run 'evil'", Try::Start("evil")), ("Run a good program", Try::Start("hello"))],
    },
    Chapter {
        icon: "bell", title: "System calls",
        idea: "A program in user mode cannot touch the screen or the disk. It must ask the kernel, and that request is called a system call. It is like ordering at a counter: you do not walk into the kitchen.",
        here: "The program 'count' asks the kernel to print a line, then asks to sleep, five times. Each request appears in Activity.",
        code: "process.rs",
        buttons: &[("Run 'count'", Try::Start("count")), ("See the requests", Try::Open(AppId::Activity))],
    },
    Chapter {
        icon: "hard-drive", title: "Files",
        idea: "A disk only knows numbered blocks of 512 bytes. The file system turns those blocks into files and folders with names.",
        here: "Write a note, save it and restart: it is still there. A save never overwrites the old state. It writes to free places first and then changes one single block, so even a power cut cannot destroy your files.",
        code: "fs.rs, storage.rs, ata.rs",
        buttons: &[("Open Files", Try::Open(AppId::Files)), ("Write a note", Try::Open(AppId::Editor))],
    },
    Chapter {
        icon: "globe", title: "Internet",
        idea: "Data travels in small packets. One layer finds the way (IP), one makes sure that nothing is lost (TCP), one encrypts it (TLS), and on top the browser asks for a page (HTTP).",
        here: "BootScope has its own driver for the network card and its own browser. For secure pages it checks the certificate of the website. If somebody pretends to be that website, it refuses to open it.",
        code: "virtio/net.rs, net/, html.rs, desktop/page.rs",
        buttons: &[("Open the browser", Try::Open(AppId::Internet)), ("Show my address", Try::Command("ip"))],
    },
    Chapter {
        icon: "monitor", title: "Graphics",
        idea: "The screen is a big grid of coloured dots, and a driver is the part of the kernel that speaks to one device. Redrawing all dots for each mouse movement is what makes a system feel slow.",
        here: "BootScope redraws only the parts that changed, and the graphics card moves the pointer by itself. Drag this window around: only its old and new place are painted again.",
        code: "desktop/mod.rs, gfx.rs, virtio/gpu.rs",
        buttons: &[("Change the look", Try::Open(AppId::Settings)), ("Draw something", Try::Open(AppId::Paint))],
    },
    Chapter {
        icon: "keyboard", title: "Handy keys",
        idea: "Ctrl+C copies, Ctrl+X cuts, Ctrl+V pastes, Ctrl+Z takes back, Ctrl+S saves, Ctrl+F finds, Ctrl+A selects everything. They work in Files, Editor, Paint, the browser and the Terminal.",
        here: "Ctrl+Tab goes to the next window and Ctrl+W closes one. The right mouse button shows a menu nearly everywhere. Drag a window to the edge of the screen to give it half of the space. F12 goes to the text mode.",
        code: "keyboard.rs, clipboard.rs",
        buttons: &[("All commands", Try::Command("help")), ("Open Files", Try::Open(AppId::Files))],
    },
];

const SIDE: i32 = 184;
const NEXT: u32 = 50;
const TRY: u32 = 60;

pub struct Learn {
    page: usize,
}

impl Learn {
    pub fn new() -> Self {
        Learn { page: 0 }
    }
}

impl App for Learn {
    fn title(&self) -> String {
        String::from("Learn how this works")
    }

    fn draw(&mut self, ui: &mut Ui, _sys: &mut Sys) {
        let t = ui.t;
        ui.c.fill(Rect::new(0, 0, SIDE, ui.h), t.title);
        ui.c.fill(Rect::new(SIDE - 1, 0, 1, ui.h), t.border);
        for (i, ch) in CHAPTERS.iter().enumerate() {
            let r = Rect::new(10, 12 + i as i32 * 36, SIDE - 20, 33);
            ui.row(r, i == self.page, i as u32);
            ui.c.icon(&format!("{}-16", ch.icon), r.x + 11, r.y + 9, if i == self.page { t.text } else { t.dim });
            ui.c.text(Font::Body, r.x + 36, r.y + 8, ch.title, t.text);
        }

        let ch = &CHAPTERS[self.page];
        let (x, w) = (SIDE + 26, ui.w - SIDE - 52);
        ui.c.text(Font::Huge, x, 20, ch.title, t.text);
        let mut y = 72;
        y += ui.c.paragraph(Font::Body, x, y, w, ch.idea, t.text) + 12;
        // Measure first: the card must be drawn before its text.
        let height = {
            let mut nothing = ui.c.clipped(Rect::default());
            nothing.paragraph(Font::Body, 0, 0, w - 32, ch.here, 0)
        };
        let card = Rect::new(x, y, w, height + 46);
        ui.card(card);
        ui.c.round(Rect::new(x, y + 12, 3, card.h - 24), 1, t.accent, 255);
        ui.c.text(Font::Bold, x + 16, y + 11, "In BootScope", t.accent);
        ui.c.paragraph(Font::Body, x + 16, y + 34, w - 32, ch.here, t.text);
        y = card.bottom() + 16;
        let mut bx = x;
        for (i, (label, _)) in ch.buttons.iter().enumerate() {
            let bw = Font::Bold.width(label) + 32;
            let r = Rect::new(bx, y, bw, 34);
            if i == 0 { ui.primary(r, label, TRY) } else { ui.button(r, label, TRY + i as u32) }
            bx += bw + 10;
        }
        ui.label(x, ui.h - 32, &format!("Source code: kernel/src/{}", ch.code));
        if self.page + 1 < CHAPTERS.len() {
            ui.button(Rect::new(ui.w - 106, ui.h - 44, 80, 30), "Next", NEXT);
        }
    }

    fn click(&mut self, id: u32, _pos: (i32, i32), _double: bool, sys: &mut Sys) {
        match id {
            TRY.. => match &CHAPTERS[self.page].buttons[(id - TRY) as usize].1 {
                Try::Open(app) => sys.ask(Request::Open(*app)),
                Try::Command(c) => sys.ask(Request::Command(String::from(*c))),
                Try::Start(name) => start_demo(name, sys),
            },
            NEXT => self.page += 1,
            _ => self.page = id as usize,
        }
    }

    fn key(&mut self, key: &Key, _sys: &mut Sys) -> bool {
        match key {
            Key::Down | Key::Right => self.page = (self.page + 1).min(CHAPTERS.len() - 1),
            Key::Up | Key::Left => self.page = self.page.saturating_sub(1),
            _ => return false,
        }
        true
    }
}

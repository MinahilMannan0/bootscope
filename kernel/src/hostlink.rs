//! Commands from the host computer, received on the serial port.
//!
//! The web dashboard and the AI copilot (in tools/) talk to BootScope through
//! COM1. Lines that start with '@' are commands:
//!
//!   @mouse X Y B     put the desktop pointer at (X, Y); B = buttons (1 = left)
//!   @wheel N         scroll by N steps (positive = up)
//!   @open NAME       open a desktop app
//!   @bench           measure how fast the desktop draws
//!   @answer TEXT     an answer from the AI copilot (shown by the `ask` command)
//!   @answer-end      the answer is complete
//!   @run COMMAND     run a shell command for the copilot; BootScope replies
//!                    with the command's output and then a line "@run-done"
//!
//! Everything else is ignored, so stray bytes cannot do anything.

use alloc::string::String;

pub enum HostEvent {
    Mouse { x: i32, y: i32, buttons: u8 },
    Wheel(i32),
    Open(String),
    Bench,
    Answer(String),
    AnswerEnd,
    Run(String),
}

static LINE: spin::Mutex<String> = spin::Mutex::new(String::new());

/// Read waiting bytes; return an event once a full line has arrived.
pub fn poll() -> Option<HostEvent> {
    let mut line = LINE.lock();
    loop {
        // The serial chip holds only 16 bytes. In the middle of a line, wait a
        // moment for the rest instead of coming back for it much later.
        let patience = if line.is_empty() { 1 } else { 3000 };
        let Some(byte) = (0..patience).find_map(|_| crate::serial::try_read()) else { break };
        match byte {
            b'\n' | b'\r' => {
                if line.is_empty() {
                    continue;
                }
                let text = core::mem::take(&mut *line);
                if let Some(event) = parse(&text) {
                    return Some(event);
                }
            }
            0x20..=0x7E if line.len() < 512 => line.push(byte as char),
            _ => {}
        }
    }
    None
}

fn parse(line: &str) -> Option<HostEvent> {
    let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
    match command {
        "@mouse" => {
            let mut parts = rest.split_whitespace().map(|p| p.parse::<i32>().ok());
            let (x, y, b) = (parts.next()??, parts.next()??, parts.next()??);
            Some(HostEvent::Mouse { x, y, buttons: b as u8 })
        }
        "@wheel" => rest.trim().parse().ok().map(HostEvent::Wheel),
        "@open" => Some(HostEvent::Open(String::from(rest.trim()))),
        "@bench" => Some(HostEvent::Bench),
        "@answer" => Some(HostEvent::Answer(String::from(rest))),
        "@answer-end" => Some(HostEvent::AnswerEnd),
        "@run" => Some(HostEvent::Run(String::from(rest))),
        _ => None,
    }
}

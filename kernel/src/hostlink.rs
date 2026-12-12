//! Commands from the host computer, received on the serial port.
//!
//! The web dashboard and the AI copilot (in tools/) talk to BootScope through
//! COM1. Lines that start with '@' are commands:
//!
//!   @mouse X Y B     put the desktop pointer at (X, Y); B = buttons (1 = left)
//!   @answer TEXT     an answer from the AI copilot (shown by the `ask` command)
//!   @answer-end      the answer is complete
//!   @run COMMAND     run a shell command for the copilot; BootScope replies
//!                    with the command's output and then a line "@run-done"
//!
//! Everything else is ignored, so stray bytes cannot do anything.

use alloc::string::String;

pub enum HostEvent {
    Mouse { x: i32, y: i32, buttons: u8 },
    Answer(String),
    AnswerEnd,
    Run(String),
}

static LINE: spin::Mutex<String> = spin::Mutex::new(String::new());

/// Read waiting bytes; return an event once a full line has arrived.
pub fn poll() -> Option<HostEvent> {
    let mut line = LINE.lock();
    while let Some(byte) = crate::serial::try_read() {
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
        "@answer" => Some(HostEvent::Answer(String::from(rest))),
        "@answer-end" => Some(HostEvent::AnswerEnd),
        "@run" => Some(HostEvent::Run(String::from(rest))),
        _ => None,
    }
}

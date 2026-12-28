//! PS/2 keyboard: turning scancodes into keys.
//!
//! When a key is pressed, the keyboard controller raises IRQ 1. The interrupt
//! handler (interrupts.rs) reads the "scancode" from port 0x60 and queues it.
//! The main loop then gives each scancode to `Keyboard::handle_scancode`.
//!
//! A scancode is a number for a physical key, not a letter. Pressing a key
//! sends one code; releasing it sends the same code + 0x80.

use core::sync::atomic::{AtomicBool, Ordering};

/// A key press the shell cares about.
#[derive(Clone, Copy, PartialEq)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Delete,
    Tab,
    Escape,
    /// A letter, space or Tab ('\t') pressed together with Ctrl.
    Ctrl(char),
    /// The Windows / Command key.
    Super,
    F2,
    F5,
    F12,
    PrintScreen,
}

static SHIFT: AtomicBool = AtomicBool::new(false);
static CTRL: AtomicBool = AtomicBool::new(false);

/// Is Shift held right now? (To select text or several files.)
pub fn shift_held() -> bool {
    SHIFT.load(Ordering::Relaxed)
}
pub fn ctrl_held() -> bool {
    CTRL.load(Ordering::Relaxed)
}

pub struct Keyboard {
    shift: bool,    // is a Shift key currently held down?
    ctrl: bool,     // is a Ctrl key held down?
    caps: bool,     // is Caps Lock on?
    extended: bool, // was the previous byte the 0xE0 prefix of an extended key?
}

impl Keyboard {
    pub fn new() -> Self {
        Keyboard { shift: false, ctrl: false, caps: false, extended: false }
    }

    /// Turn a scancode into a Key. Returns None for keys we ignore
    /// (key releases, Alt, most F-keys, ...).
    pub fn handle_scancode(&mut self, scancode: u8) -> Option<Key> {
        let key = self.decode(scancode);
        SHIFT.store(self.shift, Ordering::Relaxed);
        CTRL.store(self.ctrl, Ordering::Relaxed);
        key
    }

    fn decode(&mut self, scancode: u8) -> Option<Key> {
        // Arrow keys send two bytes: 0xE0, then the key code.
        if scancode == 0xE0 {
            self.extended = true;
            return None;
        }
        if core::mem::take(&mut self.extended) {
            return match scancode {
                0x48 => Some(Key::Up),
                0x50 => Some(Key::Down),
                0x4B => Some(Key::Left),
                0x4D => Some(Key::Right),
                0x47 => Some(Key::Home),
                0x4F => Some(Key::End),
                0x49 => Some(Key::PageUp),
                0x51 => Some(Key::PageDown),
                0x53 => Some(Key::Delete),
                0x5B | 0x5C => Some(Key::Super),
                0x37 => Some(Key::PrintScreen),
                0x1C => Some(Key::Enter), // on the number pad
                0x35 => Some(Key::Char('/')),
                0x1D => {
                    self.ctrl = true; // right Ctrl
                    None
                }
                0x9D => {
                    self.ctrl = false;
                    None
                }
                _ => None, // other extended keys (and all releases) are ignored
            };
        }
        match scancode {
            0x2A | 0x36 => {
                self.shift = true; // left or right Shift pressed
                return None;
            }
            0xAA | 0xB6 => {
                self.shift = false; // left or right Shift released
                return None;
            }
            0x1D => {
                self.ctrl = true;
                return None;
            }
            0x9D => {
                self.ctrl = false;
                return None;
            }
            0x3A => {
                self.caps = !self.caps;
                return None;
            }
            0x0F => return Some(if self.ctrl { Key::Ctrl('\t') } else { Key::Tab }),
            0x3C => return Some(Key::F2),
            0x3F => return Some(Key::F5),
            0x58 => return Some(Key::F12),
            0x1C => return Some(Key::Enter),
            0x01 => return Some(Key::Escape),
            0x0E => return Some(Key::Backspace),
            _ => {}
        }
        if scancode & 0x80 != 0 {
            return None; // any other key being released
        }
        let (normal, shifted) = scancode_to_chars(scancode)?;
        if self.ctrl {
            return Some(Key::Ctrl(normal));
        }
        let shift = self.shift != (self.caps && normal.is_ascii_alphabetic());
        Some(Key::Char(if shift { shifted } else { normal }))
    }
}

/// Scancode set 1 (US layout): (character without Shift, character with Shift).
fn scancode_to_chars(scancode: u8) -> Option<(char, char)> {
    let pair = match scancode {
        0x02 => ('1', '!'), 0x03 => ('2', '@'), 0x04 => ('3', '#'), 0x05 => ('4', '$'),
        0x06 => ('5', '%'), 0x07 => ('6', '^'), 0x08 => ('7', '&'), 0x09 => ('8', '*'),
        0x0A => ('9', '('), 0x0B => ('0', ')'), 0x0C => ('-', '_'), 0x0D => ('=', '+'),
        0x10 => ('q', 'Q'), 0x11 => ('w', 'W'), 0x12 => ('e', 'E'), 0x13 => ('r', 'R'),
        0x14 => ('t', 'T'), 0x15 => ('y', 'Y'), 0x16 => ('u', 'U'), 0x17 => ('i', 'I'),
        0x18 => ('o', 'O'), 0x19 => ('p', 'P'), 0x1A => ('[', '{'), 0x1B => (']', '}'),
        0x1E => ('a', 'A'), 0x1F => ('s', 'S'), 0x20 => ('d', 'D'), 0x21 => ('f', 'F'),
        0x22 => ('g', 'G'), 0x23 => ('h', 'H'), 0x24 => ('j', 'J'), 0x25 => ('k', 'K'),
        0x26 => ('l', 'L'), 0x27 => (';', ':'), 0x28 => ('\'', '"'), 0x29 => ('`', '~'),
        0x2B => ('\\', '|'),
        0x2C => ('z', 'Z'), 0x2D => ('x', 'X'), 0x2E => ('c', 'C'), 0x2F => ('v', 'V'),
        0x30 => ('b', 'B'), 0x31 => ('n', 'N'), 0x32 => ('m', 'M'), 0x33 => (',', '<'),
        0x34 => ('.', '>'), 0x35 => ('/', '?'),
        0x39 => (' ', ' '),
        // Number pad (as digits)
        0x47 => ('7', '7'), 0x48 => ('8', '8'), 0x49 => ('9', '9'), 0x4A => ('-', '-'),
        0x4B => ('4', '4'), 0x4C => ('5', '5'), 0x4D => ('6', '6'), 0x4E => ('+', '+'),
        0x4F => ('1', '1'), 0x50 => ('2', '2'), 0x51 => ('3', '3'), 0x52 => ('0', '0'),
        0x53 => ('.', '.'), 0x37 => ('*', '*'),
        _ => return None,
    };
    Some(pair)
}

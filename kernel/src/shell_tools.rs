//! Shell commands for files, the internet and everyday things (v2.0).

use crate::console::{Color, Console};
use crate::fs::{self, size_text, FsError};
use crate::net::{self, Answer, Task};
use crate::shell::{Kernel, Shell};
use crate::shell_ext::{err, label, ok};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write;

pub const HELP: &[(&str, &[(&str, &str)])] = &[
    ("More for files", &[
        ("cp <from> <to>", "Copy a file or folder"),
        ("mv <from> <to>", "Move or rename a file or folder"),
        ("rm -r <folder>", "Delete a folder with everything in it"),
        ("trash [path]", "Move to the trash / show what is in it"),
        ("find <text>", "Find files whose name contains this text"),
        ("grep <text> [path]", "Find lines that contain this text"),
        ("head / tail <file>", "Show the first / last 10 lines"),
        ("wc <file>", "Count lines, words and bytes"),
        ("hexdump <file>", "Show the bytes of a file"),
        ("du [dir] / df", "Size of a folder / space on the disk"),
        ("open <file or app>", "Open it in a window"),
    ]),
    ("Internet", &[
        ("ip", "Our address and connection"),
        ("ping <name>", "How long does an answer from there take?"),
        ("dns <name>", "Find the address of a name"),
        ("fetch <address>", "Load a web page and show its text"),
        ("download <address>", "Save a file from the web in /Downloads"),
    ]),
    ("Useful", &[
        ("calc <formula>", "Work out a formula: calc 2*(3+4)"),
        ("cal [month year]", "Show a calendar"),
        ("free", "How much memory is in use"),
        ("screenshot", "Save a picture of the desktop"),
    ]),
];

/// What the shell does with the answer of a network job.
#[derive(Clone)]
pub enum Then {
    Show,
    Save(Option<String>),
}

/// Split a line into words. "Quotes" keep names with spaces together.
pub fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut word, mut quote, mut any) = (String::new(), None, false);
    for c in text.chars() {
        match (c, quote) {
            (c, Some(q)) if c == q => quote = None,
            (c, Some(_)) => word.push(c),
            ('"' | '\'', None) => (quote, any) = (Some(c), true),
            (' ', None) => {
                if any || !word.is_empty() {
                    out.push(core::mem::take(&mut word));
                }
                any = false;
            }
            (c, None) => word.push(c),
        }
    }
    if any || !word.is_empty() {
        out.push(word);
    }
    out
}

impl Shell {
    /// Run `command` if it belongs here. Returns false if it is unknown.
    pub fn tools(&mut self, command: &str, text: &str, k: &mut Kernel) -> bool {
        let args = words(text);
        let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
        let c = &mut *k.console;
        match command {
            "cp" | "copy" | "mv" | "move" | "ren" => {
                let args: Vec<&String> = args.iter().filter(|a| *a != "-r").collect();
                let [from, to] = args[..] else {
                    err(c, format_args!("Usage: {command} <from> <to>"));
                    return true;
                };
                // "cp a.txt folder" puts it into the folder.
                let to = match self.fs().resolve(to) {
                    Ok(dir) if self.fs().is_dir(&dir) => fs::join(&dir, fs::name_of(from.trim_end_matches('/'))),
                    _ => to.clone(),
                };
                let copy = matches!(command, "cp" | "copy");
                let result = self.change_files(|fs| if copy { fs.copy(from, &to) } else { fs.rename(from, &to) });
                say(c, result, if copy { "Copied" } else { "Moved" });
            }
            "trash" if args.is_empty() => {
                c.header("Trash");
                let list = self.fs().list(fs::TRASH).unwrap_or_default();
                for f in &list {
                    let _ = writeln!(c, "  {}", f.origin);
                }
                let _ = writeln!(c, "  {} items. Files > Trash can put them back.", list.len());
            }
            "trash" => {
                let result = self.change_files(|fs| fs.trash(arg(0)));
                say(c, result, "Moved to the trash");
            }
            "find" => {
                let found = self.fs().search("/", arg(0));
                for f in found.iter().take(100) {
                    let _ = writeln!(c, "  {}{}", f.path, if f.is_dir { "/" } else { "" });
                }
                let _ = writeln!(c, "  {} found", found.len());
            }
            "grep" if args.is_empty() => err(c, format_args!("Usage: grep <text> [file or folder]")),
            "grep" => self.grep(c, arg(0), if args.len() > 1 { arg(1) } else { "." }),
            "head" | "tail" => match self.fs().read(arg(0)) {
                Ok(text) => {
                    let lines: Vec<&str> = text.lines().collect();
                    let n = args.get(1).and_then(|n| n.parse().ok()).unwrap_or(10).min(lines.len());
                    for l in if command == "head" { &lines[..n] } else { &lines[lines.len() - n..] } {
                        let _ = writeln!(c, "{l}");
                    }
                }
                Err(e) => err(c, format_args!("{command}: {e}")),
            },
            "wc" => match self.fs().read(arg(0)) {
                Ok(t) => {
                    let _ = writeln!(c, "  {} lines, {} words, {} bytes", t.lines().count(), t.split_whitespace().count(), t.len());
                }
                Err(e) => err(c, format_args!("wc: {e}")),
            },
            "hexdump" => {
                let file = self.fs().resolve(arg(0)).ok().and_then(|p| self.fs().get(&p)).filter(|f| !f.is_dir);
                let Some(file) = file else {
                    err(c, format_args!("hexdump: {}", FsError::NotFound));
                    return true;
                };
                for (i, row) in file.data.chunks(16).take(16).enumerate() {
                    let mut line = format!("  {:06x} ", i * 16);
                    for n in 0..16 {
                        line += &row.get(n).map_or(String::from("   "), |b| format!(" {b:02x}"));
                    }
                    line += "  ";
                    line.extend(row.iter().map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '.' }));
                    let _ = writeln!(c, "{line}");
                }
                if file.data.len() > 256 {
                    let _ = writeln!(c, "  ... {} in total", size_text(file.data.len()));
                }
            }
            "du" => match self.fs().resolve(if args.is_empty() { "." } else { arg(0) }) {
                Ok(path) => {
                    for f in self.fs().list(&path).unwrap_or_default() {
                        let _ = writeln!(c, "  {:>9}  {}{}", size_text(self.fs().size_of(&f.path)), f.name(), if f.is_dir { "/" } else { "" });
                    }
                    let _ = writeln!(c, "  {:>9}  in total", size_text(self.fs().size_of(&path)));
                }
                Err(e) => err(c, format_args!("du: {e}")),
            },
            "df" => match crate::storage::usage() {
                Some(u) => {
                    c.header("Data disk");
                    label(c, "size", format_args!("{}", size_text(u.total as usize)));
                    label(c, "used", format_args!("{}", size_text(u.used as usize)));
                    label(c, "saves since start", format_args!("{} ({} written)", u.saves, size_text(u.written as usize)));
                }
                None => err(c, format_args!("No data disk: files are only in RAM.")),
            },
            "free" => {
                let (used, free, total) = crate::allocator::stats();
                let (count, all) = crate::memory::with(|m| (m.frames.allocated - m.frames.freed, m.frames.total()));
                c.header("Memory");
                label(c, "kernel heap", format_args!("{} used, {} free of {}", size_text(used), size_text(free), size_text(total)));
                label(c, "frames for programs", format_args!("{count} used of {all} (4 KB each)"));
            }
            "open" | "start" if args.is_empty() => err(c, format_args!("Usage: open <file or app>")),
            "open" | "start" => self.open_request = Some(match self.fs().resolve(text.trim_matches('"')) {
                Ok(path) if self.fs().exists(&path) => path,
                _ => text.trim_matches('"').to_string(),
            }),
            "screenshot" => self.open_request = Some(String::from("*screenshot")),
            "calc" => match crate::calc::work_out(text, true, 0.0) {
                Ok(v) => {
                    let _ = writeln!(c, "= {}", crate::calc::show(v));
                }
                Err(e) => err(c, format_args!("{e}")),
            },
            "cal" => calendar(c, args.first().and_then(|m| m.parse().ok()), args.get(1).and_then(|y| y.parse().ok())),
            "ip" | "ifconfig" | "ipconfig" => {
                let i = net::info();
                c.header("Internet connection");
                label(c, "state", format_args!("{}", if net::online() { "connected" } else if !net::present() { "no network card" } else if !net::enabled() { "switched off" } else { "looking for a network" }));
                label(c, "our address", format_args!("{}", i.address));
                label(c, "router", format_args!("{}", i.router));
                label(c, "name server (DNS)", format_args!("{}", i.dns));
                label(c, "network card (MAC)", format_args!("{}", i.mac));
                use crate::virtio::net::{BYTES_IN, BYTES_OUT, PACKETS_IN, PACKETS_OUT};
                use core::sync::atomic::Ordering::Relaxed;
                label(c, "received", format_args!("{} in {} packets", size_text(BYTES_IN.load(Relaxed) as usize), PACKETS_IN.load(Relaxed)));
                label(c, "sent", format_args!("{} in {} packets", size_text(BYTES_OUT.load(Relaxed) as usize), PACKETS_OUT.load(Relaxed)));
            }
            "ping" | "dns" | "nslookup" | "fetch" | "curl" | "download" | "wget" => {
                if args.is_empty() {
                    err(c, format_args!("Usage: {command} <{}>", if matches!(command, "ping" | "dns" | "nslookup") { "name" } else { "address" }));
                    return true;
                }
                net::read_settings(self.fs());
                let url = if arg(0).contains("://") { arg(0).to_string() } else { format!("https://{}", arg(0)) };
                let (task, then) = match command {
                    "ping" => (Task::Ping(arg(0).to_string()), Then::Show),
                    "dns" | "nslookup" => (Task::Lookup(arg(0).to_string()), Then::Show),
                    "fetch" | "curl" => (Task::Load { url, form: None }, Then::Show),
                    _ => (Task::Load { url, form: None }, Then::Save(args.get(1).cloned())),
                };
                c.set_color(Color::DIM);
                let _ = writeln!(c, "Working on it... (Ctrl+C stops)");
                c.set_color(Color::TEXT);
                self.job = Some((net::start(task), then));
            }
            _ => return false,
        }
        true
    }

    fn grep(&self, c: &mut Console, text: &str, place: &str) {
        let Ok(path) = self.fs().resolve(place) else { return err(c, format_args!("grep: {}", FsError::NotFound)) };
        let small = text.to_ascii_lowercase();
        let mut found = 0;
        for f in self.fs().files().iter().filter(|f| !f.is_dir && fs::inside(&f.path, &path) && !fs::inside(&f.path, fs::TRASH)) {
            for (n, l) in f.text().unwrap_or("").lines().enumerate().filter(|(_, l)| l.to_ascii_lowercase().contains(&small)) {
                found += 1;
                if found <= 60 {
                    c.set_color(Color::ACCENT);
                    let _ = write!(c, "  {}:{}  ", f.path, n + 1);
                    c.set_color(Color::TEXT);
                    let _ = writeln!(c, "{}", l.trim().chars().take(120).collect::<String>());
                }
            }
        }
        let _ = writeln!(c, "  {found} lines found");
    }

    /// Has the network finished what the last command asked for?
    /// Returns true if something was printed.
    pub fn check_job(&mut self, c: &mut Console) -> bool {
        let Some((id, then)) = &self.job else { return false };
        let Some(answer) = net::take(*id) else { return false };
        let then = then.clone();
        self.job = None;
        match (answer, then) {
            (Err(e), _) => err(c, format_args!("{e}")),
            (Ok(Answer::Text(t)), _) => {
                let _ = writeln!(c, "{t}");
            }
            (Ok(Answer::Page(p)), Then::Show) => {
                c.set_color(Color::DIM);
                let _ = writeln!(c, "{} answered {} ({}, {})", p.url.host, p.status, p.kind, size_text(p.body.len()));
                c.set_color(Color::TEXT);
                let text = if p.kind.contains("html") {
                    crate::html::plain_text(&crate::html::to_text(&p.body, &p.kind))
                } else if p.body.contains(&0) {
                    String::from("(not text; use 'download' to save it)")
                } else {
                    String::from_utf8_lossy(&p.body).into_owned()
                };
                let short: String = text.chars().take(4000).collect();
                let _ = writeln!(c, "{}{}", short.trim_end(), if short.len() < text.len() { "\n..." } else { "" });
            }
            (Ok(Answer::Page(p)), Then::Save(_)) if p.status >= 400 => err(c, format_args!("The server answered with error {}.", p.status)),
            (Ok(Answer::Page(p)), Then::Save(name)) => {
                let path = match name {
                    Some(n) => self.fs().resolve(&n).unwrap_or(n),
                    None => {
                        let name = p.name.clone().unwrap_or_else(|| net::url::file_name(&p.url.path));
                        self.fs().free_path("/Downloads", &name)
                    }
                };
                let size = size_text(p.body.len());
                let result = self.change_files(|fs| {
                    fs.ensure_home();
                    fs.write_bytes(&path, p.body)
                });
                say(c, result, &format!("Saved as {path} ({size})"));
            }
        }
        true
    }
}

fn say(c: &mut Console, result: Result<(), FsError>, done: &str) {
    match result {
        Ok(()) => ok(c, format_args!("{done}")),
        Err(e) => err(c, format_args!("Error: {e}")),
    }
}

fn calendar(c: &mut Console, month: Option<u8>, year: Option<u16>) {
    let now = crate::rtc::now();
    let mut t = now;
    t.month = month.unwrap_or(now.month).clamp(1, 12);
    t.year = year.unwrap_or(now.year).clamp(1970, 2199);
    t.day = 1;
    let leap = t.year % 4 == 0 && (t.year % 100 != 0 || t.year % 400 == 0);
    let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][t.month as usize - 1];
    c.header(&format!("{} {}", t.month_name(), t.year));
    c.set_color(Color::DIM);
    let _ = writeln!(c, "  Mo Tu We Th Fr Sa Su");
    c.set_color(Color::TEXT);
    let first = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].iter().position(|d| *d == t.weekday()).unwrap_or(0);
    let _ = write!(c, "  {:width$}", "", width = first * 3);
    for day in 1..=days {
        let today = (day, t.month, t.year) == (now.day, now.month, now.year);
        c.set_color(if today { Color::ACCENT } else { Color::TEXT });
        let _ = write!(c, "{day:>2} ");
        if (first + day as usize) % 7 == 0 || day == days {
            let _ = write!(c, "\n  ");
        }
    }
    c.set_color(Color::TEXT);
    let _ = writeln!(c);
}

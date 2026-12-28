//! BootScope command shell.
//!
//! The shell collects typed characters into a line. When Enter is pressed it
//! splits the line into a command and its arguments, then runs the command.

use crate::console::{Color, Console};
use crate::fs::RamFs;
use crate::keyboard::Key;
use crate::sysinfo::{region_kind_name, SystemInfo};
use crate::task::{self, Scheduler};
use crate::{allocator, integrity, interrupts, rtc};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

const MAX_INPUT: usize = 400; // longest command line we accept
const HISTORY_SIZE: usize = 100; // how many past commands we remember

/// Everything a command may need besides the shell itself.
pub struct Kernel<'a, 'b> {
    pub console: &'a mut Console<'b>,
    pub info: &'a SystemInfo,
    pub scheduler: &'a mut Scheduler,
}

pub struct Shell {
    input: String, // ASCII, like our keyboard
    cursor: usize, // where the next letter goes
    history: Vec<String>,
    /// Which history entry Up/Down is showing; `history.len()` = the new line.
    browse: usize,
    fs: RamFs,
    /// Set by the `desktop` command; the main loop then starts the GUI.
    pub desktop_request: bool,
    /// Set by the `textmode` command; the desktop then closes.
    pub textmode_request: bool,
    /// Set by the `open` command: a file or the name of an app.
    pub open_request: Option<String>,
    /// When `ask` is waiting for the copilot: (start tick, answer started?).
    asking: Option<(u64, bool)>,
    /// A network job that a command waits for.
    pub job: Option<(u32, crate::shell_tools::Then)>,
}

impl Shell {
    pub fn new(fs: RamFs) -> Self {
        Shell {
            input: String::new(), cursor: 0, history: Vec::new(), browse: 0, fs, desktop_request: false,
            textmode_request: false, open_request: None, asking: None, job: None,
        }
    }

    /// Is a command still waiting for something? Then there is no prompt.
    fn waiting(&self) -> bool {
        self.asking.is_some() || self.job.is_some()
    }

    /// Show output from user programs and report finished threads, then
    /// redraw the prompt with whatever the user had typed so far.
    pub fn background_work(&mut self, console: &mut Console) {
        let mut out = alloc::vec::Vec::new();
        crate::process::take_output(&mut out);
        let mut events = alloc::vec::Vec::new();
        for (id, name, code) in crate::thread::reap(|t| {
            if let Some(cr3) = t.cr3 {
                crate::process::free_address_space(cr3);
            }
        }) {
            events.push((id, name, code, crate::process::take_fault(id)));
        }
        // Answers from the network end the waiting, so the prompt comes back.
        let answered = self.check_job(console);
        if answered && !self.waiting() {
            crate::serial_println!("\n@job-done");
            self.prompt(console);
            let _ = write!(console, "{}", self.input);
        }
        if out.is_empty() && events.is_empty() {
            return;
        }
        // Erase the prompt line; it is drawn again below the new output.
        let prompt_len = "BootScope:> ".len() + self.fs.cwd().len() + self.input.len();
        for _ in 0..if self.waiting() { 0 } else { prompt_len } {
            console.backspace();
        }
        if !out.is_empty() {
            console.set_color(Color::OK);
            let _ = write!(console, "{}", core::str::from_utf8(&out).unwrap_or("<invalid text>"));
            if out.last() != Some(&b'\n') {
                let _ = writeln!(console);
            }
        }
        for (id, name, code, fault) in events {
            match fault {
                Some((reason, addr)) => {
                    console.set_color(Color::ERROR);
                    let _ = writeln!(console, "[{id} {name}] killed by the CPU: {reason} at {addr:#x}");
                }
                None => {
                    console.set_color(Color::DIM);
                    let _ = writeln!(console, "[{id} {name}] exited with code {code}");
                }
            }
        }
        console.set_color(Color::TEXT);
        if !self.waiting() {
            self.prompt(console);
            let _ = write!(console, "{}", self.input);
            self.move_cursor(self.cursor, console);
        }
    }

    /// React to a command from the host (see hostlink.rs).
    pub fn host_event(&mut self, event: crate::hostlink::HostEvent, k: &mut Kernel) {
        use crate::hostlink::HostEvent;
        match event {
            // These only mean something on the desktop.
            HostEvent::Mouse { .. } | HostEvent::Wheel(_) | HostEvent::Open(_) | HostEvent::Bench => {}
            HostEvent::Answer(text) => {
                if let Some((_, started)) = self.asking.as_mut() {
                    if !*started {
                        k.console.set_color(Color::ACCENT);
                        let _ = writeln!(k.console, "Copilot:");
                        *started = true;
                    }
                }
                k.console.set_color(Color::TEXT);
                let _ = writeln!(k.console, "  {text}");
            }
            HostEvent::AnswerEnd => {
                if self.asking.take().is_some() {
                    self.prompt(k.console);
                }
            }
            HostEvent::Run(command) => {
                let name = command.split_whitespace().next().unwrap_or("");
                k.console.set_color(Color::DIM);
                let _ = writeln!(k.console, "copilot runs> {command}");
                k.console.set_color(Color::TEXT);
                if matches!(name, "reboot" | "shutdown" | "crash" | "desktop" | "textmode" | "ask") {
                    error(k.console, format_args!("(refused: '{name}' is not allowed for the copilot)"));
                } else {
                    self.execute(command.trim(), k);
                }
                crate::serial_println!("\n@run-done");
            }
        }
    }

    /// Give up on `ask` if no copilot answered within 90 seconds.
    pub fn check_ask_timeout(&mut self, console: &mut Console) {
        if let Some((start, false)) = self.asking {
            if crate::interrupts::ticks() - start > 90 * crate::interrupts::TIMER_HZ {
                self.asking = None;
                error(console, format_args!("No answer. Start the copilot on the host: python3 tools/copilot.py"));
                self.prompt(console);
            }
        }
    }

    pub fn fs(&self) -> &RamFs {
        &self.fs
    }

    /// Run a command as if the user had typed it (buttons in the desktop).
    pub fn type_command(&mut self, command: &str, k: &mut Kernel) {
        self.replace_input(String::new(), 0, k.console);
        for c in command.chars() {
            self.handle_key(Key::Char(c), k);
        }
        self.handle_key(Key::Enter, k);
    }

    /// Change the files, then save them to disk (used by the desktop apps).
    pub fn change_files<R>(&mut self, change: impl FnOnce(&mut RamFs) -> Result<R, crate::fs::FsError>)
        -> Result<R, crate::fs::FsError>
    {
        let result = change(&mut self.fs)?;
        if crate::storage::present() && crate::storage::save(&mut self.fs).is_err() {
            return Err(crate::fs::FsError::DiskFull);
        }
        Ok(result)
    }

    pub fn prompt(&self, console: &mut Console) {
        console.set_color(Color::ACCENT);
        let _ = write!(console, "BootScope:{}> ", self.fs.cwd());
        console.set_color(Color::TEXT);
    }

    /// React to one key press.
    pub fn handle_key(&mut self, key: Key, k: &mut Kernel) {
        if let (Key::Ctrl('c'), Some((job, _))) = (key, &self.job) {
            crate::net::cancel(*job);
            self.job = None;
            let _ = writeln!(k.console, "Stopped.");
            return self.prompt(k.console);
        }
        let end = self.input.len();
        match key {
            Key::Char(c) => self.insert(c.encode_utf8(&mut [0; 4]), k.console),
            Key::Ctrl('v') => {
                let text = crate::clipboard::text().unwrap_or_default();
                self.insert(text.lines().next().unwrap_or(""), k.console);
            }
            // Only erase what the user typed, never the prompt.
            Key::Backspace if self.cursor > 0 => {
                if self.cursor == end {
                    self.input.pop();
                    self.cursor -= 1;
                    k.console.backspace();
                } else {
                    let mut line = self.input.clone();
                    line.remove(self.cursor - 1);
                    self.replace_input(line, self.cursor - 1, k.console);
                }
            }
            Key::Delete if self.cursor < end => {
                let mut line = self.input.clone();
                line.remove(self.cursor);
                self.replace_input(line, self.cursor, k.console);
            }
            Key::Left if self.cursor > 0 => self.move_cursor(self.cursor - 1, k.console),
            Key::Right if self.cursor < end => self.move_cursor(self.cursor + 1, k.console),
            Key::Home | Key::Ctrl('a') => self.move_cursor(0, k.console),
            Key::End | Key::Ctrl('e') => self.move_cursor(end, k.console),
            Key::Ctrl('u') => self.replace_input(String::new(), 0, k.console),
            Key::Ctrl('c') => {
                let _ = writeln!(k.console, "^C");
                self.input.clear();
                self.cursor = 0;
                self.prompt(k.console);
            }
            Key::Tab => self.complete(k.console),
            Key::Enter => {
                self.move_cursor(end, k.console);
                let _ = writeln!(k.console);
                let line = core::mem::take(&mut self.input);
                self.cursor = 0;
                self.execute(line.trim(), k);
                self.browse = self.history.len(); // Up starts from the newest again
                if !self.waiting() {
                    self.prompt(k.console);
                }
            }
            // Up/Down walk through earlier commands, like a real terminal.
            Key::Up if self.browse > 0 => {
                self.browse -= 1;
                let line = self.history[self.browse].clone();
                self.replace_input(line, usize::MAX, k.console);
            }
            Key::Down if self.browse < self.history.len() => {
                self.browse += 1;
                let line = self.history.get(self.browse).cloned().unwrap_or_default();
                self.replace_input(line, usize::MAX, k.console);
            }
            _ => {} // the other keys mean nothing to the shell
        }
    }

    /// Put text at the cursor.
    fn insert(&mut self, text: &str, console: &mut Console) {
        let text: String = text.chars().filter(|c| (' '..='~').contains(c)).collect();
        if self.input.len() + text.len() > MAX_INPUT {
            return;
        }
        if self.cursor == self.input.len() {
            self.input += &text;
            self.cursor += text.len();
            let _ = write!(console, "{text}");
        } else {
            let mut line = self.input.clone();
            line.insert_str(self.cursor, &text);
            self.replace_input(line, self.cursor + text.len(), console);
        }
    }

    fn move_cursor(&mut self, to: usize, console: &mut Console) {
        self.cursor = to;
        console.set_caret(self.input.len() - to);
    }

    /// Erase the typed text on screen and show `line` instead.
    fn replace_input(&mut self, line: String, cursor: usize, console: &mut Console) {
        for _ in 0..self.input.len() {
            console.backspace();
        }
        self.input = line;
        let _ = write!(console, "{}", self.input);
        self.move_cursor(cursor.min(self.input.len()), console);
    }

    /// The Tab key: finish the word that was begun, if only one thing fits.
    fn complete(&mut self, console: &mut Console) {
        if self.cursor != self.input.len() || self.input.is_empty() {
            return;
        }
        let start = self.input.rfind(' ').map_or(0, |i| i + 1);
        let word = String::from(&self.input[start..]);
        let fits: Vec<String> = if start == 0 {
            let mut names: Vec<&str> = all_help().flat_map(|g| g.1.iter()).flat_map(|c| c.0.split(" / "))
                .filter_map(|c| c.split(' ').next()).filter(|c| c.starts_with(&word)).collect();
            names.sort_unstable();
            names.dedup();
            names.into_iter().map(String::from).collect()
        } else {
            let (dir, name) = word.rfind('/').map_or(("", word.as_str()), |i| word.split_at(i + 1));
            let list = self.fs.list(if dir.is_empty() { "." } else { dir }).unwrap_or_default();
            list.iter().filter(|f| f.name().starts_with(name) && !(name.is_empty() && f.name().starts_with('.')))
                .map(|f| alloc::format!("{dir}{}{}", f.name(), if f.is_dir { "/" } else { "" })).collect()
        };
        let Some(first) = fits.first() else { return };
        // The part that all of them have in common.
        let same = fits.iter().fold(first.len(), |n, f| n.min(f.bytes().zip(first.bytes()).take_while(|(a, b)| a == b).count()));
        if same > word.len() {
            let mut more = String::from(&first[word.len()..same]);
            if fits.len() == 1 && !first.ends_with('/') {
                more.push(' ');
            }
            self.insert(&more, console);
        } else if fits.len() > 1 {
            console.set_color(Color::DIM);
            let _ = write!(console, "\n");
            for f in fits.iter().take(60) {
                let _ = write!(console, "{f}  ");
            }
            let _ = writeln!(console);
            self.prompt(console);
            let _ = write!(console, "{}", self.input);
        }
    }

    /// Split the line into command + arguments and run it.
    fn execute(&mut self, text: &str, k: &mut Kernel) {
        if text.is_empty() {
            return; // empty line: just show a new prompt
        }
        self.save_to_history(text);
        crate::activity::log(crate::activity::Kind::System, format_args!("You ran the command: {text}"));

        let (command, args) = match text.split_once(' ') {
            Some((command, args)) => (command, args.trim()),
            None => (text, ""),
        };
        let console = &mut *k.console;

        match command {
            // General
            "help" => cmd_help(console),
            "about" => cmd_about(console),
            "version" => {
                let _ = writeln!(console, "{} v{}", crate::OS_NAME, crate::OS_VERSION);
            }
            "echo" => {
                let _ = writeln!(console, "{args}");
            }
            "clear" | "cls" => console.clear(),
            "history" => self.cmd_history(console),
            // System
            "info" => self.cmd_info(k),
            "mem" => cmd_mem(console, k.info),
            "time" => cmd_time(console),
            "uptime" => cmd_uptime(console),
            "irq" => cmd_irq(console),
            "trap" => cmd_trap(console),
            "crash" => cmd_crash(console, args),
            "integrity" => cmd_integrity(console, k.info, args),
            // Files
            "ls" | "dir" => self.cmd_ls(console, args.trim_matches('"')),
            "tree" => self.cmd_tree(console),
            "pwd" => {
                let _ = writeln!(console, "{}", self.fs.cwd());
            }
            "cd" => {
                if let Err(e) = self.fs.cd(args.trim_matches('"')) {
                    error(console, format_args!("cd: {args}: {e}"));
                }
            }
            "cat" | "type" => self.cmd_cat(console, args.trim_matches('"')),
            "touch" | "mkdir" | "rm" | "del" => {
                let args = args.trim_matches('"');
                let (result, done) = match command {
                    "touch" => (self.fs.create(args), "File created"),
                    "mkdir" => (self.fs.mkdir(args), "Directory created"),
                    _ => match args.strip_prefix("-r ") {
                        Some(path) => (self.fs.remove_all(path), "Deleted with everything in it"),
                        None => (self.fs.remove(args), "Deleted"),
                    },
                };
                let changed = result.is_ok();
                report(console, result, done);
                if changed {
                    self.autosave(console);
                }
            }
            "write" | "append" => self.cmd_write(console, args, command == "append"),
            "disk" => self.cmd_disk(console),
            "ask" => {
                if args.is_empty() {
                    error(console, format_args!("Usage: ask <question>, e.g. ask what does the vm command show?"));
                } else {
                    console.set_color(Color::DIM);
                    let _ = writeln!(console, "Asking the BootScope copilot on the host computer...");
                    console.set_color(Color::TEXT);
                    // The copilot (tools/copilot.py) reads this line from COM1.
                    crate::serial_println!("\n@ask {args}");
                    self.asking = Some((crate::interrupts::ticks(), false));
                }
            }
            "desktop" => {
                if crate::mouse::present() {
                    let _ = writeln!(console, "Starting the desktop... (F12 returns here)");
                } else {
                    let _ = writeln!(console, "No mouse found; the desktop works with the keyboard only.");
                }
                self.desktop_request = true;
            }
            "textmode" => {
                let _ = writeln!(console, "Leaving the desktop...");
                self.textmode_request = true;
            }
            // Tasks
            "ps" => cmd_ps(k),
            "spawn" => cmd_spawn(k, args),
            "kill" => cmd_kill(k, args),
            // Power
            "reboot" => {
                let _ = writeln!(console, "Rebooting...");
                crate::power::reboot();
            }
            "shutdown" => {
                let _ = writeln!(console, "Powering off...");
                crate::power::shutdown();
            }
            _ => {
                if !self.tools(command, args, k) && !crate::shell_ext::dispatch(command, args, k) {
                    error(k.console, format_args!("Unknown command: '{command}'. Type 'help' for a list."));
                }
            }
        }
    }

    fn save_to_history(&mut self, text: &str) {
        if self.history.last().is_some_and(|l| l == text) {
            return; // the same again
        }
        if self.history.len() >= HISTORY_SIZE {
            self.history.remove(0);
        }
        self.history.push(String::from(text));
    }

    fn cmd_history(&self, console: &mut Console) {
        console.header("Command history");
        for (i, line) in self.history.iter().enumerate() {
            let _ = writeln!(console, "  {:>3}  {line}", i + 1);
        }
    }

    fn cmd_info(&self, k: &mut Kernel) {
        let i = k.info;
        let (major, minor, patch) = i.bootloader_api;
        let (heap_used, heap_free, heap_size) = allocator::stats();
        let console = &mut *k.console;
        console.header("System information");
        let _ = writeln!(console, "  OS             : {} v{}", crate::OS_NAME, crate::OS_VERSION);
        let _ = writeln!(console, "  Architecture   : x86_64 (64-bit long mode)");
        let _ = writeln!(console, "  Kernel target  : x86_64-unknown-none (bare metal, no_std)");
        let _ = writeln!(console, "  Boot method    : BIOS, bootloader crate (API v{major}.{minor}.{patch})");
        let _ = writeln!(console, "  Display        : {} x {} pixels, {}, {} bytes/pixel",
            i.screen_width, i.screen_height, i.pixel_format, i.bytes_per_pixel);
        let _ = writeln!(console, "  Kernel image   : {} KiB at physical address {:#x}",
            i.kernel_len / 1024, i.kernel_addr);
        let _ = writeln!(console, "  Usable RAM     : {} MiB", i.memory_totals().usable / (1024 * 1024));
        let _ = writeln!(console, "  Heap           : {} KiB used, {} KiB free of {} KiB",
            heap_used / 1024, heap_free / 1024, heap_size / 1024);
        let _ = writeln!(console, "  Tasks          : {} background + kernel + shell", k.scheduler.len());
        let _ = writeln!(console, "  Interrupts     : timer {} Hz ({} ticks), keyboard IRQ 1",
            interrupts::TIMER_HZ, interrupts::ticks());
        let b = i.boot_time;
        let _ = writeln!(console, "  Booted at      : {:04}-{:02}-{:02} {:02}:{:02}:{:02} (CMOS clock)",
            b.year, b.month, b.day, b.hour, b.minute, b.second);
        let _ = writeln!(console, "  File system    : RAM fs, {} files, {} bytes",
            self.fs.files().len(), self.fs.total_bytes());
        match i.rsdp_addr {
            Some(addr) => {
                let _ = writeln!(console, "  ACPI tables    : RSDP found at {addr:#x}");
            }
            None => {
                let _ = writeln!(console, "  ACPI tables    : not reported");
            }
        }
        let _ = writeln!(console, "  CPU model/cores: not detected (not implemented)");
    }

    fn cmd_ls(&self, console: &mut Console, dir: &str) {
        let entries = match self.fs.list(if dir.is_empty() { "." } else { dir }) {
            Ok(entries) => entries,
            Err(e) => return error(console, format_args!("ls: {dir}: {e}")),
        };
        let path = self.fs.resolve(if dir.is_empty() { "." } else { dir }).unwrap_or_default();
        console.header(&alloc::format!("Directory {path}"));
        for file in &entries {
            if file.is_dir {
                console.set_color(Color::WARN);
                let _ = writeln!(console, "  {:<26}<dir>", alloc::format!("{}/", file.name()));
            } else {
                console.set_color(Color::ACCENT);
                let _ = write!(console, "  {:<26}", file.name());
                console.set_color(Color::TEXT);
                let _ = writeln!(console, "{:>6} bytes", file.data.len());
            }
        }
        console.set_color(Color::DIM);
        let where_ = if crate::storage::present() { "saved on the data disk" } else { "RAM only, lost on reboot" };
        let _ = writeln!(console, "  {} entries here; {} in total, {} bytes ({where_})",
            entries.len(), self.fs.files().len(), self.fs.total_bytes());
        console.set_color(Color::TEXT);
    }

    fn cmd_tree(&self, console: &mut Console) {
        console.header("File tree");
        let _ = writeln!(console, "  /");
        let mut all: alloc::vec::Vec<&crate::fs::File> = self.fs.files().iter().collect();
        all.sort_by(|a, b| a.path.cmp(&b.path));
        for f in all {
            let depth = f.path.matches('/').count();
            console.set_color(if f.is_dir { Color::WARN } else { Color::TEXT });
            let _ = writeln!(console, "  {:width$}{}{}", "", f.name(), if f.is_dir { "/" } else { "" }, width = depth * 2);
        }
        console.set_color(Color::TEXT);
    }

    fn cmd_disk(&mut self, console: &mut Console) {
        console.header("Data disk (ATA PIO, primary slave)");
        match crate::storage::info() {
            Some((model, bytes)) => {
                let _ = writeln!(console, "  model: {model}\n  size:  {} MiB", bytes / (1024 * 1024));
                match crate::storage::save(&mut self.fs) {
                    Ok(n) => console_ok(console, format_args!(
                        "  File system saved: {} entries in {} bytes ({} sectors)", self.fs.files().len(), n, n / 512)),
                    Err(e) => error(console, format_args!("  save failed: {e}")),
                }
            }
            None => {
                let _ = writeln!(console, "  No data disk attached. Start with 'cargo run' (it creates");
                let _ = writeln!(console, "  target/bootscope-disk.img) to keep files across reboots.");
            }
        }
    }

    /// After a change, write the file system to disk (if there is one).
    fn autosave(&mut self, console: &mut Console) {
        if crate::storage::present() {
            if let Err(e) = crate::storage::save(&mut self.fs) {
                error(console, format_args!("warning: could not save to disk: {e}"));
            }
        }
    }

    fn cmd_cat(&self, console: &mut Console, name: &str) {
        match self.fs.read(name) {
            Ok(text) => {
                let _ = writeln!(console, "{text}");
            }
            Err(e) => error(console, format_args!("cat: {name}: {e}")),
        }
    }

    fn cmd_write(&mut self, console: &mut Console, args: &str, append: bool) {
        let Some((name, text)) = args.split_once(' ') else {
            let usage = if append { "append <file> <text>" } else { "write <file> <text>" };
            error(console, format_args!("Usage: {usage}"));
            return;
        };
        let result = self.fs.write(name, text.trim(), append);
        let changed = result.is_ok();
        report(console, result, if append { "Text appended" } else { "File written" });
        if changed {
            self.autosave(console);
        }
    }
}

type Group = (&'static str, &'static [(&'static str, &'static str)]);

const HELP: [Group; 5] = [
    ("General", &[
        ("help", "Show this list"),
        ("about", "About BootScope"),
        ("version", "Show the version"),
        ("echo <text>", "Print the text back"),
        ("clear", "Clear the screen"),
        ("ask <question>", "Ask the AI copilot (runs on the host, see tools/)"),
        ("desktop / textmode", "Switch to the desktop / to full-screen text (F12)"),
        ("history", "Show earlier commands (Up/Down recall them, Tab completes)"),
    ]),
    ("System", &[
        ("info", "System and boot information"),
        ("mem", "Memory map and heap usage"),
        ("time / uptime", "Clock time / time since boot"),
        ("integrity", "Kernel integrity check (educational demo)"),
        ("irq", "Interrupt statistics"),
        ("trap", "Exception demo: a breakpoint, handled"),
        ("crash yes / stack", "Crash on purpose: page fault / double fault"),
    ]),
    ("Files", &[
        ("ls [dir] / tree", "List a directory / show all files"),
        ("cd <dir> / pwd", "Change / show the current directory"),
        ("mkdir <dir>", "Create a directory"),
        ("cat <file>", "Show a file"),
        ("touch <file>", "Create an empty file"),
        ("write <file> <text>", "Write text to a file (append <file> <text> adds)"),
        ("rm <path>", "Delete a file or empty directory"),
        ("disk", "Data disk info; saves files now"),
    ]),
    ("Tasks", &[
        ("ps", "List running tasks"),
        ("spawn <task>", "Start a task: primes, clock, cursor"),
        ("kill <pid>", "Stop a task"),
    ]),
    ("Power", &[
        ("reboot", "Restart the computer"),
        ("shutdown", "Power off (QEMU only)"),
    ]),
];

/// Every command: the ones here, in shell_ext.rs and in shell_tools.rs.
fn all_help() -> impl Iterator<Item = Group> {
    HELP.iter().chain(crate::shell_ext::HELP).chain(crate::shell_tools::HELP).copied()
}

fn cmd_help(console: &mut Console) {
    for (title, commands) in all_help() {
        console.header(title);
        for (name, description) in commands {
            console.set_color(Color::ACCENT);
            let _ = write!(console, "  {name:<22}");
            console.set_color(Color::TEXT);
            let _ = writeln!(console, "{description}");
        }
    }
}

fn cmd_about(console: &mut Console) {
    console.header("About");
    let _ = writeln!(console, "  {} v{}", crate::OS_NAME, crate::OS_VERSION);
    let _ = writeln!(console, "  A small educational operating system written in Rust.");
    let _ = writeln!(console, "  Boots in QEMU via the bootloader crate; runs bare metal (no_std).");
    let _ = writeln!(console, "  Operating Systems course project by: Minahil Mannan");
}

fn cmd_mem(console: &mut Console, info: &SystemInfo) {
    let regions = info.memory_regions;
    console.header("Physical memory map (from the bootloader)");
    console.set_color(Color::DIM);
    let _ = writeln!(console, "  Start               End                     Size  Type");
    console.set_color(Color::TEXT);
    for region in regions {
        let _ = write!(console, "  {:#018x}  {:#018x}  ", region.start, region.end);
        write_size(console, region.end - region.start);
        let _ = writeln!(console, "  {}", region_kind_name(region.kind));
    }
    let totals = info.memory_totals();
    let _ = write!(console, "  Total usable RAM : ");
    write_size(console, totals.usable);
    let _ = write!(console, "    Bootloader/kernel: ");
    write_size(console, totals.bootloader);
    let _ = write!(console, "    Reserved: ");
    write_size(console, totals.other);
    let _ = writeln!(console);

    let (used, free, size) = allocator::stats();
    console.header("Kernel heap (dynamic memory)");
    let _ = write!(console, "  Heap size: ");
    write_size(console, size as u64);
    let _ = write!(console, "    Allocated: ");
    write_size(console, used as u64);
    let _ = write!(console, "    Free: ");
    write_size(console, free as u64);
    let _ = writeln!(console);
}

fn cmd_time(console: &mut Console) {
    let t = rtc::now();
    let _ = writeln!(console, "{:04}-{:02}-{:02} {:02}:{:02}:{:02} (from the CMOS real-time clock)",
        t.year, t.month, t.day, t.hour, t.minute, t.second);
}

fn cmd_uptime(console: &mut Console) {
    let ticks = interrupts::ticks();
    let seconds = ticks / interrupts::TIMER_HZ;
    let hundredths = ticks % interrupts::TIMER_HZ;
    let _ = writeln!(console, "Uptime: {}h {}m {}.{:02}s", seconds / 3600, (seconds / 60) % 60,
        seconds % 60, hundredths);
    console.set_color(Color::DIM);
    let _ = writeln!(console, "  ({ticks} timer interrupts at {} Hz since the timer started)", interrupts::TIMER_HZ);
    console.set_color(Color::TEXT);
}

fn cmd_irq(console: &mut Console) {
    console.header("Interrupts");
    let _ = writeln!(console, "  IDT            : loaded (CPU exceptions + hardware interrupts)");
    let _ = writeln!(console, "  PIC            : 8259, IRQ 0-15 remapped to vectors 32-47");
    let _ = writeln!(console, "  Timer, IRQ 0   : {} interrupts, PIT at {} Hz", interrupts::ticks(), interrupts::TIMER_HZ);
    let _ = writeln!(console, "  Keyboard, IRQ 1: {} interrupts (one per key press and release)", interrupts::keyboard_irqs());
    let _ = writeln!(console, "  Breakpoints    : {} handled", interrupts::breakpoints());
}

/// Trigger a breakpoint exception on purpose; the handler counts it and returns.
fn cmd_trap(console: &mut Console) {
    let before = interrupts::breakpoints();
    x86_64::instructions::interrupts::int3();
    let after = interrupts::breakpoints();
    console_ok(console, format_args!(
        "Breakpoint exception (int3) handled by the IDT - kernel continued ({before} -> {after})"));
}

/// Crash on purpose to show the exception handlers:
/// `crash yes`   - read an unmapped address: page fault -> panic screen.
/// `crash stack` - endless recursion overflows the kernel stack: the page
///                 fault cannot be delivered, so the CPU raises a double fault,
///                 which runs on its own IST stack (see gdt.rs).
fn cmd_crash(console: &mut Console, args: &str) {
    if args == "stack" {
        overflow_stack(0);
        return;
    }
    if args != "yes" {
        error(console, format_args!(
            "This stops BootScope. Type 'crash yes' (page fault) or 'crash stack' (double fault)."));
        return;
    }
    // SAFETY: not safe at all - deliberately touching unmapped memory to show
    // how the CPU reports a page fault. The handler stops the kernel.
    let value = unsafe { core::ptr::read_volatile(0xdead_beef_000 as *const u64) };
    let _ = writeln!(console, "unexpected: read {value}");
}

/// Recurse forever; `black_box` stops the compiler turning this into a loop.
#[allow(unconditional_recursion)]
fn overflow_stack(depth: u64) -> u64 {
    let buffer = core::hint::black_box([depth; 64]);
    overflow_stack(depth + 1) + buffer[0]
}

fn cmd_integrity(console: &mut Console, info: &SystemInfo, args: &str) {
    console.header("Kernel integrity check - EDUCATIONAL DEMO");
    console.set_color(Color::WARN);
    let _ = writeln!(console, "  Not Secure Boot and not a cryptographic signature.");
    console.set_color(Color::TEXT);

    let (Some(image), Some(boot_hash)) = (integrity::kernel_image(info), info.kernel_hash) else {
        let _ = writeln!(console, "  Kernel image is not available, so no check is possible.");
        return;
    };

    let simulate = args == "simulate";
    let current = if simulate {
        integrity::fnv1a_with_one_bit_flipped(image)
    } else {
        integrity::fnv1a(image)
    };

    let _ = writeln!(console, "  Kernel image   : {} bytes of code and constants", image.len());
    let _ = writeln!(console, "  Hash at boot   : {boot_hash:#018x}");
    let _ = writeln!(console, "  Hash now       : {current:#018x}{}",
        if simulate { "  (one bit flipped - SIMULATED)" } else { "" });

    if current == boot_hash {
        console.set_color(Color::OK);
        let _ = writeln!(console, "  Result: MATCH - kernel image unchanged since boot");
    } else {
        console.set_color(Color::ERROR);
        let _ = writeln!(console, "  Result: MISMATCH - kernel image differs from boot measurement");
    }
    console.set_color(Color::DIM);
    let _ = writeln!(console, "  Compare 'Hash at boot' with the known-good hash printed in PowerShell.");
    let _ = writeln!(console, "  Try 'integrity simulate' to see how one changed bit is detected.");
    console.set_color(Color::TEXT);
}

fn cmd_ps(k: &mut Kernel) {
    let summaries = k.scheduler.summaries();
    let console = &mut *k.console;
    console.header("Tasks (cooperative round-robin scheduler)");
    console.set_color(Color::DIM);
    let _ = writeln!(console, "  PID  NAME      TURNS        STATUS");
    console.set_color(Color::TEXT);
    let _ = writeln!(console, "    0  kernel    -            main loop: runs tasks, sleeps (hlt) until an interrupt");
    let _ = writeln!(console, "    1  shell     -            foreground: runs when a key interrupt arrives");
    for s in summaries {
        let _ = writeln!(console, "  {:>3}  {:<8}  {:<11}  {}", s.pid, s.name, s.runs, s.status);
    }
}

fn cmd_spawn(k: &mut Kernel, name: &str) {
    match task::create(name) {
        Some(new_task) => {
            let pid = k.scheduler.spawn(new_task);
            console_ok(k.console, format_args!("Started task '{name}' with PID {pid}"));
        }
        None => error(k.console, format_args!("spawn: unknown task '{name}' (try: primes, clock, cursor)")),
    }
}

fn cmd_kill(k: &mut Kernel, args: &str) {
    let Ok(pid) = args.parse::<u32>() else {
        error(k.console, format_args!("Usage: kill <pid>   (see 'ps' for PIDs)"));
        return;
    };
    if pid < 2 {
        error(k.console, format_args!("kill: PID {pid} is part of the kernel and cannot be stopped"));
        return;
    }
    match k.scheduler.kill(pid) {
        Some(name) => console_ok(k.console, format_args!("Stopped task '{name}' (PID {pid})")),
        None => error(k.console, format_args!("kill: no task with PID {pid}")),
    }
}

/// Print a success message, or the file-system error.
fn report(console: &mut Console, result: Result<(), crate::fs::FsError>, success: &str) {
    match result {
        Ok(()) => console_ok(console, format_args!("{success}")),
        Err(e) => error(console, format_args!("Error: {e}")),
    }
}

fn console_ok(console: &mut Console, message: core::fmt::Arguments) {
    console.set_color(Color::OK);
    let _ = writeln!(console, "{message}");
    console.set_color(Color::TEXT);
}

fn error(console: &mut Console, message: core::fmt::Arguments) {
    console.set_color(Color::ERROR);
    let _ = writeln!(console, "{message}");
    console.set_color(Color::TEXT);
}

/// Print a byte count as B, KiB or MiB, padded to a fixed width.
fn write_size(console: &mut Console, bytes: u64) {
    let _ = if bytes >= 1024 * 1024 {
        write!(console, "{:>6} MiB", bytes / (1024 * 1024))
    } else if bytes >= 1024 {
        write!(console, "{:>6} KiB", bytes / 1024)
    } else {
        write!(console, "{:>6} B  ", bytes)
    };
}

//! Shell commands added in v0.5 and later (kept apart from shell.rs so each
//! subsystem's commands sit together).

use crate::console::{Color, Console};
use crate::memory::{self, PAGE_SIZE};
use crate::shell::Kernel;
use core::fmt::Write;
use x86_64::structures::paging::PageTableFlags;
use x86_64::VirtAddr;

/// Help entries for these commands: (group, [(usage, description)]).
pub const HELP: &[(&str, &[(&str, &str)])] = &[
    ("Memory", &[
        ("vm", "Paging overview: CR3, frames, address translations"),
        ("vm <hex address>", "Walk the page tables for one address"),
        ("vm demo", "Map a new page, use it, unmap it"),
    ]),
    ("Threads and processes (preemptive)", &[
        ("threads", "List threads with CPU time and state"),
        ("thread start <name>", "Start a kernel thread: counter, primes, hog, heartbeat"),
        ("thread kill <id>", "Stop a thread or process"),
        ("progs", "List user programs"),
        ("run <program>", "Run a user program in ring 3"),
    ]),
];

/// Run `command` if it belongs here. Returns false if it is unknown.
pub fn dispatch(command: &str, args: &str, k: &mut Kernel) -> bool {
    match command {
        "vm" => cmd_vm(k, args),
        "threads" => cmd_threads(k.console),
        "thread" => cmd_thread(k.console, args),
        "progs" => cmd_progs(k.console),
        "run" => cmd_run(k.console, args),
        _ => return false,
    }
    true
}

pub fn ok(console: &mut Console, message: core::fmt::Arguments) {
    console.set_color(Color::OK);
    let _ = writeln!(console, "{message}");
    console.set_color(Color::TEXT);
}

pub fn err(console: &mut Console, message: core::fmt::Arguments) {
    console.set_color(Color::ERROR);
    let _ = writeln!(console, "{message}");
    console.set_color(Color::TEXT);
}

pub fn label(console: &mut Console, name: &str, value: core::fmt::Arguments) {
    console.set_color(Color::DIM);
    let _ = write!(console, "  {name:<20}");
    console.set_color(Color::TEXT);
    let _ = writeln!(console, "{value}");
}

// ---------------------------------------------------------------------------
// vm
// ---------------------------------------------------------------------------

fn flags_text(flags: PageTableFlags) -> alloc::string::String {
    let mut s = alloc::string::String::new();
    s.push_str(if flags.contains(PageTableFlags::WRITABLE) { "rw" } else { "r-" });
    s.push_str(if flags.contains(PageTableFlags::NO_EXECUTE) { "-" } else { "x" });
    s.push_str(if flags.contains(PageTableFlags::USER_ACCESSIBLE) { " user" } else { " kernel" });
    s
}

fn show_translation(console: &mut Console, name: &str, addr: u64) {
    let virt = VirtAddr::new_truncate(addr);
    let [l4, l3, l2, l1] = memory::indexes(virt);
    match memory::with(|m| m.translate(virt)) {
        Some((phys, flags, size)) => label(console, name, format_args!(
            "{addr:#014x} -> {:#011x}  [{l4},{l3},{l2},{l1}] {size} {}", phys.as_u64(), flags_text(flags))),
        None => label(console, name, format_args!("{addr:#014x} -> not mapped  [{l4},{l3},{l2},{l1}]")),
    }
}

fn cmd_vm(k: &mut Kernel, args: &str) {
    let console = &mut *k.console;
    if args == "demo" {
        return vm_demo(console);
    }
    if !args.is_empty() {
        let hex = args.trim_start_matches("0x");
        match u64::from_str_radix(hex, 16) {
            Ok(addr) => {
                console.header("Page-table walk");
                let _ = writeln!(console, "  Indexes are [L4, L3, L2, L1], 9 bits each; the last 12 bits are the offset.");
                show_translation(console, "address", addr);
            }
            Err(_) => err(console, format_args!("Usage: vm <hex address>, e.g. vm 0x1000")),
        }
        return;
    }

    console.header("Virtual memory (4-level paging)");
    let (cr3, _) = x86_64::registers::control::Cr3::read();
    let (allocated, freed, total, offset) =
        memory::with(|m| (m.frames.allocated, m.frames.freed, m.frames.total(), m.phys_offset));
    label(console, "CR3 (level-4 table)", format_args!("{:#x}", cr3.start_address().as_u64()));
    label(console, "physical map offset", format_args!("{offset:#x}"));
    label(console, "frames (4 KiB)", format_args!(
        "{} in use, {} free of {} ({} MiB)", allocated - freed,
        total - (allocated - freed), total, total * PAGE_SIZE / (1024 * 1024)));

    console.header("Translations: virtual -> physical");
    let stack_var = 0u8;
    show_translation(console, "kernel code", cmd_vm as *const () as u64);
    show_translation(console, "kernel stack", &stack_var as *const u8 as u64);
    show_translation(console, "heap", alloc::boxed::Box::into_raw(alloc::boxed::Box::new(0u8)) as u64);
    show_translation(console, "physical map (0)", offset);
    show_translation(console, "null page", 0);
    let _ = writeln!(console, "\n  Try 'vm demo' to map a brand-new page.");
}

fn vm_demo(console: &mut Console) {
    const DEMO: u64 = 0x5555_0000_0000;
    let virt = VirtAddr::new(DEMO);
    console.header("Paging demo");
    show_translation(console, "before", DEMO);

    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
    if let Err(e) = memory::with(|m| m.map_range(virt, 1, flags)) {
        return err(console, format_args!("map failed: {e:?}"));
    }
    show_translation(console, "after map", DEMO);
    crate::activity::log(crate::activity::Kind::Memory, format_args!("A free page of memory was mapped at address {DEMO:#x}"));

    let message = b"Hello from a freshly mapped page!";
    // SAFETY: we just mapped this page writable; nothing else uses it.
    let text = unsafe {
        core::ptr::copy_nonoverlapping(message.as_ptr(), DEMO as *mut u8, message.len());
        core::slice::from_raw_parts(DEMO as *const u8, message.len())
    };
    label(console, "wrote and read", format_args!("\"{}\"", core::str::from_utf8(text).unwrap_or("?")));

    memory::with(|m| m.unmap_range(virt, 1));
    crate::activity::log(crate::activity::Kind::Memory, format_args!("The page was given back"));
    show_translation(console, "after unmap", DEMO);
    ok(console, format_args!("  Frame returned to the allocator. Touching {DEMO:#x} now would page-fault."));
}

// ---------------------------------------------------------------------------
// threads / processes
// ---------------------------------------------------------------------------

fn cmd_threads(console: &mut Console) {
    use crate::thread::{self, State};
    console.header("Threads (preemptive, round-robin, 10 ms time slice)");
    console.set_color(Color::DIM);
    let _ = writeln!(console, "  {:<4} {:<11} {:<7} {:<14} {:>9} {:>9}", "ID", "NAME", "MODE", "STATE", "CPU ms", "SWITCHES");
    console.set_color(Color::TEXT);
    for t in thread::list() {
        let state = match t.state {
            State::Ready => "ready",
            State::Sleeping(_) => "sleeping",
            State::Paused => "paused",
            State::Dead => "exiting",
        };
        let mode = if t.user { "ring 3" } else { "kernel" };
        let _ = writeln!(console, "  {:<4} {:<11} {:<7} {:<14} {:>9} {:>9}", t.id, t.name, mode, state,
            t.cpu_ticks * 1000 / crate::interrupts::TIMER_HZ, t.switches);
    }
    use core::sync::atomic::Ordering::Relaxed;
    let _ = writeln!(console);
    label(console, "context switches", format_args!("{}", thread::CONTEXT_SWITCHES.load(Relaxed)));
    label(console, "system calls", format_args!("{}", crate::process::SYSCALLS.load(Relaxed)));
    label(console, "counter / primes", format_args!("{} / {}", thread::COUNTER.load(Relaxed), thread::PRIMES_FOUND.load(Relaxed)));
    label(console, "heartbeats", format_args!("{}", thread::HEARTBEATS.load(Relaxed)));
}

fn cmd_thread(console: &mut Console, args: &str) {
    let (action, rest) = args.split_once(' ').unwrap_or((args, ""));
    match action {
        "start" => match crate::thread::DEMOS.iter().find(|(name, _, _)| *name == rest) {
            Some((name, entry, about)) => match crate::thread::spawn(name, *entry) {
                Some(id) => ok(console, format_args!("Started thread {id} '{name}': {about}")),
                None => err(console, format_args!("Thread table is full")),
            },
            None => err(console, format_args!("Usage: thread start counter|primes|hog|heartbeat")),
        },
        "kill" => match rest.parse::<u32>() {
            Ok(id) => match crate::thread::kill(id) {
                Ok(name) => ok(console, format_args!("Stopped {id} '{name}'")),
                Err(e) => err(console, format_args!("Cannot stop {id}: {e}")),
            },
            Err(_) => err(console, format_args!("Usage: thread kill <id>")),
        },
        _ => err(console, format_args!("Usage: thread start <name> | thread kill <id>")),
    }
}

fn cmd_progs(console: &mut Console) {
    console.header("User programs (run <name>)");
    for p in crate::process::PROGRAMS {
        console.set_color(Color::ACCENT);
        let _ = write!(console, "  {:<10}", p.name);
        console.set_color(Color::TEXT);
        let _ = writeln!(console, "{}", p.about);
    }
}

fn cmd_run(console: &mut Console, name: &str) {
    let Some(program) = crate::process::PROGRAMS.iter().find(|p| p.name == name) else {
        return err(console, format_args!("No program '{name}'. Type 'progs' for the list."));
    };
    match crate::process::spawn(program) {
        Ok(id) => ok(console, format_args!("Started process {id} '{name}' in ring 3 with its own page table")),
        Err(e) => err(console, format_args!("Could not start '{name}': {e}")),
    }
}

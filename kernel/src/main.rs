#![no_std]
#![no_main]
// Needed for `extern "x86-interrupt"` handler functions (a nightly feature).
#![feature(abi_x86_interrupt)]

// `alloc` gives us Vec, String and Box once the heap is set up.
extern crate alloc;

mod activity;
mod allocator;
mod ata;
mod calc;
mod clipboard;
mod console;
mod desktop;
mod display;
mod elf;
mod fs;
mod gfx;
mod html;
mod hostlink;
mod gdt;
mod integrity;
mod interrupts;
mod keyboard;
mod memory;
mod mouse;
mod net;
mod panic_screen;
mod pci;
mod pager;
mod picture;
mod port;
mod power;
mod prefs;
mod process;
mod rtc;
mod serial;
mod shell;
mod shell_ext;
mod shell_tools;
mod splash;
mod statusbar;
mod storage;
mod sysinfo;
mod task;
mod terminal;
mod theme;
mod thread;
mod virtio;
mod wallpaper;

use alloc::boxed::Box;
use bootloader_api::config::{BootloaderConfig, Mapping};
use bootloader_api::info::{MemoryRegion, PixelFormat};
use bootloader_api::{entry_point, BootInfo};
use console::{Color, Console};
use core::fmt::{self, Write};
use keyboard::Keyboard;
use shell::{Kernel, Shell};
use sysinfo::SystemInfo;
use task::{ClockTask, CursorTask, Scheduler};

const OS_NAME: &str = "BootScope";
const OS_VERSION: &str = env!("CARGO_PKG_VERSION"); // taken from kernel/Cargo.toml

/// Number of boot steps, for the progress bar.
const BOOT_STEPS: usize = 18;
/// Pause after each boot step, in timer ticks (1 tick = 10 ms), so people can
/// follow the splash screen. Increase for a slower boot animation.
const BOOT_PAUSE_TICKS: u64 = 5;
/// Before the timer runs we can only busy-wait; this is a short spin count.
const EARLY_PAUSE_SPINS: u64 = 1_000_000;

/// Settings for the bootloader. We ask it to map all physical memory into our
/// address space: the heap and the integrity check need to reach physical RAM.
pub static BOOTLOADER_CONFIG: BootloaderConfig = {
    let mut config = BootloaderConfig::new_default();
    config.mappings.physical_memory = Some(Mapping::Dynamic);
    // Packing and unpacking pictures needs far more than the default 80 KiB.
    config.kernel_stack_size = 1024 * 1024;
    config
};

entry_point!(kernel_main, config = &BOOTLOADER_CONFIG);

/// Prints boot messages and advances the progress bar.
struct BootLog {
    step: usize,
}

impl BootLog {
    fn ok(&mut self, console: &mut Console, message: fmt::Arguments) {
        self.line(console, Color::OK, " OK ", message);
    }

    fn fail(&mut self, console: &mut Console, message: fmt::Arguments) {
        self.line(console, Color::ERROR, "FAIL", message);
    }

    fn line(&mut self, console: &mut Console, color: Color, label: &str, message: fmt::Arguments) {
        console.set_color(Color::DIM);
        let _ = write!(console, "  [");
        console.set_color(color);
        let _ = write!(console, "{label}");
        console.set_color(Color::DIM);
        let _ = write!(console, "] ");
        console.set_color(Color::TEXT);
        let _ = writeln!(console, "{message}");
        self.step += 1;
        activity::log(activity::Kind::System, message);
        splash::step(console, message, self.step, BOOT_STEPS);
        pause();
    }
}

fn kernel_main(boot_info: &'static mut BootInfo) -> ! {
    // Reaching this line means the bootloader handed control to us.

    // Copy the values we need from BootInfo before borrowing the framebuffer.
    let memory_regions: &'static [MemoryRegion] = &boot_info.memory_regions;
    let api = &boot_info.api_version;
    let bootloader_api = (api.version_major(), api.version_minor(), api.version_patch());
    let kernel_addr = boot_info.kernel_addr;
    let kernel_len = boot_info.kernel_len;
    let physical_memory_offset = boot_info.physical_memory_offset.as_ref().copied();
    let rsdp_addr = boot_info.rsdp_addr.as_ref().copied();

    // Serial first, so even an early failure leaves a trace on the host.
    serial::init();
    serial_println!("BootScope v{OS_VERSION} starting");

    // Our own GDT and TSS: gives the double fault handler a safe stack.
    gdt::init();

    // Without a framebuffer we have no screen, so we stop.
    let Some(framebuffer) = boot_info.framebuffer.as_mut() else {
        halt_forever();
    };
    let fb_info = framebuffer.info();
    let buffer = framebuffer.buffer_mut();
    panic_screen::register(buffer, fb_info);
    let mut console = Console::new(buffer, fb_info);
    splash::start(&mut console);
    console.muted = true;

    let mut log = BootLog { step: 0 };

    // 1-2: bootloader handoff and console
    log.ok(&mut console, format_args!("Bootloader handoff successful (bootloader API v{}.{}.{})",
        bootloader_api.0, bootloader_api.1, bootloader_api.2));
    log.ok(&mut console, format_args!("Console initialized ({} x {} framebuffer)",
        fb_info.width, fb_info.height));

    // 3: interrupts (the IDT uses the TSS stack loaded above) - from here on
    // the timer ticks and keys arrive by IRQ. The boot code becomes thread 0
    // first, because the timer interrupt now switches threads.
    thread::init();
    interrupts::init();
    log.ok(&mut console, format_args!(
        "Interrupts enabled: GDT/TSS + IDT loaded, PIC remapped (IRQ 0-15 -> 32-47), timer {} Hz",
        interrupts::TIMER_HZ));

    // 4: clock
    let boot_time = rtc::now();
    log.ok(&mut console, format_args!("Real-time clock read: {:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        boot_time.year, boot_time.month, boot_time.day,
        boot_time.hour, boot_time.minute, boot_time.second));

    let pixel_format = match fb_info.pixel_format {
        PixelFormat::Rgb => "RGB",
        PixelFormat::Bgr => "BGR",
        PixelFormat::U8 => "grayscale",
        _ => "unknown",
    };
    let mut info = SystemInfo {
        bootloader_api,
        screen_width: fb_info.width,
        screen_height: fb_info.height,
        pixel_format,
        bytes_per_pixel: fb_info.bytes_per_pixel,
        kernel_addr,
        kernel_len,
        physical_memory_offset,
        rsdp_addr,
        memory_regions,
        boot_time,
        kernel_hash: None,
    };

    // 5: memory map
    let totals = info.memory_totals();
    log.ok(&mut console, format_args!("Memory map received: {} regions, {} MiB usable RAM",
        memory_regions.len(), totals.usable / (1024 * 1024)));

    // 6: heap - everything after this may use Vec, String and Box.
    match allocator::init(&info) {
        Some((start, size)) => {
            log.ok(&mut console, format_args!(
                "Heap allocator ready: {} MiB at physical address {:#x}", size / (1024 * 1024), start));
            // Physical frames outside the heap go to the paging code.
            memory::init(memory_regions, physical_memory_offset.unwrap_or(0), (start, start + size));
            let frames = memory::with(|m| m.frames.total());
            log.ok(&mut console, format_args!(
                "Paging ready: frame allocator with {} free 4 KiB frames, page-table mapper", frames));
            virtio::init(physical_memory_offset.unwrap_or(0));
            match process::init() {
                Some(index) => log.ok(&mut console, format_args!(
                    "User mode ready: ring 3 segments, int 0x80 system calls, user space at L4 slot {index}")),
                None => log.fail(&mut console, format_args!("User mode unavailable: no free L4 slot")),
            }
        }
        None => {
            log.fail(&mut console, format_args!("Heap could not be set up - system halted"));
            halt_forever();
        }
    }

    // 7: integrity measurement (educational demo)
    match integrity::kernel_image(&info) {
        Some(image) => {
            let hash = integrity::fnv1a(image);
            info.kernel_hash = Some(hash);
            log.ok(&mut console, format_args!("Kernel image measured: {:#018x} (educational demo)", hash));
        }
        None => log.fail(&mut console, format_args!("Kernel image could not be measured")),
    }

    // 8: file system
    // 8: disk and file system - files are loaded from the data disk if one
    // is attached, otherwise we start with a fresh file system in RAM.
    let mut fs = match storage::init() {
        Some((model, bytes)) => {
            log.ok(&mut console, format_args!("ATA data disk found: '{model}', {} MiB (PIO, primary slave)",
                bytes / (1024 * 1024)));
            match storage::load() {
                Some(fs) => {
                    log.ok(&mut console, format_args!("File system loaded from disk ({} entries)", fs.files().len()));
                    fs
                }
                None => {
                    let mut fs = fs::RamFs::new();
                    let saved = storage::save(&mut fs).is_ok();
                    log.ok(&mut console, format_args!("Empty disk formatted with BSFS ({})",
                        if saved { "saved" } else { "write failed" }));
                    fs
                }
            }
        }
        None => {
            log.ok(&mut console, format_args!("No data disk attached: files live in RAM only"));
            fs::RamFs::new()
        }
    };
    if let Some(first) = storage::swap_area() {
        pager::use_swap(first);
        log.ok(&mut console, format_args!("Memory on demand ready; {} MiB of the disk is swap space", pager::SLOTS * 4 / 1024));
    } else {
        log.ok(&mut console, format_args!("Memory on demand ready (no disk space for swap)"));
    }
    fs.ensure_home();
    let mut shell = Shell::new(fs);

    // 9: scheduler with two background tasks
    let mut scheduler = Scheduler::new();
    scheduler.spawn(Box::new(ClockTask::new()));
    scheduler.spawn(Box::new(CursorTask::new()));
    log.ok(&mut console, format_args!("Scheduler started: {} background tasks (cooperative round-robin)",
        scheduler.len()));
    log.ok(&mut console, format_args!(
        "Preemptive threads ready: timer switches threads every {} ms", 1000 / interrupts::TIMER_HZ));

    // 10-11: keyboard and shell
    let mut keyboard = Keyboard::new();
    log.ok(&mut console, format_args!("Keyboard ready (PS/2, interrupt-driven on IRQ 1); mouse {}",
        if mouse::present() { "ready on IRQ 12" } else { "not found" }));
    if virtio::input::init() {
        log.ok(&mut console, format_args!("Pointer ready (virtio-tablet: exact positions, interrupt-driven)"));
    } else {
        log.ok(&mut console, format_args!("No virtio pointer: using the PS/2 mouse"));
    }
    match net::init() {
        Some(mac) => {
            net::read_settings(shell.fs());
            log.ok(&mut console, format_args!("Network card ready ({mac}); asking the network for an address"));
        }
        None => log.ok(&mut console, format_args!("No network card: BootScope is offline")),
    }
    log.ok(&mut console, format_args!("Command shell ready"));

    // Automated boot tests wait for this exact line on the serial port.
    serial_println!("BOOTSCOPE READY");

    // Start straight in the desktop (F12 goes to the full-screen shell).
    shell.desktop_request = true;

    // Main loop: handle queued key presses, give every task a turn, then sleep
    // until the next interrupt - unless a task (like `primes`) needs the CPU.
    loop {
        while let Some(scancode) = interrupts::pop_scancode() {
            if let Some(key) = keyboard.handle_scancode(scancode) {
                let mut kernel = Kernel { console: &mut console, info: &info, scheduler: &mut scheduler };
                shell.handle_key(key, &mut kernel);
            }
        }
        if shell.desktop_request {
            shell.desktop_request = false;
            desktop::run(&mut console, &mut shell, &mut scheduler, &info, &mut keyboard);
        }
        while let Some(event) = hostlink::poll() {
            let mut kernel = Kernel { console: &mut console, info: &info, scheduler: &mut scheduler };
            shell.host_event(event, &mut kernel);
        }
        scheduler.run_once(&mut console);
        shell.background_work(&mut console);
        shell.check_ask_timeout(&mut console);
        if !scheduler.needs_cpu() {
            interrupts::wait_for_interrupt();
        }
    }
}

/// Wait a moment (only used for the boot animation). Once the timer runs we
/// sleep with `hlt`; before that we can only busy-wait.
fn pause() {
    if interrupts::ticks() > 0 {
        interrupts::sleep_ticks(BOOT_PAUSE_TICKS);
    } else {
        for _ in 0..EARLY_PAUSE_SPINS {
            core::hint::spin_loop();
        }
    }
}

/// Stop the CPU. `hlt` pauses the processor until an interrupt arrives.
fn halt_forever() -> ! {
    loop {
        // SAFETY: `hlt` only pauses the CPU and does not touch memory.
        unsafe { core::arch::asm!("hlt", options(nomem, nostack, preserves_flags)) };
    }
}

/// Called on any unrecoverable error: show the panic screen, then stop.
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    serial::print_unlocked(format_args!("\nKERNEL PANIC: {}\n", info.message()));
    if let Some(location) = info.location() {
        serial::print_unlocked(format_args!("at {}:{}\n", location.file(), location.line()));
    }
    panic_screen::show(info);
    halt_forever();
}

# BootScope

**BootScope** is a small educational operating system written in Rust for my Operating Systems course.
It is a real kernel: it boots in the QEMU emulator, talks directly to the (emulated) hardware, and
draws its own desktop with windows and apps. It is not a simulation and not a normal Windows program.

Version: **1.0.0** · Website: [`docs/index.html`](docs/index.html) (GitHub Pages ready)

![BootScope desktop](docs/screenshots/desktop.png)

## Features

| Area | What BootScope does |
|---|---|
| Boot | Boots from a BIOS disk image via the `bootloader` crate; splash screen with a progress bar over 16 steps |
| CPU set-up | Own GDT with kernel and user segments; TSS with a separate double-fault stack and RSP0 for ring 3 |
| Interrupts | IDT with CPU-exception handlers; 8259 PIC; PIT timer at 100 Hz; keyboard (IRQ 1) and mouse (IRQ 12) |
| Paging | Frame allocator over the memory map, page-table mapper, `vm` page-table walks and a map/unmap demo |
| Heap | Kernel heap of up to 96 MiB (`Vec`, `String`, `Box`) |
| Preemptive threads | Timer interrupt saves all registers and switches threads round-robin every 10 ms; sleep, yield, kill |
| User mode | Ring-3 processes with their own level-4 page table; `int 0x80` system calls; faulting programs are killed, not the kernel |
| Disk | ATA PIO driver for a second disk image |
| File system | Folders (`mkdir`, `cd`, `pwd`, `tree`), relative paths, saved to disk in the BSFS format after every change |
| Graphics | virtio-gpu driver with a hardware pointer, anti-aliased fonts and shapes, only changed areas are redrawn |
| Desktop | Dock, launcher with search (Ctrl+Space), snapping, resizing, dark and light mode, accents, wallpapers, notifications |
| Apps | Learn, Activity, Terminal, Files, Editor, Paint, Monitor, Calculator, Snake, Settings |
| Shell | 40+ commands, Up/Down history, prompt shows the current folder |
| Host link | Serial port (COM1) carries the screen text to the host and `@` commands from it |
| AI copilot | `ask <question>`: Claude (on the host) runs shell commands and reads the kernel source to answer |
| Dashboard | Browser control room: live screen, keyboard and mouse, serial log, demo buttons, copilot chat |
| Also | Cooperative tasks, CMOS clock, status bar, integrity demo, panic screen, reboot and shutdown |

## Commands

| Group | Commands |
|---|---|
| General | `help`, `about`, `version`, `echo <text>`, `clear`, `history`, `desktop`, `ask <question>` |
| System | `info`, `mem`, `time`, `uptime`, `integrity` (`integrity simulate`), `irq`, `trap`, `crash yes`, `crash stack` |
| Memory | `vm`, `vm <hex address>`, `vm demo` |
| Threads and processes | `threads`, `thread start <counter/primes/hog/heartbeat>`, `thread kill <id>`, `progs`, `run <hello/count/spin/evil/priv>` |
| Files | `ls [dir]`, `tree`, `cd <dir>`, `pwd`, `mkdir <dir>`, `cat <file>`, `touch <file>`, `write <file> <text>`, `append <file> <text>`, `rm <path>`, `disk` |
| Cooperative tasks | `ps`, `spawn <primes/clock/cursor>`, `kill <pid>` |
| Power | `reboot`, `shutdown` |

## Requirements (Windows 10)

- **Rust** installed with `rustup` (with the Visual Studio C++ Build Tools it offers)
- **QEMU** for Windows, with `C:\Program Files\qemu` added to PATH
- **Git**
- **Python 3** for the dashboard, the copilot and the automated tests (optional)
- Internet for the first build (downloads nightly Rust and the crates)

The file `rust-toolchain.toml` pins the nightly Rust version and the bare-metal target automatically.

## Build and run

**Easiest (Windows): double-click `start.bat`.** It updates, builds and opens BootScope.

```
git clone https://github.com/MinahilMannan0/bootscope.git
cd bootscope
cargo run
```

- BootScope opens **in the QEMU window, straight into the desktop**. Just move the mouse
  into it, nothing gets captured. **F12** switches to the full-screen text shell; `desktop` brings the desktop back.
- Full screen for presentations: `cargo run -- --fullscreen` (leave with **Ctrl+Alt+F**).
- No window, serial log in the terminal: `cargo run -- --headless`.
- Automatic boot test (used by CI): `cargo run -- --boot-test`.
- Also print the kernel's serial log (COM1) in the terminal: `cargo run -- --serial`.
- The first run creates `target/bootscope-disk.img`, the data disk for your files (`--no-disk` skips it).

- Use hardware acceleration if available: `cargo run -- --accel` (on Windows, first enable
  "Windows Hypervisor Platform" in "Turn Windows features on or off").

## Desktop

Two windows open at the start. **Learn** explains every part of the system with buttons that make it
happen. **Activity** shows which thread has the CPU and lists what the kernel does, in plain language.

| Do this | To |
|---|---|
| Click an icon in the dock | Open an app; click again to hide it |
| Click BootScope at the top left, or Ctrl+Space | Open the launcher; type to search |
| Drag a title bar; to the top, left or right edge | Move; maximize or fill half the screen |
| Double-click a title bar | Maximize and back |
| Drag the bottom right corner | Resize |
| Ctrl+Tab, Ctrl+W, Ctrl+S | Next window, close window, save in the Editor |
| Sun or moon at the top right | Light or dark mode |
| F12 | Full-screen text mode (`desktop` returns) |

## Lab dashboard (browser)

```
python3 tools/dashboard.py        # then open http://localhost:8080
```

Shows the live screen (click it to type; on the desktop the mouse works), the serial log,
one-click demos and the copilot chat. It listens on 127.0.0.1 only.

## AI copilot

```
pip install anthropic
ant auth login                    # or: export ANTHROPIC_API_KEY=...
python3 tools/copilot.py          # boots BootScope in a window
```

Inside BootScope type for example `ask why was evil killed?`. The copilot (Claude, model
`claude-opus-5-5`) can run shell commands, which you see on screen, and read files in
`kernel/src` before it answers. `--mock` tries the whole path without API calls.

## Automated tests

```
cargo run -- --boot-test          # boots headless, waits for the shell
python3 tools/test_features.py    # 26 checks: paging, threads, user mode, desktop, disk...
```

GitHub Actions runs both on every push.

## Demo sequence

```
help
info
mem
write notes.txt Hello from BootScope
append notes.txt Second line
cat notes.txt
ls
vm demo
thread start hog
threads
run hello
run evil
mkdir labs
tree
desktop
crash stack
```

## Project structure

| Path | Responsibility |
|---|---|
| `kernel/src/main.rs` | Entry point, bootloader configuration, boot sequence, main loop |
| `kernel/src/gdt.rs` | GDT (kernel and user segments) and TSS (double-fault stack, RSP0) |
| `kernel/src/interrupts.rs` | IDT, exception handlers, PIC, PIT, keyboard and mouse IRQs |
| `kernel/src/memory.rs` | Frame allocator and page-table mapper |
| `kernel/src/allocator.rs` | Kernel heap |
| `kernel/src/thread.rs` | Preemptive threads and the context switch |
| `kernel/src/process.rs` | User processes, address spaces, system calls, demo programs |
| `kernel/src/ata.rs` | ATA PIO disk driver |
| `kernel/src/fs.rs` | File system with folders and the BSFS disk format |
| `kernel/src/storage.rs` | Loading and saving the file system |
| `kernel/src/desktop/` | Window system (`mod.rs`), controls (`ui.rs`) and one file per app (`apps/`) |
| `kernel/src/gfx.rs`, `theme.rs`, `wallpaper.rs` | Drawing, colours, painted wallpapers |
| `kernel/src/virtio/`, `pci.rs`, `display.rs` | Graphics card and pointer drivers, PCI bus, screen output |
| `kernel/src/activity.rs` | Record of kernel events and of who used the CPU |
| `kernel/src/splash.rs`, `terminal.rs` | Boot screen, text grid of the Terminal window |
| `kernel/src/mouse.rs` | PS/2 mouse (used when there is no virtio pointer) |
| `kernel/src/serial.rs` | COM1 serial port |
| `kernel/src/hostlink.rs` | `@` commands from the host (mouse, copilot) |
| `kernel/src/shell.rs`, `shell_ext.rs` | Shell and commands |
| `kernel/src/console.rs`, `statusbar.rs`, `panic_screen.rs` | Text console, status bar, panic screen |
| `kernel/src/keyboard.rs` | Scancodes to keys (arrows, Ctrl, Caps Lock, F12) |
| `kernel/src/task.rs` | Cooperative tasks |
| `kernel/src/sysinfo.rs`, `rtc.rs`, `integrity.rs`, `elf.rs`, `power.rs`, `port.rs` | System info, clock, integrity demo, power, I/O ports |
| `build.rs` | Builds the bootable disk image and the known-good kernel hash |
| `src/main.rs` | Starts QEMU (window, `--headless`, `--boot-test`, data disk) |
| `tools/` | Python: VM driver, dashboard, copilot, feature tests, screenshots |
| `docs/` | Showcase website and screenshots |

## Documentation

- [ARCHITECTURE.md](ARCHITECTURE.md): boot flow, components, main loop, design decisions
- [TESTING.md](TESTING.md): test cases and results
- [PROGRESS.md](PROGRESS.md): milestones, limitations and future work
- [SIX_CS.md](SIX_CS.md): how the project addresses the six Cs

## Third-party material

Fonts: Inter and JetBrains Mono (SIL Open Font License). Icons: Lucide (ISC). The licences are in
`kernel/assets/licenses/`. `tools/assets/build_assets.py` converts them for the kernel.

## Not implemented

Networking, USB, SMP (multiple CPU cores), loading programs from disk files (user programs are
built into the kernel), a FAT file system (BootScope uses its own simple format), real Secure Boot.
See [PROGRESS.md](PROGRESS.md).

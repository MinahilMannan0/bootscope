# BootScope - Testing

BootScope is tested in two ways: automatic tests that run on every push, and the manual list below for
QEMU on Windows 10. Before submission, run the manual list from a clean build and tick the last column.
Press F12 first for the tests that need the full-screen shell.

**Clean build:** `cargo clean` then `cargo run`.

**Automatic boot test:** `cargo run -- --boot-test` boots QEMU without a window, waits until the
kernel prints `BOOTSCOPE READY` on the serial port, and fails on a panic or after 120 seconds.
GitHub Actions runs it on every push (`.github/workflows/boot-test.yml`).

**Automatic feature tests:** `python3 tools/test_features.py` boots several virtual
machines and makes 46 checks from the outside, by typing, clicking and reading the serial port:
paging demo, swap and memory limits, the internet (against a small web server in the test, including two
wrong certificates), a disk of version 1.0, a save cut off by a power failure, kernel threads and preemption, ring-3 programs and their faults, folders, files surviving
a reboot, the desktop (speed, saving from the Editor, all apps at once), old hardware without virtio, and 1,500 random clicks and keys. CI runs it after the boot test.

**Why not Vitest, Jest or `cargo test`?** Vitest and Jest test JavaScript, and the kernel is Rust. Rust's
own `cargo test` needs an operating system to run on, and here the kernel IS the operating system. So
the tests start the real system in QEMU and use it from the outside, like a person would.

## Build and boot

| # | Test | Expected result | Result |
|---|---|---|---|
| B1 | `cargo run` after `cargo clean` | Builds without errors, QEMU opens | ☐ |
| B2 | Boot sequence | Logo and progress bar, then the desktop with Learn and Activity open | ☐ |
| B3 | PowerShell output | Disk image path, known-good kernel hash and kernel size printed | ☐ |
| B4 | Status bar | Date, time and uptime update every second | ☐ |
| B5 | Cursor | Blinks after the prompt | ☐ |

## Keyboard and shell

| # | Input | Expected result | Result |
|---|---|---|---|
| K1 | Type `hello` | Letters appear as typed | ☐ |
| K2 | Shift + letters | Capital letters | ☐ |
| K3 | Backspace | Last character removed | ☐ |
| K4 | Backspace on empty line | Prompt is not erased | ☐ |
| K5 | Enter on empty line | New prompt, no error | ☐ |
| K7 | Type `echo a`, `echo b`, then press Up, Up, Down | Prompt shows `echo a`, then `echo b` | ☐ |
| K6 | Hold a key (more than 400 characters) | Input stops at 400 characters, no crash | ☐ |
| K7 | `abcxyz` | Red "Unknown command" message, new prompt | ☐ |
| K8 | `help` | Groups of commands with headings | ☐ |
| K9 | `about`, `version` | Name, version 2.0.0, description | ☐ |
| K10 | `echo hello world` | `hello world` | ☐ |
| K11 | `history` | Numbered list of recent commands (max 100) | ☐ |
| K12 | `clear` | Text area cleared, status bar stays | ☐ |

## System information

| # | Input | Expected result | Result |
|---|---|---|---|
| S1 | `info` | Architecture, boot method, display, kernel image, RAM, heap, tasks, interrupts, boot time | ☐ |
| S2 | `mem` | Memory region table, totals, heap size/allocated/free | ☐ |
| S3 | `time` | Current local date and time | ☐ |
| S4 | `uptime` | Time since boot with hundredths of a second | ☐ |
| S5 | `irq` | Timer count grows about 100 per second; keyboard count grows with key presses | ☐ |

## File system

| # | Input | Expected result | Result |
|---|---|---|---|
| F1 | `ls` | `docs/`, `Documents/`, `Pictures/` and `readme.txt` listed | ☐ |
| F2 | `write notes.txt Hello` then `cat notes.txt` | `Hello` | ☐ |
| F3 | `append notes.txt World` then `cat notes.txt` | Two lines | ☐ |
| F4 | `touch empty.txt` then `ls` | `empty.txt` with 0 bytes | ☐ |
| F5 | `touch empty.txt` again | Error: file already exists | ☐ |
| F6 | `cat missing.txt` | Error: file not found | ☐ |
| F7 | `rm notes.txt` then `ls` | File gone | ☐ |
| F8 | `touch bad*name` | Error: invalid name | ☐ |
| F9 | `write notes.txt` (no text) | Usage message | ☐ |
| F10 | `reboot` then `ls` | The files are still there (loaded from the data disk) | ☐ |

## Tasks

| # | Input | Expected result | Result |
|---|---|---|---|
| T1 | `ps` | kernel (0), shell (1), clock, cursor | ☐ |
| T2 | `spawn primes`, then `ps` twice | Prime count increases; shell stays responsive | ☐ |
| T3 | `kill <pid of primes>` | Task stopped, gone from `ps` | ☐ |
| T4 | `kill <pid of clock>` | Status bar stops updating | ☐ |
| T5 | `spawn clock` | Status bar updates again | ☐ |
| T6 | `kill 0`, `kill 99`, `kill abc` | Error messages, no crash | ☐ |
| T7 | `spawn xyz` | Error: unknown task | ☐ |

## Interrupts and exceptions

| # | Input | Expected result | Result |
|---|---|---|---|
| I1 | `trap` | Breakpoint handled, kernel continues, count increases | ☐ |
| I2 | `crash` (without `yes`) | Warning only, nothing happens | ☐ |
| I3 | `crash yes` | Red KERNEL PANIC screen with PAGE FAULT and address | ☐ |
| I4 | `crash stack` | KERNEL PANIC screen with DOUBLE FAULT (VM does not reset) | ☐ |

## Security demo

| # | Input | Expected result | Result |
|---|---|---|---|
| X1 | `integrity` | MATCH | ☐ |
| X2 | Compare "Hash at boot" with PowerShell "Known-good kernel hash" | Same value | ☐ |
| X3 | `integrity simulate` | MISMATCH, completely different hash | ☐ |

## Power

| # | Input | Expected result | Result |
|---|---|---|---|
| P1 | `reboot` | BootScope boots again | ☐ |
| P2 | `shutdown` | QEMU window closes | ☐ |

## Known issues found during testing

| Issue | Status |
|---|---|
| Boot animation was very slow with a busy-wait pause | Fixed in v0.4: pause uses timer ticks |
| Backspace could not move back across a wrapped line | Fixed in v2.0 |

## Features since v0.5

| # | Test | Expected result | Result |
|---|---|---|---|
| V1 | `vm` | CR3, frame counts and translations for kernel code, stack, heap; null page not mapped | ☐ |
| V2 | `vm demo` | Page mapped, text written and read back, page unmapped | ☐ |
| P1 | `thread start hog`, then type commands | Shell still responds; `threads` shows hog using CPU | ☐ |
| P2 | `run hello`, `run count` | Greeting; tick 1..5 half a second apart; exit codes shown | ☐ |
| P3 | `run evil`, `run priv` | Each killed with a page fault / general protection fault; kernel keeps running | ☐ |
| P4 | `run spin`, `thread kill <id>` | Process stops; its frames are freed (`vm` frame count) | ☐ |
| D1 | `mkdir a`, `cd a`, `write f.txt hi`, `cd ..`, `tree` | Folder and file shown; prompt shows `/a` while inside | ☐ |
| D2 | `reboot`, then `cat a/f.txt` | File still there (data disk) | ☐ |
| G1 | Start BootScope | Splash screen, then the desktop with Learn and Activity | ☐ |
| G2 | Drag a title bar; double-click it; drag it to an edge; click x; click dock icons | Window moves; maximizes; snaps; closes; apps open | ☐ |
| G3 | Paint: pick a colour and draw | Lines follow the mouse | ☐ |
| G4 | F12, then `desktop` | Text shell and back | ☐ |
| G5 | Learn, Protection, Run 'evil' | Red message "Blocked by the kernel"; everything keeps working | ☐ |
| G6 | Editor: type, Ctrl+S, Enter, restart from the menu | The file is still in Files | ☐ |
| G7 | Resize the QEMU window | The desktop fills the new size | ☐ |
| N1 | Internet app: type `example.com`, press Enter | The page opens, with a lock in the address bar | ☐ |
| N2 | Internet app: type `expired.badssl.com` | "NOT SAFE": the page is refused | ☐ |
| N3 | `ping 1.1.1.1` in the Terminal | Answers with times, or "no answer" where the network blocks ping | ☐ |
| M1 | Memory app, Programs and pages, "Use too much" | Squares turn orange, then pink (swap); the program says every number was right | ☐ |
| M2 | Memory app, "Ask for 1 GB" and "Fill the stack" | Refused; stopped with a red message | ☐ |
| E1 | Files: right-click a file, Copy; right-click a folder's space, Paste; F2 | Copied; renamed | ☐ |
| E2 | Paint: draw, Ctrl+S, name it, Image, Use as wallpaper | Picture in `/Pictures` and on the desktop | ☐ |
| E3 | Editor: Ctrl+F, replace all, Ctrl+Z | Replaced, and back with one undo | ☐ |
| E4 | Calculator: `sin(30)+2^10` in Science | 1024.5 | ☐ |
| A1 | `ask hello` with `tools/copilot.py --mock` running | Copilot answer printed; prompt returns | ☐ |
| A2 | `ask hello` with no copilot running | After 90 s: "No answer. Start the copilot..." | ☐ |

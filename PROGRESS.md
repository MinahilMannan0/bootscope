# BootScope - Progress

## Completed milestones

| Version | Milestone | Main OS concepts |
|---|---|---|
| 0.1 | First boot: kernel colours the screen | Bare-metal target, `no_std`, bootloader handoff |
| 0.1 | Framebuffer console, banner, boot messages | Direct hardware memory access, font rendering |
| 0.1 | PS/2 keyboard input (polling) | I/O ports, scancodes |
| 0.1 | Shell: `help`, `about`, `version`, `echo`, `clear`, `history` | Input buffer, parsing, command dispatch |
| 0.2 | `reboot`, `shutdown`, `info`, `mem`, `time`, `uptime`, `integrity` | Memory map, CMOS clock, power control, integrity measurement |
| 0.3 | Heap allocator | Dynamic memory allocation |
| 0.3 | RAM file system | Files, names, create/read/write/delete |
| 0.3 | Cooperative scheduler (`ps`, `spawn`, `kill`) | Tasks, round-robin scheduling |
| 0.3 | Status bar, larger font, boot progress, headings, cursor | User interface |
| 0.4 | Interrupts: IDT, PIC, PIT timer, keyboard IRQ | Interrupt handling, hardware timer, idle `hlt` |
| 0.4 | Exception handlers and panic screen (`trap`, `crash yes`) | CPU exceptions, fault reporting |
| 0.5 | Serial port (COM1) boot log and panic report | UART, host/guest communication |
| 0.5 | GDT + TSS with a separate double-fault stack (`crash stack`) | Segmentation, Interrupt Stack Table |
| 0.5 | Command history recall with Up/Down arrow keys | Extended (0xE0) scancodes, line editing |
| 0.5 | Pinned toolchain and automatic QEMU boot test in GitHub Actions | Reproducible builds, CI |
| 0.5 | Frame allocator, page-table mapper, `vm` command | Virtual memory, 4-level paging, TLB |
| 0.5 | Preemptive threads switched by the timer (`threads`, `thread`) | Context switch, time slices, scheduling states |
| 0.5 | Ring-3 processes with own page tables, `int 0x80` system calls (`run`, `progs`) | User mode, protection, system calls |
| 0.5 | ATA PIO disk driver, folders, BSFS on-disk format (`mkdir`, `cd`, `tree`, `disk`) | Block devices, persistence, path resolution |
| 0.5 | PS/2 mouse and a windowed desktop (`desktop`) | Device drivers, double buffering, window management |
| 0.5 | Host link over COM1, AI copilot (`ask`), browser dashboard | Host/guest protocols, tool-using AI agents |
| 0.5 | Automated feature tests in CI (`tools/test_features.py`) | Testing an OS from the outside |
| 1.0 | PCI bus, virtio graphics card with hardware pointer, virtio tablet | Device drivers, DMA, shared queues, interrupts |
| 1.0 | New desktop: damage tracking, window pictures, dock, launcher, themes, live resizing | Compositing, performance measurement |
| 1.0 | Ten apps, including Activity (live view of the scheduler and system calls) and Learn | Making the kernel visible |
| 1.0 | The desktop has priority in the scheduler; idle time is measured | Priorities, responsiveness |
| 2.0 | Memory on demand, page replacement (clock algorithm) and swap; the Memory app | Demand paging, page faults, swapping |
| 2.0 | Network card driver, TCP/IP, DHCP, DNS, HTTP and HTTPS, a web browser | Networking, protocols, certificates |
| 2.0 | Files that survive a power failure (copy-on-write saves); trash, copy, move, search | File system consistency |
| 2.0 | Menus, clipboard, undo and many new options in every app; saved settings | User interface |

Mid-lab requirements (all met): builds, boots in QEMU, startup screen, console output, keyboard input,
shell prompt, at least four commands, OS concepts explained, modular source code, setup and testing docs.

## Known limitations

- **One CPU core:** no SMP. Locks are spin locks, kept deadlock-free by never allocating inside the
  scheduler and touching shared tables only with interrupts off (see thread.rs).
- **User programs are built in:** nine small assembly programs embedded in the kernel; there is no
  program loader for ELF files on disk yet.
- **File system format is our own (BSFS)**; it is not FAT and has limits (2,000 entries, 8 MiB per
  file, 48 MiB in total). All files are also kept in RAM.
- **The browser shows text, pictures, tables and forms.** It has no JavaScript and does not follow the
  page's own layout rules (CSS), so web apps do not work and pages look simpler than in Chrome.
- **Encryption uses `rustls-rustcrypto`,** which its authors still call an alpha version. Good for
  learning; do not type real passwords into the BootScope browser.
- **Swap is only for the memory that programs reserve,** not for the kernel or program code.
- **Desktop apps are part of the kernel** and run on one thread; only the demo programs run in user mode.
- **Shutdown is QEMU-specific:** real hardware would need an ACPI driver.
- **Keyboard:** US layout only.
- **Integrity check is educational:** FNV-1a is not cryptographic and the check runs inside the kernel
  it is checking; real systems use Secure Boot with signatures verified by firmware.
- **Clock:** CMOS year is assumed to be 20xx.

## Possible future work

1. An ELF loader so user programs can be compiled separately and stored on disk.
2. More system calls (open/read/write files, spawn, wait) and a user-space shell.
3. `fork` with copy-on-write pages, and memory shared between programs.
4. A FAT32 driver for interoperability with other systems.
5. Sound, and a simple form of CSS in the browser.
6. SMP: start the other CPU cores with the APIC.

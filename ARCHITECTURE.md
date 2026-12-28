# BootScope - Architecture

## 1. Boot flow

```mermaid
flowchart LR
    A[QEMU firmware<br/>SeaBIOS] --> B[bootloader crate<br/>BIOS stages]
    B --> C[kernel_main<br/>BootScope]
    C --> D[Console +<br/>status bar]
    D --> E[Interrupts<br/>IDT, PIC, PIT]
    E --> F[Clock, memory map,<br/>heap, integrity]
    F --> G[Paging, user mode,<br/>disk + file system]
    G --> H[Threads, keyboard,<br/>pointer, shell]
    H --> I[Desktop]
```

| Stage | Whose code | What happens |
|---|---|---|
| Firmware | QEMU (SeaBIOS) | Starts the virtual PC and loads the first sector of the disk image |
| Bootloader | `bootloader` crate | Switches the CPU to 64-bit long mode, sets up page tables and the framebuffer, maps all physical memory (requested in `BOOTLOADER_CONFIG`), loads the kernel ELF and jumps to it with a `BootInfo` structure |
| Kernel | **BootScope** | Everything from `kernel_main` onwards |

BootScope does **not** implement firmware or bootloader functionality; it starts at `kernel_main`.

### Kernel boot steps (as printed by v2.0, with a data disk)

1. Bootloader handoff successful
2. Console initialized (framebuffer size)
3. Interrupts enabled (GDT/TSS and IDT loaded, PIC remapped, timer at 100 Hz)
4. Real-time clock read
5. Memory map received
6. Heap allocator ready
7. Paging ready (frame allocator and page-table mapper)
8. User mode ready (ring 3, `int 0x80`)
9. Kernel image measured (educational integrity demo)
10. Data disk found
11. File system loaded from disk (or the empty disk formatted)
12. Memory on demand ready, with swap space on the disk
13. Cooperative scheduler started
14. Preemptive threads ready
15. Keyboard and PS/2 mouse ready
16. Pointer ready (virtio-tablet)
17. Network card ready
18. Command shell ready, then the desktop starts

Each `[ OK ]` line is printed only after its step has actually succeeded. If the heap cannot be
created, a `[FAIL]` line is shown and the CPU is halted.

## 2. Components

This diagram shows the core that text mode uses. Section 8 describes paging, threads, user mode,
the disk, the graphics card and the desktop.

```mermaid
flowchart TB
    subgraph Hardware [Emulated hardware]
        KBD[PS/2 keyboard]
        PIT[PIT timer]
        RTC[CMOS clock]
        FB[Framebuffer]
        RAM[Physical RAM]
    end
    subgraph Kernel [BootScope kernel]
        INT[interrupts.rs<br/>IDT, PIC, handlers]
        KEY[keyboard.rs]
        SH[shell.rs]
        TASK[task.rs<br/>scheduler]
        CON[console.rs<br/>statusbar.rs]
        ALLOC[allocator.rs]
        FS[fs.rs]
        RTCM[rtc.rs]
        PORT[port.rs]
    end
    KBD -- IRQ 1 --> INT
    PIT -- IRQ 0 --> INT
    INT -- scancode queue --> KEY --> SH
    SH --> FS --> ALLOC --> RAM
    SH --> TASK
    TASK --> CON --> FB
    SH --> CON
    RTCM --> PORT --> RTC
```

| Module | Responsibility |
|---|---|
| `main.rs` | Bootloader config, boot sequence, main loop, panic handler |
| `console.rs` | Draws text pixel by pixel; colours, scrolling (status bar stays fixed), cursor, headings |
| `statusbar.rs` | Boot progress bar; live status bar |
| `interrupts.rs` | IDT, exception handlers, PIC set-up, PIT at 100 Hz, keyboard handler, scancode ring buffer, tick counter |
| `keyboard.rs` | Scancode set 1 to characters; Shift state |
| `shell.rs` | 400-character command line with editing and Tab completion, history of 100, commands (more in `shell_ext.rs` and `shell_tools.rs`) |
| `allocator.rs` | Heap from the largest usable RAM region (max 256 MiB) using `linked_list_allocator` |
| `fs.rs` | File system with folders (max 2,000 entries, 60-character names, 8 MiB per file), saved to disk by `storage.rs` |
| `task.rs` | `Task` trait, round-robin `Scheduler`, `clock`, `cursor` and `primes` tasks |
| `sysinfo.rs` | Values collected at boot (memory map, kernel address/size, display, boot time) |
| `rtc.rs` | Reads date/time from CMOS ports `0x70`/`0x71` (BCD and 12/24-hour aware) |
| `integrity.rs` | FNV-1a hash of the kernel's code and constants (educational); `elf.rs` finds those bytes in the kernel file |
| `power.rs` | Reboot via keyboard controller (`0xFE` to port `0x64`); QEMU power-off (`0x2000` to port `0x604`) |
| `port.rs` | Wraps the `in` / `out` instructions; the only place raw port I/O lives |
| `panic_screen.rs` | Shows panic message and location on screen, then halts |

## 3. Interrupt handling

| Vector | Source | Handler |
|---|---|---|
| 3 | Breakpoint (`int3`) | Counts it and returns (`trap` command) |
| 8 | Double fault | Panic screen |
| 13 | General protection fault | In the kernel: panic screen. In a user program: only that program is stopped |
| 14 | Page fault | In a user program: the pager brings the page if the program has a right to it, otherwise only that program is stopped. In the kernel: panic screen with faulting address (`crash yes` command) |
| 32 | IRQ 0, PIT timer, 100 Hz | Increments the tick counter and switches threads |
| 33 | IRQ 1, keyboard | Reads scancode from port `0x60`, pushes it into the ring buffer |
| 37, 41, 42, 43 | PCI devices (virtio pointer and network card) | Notes that a device has news |
| 44 | IRQ 12, PS/2 mouse | Collects 3-byte packets |
| 128 (`0x80`) | System call from a user program | Does what the program asked, or refuses |
| 129 (`0x81`) | A thread gives up its turn | Switches threads |

The 8259 PIC is remapped so that IRQ 0-15 use vectors 32-47, because vectors 0-31 are reserved for
CPU exceptions. Only the lines in use are unmasked. Every hardware handler sends an
"end of interrupt" to the PIC.

The keyboard queue is a single-producer / single-consumer ring buffer using atomics, so the interrupt
handler never waits for a lock.

## 4. Main loop (text mode)

The desktop has its own loop in `desktop/mod.rs`: handle input, redraw what changed, sleep.

```
loop {
    for each scancode in the queue:
        key = keyboard.handle_scancode(scancode)
        if key: shell.handle_key(key)          // may run a command
    scheduler.run_once()                       // every task gets one step
    if no task needs the CPU:
        sleep until the next interrupt (sti; hlt)
}
```

Sleeping with `hlt` means the CPU is idle when nothing happens; it wakes on the next timer tick
(every 10 ms) or key press. `sti; hlt` is executed as one step so a key press cannot be missed.

## 5. Memory

- The bootloader's **memory map** lists physical regions as Usable, Bootloader (kernel, page tables,
  boot info) or Reserved (firmware). `mem` prints it.
- All physical memory is mapped at a virtual offset chosen by the bootloader.
- The **heap** takes up to 256 MiB of the largest usable region. `mem`, `info` and the status bar show
  real allocated/free values from the allocator.
- Memory outside the heap is handed out in 4 KiB frames by `memory.rs` (see section 8).

## 6. Design decisions

| Decision | Reason |
|---|---|
| `bootloader` crate instead of own bootloader | Maintained, works with current nightly Rust; writing a bootloader is outside course scope |
| BIOS image | Simplest set-up in QEMU on Windows (no UEFI firmware files needed) |
| Framebuffer + bitmap font instead of VGA text mode | The bootloader provides a framebuffer; VGA text mode is not available in this set-up |
| Two schedulers | `task.rs` (cooperative, v0.3) and `thread.rs` (preemptive, v0.5) show both kinds side by side |
| Files kept in RAM and saved to disk after each change | Simple and fast to read; the disk copy survives a restart |
| Fixed limits (400-char input, 2,000 files, 64-entry key queue) | Prevent overflow; behaviour is predictable |
| `unsafe` only in small, commented functions | Port I/O, raw memory reads, heap init, `hlt`; everything else is safe Rust |

## 7. Safety and `unsafe`

`unsafe` is needed where Rust cannot check the hardware: port I/O, the GDT and interrupt set-up, heap
initialization, page tables, switching threads, starting user programs, memory shared with the virtio
devices, reading the kernel image, the panic screen, and the deliberate fault in `crash yes`. Most have a `SAFETY:` comment explaining why it is
acceptable.

## 8. Subsystems added since v0.5

### Paging (memory.rs)
The bootloader maps all physical memory at a fixed offset, so every page table is reachable by
adding that offset to its physical address. `Frames` hands out free 4 KiB frames from the memory
map (skipping the first 1 MiB and the heap) and reuses freed ones. `OffsetPageTable` creates and
removes mappings. `vm` prints the four table indexes of an address and what it maps to.

### Context switch (thread.rs)
The timer vector points at a naked function, not an `x86-interrupt` handler:

1. The CPU pushes SS, RSP, RFLAGS, CS, RIP.
2. The entry pushes the 15 general registers, so the stack now holds a complete `Context`.
3. It calls `schedule(rsp)`, which stores `rsp` in the current thread, picks the next thread
   (the desktop first, the others round-robin; sleepers wake when their tick arrives) and returns that thread's saved `rsp`.
4. The entry loads it, pops the 15 registers and `iretq`s into the other thread.

A new thread gets a hand-made `Context` at the top of its own 64 KiB stack, so its first
"return" lands in `thread_trampoline`. `int 0x81` uses the same path for sleep, exit and yield.

### User mode (process.rs, gdt.rs)
A process gets a new level-4 table: a copy of the kernel's entries (supervisor-only) plus one free
L4 slot holding its code (user, read/execute) and stack (user, read/write, no-execute). Its thread's
`Context` has ring-3 code and stack selectors, so `iretq` drops to ring 3. When it is switched in,
the scheduler loads its CR3 and sets TSS.RSP0 to its kernel stack. `int 0x80` (DPL 3) enters the
kernel through the same save-everything path. A page fault or GP fault with a ring-3 code segment
kills only that process; its frames and page tables are freed by `reap` from the shell thread.

### Storage (ata.rs, fs.rs, storage.rs)
`cargo run` attaches `target/bootscope-disk.img` as the primary-bus slave. The ATA driver uses PIO
(28-bit LBA, polling). The file system keeps entries by full path; after every change it is saved
to disk in the BSFS format, version 2:

- Sectors 0 and 1 are two copies of a "start here" block with a number that goes up. The higher valid one counts.
- A save writes changed files and a new table into *free* sectors, and only then the older of the two blocks.
  If the power fails before that last sector, the complete old state is still there (`test_features.py` checks this).
- Checksums find damage. Disks of BootScope 1.0 are still read and are converted at the first save.
- The last 8 MiB of the disk are the swap area.

### Memory on demand and swap (pager.rs)
System call 5 (`reserve`) only notes that a range of addresses belongs to the program. The first touch of a
page causes a page fault; the kernel maps a zeroed frame and the instruction runs again. All programs
together may keep a limited number of pages in RAM (2 MiB, adjustable in the Memory app). Above that, the
clock algorithm looks for a page whose ACCESSED bit stayed clear, writes it to a swap slot and stores the
slot number in the page-table entry (with PRESENT off). The next touch brings it back. Each step runs with
interrupts off; if the disk is in the middle of a save, the program sleeps and tries again.

### Internet (virtio/net.rs, net/)
The driver exchanges Ethernet frames with QEMU's `virtio-net` card through two virtqueues. A kernel thread
runs the protocols (`smoltcp`: ARP, IPv4, ICMP, UDP, TCP, DHCP, DNS). Three "web" threads take jobs from a
queue (`net::start`), so the desktop never waits for a server. `http.rs` speaks HTTP/1.1 (redirects, gzip,
chunks) and wraps it in TLS (`rustls`) for `https:`. Certificates are checked against the Mozilla root list,
the site's name and the clock; a wrong one gives "NOT SAFE". Random numbers come from `virtio-rng`.

### Browser (html.rs, desktop/page.rs, desktop/apps/internet.rs)
`html.rs` turns HTML into a tree and tolerates broken pages. `page.rs` lays the tree out into lines, tables,
pictures and form fields and draws them. There is no JavaScript, and CSS is ignored.

### Graphics card (virtio/, pci.rs, display.rs)
QEMU's `virtio-gpu` is found on the PCI bus. Requests go through a queue in RAM (a "virtqueue"):
the kernel writes a message, rings a doorbell register and carries on without waiting. The desktop
draws into normal memory; the card is told which rectangle changed (`TRANSFER_TO_HOST_2D`, then
`RESOURCE_FLUSH`). The pointer is a separate 64 x 64 picture that the card moves itself.
`virtio-tablet` reports exact positions by interrupt, so the pointer never drifts and the mouse can
leave the window. Without these devices `display.rs` uses the VESA framebuffer and the PS/2 mouse.
A panic resets the card, which brings the plain framebuffer back for the panic screen.

### Desktop (desktop/, gfx.rs, theme.rs, wallpaper.rs)
Each window keeps a finished picture of itself, redrawn only when its content changes. The desktop
collects *damage* (changed rectangles) and paints only those, back to front: wallpaper, windows with
shadows, top bar, dock, launcher, messages. Areas hidden behind a window are cut out first (`split`). When nothing
changes, the CPU sleeps in `hlt`. `gfx.rs` draws anti-aliased shapes and text; fonts and icons are
turned into pixels beforehand by `tools/assets/build_assets.py`. Apps implement the `App` trait.
Menus and dialogs are in `overlay.rs`, the shared clipboard in `clipboard.rs`, saved settings in `prefs.rs`.
The Terminal gives the shell a `Console` that stores letters in a grid (`terminal.rs`).

Measured in QEMU without hardware acceleration, 1280 x 720: v0.5 needed 144 ms for every frame.
v1.0 and v2.0 need 3 to 6 ms to move a window and about 10 ms to repaint the whole screen. `tools/test_features.py` measures this on every push.
Moving the pointer needs no drawing at all.

### Activity (activity.rs)
The kernel records important events in a fixed ring buffer (usable from interrupt handlers) and
which thread had the CPU at each tick. The Activity app shows both.

### Priority (thread.rs)
After any other thread's turn the desktop goes next, and it gives the CPU back at once when it has
nothing to do. The remaining threads share their turns round-robin. So the desktop stays quick
however many threads are busy.

### Host link (serial.rs, hostlink.rs) and the tools
Everything printed on the console is mirrored to COM1. The host sends lines starting with `@`:
`@mouse x y b` and `@wheel n` (pointer for the dashboard), `@open app`, `@bench` (frame time), `@run cmd` (the copilot runs a shell command and
gets its output, ended by `@run-done`), `@answer`/`@answer-end` (the reply to `ask`). The Python
tools in `tools/` drive QEMU through its monitor socket (keys, screenshots) and this serial link.

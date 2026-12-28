//! User mode: processes, their own address spaces, and system calls.
//!
//! The CPU has privilege levels ("rings"). The kernel runs in ring 0 and may
//! do anything. User programs run in ring 3, where the CPU refuses privileged
//! instructions (like `cli` or `hlt`) and refuses to touch pages that are not
//! marked USER in the page tables. A misbehaving program is therefore stopped
//! by the hardware, and the kernel kills just that program.
//!
//! A process here is:
//! * its own level-4 page table: a copy of the kernel's top-level entries
//!   (supervisor-only) plus ONE extra entry with the program's code and stack,
//! * a preemptive thread (thread.rs) whose saved state points at ring-3 code.
//!
//! Programs ask the kernel for services with SYSTEM CALLS: they put a number
//! in RAX, arguments in RDI/RSI, and execute `int 0x80`.
//!
//! | RAX | call      | arguments                  | returns            |
//! |-----|-----------|----------------------------|--------------------|
//! | 0   | exit      | RDI = exit code            | never              |
//! | 1   | write     | RDI = text ptr, RSI = len  | bytes written      |
//! | 2   | sleep     | RDI = timer ticks (10 ms)  | 0                  |
//! | 3   | getpid    | -                          | process id         |
//! | 4   | uptime    | -                          | ticks since boot   |
//! | 5   | reserve   | RDI = bytes                | address, or -1     |
//!
//! Memory from `reserve` is filled in on demand (see pager.rs).

use crate::activity::{log, Kind};
use crate::memory;
use crate::pager;
use crate::thread::{self, Context};
use core::arch::naked_asm;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;
use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::structures::paging::{
    FrameAllocator, FrameDeallocator, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags, PhysFrame,
};
use x86_64::{PhysAddr, VirtAddr};

pub const SYSCALL_VECTOR: u8 = 0x80;
const CODE_OFFSET: u64 = 0x40_0000; // program code, relative to the process base
const STACK_TOP_OFFSET: u64 = 0x80_0000; // stack grows down from here
const STACK_PAGES: u64 = 4;

static KERNEL_CR3: AtomicU64 = AtomicU64::new(0);
/// L4 index used for user space (the first index the kernel does not use).
static USER_L4_INDEX: AtomicU64 = AtomicU64::new(0);
/// A value the `evil` program tries to read from kernel memory.
static KERNEL_SECRET: u64 = 0x5EC2E7;

pub fn kernel_cr3() -> u64 {
    KERNEL_CR3.load(Ordering::Relaxed)
}

/// # Safety
/// `cr3` must be a level-4 table that maps the kernel.
pub unsafe fn load_cr3(cr3: u64) {
    Cr3::write(PhysFrame::containing_address(PhysAddr::new(cr3)), Cr3Flags::empty());
}

/// Remember the kernel's page table and pick a free L4 slot for user space.
pub fn init() -> Option<u64> {
    let (frame, _) = Cr3::read();
    KERNEL_CR3.store(frame.start_address().as_u64(), Ordering::Relaxed);
    let index = memory::with(|m| {
        let l4 = m.mapper.level_4_table();
        (1..256).find(|&i| l4[i].is_unused())
    })?;
    USER_L4_INDEX.store(index as u64, Ordering::Relaxed);
    Some(index as u64)
}

fn user_base() -> u64 {
    USER_L4_INDEX.load(Ordering::Relaxed) << 39
}

// ---------------------------------------------------------------------------
// Programs (hand-written x86-64 assembly, position-independent)
// ---------------------------------------------------------------------------

core::arch::global_asm!(
    ".section .rodata.userprogs, \"a\"",

    // hello: print a greeting with its pid, exit 0
    ".global prog_hello", ".global prog_hello_end",
    "prog_hello:",
    "  mov eax, 1",
    "  lea rdi, [rip + hello_msg]",
    "  lea rsi, [rip + hello_msg_end]",
    "  sub rsi, rdi", // length
    "  int 0x80",
    "  xor eax, eax",
    "  xor edi, edi",
    "  int 0x80",
    "hello_msg: .ascii \"Hello from ring 3! I am a user program in my own address space.\\n\"",
    "hello_msg_end:",
    "prog_hello_end:",

    // count: print 'tick 1'..'tick 5', sleeping half a second between
    ".global prog_count", ".global prog_count_end",
    "prog_count:",
    "  mov r12d, 1",
    "count_loop:",
    "  sub rsp, 16",
    "  mov dword ptr [rsp], 0x6b636974", // "tick"
    "  mov byte ptr [rsp + 4], 0x20",
    "  lea eax, [r12 + 0x30]",
    "  mov byte ptr [rsp + 5], al",
    "  mov byte ptr [rsp + 6], 0x0a",
    "  mov eax, 1",
    "  mov rdi, rsp",
    "  mov esi, 7",
    "  int 0x80",
    "  add rsp, 16",
    "  mov eax, 2",
    "  mov edi, 50",
    "  int 0x80",
    "  inc r12d",
    "  cmp r12d, 6",
    "  jne count_loop",
    "  xor eax, eax",
    "  mov edi, 5",
    "  int 0x80",
    "prog_count_end:",

    // spin: loop forever in ring 3 (preempted by the timer; stop with kill)
    ".global prog_spin", ".global prog_spin_end",
    "prog_spin:",
    "  jmp prog_spin",
    "prog_spin_end:",

    // evil: try to read kernel memory (address passed in RDI)
    ".global prog_evil", ".global prog_evil_end",
    "prog_evil:",
    "  mov rax, [rdi]",
    "  xor eax, eax",
    "  int 0x80",
    "prog_evil_end:",

    // priv: try a privileged instruction
    ".global prog_priv", ".global prog_priv_end",
    "prog_priv:",
    "  cli",
    "  hlt",
    "prog_priv_end:",
    // grow: ask for 2 MB, then use one page after the other, slowly
    ".global prog_grow", ".global prog_grow_end",
    "prog_grow:",
    "  mov eax, 5",
    "  mov edi, 0x200000",
    "  int 0x80",
    "  mov r12, rax",             // the address we got
    "  lea rdi, [rip + grow_msg]",
    "  lea rsi, [rip + grow_msg_end]",
    "  sub rsi, rdi",
    "  mov eax, 1",
    "  int 0x80",
    "  mov r13d, 512",            // pages
    "grow_loop:",
    "  mov qword ptr [r12], r13", // first touch: page fault, the kernel helps
    "  add r12, 4096",
    "  mov eax, 2",
    "  mov edi, 2",
    "  int 0x80",
    "  dec r13d",
    "  jnz grow_loop",
    "  mov eax, 2",
    "  mov edi, 300",
    "  int 0x80",
    "  xor eax, eax",
    "  xor edi, edi",
    "  int 0x80",
    "grow_msg: .ascii \"I asked for 2 MB and got it at once, but I use nothing yet. Watch my pages appear.\\n\"",
    "grow_msg_end:",
    "prog_grow_end:",

    // hungry: fill 4 MB (more than its share of RAM), then check every number
    ".global prog_hungry", ".global prog_hungry_end",
    "prog_hungry:",
    "  mov eax, 5",
    "  mov edi, 0x400000",
    "  int 0x80",
    "  cmp rax, -1",
    "  je hungry_bad",
    "  mov r12, rax",
    "  mov r14d, 3",              // three rounds
    "hungry_round:",
    "  xor r13d, r13d",
    "hungry_fill:",
    "  mov rax, r13",
    "  imul rax, rax, 7919",
    "  add rax, r14",
    "  mov rbx, r13",
    "  shl rbx, 12",
    "  mov [r12 + rbx], rax",
    "  mov [r12 + rbx + 4088], rax",
    "  inc r13d",
    "  test r13d, 7",
    "  jnz hungry_next",
    "  mov eax, 2",
    "  mov edi, 1",
    "  int 0x80",
    "hungry_next:",
    "  cmp r13d, 1024",
    "  jne hungry_fill",
    "  xor r13d, r13d",
    "hungry_check:",
    "  mov rax, r13",
    "  imul rax, rax, 7919",
    "  add rax, r14",
    "  mov rbx, r13",
    "  shl rbx, 12",
    "  cmp [r12 + rbx], rax",
    "  jne hungry_bad",
    "  cmp [r12 + rbx + 4088], rax",
    "  jne hungry_bad",
    "  inc r13d",
    "  cmp r13d, 1024",
    "  jne hungry_check",
    "  dec r14d",
    "  jnz hungry_round",
    "  lea rdi, [rip + hungry_msg]",
    "  lea rsi, [rip + hungry_msg_end]",
    "  sub rsi, rdi",
    "  mov eax, 1",
    "  int 0x80",
    "  xor eax, eax",
    "  xor edi, edi",
    "  int 0x80",
    "hungry_bad:",
    "  xor eax, eax",
    "  mov edi, 1",
    "  int 0x80",
    "hungry_msg: .ascii \"I filled 4 MB three times and read it back. Every number was right, although part of it was on the disk.\\n\"",
    "hungry_msg_end:",
    "prog_hungry_end:",

    // greedy: ask for 1 GB; the kernel says no and the program lives with it
    ".global prog_greedy", ".global prog_greedy_end",
    "prog_greedy:",
    "  mov eax, 5",
    "  mov edi, 0x40000000",
    "  int 0x80",
    "  cmp rax, -1",
    "  jne greedy_end",
    "  lea rdi, [rip + greedy_msg]",
    "  lea rsi, [rip + greedy_msg_end]",
    "  sub rsi, rdi",
    "  mov eax, 1",
    "  int 0x80",
    "greedy_end:",
    "  xor eax, eax",
    "  xor edi, edi",
    "  int 0x80",
    "greedy_msg: .ascii \"I asked for 1 GB. The kernel said no, so I stop.\\n\"",
    "greedy_msg_end:",
    "prog_greedy_end:",

    // overflow: a function that calls itself for ever, until the stack is full
    ".global prog_overflow", ".global prog_overflow_end",
    "prog_overflow:",
    "  call prog_overflow",
    "prog_overflow_end:",
    ".text",
);

unsafe extern "C" {
    static prog_hello: u8; static prog_hello_end: u8;
    static prog_count: u8; static prog_count_end: u8;
    static prog_spin: u8; static prog_spin_end: u8;
    static prog_evil: u8; static prog_evil_end: u8;
    static prog_priv: u8; static prog_priv_end: u8;
    static prog_grow: u8; static prog_grow_end: u8;
    static prog_hungry: u8; static prog_hungry_end: u8;
    static prog_greedy: u8; static prog_greedy_end: u8;
    static prog_overflow: u8; static prog_overflow_end: u8;
}

pub struct Program {
    pub name: &'static str,
    pub about: &'static str,
    code: fn() -> &'static [u8],
}

macro_rules! code {
    ($start:ident, $end:ident) => {
        || {
            // SAFETY: start/end labels delimit the program bytes in .rodata.
            unsafe {
                let start = &raw const $start;
                let end = &raw const $end;
                core::slice::from_raw_parts(start, end as usize - start as usize)
            }
        }
    };
}

pub const PROGRAMS: &[Program] = &[
    Program { name: "hello", about: "prints a greeting with a system call", code: code!(prog_hello, prog_hello_end) },
    Program { name: "count", about: "prints tick 1..5, sleeping between (sleep syscall)", code: code!(prog_count, prog_count_end) },
    Program { name: "spin", about: "endless loop in ring 3; preempted, stop with 'thread kill'", code: code!(prog_spin, prog_spin_end) },
    Program { name: "evil", about: "tries to read kernel memory -> killed by the MMU", code: code!(prog_evil, prog_evil_end) },
    Program { name: "priv", about: "tries the privileged 'cli' instruction -> killed", code: code!(prog_priv, prog_priv_end) },
    Program { name: "grow", about: "asks for 2 MB, then touches one page after the other", code: code!(prog_grow, prog_grow_end) },
    Program { name: "hungry", about: "uses more memory than fits in its share of RAM (swap)", code: code!(prog_hungry, prog_hungry_end) },
    Program { name: "greedy", about: "asks for 1 GB and is refused", code: code!(prog_greedy, prog_greedy_end) },
    Program { name: "overflow", about: "calls itself for ever until its stack is full -> killed", code: code!(prog_overflow, prog_overflow_end) },
];

// ---------------------------------------------------------------------------
// Creating and destroying processes
// ---------------------------------------------------------------------------

/// Start a program as a new user process. Returns its id.
pub fn spawn(program: &'static Program) -> Result<u32, &'static str> {
    let code = (program.code)();
    let base = user_base();
    if base == 0 {
        return Err("user mode is not available");
    }
    let cr3 = memory::with(|m| -> Result<u64, &'static str> {
        // 1. A new level-4 table: copy of the kernel's entries.
        let l4_frame = m.frames.allocate_frame().ok_or("out of memory")?;
        let offset = m.phys_offset;
        let l4_ptr = (offset + l4_frame.start_address().as_u64()) as *mut PageTable;
        // SAFETY: fresh frame, reachable through the physical memory map.
        let l4 = unsafe {
            l4_ptr.write(m.mapper.level_4_table().clone());
            &mut *l4_ptr
        };
        // SAFETY: `l4` is a valid table and the physical map offset is correct.
        let mut mapper = unsafe { OffsetPageTable::new(l4, VirtAddr::new(offset)) };

        // 2. Code pages (user, read + execute) and stack pages (user, read + write).
        let user = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        let code_pages = (code.len() as u64).div_ceil(memory::PAGE_SIZE);
        let stack_start = base + STACK_TOP_OFFSET - STACK_PAGES * memory::PAGE_SIZE;
        let areas = [
            (base + CODE_OFFSET, code_pages, user),
            (stack_start, STACK_PAGES, user | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE),
        ];
        let mut copied = 0usize;
        for (start, pages, flags) in areas {
            for i in 0..pages {
                let page = Page::containing_address(VirtAddr::new(start + i * memory::PAGE_SIZE));
                let frame = m.frames.allocate_frame().ok_or("out of memory")?;
                let dst = (offset + frame.start_address().as_u64()) as *mut u8;
                // SAFETY: fresh frame; we zero it and copy the program bytes in.
                unsafe {
                    core::ptr::write_bytes(dst, 0, memory::PAGE_SIZE as usize);
                    if start == base + CODE_OFFSET {
                        let n = (code.len() - copied).min(memory::PAGE_SIZE as usize);
                        core::ptr::copy_nonoverlapping(code.as_ptr().add(copied), dst, n);
                        copied += n;
                    }
                }
                let parents = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;
                // SAFETY: the page is unmapped in this new table; the frame is ours.
                unsafe { mapper.map_to_with_table_flags(page, frame, flags, parents, &mut m.frames) }
                    .map_err(|_| "mapping failed")?
                    .ignore(); // not the active table: no TLB flush needed
            }
        }
        Ok(l4_frame.start_address().as_u64())
    })?;

    // 3. A thread that "returns" into ring 3 at the program's first byte.
    let sel = crate::gdt::selectors();
    let ctx = Context {
        rip: base + CODE_OFFSET,
        cs: sel.user_code.0 as u64,
        rsp: base + STACK_TOP_OFFSET,
        ss: sel.user_data.0 as u64,
        rdi: &raw const KERNEL_SECRET as u64,
        ..Context::default()
    };
    pager::register(cr3, base);
    let id = thread::spawn_with(program.name, ctx, Some(cr3), true).ok_or_else(|| {
        free_address_space(cr3);
        "too many threads"
    })?;
    pager::named(cr3, id);
    Ok(id)
}

/// Free every frame of a process: user pages, their page tables and the L4.
pub fn free_address_space(cr3: u64) {
    pager::forget(cr3);
    let index = USER_L4_INDEX.load(Ordering::Relaxed) as usize;
    memory::with(|m| {
        let offset = m.phys_offset;
        let table = |phys: u64| -> &'static mut PageTable {
            // SAFETY: page-table frames are reachable through the physical map.
            unsafe { &mut *((offset + phys) as *mut PageTable) }
        };
        let l4 = table(cr3);
        let entry = &l4[index];
        if !entry.is_unused() {
            let l3 = table(entry.addr().as_u64());
            for e3 in l3.iter().filter(|e| !e.is_unused()) {
                let l2 = table(e3.addr().as_u64());
                for e2 in l2.iter().filter(|e| !e.is_unused()) {
                    let l1 = table(e2.addr().as_u64());
                    for e1 in l1.iter().filter(|e| !e.is_unused()) {
                        // A page that is on the disk has no frame to give back.
                        if !pager::release_entry(e1) {
                            free(m, e1.addr());
                        }
                    }
                    free(m, e2.addr());
                }
                free(m, e3.addr());
            }
            free(m, entry.addr());
        }
        free(m, PhysAddr::new(cr3));
    });
}

fn free(m: &mut memory::Memory, addr: PhysAddr) {
    // SAFETY: the process is dead; nothing refers to its frames any more.
    unsafe { m.frames.deallocate_frame(PhysFrame::containing_address(addr)) };
}

// ---------------------------------------------------------------------------
// Output: user programs write into a ring buffer, the shell prints it.
// (A fixed buffer, because system calls run with interrupts off and must not
// allocate - see the rules in thread.rs.)
// ---------------------------------------------------------------------------

const OUT_SIZE: usize = 4096;
struct Output {
    bytes: [u8; OUT_SIZE],
    len: usize,
}
static OUTPUT: Mutex<Output> = Mutex::new(Output { bytes: [0; OUT_SIZE], len: 0 });

fn push_output(data: &[u8]) {
    let mut out = OUTPUT.lock();
    let n = data.len().min(OUT_SIZE - out.len);
    let len = out.len;
    out.bytes[len..len + n].copy_from_slice(&data[..n]);
    out.len += n;
}

/// Take everything programs have written (called by the shell thread).
pub fn take_output(buf: &mut alloc::vec::Vec<u8>) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut out = OUTPUT.lock();
        let len = out.len;
        buf.extend_from_slice(&out.bytes[..len]);
        out.len = 0;
    });
}

/// Messages about processes killed by a CPU exception: (id, reason, address).
static FAULTS: Mutex<[Option<(u32, &'static str, u64)>; 8]> = Mutex::new([None; 8]);

pub fn take_fault(id: u32) -> Option<(&'static str, u64)> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut faults = FAULTS.lock();
        let slot = faults.iter_mut().find(|f| f.is_some_and(|(i, _, _)| i == id))?;
        slot.take().map(|(_, reason, addr)| (reason, addr))
    })
}

/// Called by exception handlers when ring-3 code faults: kill that process.
pub fn fault(reason: &'static str, addr: u64) -> ! {
    let id = thread::current_id();
    let stack_end = user_base() + STACK_TOP_OFFSET - STACK_PAGES * memory::PAGE_SIZE;
    let reason = if (stack_end - memory::PAGE_SIZE..stack_end).contains(&addr) { "stack overflow: its stack is full" } else { reason };
    log(Kind::Blocked, format_args!("Process {id} {} and was stopped. Nothing else was harmed.",
        if reason.contains("kernel memory") { "tried to read kernel memory" }
        else if reason.contains("privileged") { "used an instruction only the kernel may use" }
        else if reason.starts_with("stack") { "filled its whole stack" }
        else if reason.starts_with("page fault") { "used memory it does not own" }
        else { "could not get more memory" }));
    {
        let mut faults = FAULTS.lock();
        if let Some(slot) = faults.iter_mut().find(|f| f.is_none()) {
            *slot = Some((id, reason, addr));
        }
    }
    thread::exit(-11)
}

// ---------------------------------------------------------------------------
// System calls
// ---------------------------------------------------------------------------

pub static SYSCALLS: AtomicU64 = AtomicU64::new(0);

/// Is [ptr, ptr+len) inside the process's user area?
fn user_range_ok(ptr: u64, len: u64) -> bool {
    let base = user_base();
    let end = base + (1 << 39);
    ptr >= base && len <= 4096 && ptr.checked_add(len).is_some_and(|e| e <= end)
}

extern "C" fn syscall_dispatch(rsp: u64) -> u64 {
    SYSCALLS.fetch_add(1, Ordering::Relaxed);
    // SAFETY: syscall_entry pushed a full Context at rsp.
    let ctx = unsafe { &mut *(rsp as *mut Context) };
    let (number, a1, a2) = (ctx.rax, ctx.rdi, ctx.rsi);
    ctx.rax = match number {
        0 => {
            log(Kind::Syscall, format_args!("Process {} asked to exit (system call 0)", thread::current_id()));
            thread::exit(a1 as i64)
        }
        1 => {
            // The text may lie in memory that must be fetched first.
            let mut p = a1 & !0xFFF;
            while user_range_ok(a1, a2) && p < a1 + a2 {
                let _ = pager::page_in(active_table(), p);
                p += memory::PAGE_SIZE;
            }
            if user_range_ok(a1, a2) && memory::with(|m| {
                // Check every page of the buffer is mapped for the user.
                let mut p = a1 & !0xFFF;
                while p < a1 + a2 {
                    let ok = translate_user(m, p);
                    if !ok { return false; }
                    p += 4096;
                }
                true
            }) {
                // SAFETY: range checked above, and this process's table is active.
                let data = unsafe { core::slice::from_raw_parts(a1 as *const u8, a2 as usize) };
                push_output(data);
                log(Kind::Syscall, format_args!("Process {} asked the kernel to print: \"{}\"", thread::current_id(),
                    core::str::from_utf8(data).unwrap_or("?").trim()));
                a2
            } else {
                u64::MAX // -1: bad pointer
            }
        }
        2 => {
            // Sleeping needs a thread switch; interrupts re-enable on return.
            x86_64::instructions::interrupts::enable();
            thread::sleep(a1.min(10 * crate::interrupts::TIMER_HZ));
            x86_64::instructions::interrupts::disable();
            0
        }
        3 => thread::current_id() as u64,
        4 => crate::interrupts::ticks(),
        5 => pager::reserve(active_table(), a1).unwrap_or(u64::MAX),
        _ => u64::MAX,
    };
    rsp
}

/// The page table that the CPU uses right now.
pub fn active_table() -> u64 {
    Cr3::read().0.start_address().as_u64()
}

fn translate_user(m: &mut memory::Memory, addr: u64) -> bool {
    // The active table is the process's own; read it through the physical map.
    let (frame, _) = Cr3::read();
    let l4 = (m.phys_offset + frame.start_address().as_u64()) as *mut PageTable;
    // SAFETY: CR3 points at a valid table; this mapper is temporary.
    let mapper = unsafe { OffsetPageTable::new(&mut *l4, VirtAddr::new(m.phys_offset)) };
    use x86_64::structures::paging::mapper::{Translate, TranslateResult};
    matches!(mapper.translate(VirtAddr::new(addr)),
        TranslateResult::Mapped { flags, .. } if flags.contains(PageTableFlags::USER_ACCESSIBLE))
}

/// `int 0x80` entry: save registers, dispatch, restore, return to ring 3.
#[unsafe(naked)]
pub extern "C" fn syscall_entry() {
    naked_asm!(
        "push rax", "push rbx", "push rcx", "push rdx", "push rsi", "push rdi", "push rbp",
        "push r8", "push r9", "push r10", "push r11", "push r12", "push r13", "push r14", "push r15",
        "mov rdi, rsp",
        "cld",
        "call {dispatch}",
        "mov rsp, rax",
        "pop r15", "pop r14", "pop r13", "pop r12", "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rbp", "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rbx", "pop rax",
        "iretq",
        dispatch = sym syscall_dispatch,
    );
}

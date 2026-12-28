//! Preemptive multitasking: kernel threads switched by the timer interrupt.
//!
//! The older `task.rs` scheduler is COOPERATIVE: a task runs until it chooses
//! to return. Here the TIMER decides. 100 times per second the timer interrupt
//! fires; its handler saves every register of the running thread on that
//! thread's own stack, picks the next ready thread, switches the
//! stack pointer to that thread's stack, restores its registers and returns
//! into it with `iretq`. No thread has to cooperate - even an endless loop
//! (`thread start hog`) cannot freeze the shell.
//!
//! Thread 0 is the boot thread that runs the shell. User-mode processes
//! (process.rs) are threads too: their saved state simply points at ring-3
//! code, and they may have their own page table (CR3).
//!
//! Rules that keep this deadlock-free on one CPU:
//! * The thread table is a fixed array, so the interrupt handler never allocates.
//! * Code outside interrupts touches the table only with interrupts disabled.
//! * Dead threads' stacks are freed later by `reap`, from the shell thread.

use crate::activity::{log, Kind};
use crate::gdt;
use alloc::boxed::Box;
use alloc::vec;
use core::arch::naked_asm;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;
use x86_64::instructions::interrupts::without_interrupts;

pub const MAX_THREADS: usize = 24;
const STACK_SIZE: usize = 64 * 1024;
/// `int 0x81` = "I have nothing to do, switch now" (used by sleep/exit/yield).
pub const YIELD_VECTOR: u8 = 0x81;

/// Registers saved on a thread's stack, lowest address first. The last five
/// are pushed by the CPU itself when the interrupt arrives.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Context {
    pub r15: u64, pub r14: u64, pub r13: u64, pub r12: u64,
    pub r11: u64, pub r10: u64, pub r9: u64, pub r8: u64,
    pub rbp: u64, pub rdi: u64, pub rsi: u64, pub rdx: u64,
    pub rcx: u64, pub rbx: u64, pub rax: u64,
    pub rip: u64, pub cs: u64, pub rflags: u64, pub rsp: u64, pub ss: u64,
}

#[derive(Clone, Copy, PartialEq)]
pub enum State {
    Ready,
    Sleeping(u64), // until this tick
    Paused,        // by the user, until they press "go on"
    Dead,
}

pub struct Thread {
    pub id: u32,
    pub name: &'static str,
    pub state: State,
    pub user: bool,
    pub system: bool, // part of the kernel, cannot be stopped
    rsp: u64,             // saved stack pointer (points at a Context)
    pub cr3: Option<u64>, // own page table (user processes)
    stack: Option<Box<[u8]>>,
    pub cpu_ticks: u64,   // timer ticks spent running
    pub switches: u64,    // times this thread was switched in
    pub exit_code: Option<i64>,
}

impl Thread {
    pub fn kernel_stack_top(&self) -> u64 {
        self.stack.as_ref().map_or(0, |s| (s.as_ptr() as u64 + s.len() as u64) & !0xF)
    }
}

struct Scheduler {
    threads: [Option<Thread>; MAX_THREADS],
    current: usize,
    last_other: usize, // slot of the last thread that ran, besides thread 0
    next_id: u32,
}

static SCHED: Mutex<Scheduler> = Mutex::new(Scheduler {
    threads: [const { None }; MAX_THREADS],
    current: 0,
    last_other: 0,
    next_id: 1,
});
pub static CONTEXT_SWITCHES: AtomicU64 = AtomicU64::new(0);

/// Register the running boot code as thread 0 ("shell").
pub fn init() {
    without_interrupts(|| {
        SCHED.lock().threads[0] = Some(Thread {
            id: 0, name: "shell", state: State::Ready, user: false, system: true, rsp: 0, cr3: None,
            stack: None, cpu_ticks: 0, switches: 1, exit_code: None,
        });
    });
}

/// Start a kernel thread running `entry`. Returns its id.
pub fn spawn(name: &'static str, entry: fn()) -> Option<u32> {
    let mut ctx = Context::default();
    ctx.rip = thread_trampoline as *const () as u64;
    ctx.rdi = entry as *const () as u64;
    spawn_with(name, ctx, None, false)
}

/// Start a thread that belongs to the kernel itself, like the network. Unlike
/// the demo threads it cannot be stopped, and it says how much stack it needs.
pub fn spawn_system(name: &'static str, entry: fn(), stack: usize) -> Option<u32> {
    let mut ctx = Context::default();
    ctx.rip = thread_trampoline as *const () as u64;
    ctx.rdi = entry as *const () as u64;
    spawn_sized(name, ctx, None, false, stack, true)
}

/// Create a thread from a prepared context. For kernel threads `ctx.rsp` and
/// the segment selectors are filled in here.
pub fn spawn_with(name: &'static str, ctx: Context, cr3: Option<u64>, user: bool) -> Option<u32> {
    spawn_sized(name, ctx, cr3, user, STACK_SIZE, false)
}

fn spawn_sized(name: &'static str, mut ctx: Context, cr3: Option<u64>, user: bool, stack_size: usize, system: bool) -> Option<u32> {
    // Allocate before touching the table (see the rules at the top).
    let mut stack = vec![0u8; stack_size].into_boxed_slice();
    let top = (stack.as_mut_ptr() as u64 + stack_size as u64) & !0xF;
    if !user {
        let (cs, ss) = gdt::kernel_selectors();
        ctx.cs = cs;
        ctx.ss = ss;
        ctx.rsp = top - 8; // like a fresh function call: rsp+8 is 16-byte aligned
    }
    ctx.rflags = 0x202; // interrupts enabled
    let frame = top - core::mem::size_of::<Context>() as u64 - 16;
    // SAFETY: `frame` lies inside the new stack, which nobody else uses yet.
    unsafe { (frame as *mut Context).write(ctx) };

    let mut stack = Some(stack);
    let id = without_interrupts(|| {
        let mut sched = SCHED.lock();
        let slot = sched.threads.iter().position(|t| t.is_none())?;
        let id = sched.next_id;
        sched.next_id += 1;
        sched.threads[slot] = Some(Thread {
            id, name, state: State::Ready, user, system, rsp: frame, cr3, stack: stack.take(),
            cpu_ticks: 0, switches: 0, exit_code: None,
        });
        Some(id)
    });
    drop(stack); // only non-empty if the table was full
    if let Some(id) = id.filter(|_| !system) {
        if user {
            log(Kind::Program, format_args!("Program '{name}' started as process {id}, in its own protected memory"));
        } else {
            log(Kind::Thread, format_args!("Thread {id} '{name}' started; the CPU is now shared with it"));
        }
    }
    id
}

/// First code a new kernel thread runs: call its function, then exit.
extern "C" fn thread_trampoline(entry: u64) -> ! {
    // SAFETY: `spawn` stored a valid `fn()` in rdi.
    let entry: fn() = unsafe { core::mem::transmute(entry as *const ()) };
    entry();
    exit(0)
}

/// End the current thread.
pub fn exit(code: i64) -> ! {
    without_interrupts(|| {
        let mut sched = SCHED.lock();
        let cur = sched.current;
        if let Some(t) = sched.threads[cur].as_mut() {
            t.state = State::Dead;
            t.exit_code = Some(code);
        }
    });
    loop {
        yield_now();
    }
}

/// Give the CPU to the next thread right away.
pub fn yield_now() {
    // SAFETY: vector 0x81 is our yield handler (installed in interrupts.rs).
    unsafe { core::arch::asm!("int 0x81") };
}

/// Sleep for `ticks` timer ticks without using the CPU.
pub fn sleep(ticks: u64) {
    let until = crate::interrupts::ticks() + ticks;
    without_interrupts(|| {
        let mut sched = SCHED.lock();
        let cur = sched.current;
        if let Some(t) = sched.threads[cur].as_mut() {
            t.state = State::Sleeping(until);
        }
    });
    yield_now();
}

/// Mark a thread killed. Returns its name, or an error message.
pub fn kill(id: u32) -> Result<&'static str, &'static str> {
    if id == 0 {
        return Err("thread 0 is the shell and cannot be killed");
    }
    without_interrupts(|| {
        let mut sched = SCHED.lock();
        let thread = sched.threads.iter_mut().flatten().find(|t| t.id == id && t.state != State::Dead)
            .ok_or("no such thread")?;
        if thread.system {
            return Err("it belongs to the kernel");
        }
        thread.state = State::Dead;
        thread.exit_code = Some(-1);
        log(Kind::Thread, format_args!("Thread {id} '{}' was stopped by you", thread.name));
        Ok(thread.name)
    })
}

/// Pause a thread, or let a paused one go on.
pub fn pause(id: u32) -> Result<(), &'static str> {
    without_interrupts(|| {
        let mut sched = SCHED.lock();
        let thread = sched.threads.iter_mut().flatten().find(|t| t.id == id && t.state != State::Dead).ok_or("no such thread")?;
        if thread.system {
            return Err("it belongs to the kernel");
        }
        let go_on = thread.state == State::Paused;
        thread.state = if go_on { State::Ready } else { State::Paused };
        log(Kind::Thread, format_args!("Thread {id} '{}' was {} by you", thread.name, if go_on { "continued" } else { "paused" }));
        Ok(())
    })
}

/// Is any thread besides the current one ready to run?
pub fn others_ready() -> bool {
    without_interrupts(|| {
        let sched = SCHED.lock();
        sched.threads.iter().enumerate().any(|(i, t)| i != sched.current && t.as_ref().is_some_and(|t| t.state == State::Ready))
    })
}

pub fn current_id() -> u32 {
    without_interrupts(|| {
        let sched = SCHED.lock();
        sched.threads[sched.current].as_ref().map_or(0, |t| t.id)
    })
}

pub struct Summary {
    pub id: u32,
    pub name: &'static str,
    pub state: State,
    pub user: bool,
    pub system: bool,
    pub cpu_ticks: u64,
    pub switches: u64,
}

pub fn list() -> alloc::vec::Vec<Summary> {
    // Copy out with interrupts off, allocate afterwards.
    let mut out: [Option<Summary>; MAX_THREADS] = [const { None }; MAX_THREADS];
    without_interrupts(|| {
        let sched = SCHED.lock();
        for (slot, t) in out.iter_mut().zip(sched.threads.iter()) {
            *slot = t.as_ref().map(|t| Summary {
                id: t.id, name: t.name, state: t.state, user: t.user, system: t.system,
                cpu_ticks: t.cpu_ticks, switches: t.switches,
            });
        }
    });
    out.into_iter().flatten().collect()
}

/// Remove dead threads and free their stacks (and page tables, via `on_dead`).
/// Returns (id, name, exit code) of each thread removed.
pub fn reap(mut on_dead: impl FnMut(&Thread)) -> alloc::vec::Vec<(u32, &'static str, i64)> {
    let mut dead: [Option<Thread>; MAX_THREADS] = [const { None }; MAX_THREADS];
    without_interrupts(|| {
        let mut sched = SCHED.lock();
        let cur = sched.current;
        for (i, slot) in sched.threads.iter_mut().enumerate() {
            if i != cur && slot.as_ref().is_some_and(|t| t.state == State::Dead) {
                dead[i] = slot.take();
            }
        }
    });
    let mut out = alloc::vec::Vec::new();
    for t in dead.into_iter().flatten() {
        on_dead(&t);
        out.push((t.id, t.name, t.exit_code.unwrap_or(0)));
    }
    out
}

// ---------------------------------------------------------------------------
// The switch itself
// ---------------------------------------------------------------------------

/// Pick the next thread. Called from the interrupt entry with the current
/// thread's saved stack pointer; returns the stack pointer to resume.
fn schedule(rsp: u64, timer: bool) -> u64 {
    let mut sched = SCHED.lock();
    let now = crate::interrupts::ticks();
    let cur = sched.current;
    if let Some(t) = sched.threads[cur].as_mut() {
        t.rsp = rsp;
        if timer {
            t.cpu_ticks += 1;
        }
    }
    // Wake sleepers whose time has come.
    for t in sched.threads.iter_mut().flatten() {
        if let State::Sleeping(until) = t.state {
            if now >= until {
                t.state = State::Ready;
            }
        }
    }
    if timer {
        let id = sched.threads[cur].as_ref().map_or(0, |t| t.id as u8);
        crate::activity::ran(if cur == 0 && crate::interrupts::is_idle() { crate::activity::IDLE } else { id });
    }
    // Priority: after any other thread's turn, thread 0 (the desktop) goes next.
    // It gives the CPU back at once if it has nothing to do, so this costs
    // little, and the computer feels quick however many threads are busy.
    // The others take turns round-robin, starting after the last one that ran.
    let mut next = cur;
    if cur != 0 {
        sched.last_other = cur;
        next = 0;
    } else {
        for step in 1..MAX_THREADS {
            let i = (sched.last_other + step - 1) % (MAX_THREADS - 1) + 1; // slots 1..MAX
            if sched.threads[i].as_ref().is_some_and(|t| t.state == State::Ready) {
                next = i;
                break;
            }
        }
    }
    // Nothing else is ready and the current thread cannot run: fall back to
    // the shell thread, which idles with `hlt`.
    if sched.threads[next].as_ref().is_none_or(|t| t.state != State::Ready) {
        next = 0;
    }
    if next == cur {
        return rsp;
    }
    sched.current = next;
    let t = sched.threads[next].as_mut().expect("next thread exists");
    t.switches += 1;
    CONTEXT_SWITCHES.fetch_add(1, Ordering::Relaxed);
    // Interrupts from ring 3 land on this thread's kernel stack.
    if t.user {
        gdt::set_kernel_stack(t.kernel_stack_top());
    }
    // Switch address space if the next thread has its own page table.
    let cr3 = t.cr3.unwrap_or_else(crate::process::kernel_cr3);
    if x86_64::registers::control::Cr3::read_raw().0.start_address().as_u64() != cr3 {
        // SAFETY: every page table we load contains the kernel's mappings.
        unsafe { crate::process::load_cr3(cr3) };
    }
    t.rsp
}

extern "C" fn timer_switch(rsp: u64) -> u64 {
    crate::interrupts::timer_tick();
    schedule(rsp, true)
}

extern "C" fn yield_switch(rsp: u64) -> u64 {
    schedule(rsp, false)
}

/// Save all registers, call `$func(rsp) -> new rsp`, restore, `iretq`.
macro_rules! switch_entry {
    ($name:ident, $func:ident) => {
        #[unsafe(naked)]
        pub extern "C" fn $name() {
            naked_asm!(
                "push rax", "push rbx", "push rcx", "push rdx", "push rsi", "push rdi", "push rbp",
                "push r8", "push r9", "push r10", "push r11", "push r12", "push r13", "push r14", "push r15",
                "mov rdi, rsp",
                "cld",
                "call {func}",
                "mov rsp, rax",
                "pop r15", "pop r14", "pop r13", "pop r12", "pop r11", "pop r10", "pop r9", "pop r8",
                "pop rbp", "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rbx", "pop rax",
                "iretq",
                func = sym $func,
            );
        }
    };
}

switch_entry!(timer_entry, timer_switch);
switch_entry!(yield_entry, yield_switch);

// ---------------------------------------------------------------------------
// Demo threads
// ---------------------------------------------------------------------------

pub static COUNTER: AtomicU64 = AtomicU64::new(0);
pub static PRIMES_FOUND: AtomicU64 = AtomicU64::new(0);
pub static HEARTBEATS: AtomicU64 = AtomicU64::new(0);

/// Counts as fast as it can. Never yields: preemption alone shares the CPU.
fn counter() {
    loop {
        COUNTER.fetch_add(1, Ordering::Relaxed);
    }
}

/// Finds primes by trial division, forever.
fn primes() {
    let mut n: u64 = 2;
    loop {
        if (2..).take_while(|d| d * d <= n).all(|d| n % d != 0) {
            PRIMES_FOUND.fetch_add(1, Ordering::Relaxed);
        }
        n += 1;
    }
}

/// An endless loop that does nothing useful: proves the shell stays usable.
fn hog() {
    loop {
        core::hint::spin_loop();
    }
}

/// Wakes up once per second (sleeping in between uses no CPU).
fn heartbeat() {
    loop {
        HEARTBEATS.fetch_add(1, Ordering::Relaxed);
        sleep(crate::interrupts::TIMER_HZ);
    }
}

pub const DEMOS: &[(&str, fn(), &str)] = &[
    ("counter", counter, "counts as fast as it can, never yields"),
    ("primes", primes, "searches for prime numbers"),
    ("hog", hog, "endless busy loop; the shell stays responsive"),
    ("heartbeat", heartbeat, "sleeps, wakes once per second"),
];

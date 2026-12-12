//! GDT and TSS.
//!
//! In 64-bit mode segments barely matter, but the CPU still needs a GDT
//! (Global Descriptor Table) and a TSS (Task State Segment):
//!
//! * The GDT holds code/data segments for ring 0 (kernel) and ring 3 (user).
//!   The privilege level of the code segment in CS decides what the CPU allows.
//! * The TSS holds the Interrupt Stack Table (IST): spare stacks the CPU switches
//!   to for chosen exceptions. If the kernel stack overflows, the page fault
//!   cannot be delivered, which causes a double fault; giving the double fault
//!   handler its own stack lets us show the panic screen instead of resetting.
//! * The TSS also holds RSP0: the stack the CPU switches to when an interrupt
//!   or system call arrives while ring-3 code runs (user stacks are untrusted).

use spin::Lazy;
use x86_64::instructions::segmentation::{Segment, CS, DS, ES, SS};
use x86_64::instructions::tables::load_tss;
use x86_64::structures::gdt::{Descriptor, GlobalDescriptorTable, SegmentSelector};
use x86_64::structures::tss::TaskStateSegment;
use x86_64::VirtAddr;

/// IST slot used by the double fault handler.
pub const DOUBLE_FAULT_IST_INDEX: u16 = 0;
const STACK_SIZE: usize = 5 * 4096;

#[repr(align(16))]
#[allow(dead_code)] // only its address is used
struct Stack([u8; STACK_SIZE]);
static mut DOUBLE_FAULT_STACK: Stack = Stack([0; STACK_SIZE]);

/// Mutable because RSP0 changes whenever a user process is switched in.
static mut TSS: TaskStateSegment = TaskStateSegment::new();

pub struct Selectors {
    pub kernel_code: SegmentSelector,
    pub kernel_data: SegmentSelector,
    pub user_code: SegmentSelector,
    pub user_data: SegmentSelector,
    tss: SegmentSelector,
}

static GDT: Lazy<(GlobalDescriptorTable, Selectors)> = Lazy::new(|| {
    // Stacks grow down, so the IST entry is the END of the stack.
    let start = VirtAddr::from_ptr(&raw const DOUBLE_FAULT_STACK);
    // SAFETY: runs once, before the TSS is loaded, with no other users.
    let tss: &'static TaskStateSegment = unsafe {
        (*(&raw mut TSS)).interrupt_stack_table[DOUBLE_FAULT_IST_INDEX as usize] = start + STACK_SIZE as u64;
        &*(&raw const TSS)
    };
    let mut gdt = GlobalDescriptorTable::new();
    let kernel_code = gdt.append(Descriptor::kernel_code_segment());
    let kernel_data = gdt.append(Descriptor::kernel_data_segment());
    let user_data = gdt.append(Descriptor::user_data_segment());
    let user_code = gdt.append(Descriptor::user_code_segment());
    let tss = gdt.append(Descriptor::tss_segment(tss));
    (gdt, Selectors { kernel_code, kernel_data, user_code, user_data, tss })
});

/// Load our GDT, reload the segment registers and load the TSS.
pub fn init() {
    GDT.0.load();
    let s = &GDT.1;
    // SAFETY: the selectors point at valid descriptors in the GDT just loaded.
    unsafe {
        CS::set_reg(s.kernel_code);
        SS::set_reg(s.kernel_data);
        DS::set_reg(s.kernel_data);
        ES::set_reg(s.kernel_data);
        load_tss(s.tss);
    }
}

pub fn selectors() -> &'static Selectors {
    &GDT.1
}

/// (CS, SS) values for kernel threads.
pub fn kernel_selectors() -> (u64, u64) {
    (GDT.1.kernel_code.0 as u64, GDT.1.kernel_data.0 as u64)
}

/// Set the stack used when an interrupt arrives from ring 3.
pub fn set_kernel_stack(top: u64) {
    // SAFETY: called with interrupts disabled (from the scheduler); the CPU
    // reads RSP0 only when an interrupt arrives from ring 3.
    unsafe { (*(&raw mut TSS)).privilege_stack_table[0] = VirtAddr::new(top) };
}

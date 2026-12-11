//! GDT and TSS.
//!
//! In 64-bit mode segments barely matter, but the CPU still needs a GDT
//! (Global Descriptor Table) with a code segment, and a TSS (Task State
//! Segment). The TSS holds the Interrupt Stack Table (IST): spare stacks the
//! CPU switches to for chosen exceptions.
//!
//! Why: if the kernel stack overflows, the page fault handler cannot push its
//! frame either, which causes a double fault - and if that also has no stack,
//! a triple fault resets the machine. Giving the double fault handler its own
//! stack lets us show the panic screen instead.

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

static TSS: Lazy<TaskStateSegment> = Lazy::new(|| {
    let mut tss = TaskStateSegment::new();
    // Stacks grow down, so the IST entry is the END of the stack.
    let start = VirtAddr::from_ptr(&raw const DOUBLE_FAULT_STACK);
    tss.interrupt_stack_table[DOUBLE_FAULT_IST_INDEX as usize] = start + STACK_SIZE as u64;
    tss
});

struct Selectors {
    code: SegmentSelector,
    data: SegmentSelector,
    tss: SegmentSelector,
}

static GDT: Lazy<(GlobalDescriptorTable, Selectors)> = Lazy::new(|| {
    let mut gdt = GlobalDescriptorTable::new();
    let code = gdt.append(Descriptor::kernel_code_segment());
    let data = gdt.append(Descriptor::kernel_data_segment());
    let tss = gdt.append(Descriptor::tss_segment(&TSS));
    (gdt, Selectors { code, data, tss })
});

/// Load our GDT, reload the segment registers and load the TSS.
pub fn init() {
    GDT.0.load();
    let s = &GDT.1;
    // SAFETY: the selectors point at valid descriptors in the GDT just loaded.
    unsafe {
        CS::set_reg(s.code);
        SS::set_reg(s.data);
        DS::set_reg(s.data);
        ES::set_reg(s.data);
        load_tss(s.tss);
    }
}

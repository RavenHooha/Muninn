//! Segments and the task state segment.
//!
//! Long mode barely uses segmentation, but two things still need it: the
//! privilege transition in phase 4, and the interrupt stack table.
//!
//! The IST is why this exists now rather than later. A double fault with
//! no separate stack is a triple fault — the CPU resets and tells you
//! nothing. Giving the double fault handler a stack of its own is the
//! difference between a diagnosable bug and a machine that silently
//! reboots.

use spin::Lazy;
use x86_64::instructions::segmentation::{Segment, CS, SS};
use x86_64::instructions::tables::load_tss;
use x86_64::structures::gdt::{Descriptor, GlobalDescriptorTable, SegmentSelector};
use x86_64::structures::tss::TaskStateSegment;
use x86_64::VirtAddr;

pub const DOUBLE_FAULT_IST: u16 = 0;

/// Not the kernel stack. This exists only so that a fault which happened
/// *because* the stack is broken has somewhere intact to land.
const FAULT_STACK: usize = 4096 * 5;
static mut FAULT_STACK_MEM: [u8; FAULT_STACK] = [0; FAULT_STACK];

static TSS: Lazy<TaskStateSegment> = Lazy::new(|| {
    let mut tss = TaskStateSegment::new();
    tss.interrupt_stack_table[DOUBLE_FAULT_IST as usize] = {
        let start = VirtAddr::from_ptr(&raw const FAULT_STACK_MEM);
        start + FAULT_STACK as u64 // stacks grow down
    };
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

pub fn init() {
    GDT.0.load();
    unsafe {
        CS::set_reg(GDT.1.code);
        SS::set_reg(GDT.1.data);
        load_tss(GDT.1.tss);
    }
}

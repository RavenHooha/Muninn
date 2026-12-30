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
/// For the interrupt that cannot be put off: it may come between any two
/// instructions, among them those that change the stack.
pub const UNMASKABLE_IST: u16 = 1;
pub const UNMASKABLE_STACK: usize = 4096 * 2;
static mut UNMASKABLE_STACK_MEM: [u8; UNMASKABLE_STACK] = [0; UNMASKABLE_STACK];

/// Not the kernel stack. This exists only so that a fault which happened
/// *because* the stack is broken has somewhere intact to land.
const FAULT_STACK: usize = 4096 * 5;
static mut FAULT_STACK_MEM: [u8; FAULT_STACK] = [0; FAULT_STACK];

/// Where the processor lands when it leaves ring 3.
///
/// An interrupt that crosses a privilege boundary does not keep using
/// the stack it interrupted - it could not, since that stack belongs to
/// the program being interrupted and may be a lie. It takes RSP from
/// here instead. With nothing here, the first interrupt that arrives
/// while user code is running takes the machine down.
const KERNEL_STACK: usize = 4096 * 5;
static mut KERNEL_STACK_MEM: [u8; KERNEL_STACK] = [0; KERNEL_STACK];

static TSS: Lazy<TaskStateSegment> = Lazy::new(|| {
    let mut tss = TaskStateSegment::new();
    tss.interrupt_stack_table[DOUBLE_FAULT_IST as usize] = {
        let start = VirtAddr::from_ptr(&raw const FAULT_STACK_MEM);
        start + FAULT_STACK as u64 // stacks grow down
    };
    tss.interrupt_stack_table[UNMASKABLE_IST as usize] =
        VirtAddr::from_ptr(&raw const UNMASKABLE_STACK_MEM) + UNMASKABLE_STACK as u64;
    tss.privilege_stack_table[0] = {
        let start = VirtAddr::from_ptr(&raw const KERNEL_STACK_MEM);
        start + KERNEL_STACK as u64
    };
    tss
});

pub struct Selectors {
    pub code: SegmentSelector,
    pub data: SegmentSelector,
    pub user_code: SegmentSelector,
    pub user_data: SegmentSelector,
    pub tss: SegmentSelector,
}

/// The order of these is not a style choice.
///
/// `syscall` loads CS from STAR[47:32] and SS from that plus 8.
/// `sysret` loads SS from STAR[63:48] plus 8 and CS from plus 16 - note
/// that it is data *first* on the way back out, which is why user data
/// sits below user code here and why the obvious arrangement of
/// grouping each ring's code with its data does not work. Get this
/// wrong and `sysret` returns to ring 3 with a garbage CS, which
/// presents as a general protection fault with no obvious cause.
///
/// Resulting selectors: kernel code 0x08, kernel data 0x10, user data
/// 0x18, user code 0x20, TSS 0x28. The user ones are used with RPL 3,
/// so 0x1b and 0x23.
static GDT: Lazy<(GlobalDescriptorTable, Selectors)> = Lazy::new(|| {
    let mut gdt = GlobalDescriptorTable::new();
    let code = gdt.append(Descriptor::kernel_code_segment());
    let data = gdt.append(Descriptor::kernel_data_segment());
    let user_data = gdt.append(Descriptor::user_data_segment());
    let user_code = gdt.append(Descriptor::user_code_segment());
    let tss = gdt.append(Descriptor::tss_segment(&TSS));
    (gdt, Selectors { code, data, user_code, user_data, tss })
});

/// Points the task state segment at a different stack.
///
/// The processor reads this when it leaves ring 3, once, at the
/// moment of the transition - so changing it between transitions is
/// legitimate and is how one entry serves many threads. Every
/// scheduler does this; it looks alarming because the structure is
/// usually described as static.
///
/// # Safety
/// `top` must be the top of a stack that is mapped and not in use.
pub fn set_privilege_stack(top: u64) {
    // The one that counts. `percpu` builds its own task state segment
    // and loads that, so this module's copy is only the pre-percpu
    // fallback - correct during bring-up, and a write to nothing
    // afterwards. Both are set so that neither window is wrong.
    crate::percpu::set_privilege_stack(top);
    // The Lazy has handed out a shared reference, so the write goes
    // through a raw pointer. There is one task state segment and one
    // core writing it, and it is read by the processor rather than by
    // other Rust.
    let tss = &*TSS as *const TaskStateSegment as *mut TaskStateSegment;
    unsafe {
        (*tss).privilege_stack_table[0] = VirtAddr::new(top);
    }
}

pub fn selectors() -> &'static Selectors {
    &GDT.1
}

/// The raw descriptor words, for when the processor refuses one and
/// will not say which bit it objected to.
pub fn dump() {
    let sel = &GDT.1;
    crate::serial_println!("  gdt kernel code {:#x} data {:#x}",
                           sel.code.0, sel.data.0);
    crate::serial_println!("  gdt user   code {:#x} data {:#x} tss {:#x}",
                           sel.user_code.0, sel.user_data.0, sel.tss.0);
    let base = &GDT.0 as *const GlobalDescriptorTable as *const u64;
    for i in 0..7 {
        let w = unsafe { core::ptr::read_volatile(base.add(i)) };
        crate::serial_println!("    [{}] sel {:#04x}  {:#018x}", i, i * 8, w);
    }
}

/// The top of the stack the processor switches to on the way in from
/// ring 3. The syscall path needs it too, and it is not told by the
/// hardware - `syscall` does no stack switching of its own.
pub fn kernel_stack_top() -> u64 {
    (VirtAddr::from_ptr(&raw const KERNEL_STACK_MEM) + KERNEL_STACK as u64).as_u64()
}

pub fn init() {
    GDT.0.load();
    unsafe {
        CS::set_reg(GDT.1.code);
        SS::set_reg(GDT.1.data);
        load_tss(GDT.1.tss);
    }
}

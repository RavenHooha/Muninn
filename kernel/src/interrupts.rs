//! The interrupt descriptor table, and handlers that say something useful.
//!
//! A fault handler that prints "page fault" and halts has told you nothing.
//! These print the faulting address, the instruction pointer, the error
//! code decoded into words, and the stack frame — because for most of this
//! project that output is the entire debugger.

use core::sync::atomic::{AtomicU64, Ordering};
use spin::Lazy;
use x86_64::structures::idt::{InterruptDescriptorTable, InterruptStackFrame, PageFaultErrorCode};

use crate::{apic, gdt, serial_println};

/// Vectors above 32 are ours; 0..31 belong to the CPU.
pub const TIMER_VECTOR: u8 = 0x40;
pub const SPURIOUS_VECTOR: u8 = 0xFF;

pub static TICKS: AtomicU64 = AtomicU64::new(0);
/// Set when a breakpoint is expected, so the self-test can prove the IDT
/// works without the handler looking like a real fault.
pub static EXPECT_BREAKPOINT: AtomicU64 = AtomicU64::new(0);

static IDT: Lazy<InterruptDescriptorTable> = Lazy::new(|| {
    let mut idt = InterruptDescriptorTable::new();
    idt.divide_error.set_handler_fn(divide_error);
    idt.invalid_opcode.set_handler_fn(invalid_opcode);
    idt.breakpoint.set_handler_fn(breakpoint);
    idt.general_protection_fault.set_handler_fn(general_protection);
    idt.page_fault.set_handler_fn(page_fault);
    unsafe {
        idt.double_fault
            .set_handler_fn(double_fault)
            .set_stack_index(gdt::DOUBLE_FAULT_IST);
    }
    idt[TIMER_VECTOR].set_handler_fn(timer);
    idt[SPURIOUS_VECTOR].set_handler_fn(spurious);
    idt
});

pub fn init() {
    IDT.load();
}

// ---- handlers -------------------------------------------------------

extern "x86-interrupt" fn breakpoint(f: InterruptStackFrame) {
    if EXPECT_BREAKPOINT.swap(0, Ordering::SeqCst) != 0 {
        return;
    }
    serial_println!("  int3 at {:?}", f.instruction_pointer);
}

extern "x86-interrupt" fn divide_error(f: InterruptStackFrame) {
    fault("divide error", &f, None);
}

extern "x86-interrupt" fn invalid_opcode(f: InterruptStackFrame) {
    fault("invalid opcode", &f, None);
}

extern "x86-interrupt" fn general_protection(f: InterruptStackFrame, code: u64) {
    fault("general protection fault", &f, Some(code));
}

extern "x86-interrupt" fn page_fault(f: InterruptStackFrame, code: PageFaultErrorCode) {
    let cr2 = x86_64::registers::control::Cr2::read();
    serial_println!("");
    serial_println!("  === PAGE FAULT ===");
    match cr2 {
        Ok(addr) => serial_println!("  touching   {:?}", addr),
        Err(_) => serial_println!("  touching   (non-canonical address)"),
    }
    serial_println!(
        "  because    {}{}{}{}",
        if code.contains(PageFaultErrorCode::PROTECTION_VIOLATION) {
            "protection violation"
        } else {
            "page not present"
        },
        if code.contains(PageFaultErrorCode::CAUSED_BY_WRITE) { ", on a write" } else { ", on a read" },
        if code.contains(PageFaultErrorCode::USER_MODE) { ", from user mode" } else { "" },
        if code.contains(PageFaultErrorCode::INSTRUCTION_FETCH) { ", fetching an instruction" } else { "" },
    );
    frame(&f);
    halt();
}

extern "x86-interrupt" fn double_fault(f: InterruptStackFrame, _code: u64) -> ! {
    // Running on the IST stack, so this works even when the kernel stack
    // is the thing that broke.
    serial_println!("");
    serial_println!("  === DOUBLE FAULT ===");
    serial_println!("  the handler for the first fault faulted too.");
    frame(&f);
    halt();
}

extern "x86-interrupt" fn timer(_f: InterruptStackFrame) {
    TICKS.fetch_add(1, Ordering::Relaxed);
    // Re-arm and acknowledge *before* the switch. Both of those are
    // this core's business and the thread we are about to leave may not
    // run again for a long time - re-arming on the way back would mean
    // the timer stops the moment it does its job.
    apic::rearm();
    apic::eoi();
    crate::thread::preempt();
}

extern "x86-interrupt" fn spurious(_f: InterruptStackFrame) {
    apic::eoi();
}

// ---- reporting ------------------------------------------------------

fn fault(what: &str, f: &InterruptStackFrame, code: Option<u64>) {
    serial_println!("");
    serial_println!("  === {} ===", what.to_uppercase());
    if let Some(c) = code {
        serial_println!("  error code {:#x}", c);
    }
    frame(f);
    halt();
}

fn frame(f: &InterruptStackFrame) {
    serial_println!("  rip        {:?}", f.instruction_pointer);
    serial_println!("  cs         {:#x}", f.code_segment.0);
    serial_println!("  rflags     {:#x}", f.cpu_flags.bits());
    serial_println!("  rsp        {:?}", f.stack_pointer);
}

fn halt() -> ! {
    loop {
        x86_64::instructions::hlt();
    }
}

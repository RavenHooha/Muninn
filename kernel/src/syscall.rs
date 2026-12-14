//! The boundary. Ring 3 asks, ring 0 decides.
//!
//! `syscall` is a deliberately thin instruction: it loads CS and SS
//! from a register, puts the return address in rcx and the flags in
//! r11, and jumps. It does not switch stacks, it does not save
//! anything, and it does not touch the page tables. Everything that
//! makes the transition safe is in the stub below, and anything the
//! stub forgets is a hole straight into the kernel.
//!
//! Two things are deliberately not done yet, and both arrive with real
//! processes rather than one program:
//!
//! - One program at a time. The boundary and the address space are
//!   per-process; the scheduler is not, so nothing yet decides which
//!   of several programs holds a core.
//! - `alloc` hands out of a region mapped when the program was
//!   loaded, and there is no `free`. Allocating a frame inside a
//!   system call needs the frame allocator reachable from one, which
//!   means making it global - a real change, and not one to make as a
//!   side effect of wanting `alloc` to work.

use core::sync::atomic::{AtomicU64, Ordering};
use x86_64::registers::model_specific::{Efer, EferFlags, LStar, SFMask, Star};
use x86_64::registers::rflags::RFlags;
use x86_64::VirtAddr;

/// How many calls have come across the boundary.
pub static CALLS: AtomicU64 = AtomicU64::new(0);

/// What ring 3 pushes before the jump, as the stub leaves it.
///
/// Same shape and order as the fault frame, minus the words the
/// processor pushes for an interrupt - `syscall` pushes nothing.
#[repr(C)]
pub struct Regs {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    /// The flags to restore. `syscall` put them here; `sysret` takes
    /// them back out.
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    /// The address to return to, for the same reason.
    pub rcx: u64,
    pub rbx: u64,
    /// In on the way across: which call. Out: the answer.
    pub rax: u64,
}

/// The numbers. Small and stable; this is an interface.
pub const SYS_EXIT: u64 = 0;
pub const SYS_WRITE: u64 = 1;
pub const SYS_YIELD: u64 = 2;
pub const SYS_ALLOC: u64 = 3;
pub const SYS_UPTIME: u64 = 4;
pub const SYS_OPEN: u64 = 5;
pub const SYS_READ: u64 = 6;
pub const SYS_CLOSE: u64 = 7;
pub const SYS_SIZE: u64 = 8;
pub const SYS_SEEK: u64 = 9;

/// What a call returns when it will not do what was asked. Not an
/// errno - there is no errno yet, and inventing one before anything
/// needs to tell two failures apart is inventing it in the dark.
pub const REFUSED: u64 = u64::MAX;

/// The longest name a program may pass. Long enough for anything FAT32
/// can hold, short enough that a bad length is refused rather than
/// walked.
const NAME_MAX: u64 = 64;

/// Records what the running program passed to exit.
///
/// On the process rather than in a static, so that two programs cannot
/// read each other's. The whole class of bug that produced today -
/// a heap cursor that did not reset, a GS base left behind - came from
/// state with no owner.
fn record_exit(status: u64) {
    if let Some(p) = crate::process::current() {
        p.exited.store(status, Ordering::Release);
    }
}

#[unsafe(naked)]
unsafe extern "C" fn entry() {
    core::arch::naked_asm!(
        // GS is the first thing, because everything after it is read
        // through GS and ring 3 can set the GS base to zero just by
        // loading a selector into it. `swapgs` brings back the value
        // parked in KERNEL_GS_BASE, which ring 3 cannot reach at all.
        "swapgs",
        // The user's stack is not to be trusted and not to be used.
        // Park it and move to this core's before touching memory.
        "mov gs:[{user_rsp}], rsp",
        "mov rsp, gs:[{kernel_rsp}]",
        // And immediately onto the kernel stack, where it belongs.
        //
        // The slot in the per-core block is one word for the whole
        // processor. That is correct while one thread at a time can be
        // inside a system call and wrong the moment the call can be
        // left and re-entered by somebody else - and two programs
        // sharing a virtual layout makes the wrong value look like a
        // plausible one. A stack pointer belongs to the call that
        // owns it.
        "push qword ptr gs:[{user_rsp}]",
        "push rax", "push rbx", "push rcx", "push rdx",
        "push rsi", "push rdi", "push rbp",
        "push r8", "push r9", "push r10", "push r11",
        "push r12", "push r13", "push r14", "push r15",
        "mov rdi, rsp",
        // Sixteen pushes off a 16-aligned top lands back on a
        // boundary, which is where the ABI wants the call made from.
        "call {dispatch}",
        "pop r15", "pop r14", "pop r13", "pop r12",
        "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rbp", "pop rdi", "pop rsi", "pop rdx",
        "pop rcx", "pop rbx", "pop rax",
        // Back off this call's own stack, not out of a shared slot.
        "pop rsp",
        "swapgs",
        "sysretq",
        user_rsp = const crate::percpu::OFF_USER_RSP,
        kernel_rsp = const crate::percpu::OFF_KERNEL_RSP,
        dispatch = sym dispatch,
    )
}

extern "C" fn dispatch(r: &mut Regs) {
    crate::trace!(CallIn, r.rax, r.rcx, crate::thread::current_slot());
    let called = r.rax;
    CALLS.fetch_add(1, Ordering::Relaxed);

    r.rax = match r.rax {
        SYS_EXIT => {
            // Put the kernel's own block back in KERNEL_GS_BASE before
            // anything else can happen.
            //
            // Every other system call leaves through the stub, whose
            // trailing `swapgs` does this. `exit` does not leave
            // through the stub - it jumps to where the kernel entered
            // ring 3 - so without this the register keeps holding the
            // dying program's thread block.
            //
            // With one program that was merely untidy, and was tidied
            // afterwards by the code that started it. With two it is a
            // window: a timer interrupt here switches to the other
            // thread, whose next system call swaps that thread block
            // in as though it were the kernel's, reads a kernel stack
            // pointer out of its StackBase field, and saves fifteen
            // registers onto the stack of the program it is serving.
            //
            // Interrupts are off for the whole of a system call, so
            // doing it here closes the window rather than narrowing
            // it.
            unsafe {
                x86_64::registers::model_specific::KernelGsBase::write(
                    x86_64::VirtAddr::new(crate::percpu::block_address()),
                );
            }
            record_exit(r.rdi);
            crate::user::stopped();
            // Nothing to return to. The program is over, and the kernel
            // picks up where it dropped into ring 3.
            unsafe { leave_user() }
        }
        SYS_WRITE => write(r.rdi, r.rsi),
        SYS_YIELD => {
            crate::thread::yield_now();
            0
        }
        SYS_ALLOC => crate::user::alloc(r.rdi),
        SYS_UPTIME => crate::time::cycles(),
        SYS_OPEN => open(r.rdi, r.rsi),
        SYS_READ => read(r.rdi, r.rsi, r.rdx),
        SYS_CLOSE => {
            if crate::vfs::close(r.rdi) { 0 } else { REFUSED }
        }
        SYS_SIZE => crate::vfs::size(r.rdi).map_or(REFUSED, |n| n as u64),
        SYS_SEEK => crate::vfs::seek(r.rdi, r.rsi as i64, r.rdx as u32)
            .map_or(REFUSED, |n| n as u64),
        _ => REFUSED,
    };
    crate::trace!(CallOut, called, r.rcx, r.rax);
}

/// `write(ptr, len)` - the one call that proves the whole path.
///
/// The pointer comes from ring 3 and is therefore a claim, not a fact.
/// It gets bounded before it is read: a length that is absurd, or a
/// range that leaves the window user code is allowed, is refused rather
/// than followed.
fn write(ptr: u64, len: u64) -> u64 {
    const MAX: u64 = 4096;
    if len == 0 || len > MAX {
        return u64::MAX;
    }
    if !crate::user::readable(ptr, len) {
        return u64::MAX;
    }
    let bytes = unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) };
    let Ok(text) = core::str::from_utf8(bytes) else {
        return u64::MAX;
    };
    // Both, not just the port. This said `serial_print!` for its first
    // outing, which on the laptop - no serial port at all - meant every
    // program ran correctly and silently, with the kernel reporting
    // that it had and nothing on screen to show for it.
    crate::serial::_both(format_args!("{}", text));
    len
}

/// `open(name, len)` - a handle, or zero.
///
/// Zero rather than REFUSED, because a handle is a small number and
/// zero is the one value that can never be a valid one. A program
/// checking `if handle == 0` is checking the right thing without
/// having to be told a convention.
fn open(ptr: u64, len: u64) -> u64 {
    match name_from_user(ptr, len) {
        Some(name) => crate::vfs::open(&name).unwrap_or(0),
        None => 0,
    }
}

/// `read(handle, into, len)` - how many bytes, or REFUSED.
///
/// Zero means the end of the file and not a failure, which is why the
/// two have different values. A short read is not an error either: it
/// means the file ended inside the buffer.
fn read(handle: u64, into: u64, len: u64) -> u64 {
    const MAX: u64 = 64 * 1024;
    if len == 0 || len > MAX {
        return REFUSED;
    }
    // Writable, not merely mapped. CR0.WP means a read-only page
    // faults under ring 0 just as it would under ring 3 - and that
    // fault halts the machine.
    if !crate::user::writable(into, len) {
        return REFUSED;
    }
    let buf = unsafe { core::slice::from_raw_parts_mut(into as *mut u8, len as usize) };
    crate::vfs::read_handle(handle, buf).map_or(REFUSED, |n| n as u64)
}

/// A name from ring 3, checked before it is believed.
fn name_from_user(ptr: u64, len: u64) -> Option<alloc::string::String> {
    if len == 0 || len > NAME_MAX {
        return None;
    }
    if !crate::user::readable(ptr, len) {
        return None;
    }
    let bytes = unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) };
    // A separator is asking for something this kernel does not have,
    // and letting it through to a layer that ignores separators is how
    // "../" becomes a surprise in a later version.
    if bytes.iter().any(|b| matches!(b, b'/' | b'\\' | 0)) {
        return None;
    }
    core::str::from_utf8(bytes).ok().map(alloc::string::String::from)
}

/// Where `user::enter` parks the kernel stack pointer to come back to.
///
/// One word, owned by the process, reached from assembly - so it is
/// handed out as an address rather than as a borrow. Null when nothing
/// is running, which `leave_user` treats as a reason to stop rather
/// than a reason to jump.
pub fn return_slot() -> u64 {
    match crate::process::current() {
        Some(p) => &p.return_rsp as *const AtomicU64 as u64,
        None => 0,
    }
}

/// Abandons the user program and goes back to where the kernel entered
/// it. Not a return from anything - the ring 3 stack is dropped where
/// it lies, because nothing on it is ours and nothing on it matters.
pub unsafe fn leave_user() -> ! {
    let rsp = match crate::process::current() {
        Some(p) => p.return_rsp.load(Ordering::Acquire),
        None => 0,
    };
    if rsp == 0 {
        // Nowhere to go. Halting says so; jumping to zero would say it
        // as a fault somewhere else entirely.
        crate::serial_println!("  a program tried to leave with nowhere to return to");
        loop {
            x86_64::instructions::hlt();
        }
    }
    unsafe {
        core::arch::asm!(
            "mov rsp, {rsp}",
            "ret",
            rsp = in(reg) rsp,
            options(noreturn),
        )
    }
}

/// Turns the instruction on and tells it where to go.
///
/// Called once for the first core from `init`, and again by every core
/// that comes up afterwards. EFER, STAR and LSTAR are per-core
/// registers: a core that never ran this treats `syscall` as an
/// invalid opcode, and one that ran it against a GDT laid out
/// differently returns to ring 3 through whatever happens to sit at
/// those indices.
pub fn init_for_this_core(
    user_code: x86_64::structures::gdt::SegmentSelector,
    user_data: x86_64::structures::gdt::SegmentSelector,
    code: x86_64::structures::gdt::SegmentSelector,
    data: x86_64::structures::gdt::SegmentSelector,
) {
    unsafe {
        // Without this, `syscall` is an invalid opcode.
        Efer::update(|f| f.insert(EferFlags::SYSTEM_CALL_EXTENSIONS));
    }

    // The crate checks the ordering this way round, which is the same
    // constraint the manual states and the reason both GDTs are built
    // as they are.
    Star::write(user_code, user_data, code, data)
        .expect("the GDT is not laid out the way sysret needs");

    LStar::write(VirtAddr::new(entry as usize as u64));
    mask();
}

/// The first core, before there is any per-core state to read.
pub fn init() {
    let sel = crate::gdt::selectors();
    init_for_this_core(sel.user_code, sel.user_data, sel.code, sel.data);
}

fn mask() {

    // Cleared from RFLAGS on the way in. Interrupts first: the stub
    // runs several instructions on the user's stack pointer before it
    // has one of its own, and an interrupt in that window would push
    // the kernel's state onto a stack ring 3 chose.
    SFMask::write(
        RFlags::INTERRUPT_FLAG
            | RFlags::DIRECTION_FLAG
            | RFlags::TRAP_FLAG
            | RFlags::ALIGNMENT_CHECK
            | RFlags::NESTED_TASK,
    );
}

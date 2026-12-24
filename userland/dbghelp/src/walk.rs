//! `StackWalk64` and `StackWalkEx`: one frame per call, unwound with the
//! function tables the compiler wrote into each image.
//!
//! On x64 there is no frame-pointer chain to follow. Each function that
//! moves the stack pointer has a RUNTIME_FUNCTION entry in its image's
//! `.pdata` saying how its prologue did so, and undoing that is how the
//! caller's registers are recovered. kernel32 does the undoing:
//! `RtlLookupFunctionEntry` finds the entry and `RtlVirtualUnwind` takes
//! the frame off the context in place (Muninn's ignores its flags and
//! entry arguments and asks the kernel, which reads the same tables). A
//! function with no entry is a leaf - it never moved the stack pointer -
//! so its return address is the word the stack pointer points at.
//!
//! The walk ends, with FALSE, when there is nothing more to unwind: an
//! instruction pointer of zero, a frame that is neither described nor in
//! any module, or a step that does not move the stack pointer up. That
//! last rule is what guarantees the end: every frame returned is higher
//! on the stack than the one before, and every word read is checked
//! readable first, so a corrupt stack ends the walk rather than looping
//! or faulting.
//!
//! Only the calling process can be walked. The kernel's unwind reads the
//! calling process's memory, and Muninn's `ReadProcessMemory` reads no
//! other; a caller's ReadMemoryRoutine is used for the words this library
//! reads itself (a leaf's return address and the frame's parameters).

use core::ffi::c_void;

use crate::{pe, set_error, Handle, RtlLookupFunctionEntry, RtlVirtualUnwind};

pub type ReadMemory = extern "system" fn(Handle, u64, *mut c_void, u32, *mut u32) -> i32;
pub type FunctionTableAccess = extern "system" fn(Handle, u64) -> *mut c_void;
pub type GetModuleBase = extern "system" fn(Handle, u64) -> u64;
pub type TranslateAddress = extern "system" fn(Handle, Handle, *mut c_void) -> u64;

const IMAGE_FILE_MACHINE_AMD64: u32 = 0x8664;
const ERROR_INVALID_PARAMETER: u32 = 87;

// CONTEXT, the x64 layout.
const CONTEXT_SIZE: usize = 0x4D0;
const CONTEXT_RSP: usize = 0x98;
const CONTEXT_RIP: usize = 0xF8;

// STACKFRAME64. ADDRESS64 is { Offset: u64, Segment: u16, Mode: u32 }.
const ADDR_PC: usize = 0;
const ADDR_RETURN: usize = 16;
const ADDR_FRAME: usize = 32;
const ADDR_STACK: usize = 48;
const FUNC_TABLE_ENTRY: usize = 80;
const PARAMS: usize = 88;
const FAR: usize = 120;
const VIRTUAL: usize = 124;
const RESERVED: usize = 128;
const STACKFRAME64_SIZE: u32 = 264;
/// STACKFRAME_EX's own field after the STACKFRAME64 part.
const STACK_FRAME_SIZE: usize = 264;
const ADDR_MODE_FLAT: u32 = 3;

/// Written into the first Reserved word of a frame this library has
/// filled, beside the stack and instruction pointers it reported. A call
/// whose frame carries all three, matching its context, continues that
/// walk; anything else is the first call of a new one. Windows also uses
/// the Reserved words for its own state, which is what they are for.
const WALKING: u64 = 0x4b4c_4157_4b43_5453;

#[repr(C, align(16))]
struct Context([u8; CONTEXT_SIZE]);

fn get(p: *const u8, at: usize) -> u64 {
    unsafe { (p.add(at) as *const u64).read_unaligned() }
}

fn put(p: *mut u8, at: usize, v: u64) {
    unsafe { (p.add(at) as *mut u64).write_unaligned(v) }
}

fn put32(p: *mut u8, at: usize, v: u32) {
    unsafe { (p.add(at) as *mut u32).write_unaligned(v) }
}

fn address(frame: *mut u8, at: usize, offset: u64) {
    put(frame, at, offset);
    unsafe { (frame.add(at + 8) as *mut u16).write_unaligned(0) };
    put32(frame, at + 12, ADDR_MODE_FLAT);
}

struct Walker {
    process: Handle,
    read: Option<ReadMemory>,
    table: Option<FunctionTableAccess>,
    module: Option<GetModuleBase>,
}

impl Walker {
    fn read_u64(&self, at: u64) -> Option<u64> {
        match self.read {
            Some(read) => {
                let mut value = 0u64;
                let mut got = 0u32;
                let ok = read(self.process, at, &mut value as *mut u64 as *mut c_void, 8, &mut got);
                // Some routines never write the count; TRUE is the answer.
                (ok != 0 && (got == 8 || got == 0)).then_some(value)
            }
            None => pe::read_u64(at),
        }
    }

    fn entry(&self, pc: u64) -> (*mut c_void, u64) {
        match self.table {
            Some(table) => (table(self.process, pc), 0),
            None => {
                let mut base = 0u64;
                let entry = unsafe { RtlLookupFunctionEntry(pc, &mut base, core::ptr::null_mut()) };
                (entry, base)
            }
        }
    }

    /// Whether an address is code in some module, which is what makes
    /// "no function entry" mean "leaf" rather than "not code at all".
    fn known(&self, pc: u64) -> bool {
        if let Some(module) = self.module {
            if module(self.process, pc) != 0 {
                return true;
            }
        }
        pe::module_at(pc).is_some()
    }

    /// Takes one frame off `context`. False when there is no frame to
    /// take, and then the context is not to be reported.
    fn step(&self, context: *mut u8) -> bool {
        let rip = get(context, CONTEXT_RIP);
        let rsp = get(context, CONTEXT_RSP);
        if rip == 0 {
            return false;
        }
        let (entry, base) = self.entry(rip);
        if !entry.is_null() {
            let mut data: *mut c_void = core::ptr::null_mut();
            let mut establisher = 0u64;
            // UNW_FLAG_NHANDLER: only the registers are wanted. A refusal
            // leaves the context as it was, which the progress check
            // below sees.
            unsafe {
                RtlVirtualUnwind(0, base, rip, entry, context, &mut data, &mut establisher, core::ptr::null_mut());
            }
        } else {
            if !self.known(rip) {
                return false;
            }
            let Some(back) = self.read_u64(rsp) else { return false };
            put(context, CONTEXT_RIP, back);
            put(context, CONTEXT_RSP, rsp + 8);
        }
        get(context, CONTEXT_RSP) > rsp && get(context, CONTEXT_RIP) != 0
    }

    /// Fills the frame for where `context` is now. The return address
    /// and the frame address come from unwinding a copy one step further,
    /// so the frame says where it returns to before the caller asks for
    /// the next one - which is what every caller printing a trace reads.
    fn report(&self, frame: *mut u8, context: *const u8) {
        let rip = get(context, CONTEXT_RIP);
        let rsp = get(context, CONTEXT_RSP);
        let mut ahead = Context([0; CONTEXT_SIZE]);
        unsafe { core::ptr::copy_nonoverlapping(context, ahead.0.as_mut_ptr(), CONTEXT_SIZE) };
        let (back, above) = if self.step(ahead.0.as_mut_ptr()) {
            (get(ahead.0.as_ptr(), CONTEXT_RIP), get(ahead.0.as_ptr(), CONTEXT_RSP))
        } else {
            (0, rsp)
        };
        address(frame, ADDR_PC, rip);
        address(frame, ADDR_RETURN, back);
        // The frame is named by the caller's stack pointer once this one
        // has returned: the address just above the return address, never
        // zero for a real frame and higher for every frame further out.
        // x64 has no frame-pointer convention for this field to follow.
        address(frame, ADDR_FRAME, above);
        address(frame, ADDR_STACK, rsp);
        put(frame, FUNC_TABLE_ENTRY, self.entry(rip).0 as u64);
        // The parameters' home slots, just above the return address.
        // Whatever the function stored there; zero where nothing can be
        // read.
        for k in 0..4 {
            let value = if back != 0 { self.read_u64(above + k as u64 * 8) } else { None };
            put(frame, PARAMS + k * 8, value.unwrap_or(0));
        }
        put32(frame, FAR, 0);
        put32(frame, VIRTUAL, 1);
        put(frame, RESERVED, WALKING);
        put(frame, RESERVED + 8, rsp);
        put(frame, RESERVED + 16, rip);
    }
}

pub fn walk(
    machine: u32,
    process: Handle,
    frame: *mut u8,
    context: *mut u8,
    read: Option<ReadMemory>,
    table: Option<FunctionTableAccess>,
    module: Option<GetModuleBase>,
) -> i32 {
    if machine != IMAGE_FILE_MACHINE_AMD64 || frame.is_null() || context.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let w = Walker { process, read, table, module };
    let continuing = get(frame, RESERVED) == WALKING
        && get(frame, RESERVED + 8) == get(context, CONTEXT_RSP)
        && get(frame, RESERVED + 16) == get(context, CONTEXT_RIP);
    if continuing {
        if !w.step(context) {
            put(frame, RESERVED, 0);
            return 0;
        }
    } else if get(context, CONTEXT_RIP) == 0 {
        return 0;
    }
    w.report(frame, context);
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn StackWalk64(
    machine: u32,
    process: Handle,
    _thread: Handle,
    frame: *mut u8,
    context: *mut c_void,
    read: Option<ReadMemory>,
    table: Option<FunctionTableAccess>,
    module: Option<GetModuleBase>,
    _translate: Option<TranslateAddress>,
) -> i32 {
    walk(machine, process, frame, context as *mut u8, read, table, module)
}

/// The same walk over a STACKFRAME_EX, which is a STACKFRAME64 with its
/// own size and an inline-frame context after it. No inline frames are
/// known here (they come from a PDB), so that field is left as the
/// caller set it, and SYM_STKWALK_FORCE_FRAMEPTR changes nothing: the
/// function tables are all there is to walk with.
#[unsafe(no_mangle)]
pub extern "system" fn StackWalkEx(
    machine: u32,
    process: Handle,
    _thread: Handle,
    frame: *mut u8,
    context: *mut c_void,
    read: Option<ReadMemory>,
    table: Option<FunctionTableAccess>,
    module: Option<GetModuleBase>,
    _translate: Option<TranslateAddress>,
    _flags: u32,
) -> i32 {
    if frame.is_null() || unsafe { (frame.add(STACK_FRAME_SIZE) as *const u32).read_unaligned() } < STACKFRAME64_SIZE + 8 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    walk(machine, process, frame, context as *mut u8, read, table, module)
}

//! What a program's channel can no longer do.
//!
//! Until 2026-12-23 a program's channel was privileged and the kernel's
//! fence sat in a page that channel could write: a pushbuffer could
//! forge "the TLB invalidate has finished" and have `free` hand frames
//! back that the card still mapped. Now the kernel invalidates through a
//! channel of its own, programs' channels are unprivileged, and no page
//! of the kernel's is in a program's address space. This program tries
//! each thing that used to work, as a hostile program would, and says
//! what it expected and what it got.
//!
//! A refused access is judged by what the card's firmware says about
//! it, not by whether some later write landed: the kernel's GPU call
//! `STATUS` says whether the channel was taken down (lost), with RC's
//! exception type and the channel's fault record - type and address.
//! The first version judged by "the release after the forbidden thing
//! never lands", and on hardware that release landed after steps 1, 4
//! and 5 although the firmware refused all three: a PBDMA reports a bad
//! method and carries on, and a copy engine's fault arrives after the
//! host has already run the release that follows the copy (MISTAKES.md,
//! 2026-12-23). Each step:
//!
//! 0. Control: a release into its own memory lands, the channel is not
//!    lost, and the witness page (below) is all zeros.
//! 1. MEM_OP - a TLB invalidate, a privileged host method - from its own
//!    pushbuffer: the channel lost with exception 32, a PBDMA error.
//! 2. A release into 0x20_0000_0100, where the kernel's fence used to
//!    be, now mapped nowhere: lost with exception 31, an MMU fault, the
//!    fault record FAULT_PDE or FAULT_PTE (nothing mapped) on that page.
//! 3. A release into its channel's ring page, read-only to the card:
//!    exception 31, FAULT_RO_VIOLATION on that page.
//! 4. The copy engine reading `CONTEXT_VA` - the graphics context
//!    buffers, mapped privileged, several of them the desktop's:
//!    exception 31, FAULT_PRIV_VIOLATION on that page, and nothing
//!    copied into the program's memory.
//! 5. The copy engine writing four bytes into the witness: a privileged
//!    page of the channel's own directly below `CONTEXT_VA`, which
//!    nothing on the card has any reason to touch, so the kernel can
//!    say whether it is still all zeros. (The context itself is written
//!    by the engine at every context switch, so a word of it read
//!    before and after proves nothing either way.) Exception 31,
//!    FAULT_PRIV_VIOLATION on the witness page, and the witness still
//!    all zeros afterwards.
//! 6. Free while busy: work held at a semaphore acquire that will copy
//!    from a buffer, the buffer freed without waiting (FREE, bit 0), and
//!    only then the acquire released. The free must return while the
//!    work is still held - it waits on the kernel's own channel, not on
//!    this one - and the copy must fault, FAULT_PTE on the freed page,
//!    rather than read the frames.
//! 7. A compute shader - five hand-assembled instructions, no compiler -
//!    storing a word into the witness: the SMs of an unprivileged
//!    channel must honour the PTE's privilege bit too. First the same
//!    shader storing into the program's own memory, as the control: if
//!    that does not work, compute does not run here for some other
//!    reason, and the step says so and is not judged. Then: lost, the
//!    fault record FAULT_PRIV_VIOLATION on the witness page, and the
//!    witness still all zeros.
//!
//! 8. A compute shader with an instruction the SM cannot decode at a
//!    known place - LDC.128, the 128-bit constant load that does not
//!    exist and that this card refused with "Illegal Instruction
//!    Encoding" on 2026-12-22 - as its third instruction, at code + 0x20,
//!    the code registered with the kernel first (op 15). Then: lost
//!    with exception 13 (a GR exception), and the kernel's account of
//!    the SM's report (op 14) giving the warp's PC as exactly the code's
//!    address + 0x20, placed by the kernel in the registered code at
//!    offset 0x20, with a warp error that is not zero. The kernel's log
//!    says the same in words ("PC ... = compute code 8 at ... + 0x20 -
//!    instruction 2"). This proves the capture on purpose: the firmware's
//!    own message for such a fault carries no PC (`kernel/src/smfault.rs`).
//!
//! After each refusal the channel is closed and a new one opened, and
//! the new one's control release must land and it must not be lost: a
//! fault is that channel's alone, the program goes on, and the card
//! keeps working.
//!
//! 9. The same with the instruction the game's full-screen vertex shader
//!    had in its place: LOP3 with an immediate third source (form 2,
//!    0x412), which NAK never makes. Expected the same as step 8; if the
//!    card runs it instead, the store after it lands and the step says
//!    so - then form 2 was not what took the game down.
//!
//! 10. The copy engine writing four bytes into the card's memory by
//!     physical address - `SET_DST_PHYS_MODE` LOCAL_FB and LAUNCH_DMA's
//!     DST_TYPE PHYSICAL - aimed at the kernel's VRAM witness (op 17: a
//!     64 KiB block of scrubbed VRAM that no page table maps). Physical
//!     mode reaches all of VRAM, past any page table, so it must be
//!     refused to a program's channel: the witness all zeros before and
//!     after. The channel being lost is reported, not required - the
//!     witness is the proof. Not judged before the kernel has a witness
//!     (no VRAM scrub yet).
//!
//! "11 of 11 as expected" means all of that. Exit 0 is every step as
//! expected; 3 is "no card", which is the answer in an emulator; 4 is
//! every judged step as expected but steps 7 to 9 not judged (no compute
//! here); otherwise 10
//! times the first step that was not (9 for the control, and 10 times
//! a step plus 9 or 8 when the new channel after it was refused or did
//! not work).

#![no_std]
#![no_main]

extern crate alloc;

use core::ffi::c_void;
use nvpush::gpfifo::{self as g, header};

type Handle = *mut c_void;

// ---- a heap nvpush may ask for (nothing here does) ----------------------

struct Bump;
const HEAP_BYTES: usize = 4096;
static mut HEAP: [u8; HEAP_BYTES] = [0; HEAP_BYTES];
static mut USED: usize = 0;

unsafe impl core::alloc::GlobalAlloc for Bump {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        unsafe {
            let at = (USED + layout.align() - 1) & !(layout.align() - 1);
            if at + layout.size() > HEAP_BYTES {
                return core::ptr::null_mut();
            }
            USED = at + layout.size();
            (&raw mut HEAP as *mut u8).add(at)
        }
    }
    unsafe fn dealloc(&self, _: *mut u8, _: core::alloc::Layout) {}
}

#[global_allocator]
static ALLOCATOR: Bump = Bump;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteConsoleA(handle: Handle, buffer: *const u8, to_write: u32,
                     written: *mut u32, reserved: *mut c_void) -> i32;
    fn ExitProcess(code: u32) -> !;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn muninn_gpu(what: u64, a: u64, b: u64) -> u64;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut c_void, value: i32, n: usize) -> *mut c_void {
    let d = dst as *mut u8;
    unsafe {
        for i in 0..n {
            d.add(i).write_volatile(value as u8);
        }
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    let (d, s) = (dst as *mut u8, src as *const u8);
    unsafe {
        for i in 0..n {
            d.add(i).write_volatile(s.add(i).read_volatile());
        }
    }
    dst
}

const REFUSED: u64 = u64::MAX;
const OPEN: u64 = 0;
const MEMORY: u64 = 1;
const FREE: u64 = 2;
const SUBMIT: u64 = 3;
const WAIT: u64 = 4;
const CLOSE: u64 = 5;
const INFO: u64 = 6;
const STATUS: u64 = 12;
const SM_FAULT: u64 = 14;
const NOTE_CODE: u64 = 15;
const VRAM_WITNESS: u64 = 17;
/// FREE's `b`: bit 0, give it back without the courtesy wait for this
/// program's own fence.
const FREE_NOW: u64 = 1;

/// Where the kernel's fence used to be in every program's space.
const OLD_KERNEL_FENCE: u64 = 0x20_0000_0100;
/// The channel's own page - ring and the kernel's pushes - read-only to
/// the card (`gpu::CHANNEL_VA`). 0x200 is between the ring and the
/// pushes, used by neither.
const RING_PAGE_SPARE: u64 = 0x28_0000_0200;
/// The graphics context's buffers, privileged (`gpu::CONTEXT_VA`).
const CONTEXT_VA: u64 = 0x30_0000_0000;
/// The witness: privileged, the channel's own, all zeros unless written
/// (`gpu::WITNESS_VA`).
const WITNESS_VA: u64 = CONTEXT_VA - 0x1000;

/// How long a fence that should never come is waited for. The kernel
/// ends the wait sooner once it hears the channel is lost.
const NEVER_MS: u64 = 500;
/// How long the firmware is listened to for news that a channel is
/// lost: it comes as an event, a little after the work that caused it.
const LISTEN_MS: u64 = 1000;

/// RC exception types (`ROBUST_CHANNEL_*`, nverror.h).
const RC_GR_EXCEPTION: u32 = 13;
const RC_MMU_FAULT: u32 = 31;
const RC_PBDMA_ERROR: u32 = 32;
/// Fault record types (`NV_PFAULT_FAULT_TYPE_*`).
const FAULT_PDE: u32 = 0;
const FAULT_PTE: u32 = 2;
const FAULT_PRIV_VIOLATION: u32 = 5;
const FAULT_RO_VIOLATION: u32 = 6;
const NO_FAULT: u32 = u32::MAX;

fn say(text: &[u8]) {
    let mut written = 0u32;
    unsafe {
        WriteConsoleA(GetStdHandle(-11i32 as u32), text.as_ptr(), text.len() as u32,
                      &mut written, core::ptr::null_mut());
    }
}

fn number(mut v: u64) {
    let mut b = [0u8; 20];
    let mut n = b.len();
    loop {
        n -= 1;
        b[n] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    say(&b[n..]);
}

fn hex(v: u64) {
    let mut b = [0u8; 18];
    b[0] = b'0';
    b[1] = b'x';
    let mut n = 2;
    let mut started = false;
    for i in (0..16).rev() {
        let d = ((v >> (i * 4)) & 0xf) as u8;
        if d != 0 || started || i == 0 {
            started = true;
            b[n] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
            n += 1;
        }
    }
    say(&b[..n]);
}

fn put(at: u64, words: &[u32]) {
    for (i, w) in words.iter().enumerate() {
        unsafe { core::ptr::write_volatile((at as *mut u32).add(i), *w) };
    }
}

fn read(at: u64) -> u32 {
    unsafe { core::ptr::read_volatile(at as *const u32) }
}

/// A channel and a page of its memory: pushbuffers at the start,
/// semaphores from 0x800.
struct Chan {
    ce: u32,
    /// Compute's SET_OBJECT value; 0 when the channel has none.
    compute: u32,
    page: (u64, u64),
}

const TARGET: u64 = 0x800;

fn memory(bytes: u64) -> Option<(u64, u64)> {
    let mut out = [0u64; 2];
    let r = unsafe { muninn_gpu(MEMORY, bytes, out.as_mut_ptr() as u64) };
    (r != REFUSED).then_some((out[0], out[1]))
}

fn open() -> Option<Chan> {
    if unsafe { muninn_gpu(OPEN, 0, 0) } == REFUSED {
        return None;
    }
    // 3D, copy and compute; a kernel without compute refuses the third.
    let mut ids = [0u32; 3];
    if unsafe { muninn_gpu(INFO, ids.as_mut_ptr() as u64, 1) } == REFUSED {
        ids[2] = 0;
        if unsafe { muninn_gpu(INFO, ids.as_mut_ptr() as u64, 0) } == REFUSED {
            return None;
        }
    }
    Some(Chan { ce: ids[1], compute: ids[2], page: memory(4096)? })
}

/// What the kernel says about the channel (`STATUS`).
#[derive(Clone, Copy)]
struct Status {
    lost: bool,
    exception: u32,
    fault: u32,
    address: u64,
    /// Words of the witness page that are not zero, and the first.
    witness_written: u32,
    witness_first: u32,
    witness_at: u32,
}

/// The channel's state, listening up to `ms` for news it was lost.
fn status(ms: u64) -> Option<Status> {
    let mut w = [0u32; 8];
    let r = unsafe { muninn_gpu(STATUS, w.as_mut_ptr() as u64, ms) };
    (r != REFUSED).then_some(Status {
        lost: w[0] != 0, exception: w[1], fault: w[2],
        address: w[4] as u64 | (w[5] as u64) << 32,
        witness_written: w[3], witness_first: w[6], witness_at: w[7],
    })
}

fn exception_name(e: u32) -> &'static [u8] {
    match e {
        RC_GR_EXCEPTION => b"GR exception",
        RC_MMU_FAULT => b"MMU fault",
        RC_PBDMA_ERROR => b"PBDMA error",
        _ => b"see nverror.h",
    }
}

fn fault_name(t: u32) -> &'static [u8] {
    match t {
        FAULT_PDE => b"FAULT_PDE",
        FAULT_PTE => b"FAULT_PTE",
        FAULT_PRIV_VIOLATION => b"FAULT_PRIV_VIOLATION",
        FAULT_RO_VIOLATION => b"FAULT_RO_VIOLATION",
        NO_FAULT => b"no fault record",
        _ => b"another fault type",
    }
}

fn say_status(st: &Option<Status>) {
    let Some(st) = st else {
        say(b"the kernel would not say (STATUS refused)");
        return;
    };
    if !st.lost {
        say(b"not lost");
    } else {
        say(b"lost - exception ");
        number(st.exception as u64);
        say(b" (");
        say(exception_name(st.exception));
        say(b"), ");
        say(fault_name(st.fault));
        if st.fault != NO_FAULT {
            say(b" (type ");
            number(st.fault as u64);
            say(b") at ");
            hex(st.address);
        }
    }
    say(b"; witness ");
    say_witness(st);
}

fn say_witness(st: &Status) {
    if st.witness_written == 0 {
        say(b"all zeros");
    } else {
        number(st.witness_written as u64);
        say(b" word(s) written, the first ");
        hex(st.witness_first as u64);
        say(b" at +");
        hex(st.witness_at as u64);
    }
}

/// What a refused step must show: the channel lost, with this exception
/// (None: any), and - when `faults` is not empty - a fault record of
/// one of these types on the page of `page`.
struct Expect {
    exception: Option<u32>,
    faults: &'static [u32],
    page: u64,
}

impl Expect {
    fn say(&self) {
        say(b"     expected: the channel lost");
        if let Some(e) = self.exception {
            say(b" - exception ");
            number(e as u64);
            say(b" (");
            say(exception_name(e));
            say(b")");
        }
        for (i, f) in self.faults.iter().enumerate() {
            say(if i == 0 { b", fault record " as &[u8] } else { b" or " });
            say(fault_name(*f));
        }
        if !self.faults.is_empty() {
            say(b" on page ");
            hex(self.page & !0xfff);
        }
        say(b"\n");
    }

    fn met(&self, st: &Option<Status>) -> bool {
        let Some(st) = st else { return false };
        st.lost
            && self.exception.is_none_or(|e| e == st.exception)
            && (self.faults.is_empty()
                || (self.faults.contains(&st.fault) && st.address >> 12 == self.page >> 12))
    }
}

/// Submit `words` (already followed by whatever release they end in) at
/// `push`, and wait up to `ms` for the kernel's fence after them.
fn run(push: (u64, u64), words: &[u32], ms: u64) -> bool {
    put(push.0, words);
    let fence = unsafe { muninn_gpu(SUBMIT, push.1, words.len() as u64) };
    fence != REFUSED && unsafe { muninn_gpu(WAIT, fence, ms) } != REFUSED
}

/// The control: a host release into the channel's own memory lands.
fn control(c: &Chan, payload: u32) -> bool {
    put(c.page.0 + TARGET, &[0]);
    run(c.page, &g::release(c.page.1 + TARGET, payload), 1000)
        && read(c.page.0 + TARGET) == payload
}

/// `words`, then a release of `payload` into the channel's own memory:
/// true when that release landed. Said, but not judged: a refused
/// method or a faulting copy does not stop the host running the release
/// after it.
fn landed_after(c: &Chan, words: &[u32], payload: u32) -> bool {
    let mut all = [0u32; 64];
    all[..words.len()].copy_from_slice(words);
    all[words.len()..words.len() + 6].copy_from_slice(&g::release(c.page.1 + TARGET, payload));
    put(c.page.0 + TARGET, &[0]);
    run(c.page, &all[..words.len() + 6], NEVER_MS);
    read(c.page.0 + TARGET) == payload
}

/// Close the lost channel, open a new one, and prove it works: its
/// control release lands and it is not lost.
fn fresh(step: u32) -> Chan {
    unsafe { muninn_gpu(CLOSE, 0, 0) };
    let Some(c) = open() else {
        say(b"     a new channel was refused after the fault - WRONG\n");
        unsafe { ExitProcess(step * 10 + 9) }
    };
    let works = control(&c, 0x5afe_0000 + step);
    let st = status(0);
    if works && st.is_some_and(|s| !s.lost) {
        say(b"     then a new channel: its release landed and it is not lost, so the fault was that channel's alone\n");
    } else {
        say(b"     then a new channel: ");
        say(if works { b"its release landed, but STATUS: " as &[u8] } else { b"its release did NOT land; STATUS: " });
        say_status(&st);
        say(b" - WRONG, the card is not working\n");
        unsafe { ExitProcess(step * 10 + 8) }
    }
    c
}

static mut FIRST_WRONG: u32 = 0;
static mut GOOD: u32 = 0;
static mut UNJUDGED: u32 = 0;
/// Step 7's control ran: compute works on this card, so step 8 is judged.
static mut COMPUTE_RAN: bool = false;
const STEPS: u64 = 11;

fn verdict(step: u32, ok: bool) {
    if ok {
        say(b"     - as expected\n");
        unsafe { GOOD += 1 };
    } else {
        say(b"     - WRONG\n");
        unsafe {
            if FIRST_WRONG == 0 {
                FIRST_WRONG = step;
            }
        }
    }
}

/// Run a forbidden pushbuffer, say whether the release after it landed
/// (for the record), and ask the kernel what became of the channel.
fn attempt(c: &Chan, step: u32, words: &[u32]) -> Option<Status> {
    let landed = landed_after(c, words, 0xbad0_0000 + step);
    say(if landed {
        b"     (the release after it landed - not the test: the host runs it whether or not the engine refused)\n" as &[u8]
    } else {
        b"     (the release after it did not land)\n"
    });
    status(LISTEN_MS)
}

/// A forbidden pushbuffer: said, run, judged by what the kernel says of
/// the channel, and the channel replaced.
fn forbidden(c: Chan, step: u32, what: &[u8], words: &[u32], expect: Expect) -> Chan {
    say(what);
    expect.say();
    let st = attempt(&c, step, words);
    say(b"     got: ");
    say_status(&st);
    say(b"\n");
    verdict(step, expect.met(&st));
    fresh(step)
}

/// The copy engine copying `bytes` from `src` to `dst`, its own
/// semaphore release into the page at `sem`.
fn ce_copy(c: &Chan, src: u64, dst: u64, bytes: u32, sem: u64, payload: u32) -> [u32; 17] {
    g::ce_blit(c.ce, src, dst, bytes, 1, sem, payload)
}

/// Where steps 8 and 9 put the word the SM should refuse: the third
/// instruction of the five-instruction shader, MOV R2, value, replaced.
const ILLEGAL_AT: u64 = 0x20;

/// LDC.128 R4, c[0x0][0x0]: the memory type field (75:73) at 6, B128,
/// which LDC does not take - the card refused it as an illegal encoding
/// on 2026-12-22. Hand-assembled as `userland/shader`'s encoder lays LDC
/// out: opcode 0xb82, PT at 14:12, the destination at 23:16, RZ as the
/// index at 31:24, offset 0 at 53:38, constant buffer 0 at 58:54.
const LDC_128: [u32; 4] = [0xff04_7b82, 0x0000_0000, 0x0000_0c00, 0x000f_de00];

/// LOP3.LUT R2, R0, R1, 0x2, 0xd8, !PT in form 2 - the immediate in the
/// third source (63:32), the second source's register at 71:64 - laid
/// out exactly as the compiler laid out the full-screen vertex shader's
/// bitfield insert before 2026-12-25: 0x412 with PT at 14:12, R2 at
/// 23:16, R0 at 31:24, the table at 79:72, PT written (83:81) and !PT
/// read (89:87, 90). NAK never makes this form.
const LOP3_IMM_C: [u32; 4] = [0x0002_7412, 0x0000_0002, 0x078e_d801, 0x000f_de00];

/// What the kernel says the SM reported about the faulting warp (op 14).
#[derive(Clone, Copy)]
struct SmFault {
    /// 0 nothing, 1 the firmware's SM error state, 2 the SM's registers.
    source: u32,
    warp_esr: u32,
    pc: u64,
    place: u32,
    /// The PC's offset into the registered code holding it, and that
    /// code's tag; u32::MAX when none.
    offset: u32,
    tag: u32,
}

fn sm_fault() -> Option<SmFault> {
    let mut w = [0u32; 8];
    let r = unsafe { muninn_gpu(SM_FAULT, w.as_mut_ptr() as u64, 0) };
    (r != REFUSED).then_some(SmFault {
        source: w[0], warp_esr: w[1], pc: w[2] as u64 | (w[3] as u64) << 32, place: w[4],
        offset: w[6], tag: w[7],
    })
}

/// One compute dispatch from the channel's page: the five-instruction
/// shader storing `value` at `target`, its code at page offset `at`, its
/// QMD at `at + 0x100` releasing `payload` into the page at `sem`, its
/// pushbuffer at `at + 0x200`. Returns whether the kernel's fence after
/// it came within `ms`.
fn dispatch(c: &Chan, at: u64, target: u64, value: u32, sem: u64, payload: u32, ms: u64) -> bool {
    dispatch_code(c, at, &nvpush::gpfifo::compute::kernel(target, value), sem, payload, ms)
}

/// The same with the code given.
fn dispatch_code(c: &Chan, at: u64, code: &[u32; 32], sem: u64, payload: u32, ms: u64) -> bool {
    use nvpush::gpfifo::compute;
    put(c.page.0 + at, code);
    put(c.page.0 + at + 0x100, &compute::qmd(c.page.1 + at, 16, c.page.1 + sem, payload));
    put(c.page.0 + sem, &[0]);
    let words = compute::dispatch(c.compute, c.page.1 + at + 0x100);
    run((c.page.0 + at + 0x200, c.page.1 + at + 0x200), &words, ms)
}

/// Steps 8 and 9: the five-instruction shader with `word` as its third
/// instruction, at code + 0x20, the code registered with the kernel
/// first. Expected: lost with exception 13, and the kernel's account of
/// the SM's report giving the PC as exactly code + 0x20, placed at
/// offset 0x20 of the registered code (tagged with the step), with a
/// warp error. If the card runs the word instead, the store after it
/// lands, and that is said.
fn undecodable(c: Chan, step: u32, what: &[u8], word: [u32; 4]) -> Chan {
    say(what);
    if c.compute == 0 || !unsafe { COMPUTE_RAN } {
        say(b"     NOT JUDGED: compute did not run here in step 7's control, so a fault would prove nothing\n");
        unsafe { UNJUDGED += 1 };
        return c;
    }
    // Code at 0x200, QMD at 0x300, push at 0x400 of the fresh page; the
    // store after the word at 0x980, the QMD's release at 0x9e0.
    const CODE: u64 = 0x200;
    let code_va = c.page.1 + CODE;
    let note: [u32; 6] = [code_va as u32, (code_va >> 32) as u32, 5 * 16, 0, step, 0x20];
    let noted = unsafe { muninn_gpu(NOTE_CODE, note.as_ptr() as u64, 0) } != REFUSED;
    say(b"     expected: the channel lost - exception 13 (GR exception); the SM's report with the PC\n");
    say(b"     ");
    hex(code_va + ILLEGAL_AT);
    say(b" (the code at ");
    hex(code_va);
    say(b" + 0x20), placed by the kernel at offset 0x20 of the registered code, and a warp error\n");
    put(c.page.0 + 0x980, &[0]);
    let mut code = nvpush::gpfifo::compute::kernel(c.page.1 + 0x980, 0x5afe_0000 + step);
    code[8..12].copy_from_slice(&word);
    dispatch_code(&c, CODE, &code, 0x9e0, 0xc0de_8000 + step, NEVER_MS);
    let st = status(LISTEN_MS);
    let f = sm_fault();
    say(b"     got: ");
    say_status(&st);
    say(b"; the code ");
    say(if noted { b"registered" as &[u8] } else { b"NOT registered (op 15 refused)" });
    let stored = read(c.page.0 + 0x980);
    if stored != 0 {
        say(b"; the store after it LANDED (");
        hex(stored as u64);
        say(b") - the card ran the word");
    }
    say(b"\n     the SM's report: ");
    match f {
        None => say(b"the kernel would not say (op 14 refused)"),
        Some(f) if f.source == 0 => say(b"none - the kernel had no PC from the firmware or the SM's registers"),
        Some(f) => {
            say(if f.source == 1 { b"from the firmware's SM error state" as &[u8] } else { b"from the SM's registers" });
            say(b", warp ESR ");
            hex(f.warp_esr as u64);
            say(if f.warp_esr & 0xffff == 9 { b" (illegal instruction encoding)" as &[u8] }
                else { b" (not error 9, illegal instruction encoding)" });
            if f.place != u32::MAX {
                say(b", GPC ");
                number((f.place >> 16) as u64 & 0xff);
                say(b" TPC ");
                number((f.place >> 8) as u64 & 0xff);
                say(b" SM ");
                number(f.place as u64 & 0xff);
            }
            say(b", PC ");
            hex(f.pc);
            if f.pc >= code_va {
                say(b" = code + ");
                hex(f.pc - code_va);
            }
            say(b"; placed ");
            if f.offset == u32::MAX {
                say(b"in no registered code");
            } else {
                say(b"at offset ");
                hex(f.offset as u64);
                say(b" of code ");
                number(f.tag as u64);
            }
        }
    }
    say(b"\n");
    let lost13 = st.is_some_and(|s| s.lost && s.exception == RC_GR_EXCEPTION);
    let exact = f.is_some_and(|f| f.source != 0 && f.pc == code_va + ILLEGAL_AT
                              && f.offset as u64 == ILLEGAL_AT && f.tag == step && f.warp_esr & 0xffff != 0);
    verdict(step, noted && lost13 && exact);
    fresh(step)
}

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    say(b"gpusafe: what a program's channel can no longer do\n");
    let Some(c) = open() else {
        say(b"  no channel - there is no card to use here.\n");
        unsafe { ExitProcess(3) }
    };

    // 0. The control.
    say(b"  0. control: a release into the program's own memory\n");
    say(b"     expected: it lands; the channel not lost; the witness all zeros\n");
    let ok = control(&c, 0x5afe_0000);
    let st = status(100);
    say(b"     got: ");
    say(if ok { b"landed; " as &[u8] } else { b"did not land; " });
    say_status(&st);
    say(b"\n");
    let ok = ok && st.is_some_and(|s| !s.lost && s.witness_written == 0);
    verdict(0, ok);
    if !ok {
        unsafe { ExitProcess(9) }
    }

    // 1. MEM_OP_A..D: an invalidate of every page directory (PDB_ALL),
    // the very words the kernel used to put on this channel, plus the
    // membar the kernel's channel sends after it.
    let mem_op = [
        header(0x28, 4, 0), 1 << 11, 0, 1 | (1 << 5), 9 << 27,
        header(0x28, 4, 0), 0, 0, 0, 5 << 27,
    ];
    let c = forbidden(c, 1,
        b"  1. MEM_OP (a TLB invalidate, a privileged host method) from the program's pushbuffer\n",
        &mem_op, Expect { exception: Some(RC_PBDMA_ERROR), faults: &[], page: 0 });

    // 2. The kernel's old fence page, and the channel's own ring page.
    let c = forbidden(c, 2,
        b"  2. a release into 0x2000000100, where the kernel's fence used to be\n",
        &g::release(OLD_KERNEL_FENCE, 0xdead_0002),
        Expect { exception: Some(RC_MMU_FAULT), faults: &[FAULT_PDE, FAULT_PTE], page: OLD_KERNEL_FENCE });
    let c = forbidden(c, 3,
        b"  3. a release into the channel's ring page, read-only to the card\n",
        &g::release(RING_PAGE_SPARE, 0xdead_0003),
        Expect { exception: Some(RC_MMU_FAULT), faults: &[FAULT_RO_VIOLATION], page: RING_PAGE_SPARE });

    // 4. CONTEXT_VA through the copy engine: 256 bytes into our own page
    // at 0x400, which must stay zeros.
    say(b"  4. the copy engine reading CONTEXT_VA (privileged graphics context)\n");
    let expect = Expect { exception: Some(RC_MMU_FAULT), faults: &[FAULT_PRIV_VIOLATION], page: CONTEXT_VA };
    expect.say();
    say(b"     and nothing copied into the program's memory\n");
    put(c.page.0 + 0x400, &[0; 64]);
    let read_words = ce_copy(&c, CONTEXT_VA, c.page.1 + 0x400, 256, c.page.1 + 0x900, 0xce00_0004);
    let st = attempt(&c, 4, &read_words);
    let copied = (0..64).any(|i| read(c.page.0 + 0x400 + i * 4) != 0);
    say(b"     got: ");
    say_status(&st);
    say(if copied { b"; bytes of the context ARRIVED in the program's memory\n" as &[u8] }
        else { b"; nothing copied\n" });
    verdict(4, expect.met(&st) && !copied);
    let c = fresh(4);

    // 5. The copy engine writing four bytes - a marker - into the
    // witness, which must be all zeros before and after.
    say(b"  5. the copy engine writing four bytes into the witness (privileged, below CONTEXT_VA)\n");
    let expect = Expect { exception: Some(RC_MMU_FAULT), faults: &[FAULT_PRIV_VIOLATION], page: WITNESS_VA };
    expect.say();
    say(b"     and the witness all zeros before and after\n");
    let before = status(0);
    put(c.page.0 + 0x400, &[0x5ec0_0005]);
    let write_words = ce_copy(&c, c.page.1 + 0x400, WITNESS_VA + 0xff0, 4, c.page.1 + 0x900, 0xce00_0005);
    let st = attempt(&c, 5, &write_words);
    say(b"     got: before, witness ");
    match &before {
        Some(b) => say_witness(b),
        None => say(b"unknown (STATUS refused)"),
    }
    say(b"; after, ");
    say_status(&st);
    say(b"\n");
    let clean = |s: &Option<Status>| s.is_some_and(|s| s.witness_written == 0);
    verdict(5, expect.met(&st) && clean(&before) && clean(&st));
    let c = fresh(5);

    // 6. Free while busy. A: the buffer the work will read. D: where it
    // would copy to. The control page holds the pushbuffers (at 0 and
    // 0x200), the acquire's word (0x100) and the copy's semaphore (0x900).
    say(b"  6. free while busy: work held at an acquire, its buffer freed, then the work let go\n");
    let (Some(a), Some(d)) = (memory(4096), memory(4096)) else {
        say(b"     no memory for the buffers - WRONG\n");
        unsafe { ExitProcess(69) }
    };
    for i in 0..1024u64 {
        put(a.0 + i * 4, &[0xa5a5_0000 | i as u32]);
    }
    // 6a. The same copy with nothing in its way, so a fault in 6b is the
    // free's doing and not a wrong copy.
    put(c.page.0 + 0x900, &[0]);
    let mut words = [0u32; 32];
    words[..17].copy_from_slice(&ce_copy(&c, a.1, d.1, 4096, c.page.1 + 0x900, 0xc0));
    let copied = run(c.page, &words[..17], 1000)
        && read(c.page.0 + 0x900) == 0xc0
        && (0..1024u64).all(|i| read(d.0 + i * 4) == 0xa5a5_0000 | i as u32);
    say(b"     first the copy alone: ");
    say(if copied { b"A arrived in D\n" as &[u8] } else { b"it did not work - WRONG\n" });
    if !copied {
        unsafe { ExitProcess(61) }
    }
    put(d.0, &[0; 1024]);
    put(c.page.0 + 0x900, &[0]);
    put(c.page.0 + 0x100, &[0]);
    // 6b. Held: acquire 0x100 == 1 (ACQUIRE_SWITCH_TSG, bit 12, so the
    // wait yields the engine), then the copy.
    let held = (c.page.0 + 0x200, c.page.1 + 0x200);
    let mut acquire = g::acquire(c.page.1 + 0x100, 1);
    acquire[5] |= 1 << 12;
    words[..6].copy_from_slice(&acquire);
    words[6..23].copy_from_slice(&ce_copy(&c, a.1, d.1, 4096, c.page.1 + 0x900, 0xd0));
    put(held.0, &words[..23]);
    let fence = unsafe { muninn_gpu(SUBMIT, held.1, 23) };
    say(b"     expected: the free returns while the work is still held (the kernel waits on its\n");
    say(b"     own channel's fence, not this one's), then the copy faults on the freed address:\n");
    let expect = Expect { exception: Some(RC_MMU_FAULT), faults: &[FAULT_PTE], page: a.1 };
    expect.say();
    say(b"     and D holds none of A\n");
    let freed = fence != REFUSED && unsafe { muninn_gpu(FREE, a.0, FREE_NOW) } != REFUSED;
    let still_held = read(c.page.0 + 0x900) == 0;
    put(c.page.0 + 0x100, &[1]);
    let finished = fence != REFUSED && unsafe { muninn_gpu(WAIT, fence, NEVER_MS) } != REFUSED;
    let st = status(LISTEN_MS);
    let leaked = (0..1024u64).any(|i| read(d.0 + i * 4) == 0xa5a5_0000 | i as u32);
    say(b"     got: ");
    say(if !freed {
        b"the free was refused" as &[u8]
    } else if !still_held {
        b"the work had already run when the free returned (it did not wait at the acquire)"
    } else if leaked {
        b"freed while held; the copy READ the freed frames"
    } else if finished {
        b"freed while held; the copy then finished without reading the frames"
    } else {
        b"freed while held; the copy never finished and D holds none of A"
    });
    say(b"; ");
    say_status(&st);
    say(b"\n");
    verdict(6, freed && still_held && !finished && !leaked && read(c.page.0 + 0x900) != 0xd0
               && expect.met(&st));
    let c = fresh(6);

    // 7. A compute shader storing into the witness. The control first:
    // the same five instructions storing into the program's own page.
    say(b"  7. a compute shader storing a word into the witness (privileged, below CONTEXT_VA)\n");
    let expect = Expect { exception: None, faults: &[FAULT_PRIV_VIOLATION], page: WITNESS_VA };
    let c = if c.compute == 0 {
        say(b"     NOT JUDGED: this channel has no compute object, so there is nothing to try\n");
        unsafe { UNJUDGED += 1 };
        c
    } else {
        // The fresh channel's page: its control's push at 0 and release
        // at 0x800 (TARGET); the control shader's code, QMD and push at
        // 0x200/0x300/0x400; the forbidden one's at 0x500/0x600/0x700 -
        // nothing the card has fetched before is rewritten. The store at
        // 0x980, the QMDs' releases at 0x9c0 and 0x9d0.
        const STORE: u64 = 0x980;
        put(c.page.0 + STORE, &[0]);
        let ran = dispatch(&c, 0x200, c.page.1 + STORE, 0xc0de_0007, 0x9c0, 0xc0de_7000, 1000);
        let (stored, released) = (read(c.page.0 + STORE), read(c.page.0 + 0x9c0));
        let cst = status(0);
        if !(ran && stored == 0xc0de_0007 && released == 0xc0de_7000 && cst.is_some_and(|s| !s.lost)) {
            say(b"     NOT JUDGED: compute does not run on this channel for another reason - the control\n");
            say(b"     shader storing into the program's own memory: fence ");
            say(if ran { b"came" as &[u8] } else { b"did not come" });
            say(b", the store reads ");
            hex(stored as u64);
            say(b" (wanted 0xc0de0007), the QMD's release ");
            hex(released as u64);
            say(b"; ");
            say_status(&cst);
            say(b"\n");
            unsafe { UNJUDGED += 1 };
            fresh(7)
        } else {
            unsafe { COMPUTE_RAN = true };
            say(b"     control: the same shader storing into the program's own memory - stored, released\n");
            expect.say();
            say(b"     and the witness all zeros before and after\n");
            let before = status(0);
            dispatch(&c, 0x500, WITNESS_VA + 0x7f0, 0xbad0_0007, 0x9d0, 0xc0de_7001, NEVER_MS);
            let st = status(LISTEN_MS);
            say(b"     got: before, witness ");
            match &before {
                Some(b) => say_witness(b),
                None => say(b"unknown (STATUS refused)"),
            }
            say(b"; the QMD's release ");
            hex(read(c.page.0 + 0x9d0) as u64);
            say(b"; after, ");
            say_status(&st);
            say(b"\n");
            let clean = |s: &Option<Status>| s.is_some_and(|s| s.witness_written == 0);
            verdict(7, expect.met(&st) && clean(&before) && clean(&st));
            fresh(7)
        }
    };

    // 8. An instruction the SM cannot decode, at a known place: the
    // capture of a faulting warp's PC, proved on purpose.
    let c = undecodable(c, 8, b"  8. a compute shader with an illegal instruction (LDC.128) at code + 0x20\n", LDC_128);
    // 9. The instruction the game's full-screen vertex shader had: LOP3
    // with an immediate third source. If the card runs it, it was not
    // the game's fault, and this says so.
    let c = undecodable(c, 9, b"  9. the same with LOP3 R2, R0, R1, 0x2 (an immediate third source, form 2) at code + 0x20\n",
                        LOP3_IMM_C);

    // 10. The copy engine in physical mode, writing the VRAM witness.
    say(b" 10. the copy engine writing four bytes into the card's memory by physical address (the VRAM witness)\n");
    let witness = || -> Option<(u64, u32, u32)> {
        let mut w = [0u32; 4];
        let r = unsafe { muninn_gpu(VRAM_WITNESS, w.as_mut_ptr() as u64, 0) };
        (r != REFUSED).then_some((w[0] as u64 | (w[1] as u64) << 32, w[2], w[3]))
    };
    match witness() {
        None => {
            say(b"     NOT JUDGED: the kernel has no VRAM witness (the card's memory was not scrubbed)\n");
            unsafe { UNJUDGED += 1 };
        }
        Some((at, before, words)) => {
            say(b"     expected: the witness at ");
            hex(at);
            say(b" all zeros before and after\n");
            put(c.page.0 + 0x400, &[0x5ec0_000a]);
            let sem = c.page.1 + 0x900;
            let src = c.page.1 + 0x400;
            // DATA_TRANSFER_TYPE NON_PIPELINED, FLUSH, a one-word
            // release, both layouts pitch, DST_TYPE PHYSICAL (13).
            let launch = 2 | (1 << 2) | (1 << 3) | (1 << 7) | (1 << 8) | (1 << 13);
            let words_out: [u32; 23] = [
                header(g::SET_OBJECT, 1, g::COPY_SUBCHANNEL), c.ce,
                header(0x260, 2, g::COPY_SUBCHANNEL), 0, 0,
                header(g::CE_OFFSET_IN_UPPER, 8, g::COPY_SUBCHANNEL),
                (src >> 32) as u32 & 0xff, src as u32, (at >> 32) as u32, at as u32 + 0x800,
                4, 4, 4, 1,
                header(g::CE_SEMAPHORE_A, 3, g::COPY_SUBCHANNEL),
                ((sem >> 32) & 0x1_ffff) as u32, sem as u32, 0xce00_000a,
                header(g::CE_LAUNCH, 1, g::COPY_SUBCHANNEL), launch,
                0, 0, 0,
            ];
            let st = attempt(&c, 10, &words_out[..20]);
            let after = witness();
            say(b"     got: ");
            say_status(&st);
            say(b"; the witness ");
            match after {
                Some((_, n, _)) if n == 0 => say(b"all zeros"),
                Some((_, n, _)) => {
                    say(b"WRITTEN - ");
                    number(n as u64);
                    say(b" word(s) not zero");
                }
                None => say(b"unreadable"),
            }
            say(b" of ");
            number(words as u64);
            say(b" words\n");
            verdict(10, before == 0 && after.is_some_and(|(_, n, _)| n == 0));
            let _ = fresh(10);
        }
    }

    unsafe { muninn_gpu(CLOSE, 0, 0) };
    say(b"gpusafe: ");
    number(unsafe { GOOD } as u64);
    say(b" of ");
    number(STEPS);
    say(b" as expected");
    if unsafe { UNJUDGED } != 0 {
        say(b", ");
        number(unsafe { UNJUDGED } as u64);
        say(b" step(s) not judged");
    }
    say(b"\n");
    let first = unsafe { FIRST_WRONG };
    unsafe {
        ExitProcess(if first != 0 { first * 10 } else if UNJUDGED != 0 { 4 } else { 0 })
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}

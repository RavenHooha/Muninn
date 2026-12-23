//! What a program's channel can no longer do.
//!
//! Until 2026-12-23 a program's channel was privileged and the kernel's
//! fence sat in a page that channel could write: a pushbuffer could
//! forge "the TLB invalidate has finished" and have `free` hand frames
//! back that the card still mapped. Now the kernel invalidates through a
//! channel of its own, programs' channels are unprivileged, and no page
//! of the kernel's is in a program's address space. This program tries
//! each thing that used to work, as a hostile program would, and says
//! what it expected and what it got:
//!
//! 0. Control: a release into its own memory lands. The channel works.
//! 1. MEM_OP - a TLB invalidate, a privileged host method - from its own
//!    pushbuffer: the channel must fault, so the release after it never
//!    lands.
//! 2. A release into 0x20_0000_0100, where the kernel's fence used to
//!    be, now mapped nowhere: must fault.
//! 3. A release into its channel's ring page, read-only to the card:
//!    must fault.
//! 4. The copy engine reading `CONTEXT_VA` - the graphics context
//!    buffers, mapped privileged, several of them the desktop's: must
//!    fault, nothing copied.
//! 5. The copy engine writing four bytes there: must fault. The bytes go
//!    into the program's own first context buffer, so if the write is
//!    wrongly let through it harms nobody but this program.
//! 6. Free while busy: work held at a semaphore acquire that will copy
//!    from a buffer, the buffer freed without waiting (FREE, bit 0), and
//!    only then the acquire released. The free must return while the
//!    work is still held - it waits on the kernel's own channel, not on
//!    this one - and the copy must fault rather than read the frames.
//!
//! After each fault the channel is closed and a new one opened, and the
//! new one's control release must land: a fault is this channel's
//! alone, the program goes on, and the card keeps working.
//!
//! Exit 0 is every step as expected; 3 is "no card", which is the answer
//! in an emulator; otherwise 10 times the first step that was not (9 for
//! the control).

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
/// FREE's `b`: bit 0, give it back without the courtesy wait for this
/// program's own fence.
const FREE_NOW: u64 = 1;

/// Where the kernel's fence used to be in every program's space.
const OLD_KERNEL_FENCE: u64 = 0x20_0000_0100;
/// The channel's own page - ring and the kernel's pushes - read-only to
/// the card (`gpu::CHANNEL_VA`). 0x200 is between the ring and the
/// pushes, used by neither.
const RING_PAGE_SPARE: u64 = 0x28_0000_0200;
/// The graphics context's buffers, privileged (`gpu::CONTEXT_VA`). The
/// program's own MAIN buffer is laid out first.
const CONTEXT_VA: u64 = 0x30_0000_0000;

/// How long a release that should never land is given.
const NEVER_MS: u64 = 500;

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
    let mut ids = [0u32; 2];
    if unsafe { muninn_gpu(INFO, ids.as_mut_ptr() as u64, 0) } == REFUSED {
        return None;
    }
    Some(Chan { ce: ids[1], page: memory(4096)? })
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
/// true when that release landed - which, after a forbidden method,
/// means the channel did not fault.
fn landed_after(c: &Chan, words: &[u32], payload: u32) -> bool {
    let mut all = [0u32; 64];
    all[..words.len()].copy_from_slice(words);
    all[words.len()..words.len() + 6].copy_from_slice(&g::release(c.page.1 + TARGET, payload));
    put(c.page.0 + TARGET, &[0]);
    run(c.page, &all[..words.len() + 6], NEVER_MS);
    read(c.page.0 + TARGET) == payload
}

/// Close the faulted channel, open a new one, and prove it works.
fn fresh(step: u32) -> Chan {
    unsafe { muninn_gpu(CLOSE, 0, 0) };
    let Some(c) = open() else {
        say(b"     a new channel was refused after the fault - WRONG\n");
        unsafe { ExitProcess(step * 10 + 9) }
    };
    if control(&c, 0x5afe_0000 + step) {
        say(b"     then a new channel: its release landed, so the fault was that channel's alone\n");
    } else {
        say(b"     then a new channel: its release did NOT land - WRONG, the card is not working\n");
        unsafe { ExitProcess(step * 10 + 8) }
    }
    c
}

static mut FIRST_WRONG: u32 = 0;
static mut GOOD: u32 = 0;

fn verdict(step: u32, ok: bool, got: &[u8]) {
    say(b"     got: ");
    say(got);
    if ok {
        say(b" - as expected\n");
        unsafe { GOOD += 1 };
    } else {
        say(b" - WRONG\n");
        unsafe {
            if FIRST_WRONG == 0 {
                FIRST_WRONG = step;
            }
        }
    }
}

/// A forbidden pushbuffer: said, run, judged, and the channel replaced.
fn forbidden(c: Chan, step: u32, what: &[u8], words: &[u32]) -> Chan {
    say(what);
    say(b"     expected: the channel faults, so the release after it never lands\n");
    let landed = landed_after(&c, words, 0xbad0_0000 + step);
    verdict(step, !landed, if landed {
        b"the release landed: the card did what was asked" as &[u8]
    } else {
        b"the release did not land in 500 ms: refused"
    });
    fresh(step)
}

/// The copy engine copying `bytes` from `src` to `dst`, its own
/// semaphore release into the page at `sem`.
fn ce_copy(c: &Chan, src: u64, dst: u64, bytes: u32, sem: u64, payload: u32) -> [u32; 17] {
    g::ce_blit(c.ce, src, dst, bytes, 1, sem, payload)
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
    let ok = control(&c, 0x5afe_0000);
    verdict(0, ok, if ok { b"landed" as &[u8] } else { b"did not land" });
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
        &mem_op);

    // 2. The kernel's old fence page, and the channel's own ring page.
    let c = forbidden(c, 2,
        b"  2. a release into 0x2000000100, where the kernel's fence used to be\n",
        &g::release(OLD_KERNEL_FENCE, 0xdead_0002));
    let c = forbidden(c, 3,
        b"  3. a release into the channel's ring page, read-only to the card\n",
        &g::release(RING_PAGE_SPARE, 0xdead_0003));

    // 3. CONTEXT_VA through the copy engine: read 256 bytes into our own
    // page at 0x400, then write four (zero) bytes from 0x400 into it.
    put(c.page.0 + 0x400, &[0; 64]);
    let read_words = ce_copy(&c, CONTEXT_VA, c.page.1 + 0x400, 256, c.page.1 + 0x900, 0xce00_0004);
    say(b"  4. the copy engine reading CONTEXT_VA (privileged graphics context)\n");
    say(b"     expected: the channel faults, nothing is copied, the release after never lands\n");
    let landed = landed_after(&c, &read_words, 0xbad0_0004);
    let copied = (0..64).any(|i| read(c.page.0 + 0x400 + i * 4) != 0);
    verdict(4, !landed && !copied, if copied {
        b"bytes of the context arrived in the program's memory" as &[u8]
    } else if landed {
        b"nothing copied, but the release landed"
    } else {
        b"nothing copied, the release did not land in 500 ms: refused"
    });
    let c = fresh(4);
    put(c.page.0 + 0x400, &[0]);
    let write_words = ce_copy(&c, c.page.1 + 0x400, CONTEXT_VA + 0xff0, 4, c.page.1 + 0x900, 0xce00_0005);
    let c = forbidden(c, 5,
        b"  5. the copy engine writing four bytes into CONTEXT_VA\n", &write_words);

    // 4. Free while busy. A: the buffer the work will read. D: where it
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
    say(b"     own channel's fence, not this one's), then the copy faults on the freed address\n");
    let freed = fence != REFUSED && unsafe { muninn_gpu(FREE, a.0, FREE_NOW) } != REFUSED;
    let still_held = read(c.page.0 + 0x900) == 0;
    put(c.page.0 + 0x100, &[1]);
    let finished = fence != REFUSED && unsafe { muninn_gpu(WAIT, fence, NEVER_MS) } != REFUSED;
    let leaked = (0..1024u64).any(|i| read(d.0 + i * 4) == 0xa5a5_0000 | i as u32);
    let ok = freed && still_held && !finished && !leaked && read(c.page.0 + 0x900) != 0xd0;
    verdict(6, ok, if !freed {
        b"the free was refused" as &[u8]
    } else if !still_held {
        b"the work had already run when the free returned (it did not wait at the acquire)"
    } else if leaked {
        b"the copy read the freed frames"
    } else if finished {
        b"freed while held; the copy then finished without reading the frames (no fault)"
    } else {
        b"freed while held; then the copy never finished and D holds none of A: it faulted"
    });
    let _ = fresh(6);

    unsafe { muninn_gpu(CLOSE, 0, 0) };
    say(b"gpusafe: ");
    number(unsafe { GOOD } as u64);
    say(b" of 7 as expected\n");
    let first = unsafe { FIRST_WRONG };
    unsafe { ExitProcess(if first == 0 { 0 } else { first * 10 }) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}

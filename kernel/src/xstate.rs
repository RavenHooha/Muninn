//! The vector registers a thread owns, and the one way they are saved.
//!
//! A Windows program on a processor with AVX uses AVX: the processor's
//! CPUID says it has it, Windows always turns it on, and a compiler
//! that sees both - Wwise's, Burst's - emits VEX instructions from a
//! function's prologue onwards. With the instructions advertised but
//! not enabled, every one of them is an invalid opcode. So this kernel
//! enables what Windows enables, and saves what it enables:
//!
//! - **XSAVE** when the processor has it: CR4.OSXSAVE on every core and
//!   XCR0 = x87 | SSE, plus AVX when the processor has that too. Nothing
//!   else - not AVX-512, not AMX, not MPX - because a component that is
//!   enabled has to be saved, restored and carried through every
//!   CONTEXT, and only these three are. A program asking CPUID sees
//!   OSXSAVE set (the processor reflects CR4) and XGETBV answering this
//!   mask, which is the whole of how it decides whether AVX is usable.
//! - **FXSAVE** when it does not - an old processor, or an emulator's CPU
//!   model without XSAVE - and then CPUID truthfully says no OSXSAVE and
//!   every AVX check in a program comes out "no".
//!
//! Either way a thread's state is one image of `AREA` bytes, 64-byte
//! aligned, in the standard (non-compacted) XSAVE layout: the 512-byte
//! FXSAVE region first, which is exactly what `context.rs` hands out as
//! `FltSave`, then the 64-byte header at 512, then the upper halves of
//! YMM0-15 at 576. In FXSAVE mode only the first 512 bytes mean
//! anything. Plain `xsave`, not `xsaveopt` or `xsavec`: those may skip
//! writing a component that is in its initial state or unmodified, and
//! the image is read by `GetThreadContext` and written by
//! `SetThreadContext`, which want every byte to be the register's.
//!
//! The kernel itself is built soft-float (`x86_64-unknown-none`) and has
//! no vector instructions but the ones in this file and the `fxsave`
//! that measures MXCSR's mask, so nothing it does between a program
//! leaving ring 3 and going back touches an upper half.

use core::sync::atomic::{AtomicU64, AtomicU8, Ordering};

/// Bytes in a thread's save image. Enough for x87, SSE and AVX in the
/// standard layout (832); a processor reporting more for that set is
/// not given AVX (`decide`).
pub const AREA: usize = 1024;
/// Where the XSAVE header starts in an image, and where AVX's upper
/// halves start: both fixed by the standard layout, and `decide` checks
/// the processor's CPUID.0xD agrees before it enables anything.
pub const HEADER: usize = 512;
pub const YMM_HI: usize = 576;
pub const YMM_LEN: usize = 256;

/// The x87, SSE and AVX bits of XCR0 and an XSAVE header's XSTATE_BV.
pub const X87: u64 = 1;
pub const SSE: u64 = 2;
pub const AVX: u64 = 4;

const UNDECIDED: u8 = 0;
const FX: u8 = 1;
const XSAVE: u8 = 2;

static MODE: AtomicU8 = AtomicU8::new(UNDECIDED);
/// What XCR0 is set to on every core in XSAVE mode; 3 (x87 | SSE) in
/// FXSAVE mode, which is what those two instructions cover.
static MASK: AtomicU64 = AtomicU64::new(X87 | SSE);
/// CPUID.0xD.0:EBX once XCR0 was set - the size of an image for the
/// enabled set, as the processor says it. Zero in FXSAVE mode. Reported,
/// and used only to refuse AVX to a processor that wants more room than
/// an image has: a hypervisor can report it stale.
static SIZE: AtomicU64 = AtomicU64::new(0);
/// Why FXSAVE was chosen, for the boot line.
static WHY_FX: AtomicU8 = AtomicU8::new(0);

/// A 64-byte-aligned image, for a save that does not live in a thread.
#[repr(C, align(64))]
pub struct Image(pub [u8; AREA]);

impl Image {
    pub const fn zeroed() -> Self {
        Image([0u8; AREA])
    }
}

fn cpuid(leaf: u32, sub: u32) -> core::arch::x86_64::CpuidResult {
    core::arch::x86_64::__cpuid_count(leaf, sub)
}

/// Decides, once, on the boot processor, what this machine gets - and
/// for XSAVE, turns it on there before saying so. `MODE` becomes XSAVE
/// only after CR4.OSXSAVE and XCR0 are set, so no `save` can run an
/// XSAVE on a core that would call it an invalid opcode.
fn decide_and_enable() {
    let max = cpuid(0, 0).eax;
    let one = cpuid(1, 0);
    let has_xsave = one.ecx & (1 << 26) != 0;
    let has_avx = one.ecx & (1 << 28) != 0;
    if !has_xsave || max < 0xD {
        WHY_FX.store(1, Ordering::Relaxed);
        MODE.store(FX, Ordering::Release);
        return;
    }
    let d = cpuid(0xD, 0);
    let supported = (d.edx as u64) << 32 | d.eax as u64;
    if supported & (X87 | SSE) != (X87 | SSE) {
        WHY_FX.store(2, Ordering::Relaxed);
        MODE.store(FX, Ordering::Release);
        return;
    }
    let mut mask = X87 | SSE;
    if has_avx && supported & AVX != 0 {
        // AVX's place and size in the standard layout. Architecturally
        // 576 and 256; anything else and this file's constants, and the
        // CONTEXT layout built on them, would be wrong - so no AVX.
        let y = cpuid(0xD, 2);
        if y.ebx as usize == YMM_HI && y.eax as usize == YMM_LEN {
            mask |= AVX;
        }
    }
    unsafe {
        use x86_64::registers::control::{Cr4, Cr4Flags};
        Cr4::update(|f| f.insert(Cr4Flags::OSXSAVE));
        xsetbv(mask);
    }
    if cpuid(0xD, 0).ebx as usize > AREA && mask & AVX != 0 {
        // A processor that wants more room than an image has for this
        // set: give up AVX rather than let a save run past the image.
        mask &= !AVX;
        unsafe { xsetbv(mask) };
    }
    SIZE.store(cpuid(0xD, 0).ebx as u64, Ordering::Relaxed);
    MASK.store(mask, Ordering::Relaxed);
    MODE.store(XSAVE, Ordering::Release);
}

/// Turns on what was decided, on the calling core. The boot processor
/// decides; every core after it sets exactly the same XCR0 and nothing is
/// re-decided per core - a core that saved with a narrower mask than its
/// neighbours would lose upper halves, and one handed an image naming a
/// component its XCR0 lacks would fault restoring it in ring 0. A core
/// that does not end up with that XCR0 stops the boot here, where it is
/// a clear message rather than a fault in a program much later.
pub fn enable_here() {
    if MODE.load(Ordering::Acquire) == UNDECIDED {
        decide_and_enable();
        return;
    }
    if MODE.load(Ordering::Acquire) != XSAVE {
        return;
    }
    let mask = MASK.load(Ordering::Relaxed);
    unsafe {
        use x86_64::registers::control::{Cr4, Cr4Flags};
        Cr4::update(|f| f.insert(Cr4Flags::OSXSAVE));
        xsetbv(mask);
    }
    let here = xgetbv();
    if here != Some(mask) {
        panic!("this core's XCR0 is {:?}, the boot processor's {:#x}", here, mask);
    }
}

unsafe fn xsetbv(mask: u64) {
    unsafe {
        core::arch::asm!(
            "xsetbv",
            in("ecx") 0u32,
            in("eax") mask as u32,
            in("edx") (mask >> 32) as u32,
            options(nostack, preserves_flags),
        );
    }
}

/// Whether threads are saved with XSAVE.
pub fn xsave() -> bool {
    MODE.load(Ordering::Relaxed) == XSAVE
}

/// XCR0 as set on every core (3 in FXSAVE mode).
pub fn enabled() -> u64 {
    MASK.load(Ordering::Relaxed)
}

/// The enabled components beyond x87 and SSE - the ones a CONTEXT
/// carries in its XSTATE part rather than in `FltSave`. AVX or nothing.
pub fn extended() -> u64 {
    if xsave() { enabled() & !(X87 | SSE) } else { 0 }
}

/// What the processor reads back from XCR0 on this core right now, for
/// the check in `enable_here` that every core agrees. None in FXSAVE mode, where XGETBV
/// is an invalid opcode.
pub fn xgetbv() -> Option<u64> {
    if !xsave() {
        return None;
    }
    let (lo, hi): (u32, u32);
    unsafe {
        core::arch::asm!("xgetbv", in("ecx") 0u32, out("eax") lo, out("edx") hi,
                         options(nostack, preserves_flags, nomem));
    }
    Some((hi as u64) << 32 | lo as u64)
}

/// One line for the boot transcript, without allocating: it is printed
/// before the heap is up.
pub struct Describe;

impl core::fmt::Display for Describe {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        if xsave() {
            let m = enabled();
            // Both sizes: the processor's word for it, and what the
            // standard layout says the enabled set takes. Under a
            // hypervisor the first can be stale - WHPX reports 576 with
            // AVX enabled, the size for x87 and SSE alone - which is why
            // nothing here sizes anything by it.
            let layout = if m & AVX != 0 { YMM_HI + YMM_LEN } else { HEADER + 64 };
            write!(f, "XSAVE, XCR0 {:#x} (x87 SSE{}), {} bytes by the layout, {} by CPUID.0xD, \
                       {}-byte image per thread",
                   m, if m & AVX != 0 { " AVX" } else { "" }, layout,
                   SIZE.load(Ordering::Relaxed), AREA)
        } else {
            match WHY_FX.load(Ordering::Relaxed) {
                1 => f.write_str("FXSAVE - the processor reports no XSAVE, so no AVX either"),
                _ => f.write_str("FXSAVE - the processor's XSAVE leaf does not cover x87 and SSE"),
            }
        }
    }
}

/// Saves the calling core's vector registers into `at`.
///
/// # Safety
/// `at` must be 64-byte aligned and `AREA` bytes long. Its header's
/// bytes 8-63 must be zero (XSAVE does not write them and XRSTOR faults
/// on anything else there): true of every image this kernel makes,
/// which start zeroed and are only written by this, `reset`-style
/// initialisation and `sanitize`.
#[inline(always)]
pub unsafe fn save(at: *mut u8) {
    unsafe {
        if xsave() {
            let mask = enabled();
            core::arch::asm!(
                "xsave [{at}]",
                at = in(reg) at,
                in("eax") mask as u32,
                in("edx") (mask >> 32) as u32,
                options(nostack, preserves_flags),
            );
        } else {
            core::arch::asm!("fxsave [{at}]", at = in(reg) at, options(nostack, preserves_flags));
        }
    }
}

/// Loads the calling core's vector registers from `at`.
///
/// # Safety
/// As `save`, and the image must be one `save` wrote or that has been
/// through `sanitize` since anything else wrote it: XRSTOR and FXRSTOR
/// raise #GP on a reserved MXCSR bit or a bad header, and here that
/// would be a fault in ring 0.
#[inline(always)]
pub unsafe fn restore(at: *const u8) {
    unsafe {
        if xsave() {
            let mask = enabled();
            core::arch::asm!(
                "xrstor [{at}]",
                at = in(reg) at,
                in("eax") mask as u32,
                in("edx") (mask >> 32) as u32,
                options(nostack, preserves_flags),
            );
        } else {
            core::arch::asm!("fxrstor [{at}]", at = in(reg) at, options(nostack, preserves_flags));
        }
    }
}

/// Writes the state a thread that has never run starts with: x87 control
/// word 0x37F (everything masked, 64-bit precision), MXCSR 0x1F80
/// (every SSE exception masked, round to nearest), everything else zero.
/// The header says x87 and SSE are to be loaded from the image (so the
/// control words above are what XRSTOR loads) and AVX is in its initial
/// state, which is all zeros.
///
/// Not a zeroed image: in one of those MXCSR is zero, which unmasks
/// every SSE exception, and the first inexact result raises a vector
/// with nobody to handle it.
pub fn initial(image: &mut [u8; AREA]) {
    *image = [0u8; AREA];
    image[0] = 0x7F;
    image[1] = 0x03;
    image[24..28].copy_from_slice(&0x1F80u32.to_le_bytes());
    // MXCSR_MASK, which FXRSTOR and XRSTOR ignore; what FXSAVE reports
    // when the processor says nothing.
    image[28..32].copy_from_slice(&0xFFBFu32.to_le_bytes());
    image[HEADER..HEADER + 8].copy_from_slice(&(X87 | SSE).to_le_bytes());
}

/// Makes an image that something other than the processor wrote safe to
/// load in ring 0: MXCSR keeps only the bits this processor lets
/// software set, and in XSAVE mode the header names only enabled
/// components and is zero past XSTATE_BV - the standard form, which is
/// the only form a plain XRSTOR accepts.
///
/// The last thing done to every image `SetThreadContext` builds, and the
/// one place the rules for "XRSTOR cannot fault on this" live.
pub fn sanitize(image: &mut [u8; AREA]) {
    let writable = crate::context::mxcsr_writable();
    let mxcsr = u32::from_le_bytes(image[24..28].try_into().unwrap()) & writable;
    image[24..28].copy_from_slice(&mxcsr.to_le_bytes());
    if xsave() {
        let bv = u64::from_le_bytes(image[HEADER..HEADER + 8].try_into().unwrap()) & enabled();
        image[HEADER..HEADER + 8].copy_from_slice(&bv.to_le_bytes());
        image[HEADER + 8..HEADER + 64].fill(0);
    }
}

/// XSTATE_BV of an image: which components it holds rather than leaves
/// in their initial state. In FXSAVE mode, x87 and SSE always.
pub fn components(image: &[u8; AREA]) -> u64 {
    if xsave() {
        u64::from_le_bytes(image[HEADER..HEADER + 8].try_into().unwrap())
    } else {
        X87 | SSE
    }
}

pub fn set_components(image: &mut [u8; AREA], bv: u64) {
    if xsave() {
        image[HEADER..HEADER + 8].copy_from_slice(&bv.to_le_bytes());
    }
}

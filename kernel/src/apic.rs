//! The local APIC, in one-shot mode.
//!
//! No periodic tick. The design commits to tickless, and building a
//! periodic timer first means building the exact thing we have already
//! decided to remove — which is how `nohz_full` became a decade of work on
//! Linux rather than a design decision.
//!
//! So: one-shot from the beginning. Each interrupt arms the next deadline,
//! and a core with nothing to wait for arms nothing and is never
//! interrupted at all. TSC-deadline mode where the CPU has it, because
//! then the deadline is a timestamp rather than a countdown and there is
//! no divider to get wrong.

use core::arch::x86_64::__cpuid_count;
use core::sync::atomic::{AtomicU64, Ordering};
use x86_64::instructions::port::Port;
use x86_64::registers::model_specific::Msr;

use crate::interrupts::{SPURIOUS_VECTOR, TIMER_VECTOR};

const IA32_APIC_BASE: u32 = 0x1B;
const X2APIC_SVR: u32 = 0x80F;
const X2APIC_EOI: u32 = 0x80B;
const X2APIC_LVT_TIMER: u32 = 0x832;
const IA32_TSC_DEADLINE: u32 = 0x6E0;

const APIC_GLOBAL_ENABLE: u64 = 1 << 11;
const X2APIC_ENABLE: u64 = 1 << 10;
const SVR_ENABLE: u64 = 1 << 8;
/// LVT timer mode bits 18:17. 10b is TSC-deadline.
const TIMER_TSC_DEADLINE: u64 = 0b10 << 17;

/// How far ahead to set each deadline, in TSC ticks. Set once the TSC
/// frequency is known; until then a fixed interval that is roughly a
/// millisecond on anything modern.
static INTERVAL: AtomicU64 = AtomicU64::new(3_000_000);

/// How many APIC ticks pass in `CALIBRATED_OVER` cycles of the TSC, for a
/// deadline that is not the usual interval. Zero until measured, and in
/// deadline mode, which counts in cycles itself.
static CALIBRATED: AtomicU64 = AtomicU64::new(0);
static CALIBRATED_OVER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Default)]
pub struct Caps {
    pub apic: bool,
    pub x2apic: bool,
    pub deadline: bool,
}

pub fn caps() -> Caps {
    let r = unsafe { __cpuid_count(1, 0) };
    Caps {
        apic: r.edx & (1 << 9) != 0,
        x2apic: r.ecx & (1 << 21) != 0,
        deadline: r.ecx & (1 << 24) != 0,
    }
}

/// Which interface we ended up on.
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Mode {
    #[default]
    None,
    /// MSR interface, deadline is an absolute TSC value.
    X2ApicDeadline,
    /// MMIO interface, deadline is a countdown in APIC ticks.
    XApicOneShot,
}

impl Mode {
    fn code(self) -> u8 {
        match self {
            Mode::None => 0,
            Mode::X2ApicDeadline => 1,
            Mode::XApicOneShot => 2,
        }
    }

    fn from_code(v: u8) -> Self {
        match v {
            1 => Mode::X2ApicDeadline,
            2 => Mode::XApicOneShot,
            _ => Mode::None,
        }
    }
}

/// An atomic and not a lock, because `rearm` and `eoi` read it from
/// inside the timer handler. A mutex here is a deadlock with a delay
/// fuse: the handler interrupts whatever held it, spins waiting for a
/// thread that cannot run until the handler returns, and the core is
/// gone. Nothing was wrong with it while the timer only counted; the
/// moment it started switching stacks it had to go.
static MODE_CODE: core::sync::atomic::AtomicU8 =
    core::sync::atomic::AtomicU8::new(0);

fn mode() -> Mode {
    Mode::from_code(MODE_CODE.load(Ordering::Relaxed))
}

fn set_mode(m: Mode) {
    MODE_CODE.store(m.code(), Ordering::Relaxed);
}
/// Virtual address of the xAPIC MMIO page, once mapped.
static MMIO: AtomicU64 = AtomicU64::new(0);

const LVT_TIMER: usize = 0x320;
const INITIAL_COUNT: usize = 0x380;
const CURRENT_COUNT: usize = 0x390;
const DIVIDE_CONFIG: usize = 0x3E0;
const SVR: usize = 0x0F0;
const EOI_OFF: usize = 0x0B0;
/// Divide by one. The timer then counts the bus clock directly.
const DIVIDE_BY_1: u32 = 0b1011;

#[inline]
fn reg(off: usize) -> *mut u32 {
    (MMIO.load(Ordering::Relaxed) as usize + off) as *mut u32
}

#[inline]
unsafe fn rd(off: usize) -> u32 {
    unsafe { core::ptr::read_volatile(reg(off)) }
}

#[inline]
unsafe fn wr(off: usize, v: u32) {
    unsafe { core::ptr::write_volatile(reg(off), v) }
}

/// Shut the legacy 8259s up completely.
///
/// They are not merely unused — if left unmasked they deliver spurious
/// interrupts on vectors that mean something else entirely, which is a
/// genuinely horrible thing to debug.
pub fn mask_pic() {
    unsafe {
        Port::<u8>::new(0x21).write(0xFF);
        Port::<u8>::new(0xA1).write(0xFF);
    }
}

/// `map` turns a physical address into a usable virtual one with caching
/// disabled, which MMIO requires and the bootloader's blanket physical
/// mapping does not provide.
pub fn init(map: impl FnOnce(u64) -> Option<u64>) -> Mode {
    mask_pic();
    let c = caps();

    if c.x2apic && c.deadline {
        unsafe {
            let mut base = Msr::new(IA32_APIC_BASE);
            let v = base.read();
            base.write(v | APIC_GLOBAL_ENABLE | X2APIC_ENABLE);
            // Spurious interrupts must land somewhere harmless, and the
            // APIC is not enabled at all until this bit is set.
            Msr::new(X2APIC_SVR).write(SVR_ENABLE | SPURIOUS_VECTOR as u64);
            Msr::new(X2APIC_LVT_TIMER).write(TIMER_TSC_DEADLINE | TIMER_VECTOR as u64);
        }
        set_mode(Mode::X2ApicDeadline);
        return Mode::X2ApicDeadline;
    }

    if !c.apic {
        return Mode::None;
    }

    // xAPIC. Same idea through a different window: one-shot still, just
    // counted down in APIC ticks instead of named as a TSC timestamp.
    let phys = unsafe { Msr::new(IA32_APIC_BASE).read() } & 0x_FFFF_F000;
    let Some(virt) = map(phys) else { return Mode::None };
    MMIO.store(virt, Ordering::Relaxed);

    unsafe {
        let mut base = Msr::new(IA32_APIC_BASE);
        let v = base.read();
        base.write(v | APIC_GLOBAL_ENABLE);
        wr(SVR, SVR_ENABLE as u32 | SPURIOUS_VECTOR as u32);
        wr(DIVIDE_CONFIG, DIVIDE_BY_1);
        // Mode bits 18:17 left at zero: one-shot.
        wr(LVT_TIMER, TIMER_VECTOR as u32);
        wr(INITIAL_COUNT, 0);
    }
    set_mode(Mode::XApicOneShot);
    Mode::XApicOneShot
}

/// Switches on the local APIC of a core that is not the first.
///
/// The mode and - for xAPIC - the mapping were settled by `init` on the
/// boot processor. What is left is per-core: the enable bits, the
/// spurious vector, and the timer's entry in the local vector table.
///
/// The timer is armed now, not masked. A core with a running timer runs
/// the scheduler, which is what lets it hold threads of its own - and
/// its own thread list is what makes that safe, since no two cores share
/// one. A core with nothing but its first thread switches nowhere: the
/// scheduler finds no second runnable thread and returns.
pub fn enable_on_this_core() -> bool {
    const MASKED: u32 = 1 << 16;
    let _ = MASKED;
    match mode() {
        Mode::X2ApicDeadline => unsafe {
            let mut base = Msr::new(IA32_APIC_BASE);
            let v = base.read();
            base.write(v | APIC_GLOBAL_ENABLE | X2APIC_ENABLE);
            Msr::new(X2APIC_SVR).write(SVR_ENABLE | SPURIOUS_VECTOR as u64);
            Msr::new(X2APIC_LVT_TIMER).write(TIMER_TSC_DEADLINE | TIMER_VECTOR as u64);
            rearm();
            true
        },
        Mode::XApicOneShot => unsafe {
            let mut base = Msr::new(IA32_APIC_BASE);
            let v = base.read();
            base.write(v | APIC_GLOBAL_ENABLE);
            wr(SVR, SVR_ENABLE as u32 | SPURIOUS_VECTOR as u32);
            wr(DIVIDE_CONFIG, DIVIDE_BY_1);
            wr(DIVIDE_CONFIG, DIVIDE_BY_1);
            wr(LVT_TIMER, TIMER_VECTOR as u32);
            // The interval was measured on the boot processor against
            // the 8254, and every core's APIC counts at the same rate -
            // they are the same silicon on the same clock.
            rearm();
            true
        },
        Mode::None => false,
    }
}

/// How many APIC ticks pass in a given number of TSC cycles. The two
/// clocks are unrelated, so the interval has to be converted.
pub fn calibrate(tsc_window: u64) -> u64 {
    if mode() != Mode::XApicOneShot {
        return 0;
    }
    unsafe {
        wr(INITIAL_COUNT, u32::MAX);
        let start = crate::time::cycles();
        while crate::time::cycles() - start < tsc_window {
            core::hint::spin_loop();
        }
        let left = rd(0x390);
        wr(INITIAL_COUNT, 0);
        let passed = (u32::MAX - left) as u64;
        CALIBRATED_OVER.store(tsc_window.max(1), Ordering::Relaxed);
        CALIBRATED.store(passed, Ordering::Relaxed);
        passed
    }
}

pub fn set_interval(ticks: u64) {
    INTERVAL.store(ticks, Ordering::Relaxed);
}

/// Arms the next deadline. Called from the timer handler, so the cost of
/// this is paid on every tick.
#[inline]
pub fn rearm() {
    let n = INTERVAL.load(Ordering::Relaxed);
    match mode() {
        Mode::X2ApicDeadline => unsafe {
            Msr::new(IA32_TSC_DEADLINE).write(crate::time::cycles() + n)
        },
        Mode::XApicOneShot => unsafe { wr(INITIAL_COUNT, n as u32) },
        Mode::None => {}
    }
}

/// Arms the timer for `cycles` from now instead of the usual interval: a
/// core about to stop, until the first thing anything on it waits for.
/// False when it cannot be, and nothing was changed.
pub fn arm_in(cycles: u64) -> bool {
    match mode() {
        Mode::X2ApicDeadline => unsafe {
            Msr::new(IA32_TSC_DEADLINE).write(crate::time::cycles() + cycles);
            true
        },
        Mode::XApicOneShot => {
            let per = CALIBRATED.load(Ordering::Relaxed);
            if per == 0 {
                return false;
            }
            let n = cycles as u128 * per as u128 / CALIBRATED_OVER.load(Ordering::Relaxed) as u128;
            // Zero is not "at once", it is "never".
            unsafe { wr(INITIAL_COUNT, n.clamp(1, u32::MAX as u128) as u32) };
            true
        }
        Mode::None => false,
    }
}

/// Stops the timer entirely. A core with no deadline armed takes no timer
/// interrupt at all — which is the whole point of one-shot.
/// Whether this machine gave us a timer at all. A core with no local
/// APIC cannot be preempted, and saying so is better than reporting a
/// scheduler failure.
pub fn has_timer() -> bool {
    mode() != Mode::None
}

/// Says what state the timer is actually in.
///
/// For the boots where the timer fires twenty times during one check
/// and not once during the next. The specification gives two ways for
/// a local APIC timer to go quiet without an error: an initial count
/// of zero, and a write to the LVT entry that changes the mode. Both
/// are readable, and neither was being read.
pub fn describe() -> (u32, u32, u32, u32) {
    match mode() {
        Mode::XApicOneShot => unsafe {
            (rd(SVR), rd(LVT_TIMER), rd(INITIAL_COUNT), rd(CURRENT_COUNT))
        },
        // In deadline mode there is no count to read; the deadline
        // itself is the state, and a deadline in the past has already
        // fired.
        Mode::X2ApicDeadline => (0, 0, 0, 0),
        Mode::None => (0, 0, 0, 0),
    }
}

/// What `describe` is counting in, so a caller can say whether the
/// interval it asked for is the one the timer has.
pub fn interval() -> u64 {
    INTERVAL.load(Ordering::Relaxed)
}

pub fn disarm() {
    match mode() {
        Mode::X2ApicDeadline => unsafe { Msr::new(IA32_TSC_DEADLINE).write(0) },
        Mode::XApicOneShot => unsafe { wr(INITIAL_COUNT, 0) },
        Mode::None => {}
    }
}

// Interrupt Command Register. xAPIC splits it across two 32-bit halves
// at 0x300 and 0x310; x2APIC has one 64-bit MSR.
const ICR_LOW: usize = 0x300;
const ICR_HIGH: usize = 0x310;
const X2APIC_ICR: u32 = 0x830;

const DELIVERY_INIT: u32 = 0b101 << 8;
const DELIVERY_STARTUP: u32 = 0b110 << 8;
const LEVEL_ASSERT: u32 = 1 << 14;
const DELIVERY_PENDING: u32 = 1 << 12;

fn send_ipi(apic_id: u32, low: u32) {
    match mode() {
        // This write waits for no store before it, and what the other core
        // is being told about is a store: both fences, as Intel asks.
        Mode::X2ApicDeadline => unsafe {
            core::arch::asm!("mfence", "lfence", options(nostack, preserves_flags));
            Msr::new(X2APIC_ICR).write(((apic_id as u64) << 32) | low as u64)
        },
        // Not to be interrupted between the two halves: a handler that
        // wakes a thread on another core sends one of these too, and this
        // one would then go where that one went.
        Mode::XApicOneShot => x86_64::instructions::interrupts::without_interrupts(|| unsafe {
            // The destination must be written first: writing the low half
            // is what sends it.
            wr(ICR_HIGH, apic_id << 24);
            wr(ICR_LOW, low);
            // Wait for the hardware to take it before touching the
            // register again, or the next write is silently lost. Bounded:
            // spinning forever on a status bit turns a device that does
            // not behave as documented into a hung machine.
            let deadline = crate::time::cycles() + 10_000_000;
            while rd(ICR_LOW) & DELIVERY_PENDING != 0 {
                if crate::time::cycles() > deadline {
                    break;
                }
                core::hint::spin_loop();
            }
        }),
        Mode::None => {}
    }
}

/// Resets the target core and leaves it waiting for a startup interrupt.
pub fn ipi_init(apic_id: u32) {
    send_ipi(apic_id, DELIVERY_INIT | LEVEL_ASSERT);
}

/// Tells it to begin executing at `vector * 0x1000`. Eight bits of vector
/// is why the trampoline has to live below one megabyte.
pub fn ipi_startup(apic_id: u32, vector: u8) {
    send_ipi(apic_id, DELIVERY_STARTUP | LEVEL_ASSERT | vector as u32);
}

/// Whether a vector is sitting in this core's local APIC waiting to be
/// taken, or is being serviced.
///
/// The one question worth asking when an interrupt does not arrive: did
/// it reach the APIC. If it did, the problem is downstream - interrupts
/// masked, a missing table entry, a handler that faults. If it did not,
/// nothing was ever sent, or it was sent somewhere else. Guessing
/// between those two has no end to it.
pub fn pending(vector: u8) -> (bool, bool) {
    let word = (vector / 32) as usize;
    let bit = 1u32 << (vector % 32);
    match mode() {
        Mode::X2ApicDeadline => unsafe {
            let request = Msr::new(0x200 + word as u32).read() as u32;
            let service = Msr::new(0x210 + word as u32).read() as u32;
            (request & bit != 0, service & bit != 0)
        },
        Mode::XApicOneShot => unsafe {
            // Both arrays are eight registers of sixteen bytes each.
            let request = rd(0x200 + word * 0x10);
            let service = rd(0x100 + word * 0x10);
            (request & bit != 0, service & bit != 0)
        },
        Mode::None => (false, false),
    }
}

/// Sends an ordinary interrupt to one core.
///
/// INIT and STARTUP exist to bring a core up. This is the other kind:
/// the core is already running and is being asked to do something - drop
/// its cached translations, in the only use there is so far. Delivery
/// mode zero, which means "run the handler for this vector".
pub fn ipi_fixed(apic_id: u32, vector: u8) {
    // The level bit. Intel's wording: for every delivery mode except
    // INIT de-assert it must be set. Leaving it clear sent an interrupt
    // that no core ever received, and the only symptom was three cores
    // failing to answer a shootdown - which reads like the cores being
    // wrong rather than the message never arriving.
    send_ipi(apic_id, LEVEL_ASSERT | vector as u32);
}

/// Sends one core the interrupt that cannot be put off (`ending.rs`).
pub fn ipi_unmaskable(apic_id: u32) {
    const DELIVERY_NMI: u32 = 0b100 << 8;
    send_ipi(apic_id, LEVEL_ASSERT | DELIVERY_NMI);
}

/// This core's local APIC id. The only way to know which core we are.
pub fn id() -> u32 {
    match mode() {
        Mode::X2ApicDeadline => unsafe { Msr::new(0x802).read() as u32 },
        // xAPIC keeps it in the top eight bits of the ID register.
        Mode::XApicOneShot => unsafe { rd(0x20) >> 24 },
        Mode::None => 0,
    }
}

/// The same number from CPUID, for the first core before its APIC is on.
pub fn id_from_cpuid() -> u32 {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    #[allow(unused_unsafe)]
    unsafe {
        if __cpuid(0).eax >= 0xB {
            let l = __cpuid_count(0xB, 0);
            if l.ebx != 0 {
                return l.edx;
            }
        }
        __cpuid(1).ebx >> 24
    }
}

#[inline]
pub fn eoi() {
    match mode() {
        Mode::X2ApicDeadline => unsafe { Msr::new(X2APIC_EOI).write(0) },
        Mode::XApicOneShot => unsafe { wr(EOI_OFF, 0) },
        Mode::None => {}
    }
}

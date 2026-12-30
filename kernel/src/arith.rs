//! Whether the processor can multiply.
//!
//! Three times in one day (2026-12-30) the mixer wrote a gigabyte beside its
//! ring, at one instruction, on core 0, in two builds. Every register that
//! went into the place was right, and what came out of the multiplication was
//! too large by exactly one bit, the thirtieth, with interrupts off. The same
//! instructions got fifteen thousand million right under Windows on the same
//! machine, with the same microcode. So it is something in how this kernel
//! runs the processor, or a processor that only shows it here, and which of
//! them is not to be argued out but counted.
//!
//! `place` is those instructions. The mixer does it beside its own sum, which
//! no longer multiplies, and says when it is wrong; the `arith` command does
//! it on purpose, with the cores asleep in between and not, with boost and
//! without.

use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// Frames round the ring, and what the instructions below have in them.
pub const FRAMES: u64 = 122_880;

/// Four times what is left of `pos` after whole trips round the ring, as the
/// compiler had it in the mixer.
#[inline(always)]
pub fn place(pos: u64) -> u64 {
    let at: u64;
    unsafe {
        core::arch::asm!(
            "mul rdx",
            "shr rdx, 16",
            "imul rdx, rdx, 0x78000",
            "mov rax, {four}",
            "sub rax, rdx",
            four = in(reg) pos * 4,
            inout("rax") pos => at,
            inout("rdx") 0x8888_8888_8888_8889u64 => _,
            options(pure, nomem, nostack),
        );
    }
    at
}

/// One wrong answer: whose, the frame, what came out, and how long after the
/// core began.
struct Wrong([AtomicU64; 4]);
const MOST: usize = 16;
static WRONG: [Wrong; MOST] = [const { Wrong([const { AtomicU64::new(0) }; 4]) }; MOST];
static WRONGS: AtomicUsize = AtomicUsize::new(0);
static TOLD: AtomicUsize = AtomicUsize::new(0);

#[cold]
#[inline(never)]
fn wrong(pos: u64, got: u64, since: u64) {
    let i = WRONGS.fetch_add(1, Ordering::AcqRel);
    if let Some(w) = WRONG.get(i) {
        let again = (0..64).filter(|_| place(core::hint::black_box(pos)) != pos % FRAMES * 4).count() as u64;
        let what = [(crate::percpu::core_index() as u64) << 32 | again, pos, got, crate::time::cycles().saturating_sub(since)];
        for (to, v) in w.0.iter().zip(what) {
            to.store(v, Ordering::Release);
        }
    }
}

/// `n` frames from `pos` on, each against a count that is only added to.
/// `began` is when whoever asks started.
#[inline]
pub fn check(pos: u64, n: u64, began: u64) {
    let mut should = pos % FRAMES * 4;
    for i in 0..n {
        let got = place(core::hint::black_box(pos + i));
        if got != should {
            wrong(pos + i, got, began);
        }
        should += 4;
        if should == FRAMES * 4 {
            should = 0;
        }
    }
}

/// Today's wrong answer again, to see it told.
pub fn trip() {
    wrong(0x2_C379, 0xFFFF_FFFF_C003_8DE4, crate::time::cycles());
}

pub fn wrongs() -> usize {
    WRONGS.load(Ordering::Acquire)
}

/// What was found since the last time, said by a thread.
pub fn tell() {
    let n = wrongs();
    let told = TOLD.swap(n, Ordering::AcqRel);
    if n == told {
        return;
    }
    crate::log_println!("  arith: {} wrong answer(s) so far, {} of them new", n, n - told);
    for w in WRONG.iter().take(n).skip(told) {
        let [who, pos, got, since] = [0, 1, 2, 3].map(|i| w.0[i].load(Ordering::Acquire));
        let should = pos % FRAMES * 4;
        crate::log_println!("  arith: core {} frame {:#x}: {:#x} and should be {:#x}, off by {:#x}; {} us after it began; asked 64 times again, {} wrong",
            who >> 32, pos, got, should, should.wrapping_sub(got), since / crate::time::us(1).max(1), who & 0xFFFF_FFFF);
    }
}

static UNTIL: AtomicU64 = AtomicU64::new(0);
static FLAT_OUT: AtomicU32 = AtomicU32::new(0);
static DONE: AtomicU64 = AtomicU64::new(0);
static LEFT: AtomicU32 = AtomicU32::new(0);

fn nap(until: u64) {
    crate::thread::arm(crate::thread::Wait::Until(until));
    crate::thread::sleep();
    crate::thread::disarm();
}

extern "C" fn worker() -> ! {
    let until = UNTIL.load(Ordering::SeqCst);
    let flat = FLAT_OUT.load(Ordering::SeqCst) != 0;
    let (mut pos, mut done) = (0x2_0000, 0);
    while crate::time::cycles() < until {
        if !flat {
            nap(crate::time::cycles() + crate::time::ms(1));
        }
        // As in an interrupt: nothing comes between.
        x86_64::instructions::interrupts::without_interrupts(|| check(pos, 1440, crate::time::cycles()));
        pos += 1440;
        done += 1440;
        if flat {
            crate::thread::give_way();
        }
    }
    DONE.fetch_add(done, Ordering::SeqCst);
    LEFT.fetch_sub(1, Ordering::SeqCst);
    crate::thread::finish()
}

/// Asks core 0, or all of them, for `ms`. How many answers, and how many of
/// them were wrong.
pub fn ask(all: bool, flat_out: bool, ms: u64) -> (u64, usize) {
    let before = wrongs();
    DONE.store(0, Ordering::SeqCst);
    FLAT_OUT.store(flat_out as u32, Ordering::SeqCst);
    UNTIL.store(crate::time::cycles() + crate::time::ms(ms), Ordering::SeqCst);
    for cpu in (0..crate::percpu::MAX_CPUS).filter(|&c| crate::thread::has_list(c) && (all || c == 0)) {
        LEFT.fetch_add(1, Ordering::SeqCst);
        if crate::thread::spawn_on(cpu, "arith", worker).is_none() {
            LEFT.fetch_sub(1, Ordering::SeqCst);
        }
    }
    while LEFT.load(Ordering::SeqCst) != 0 {
        nap(crate::time::cycles() + crate::time::ms(5));
    }
    (DONE.load(Ordering::SeqCst), wrongs() - before)
}

/// How this core is set, in its own registers, to be held against another
/// system's on the same machine.
pub fn registers() {
    if !crate::boost::there() {
        return;
    }
    for (name, msr) in [("microcode", 0x8Bu32), ("HWCR", 0xC001_0015), ("SYSCFG", 0xC001_0010), ("P-state limit", 0xC001_0061),
                        ("P-state asked", 0xC001_0062), ("P-state now", 0xC001_0063), ("P0", 0xC001_0064), ("P1", 0xC001_0065),
                        ("P2", 0xC001_0066), ("CPPC", 0xC001_02B0), ("CPPC on", 0xC001_02B1), ("CPPC asked", 0xC001_02B3)] {
        if msr >= 0xC001_02B0 && !crate::boost::can_cap() {
            continue;
        }
        let v = unsafe { x86_64::registers::model_specific::Msr::new(msr).read() };
        crate::log_println!("  arith: {} ({:#x}) is {:#x}", name, msr, v);
    }
}

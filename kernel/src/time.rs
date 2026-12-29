//! Cycle counting.
//!
//! Built in phase 1, before there is anything worth measuring. The plan says
//! measurement infrastructure comes first because "we will add benchmarks
//! later" means no baseline exists when a regression lands.

use core::arch::x86_64::_rdtsc;

/// Raw timestamp counter. Monotonic per core and not comparable across
/// cores until we pin things down, which is a phase 3 problem.
#[inline(always)]
pub fn cycles() -> u64 {
    unsafe { _rdtsc() }
}

/// Times a block and reports it over serial.
#[macro_export]
macro_rules! measure {
    ($label:expr, $body:block) => {{
        let __start = $crate::time::cycles();
        let __out = $body;
        let __cycles = $crate::time::cycles() - __start;
        $crate::serial_println!("  [{:>10} cycles]  {}", __cycles, $label);
        __out
    }};
}

use core::sync::atomic::{AtomicU64, Ordering};

static HZ: AtomicU64 = AtomicU64::new(0);

/// The range a real timestamp counter can be in.
///
/// This exists because a calibration that goes wrong does not return an
/// error, it returns a number. A number poisons every timeout in the
/// kernel silently; an implausible number can at least be caught.
/// Nothing shipping runs its TSC below 200 MHz or above 20 GHz.
const FLOOR: u64 = 200_000_000;
const CEILING: u64 = 20_000_000_000;

pub fn plausible(hz: u64) -> bool {
    (FLOOR..=CEILING).contains(&hz)
}

/// Measures the timestamp counter against the 8254 PIT.
///
/// Nothing else on the machine tells us how fast the TSC runs. CPUID has
/// a leaf for it on some Intel parts and nothing on AMD, and the APIC
/// timer we calibrated earlier is itself of unknown frequency — two
/// unknowns do not make a measurement.
///
/// The PIT is the one clock whose rate is a historical constant:
/// 1.193182 MHz, derived from the NTSC colour burst, on every PC since
/// 1981. Channel 2 can be read without taking an interrupt, which is why
/// it is the one used here.
///
/// This was wrong for months in a way that cost four evenings. It wrote
/// 0xB2, which is mode 1, while the comment beside it said mode 0. In
/// mode 1 the output pin goes *high* when the control word is written
/// and only falls once the gate's rising edge is sampled, on the next
/// PIT clock — up to 838 ns away. The loop below polled that pin with no
/// check that it had fallen yet, so whenever the processor got there
/// first it saw the pin still high from its own mode write and left
/// after one iteration. That yields a frequency of a few thousand hertz:
/// small, but positive, so it passed a `hz > 0` check and then made
/// `ms()` return zero for every argument. Every device that waits on a
/// clock failed at once, on the boots where the phase happened to land
/// wrong, which is to say randomly. Mode 0 has no such state: the
/// control word drives the pin low and only terminal count raises it.
///
/// By the pin alone a window is as long as the last look at it was late.
/// Under an emulator whose host is busy one look can take milliseconds,
/// and in one boot of ten a clock of 3.3 GHz went down as up to 5.3; every
/// wait and every measurement of that boot was wrong by as much. So the
/// count is read now, and the cycles before and after each reading say how
/// far off it can be (`count_once`).
///
/// Returns 0 if it could not get a believable answer, which the callers
/// treat as "no calibration" rather than as a measurement.
pub fn calibrate() -> u64 {
    /// About a second for all of it, in cycles, since what one is worth is
    /// what is being found out. Then the best there is has to do.
    const ALL: u64 = 3_000_000_000;
    /// Good enough, in millionths.
    const FINE: u64 = 1000;
    let until = cycles() + ALL;
    let (mut best, mut doubt) = (0u64, u64::MAX);
    while doubt > FINE && cycles() < until {
        TRIES.fetch_add(1, Ordering::Relaxed);
        match count_once(until) {
            Some((hz, off)) if plausible(hz) => {
                if off < doubt {
                    (best, doubt) = (hz, off);
                }
            }
            Some(_) => {}
            // No such counter here.
            None => break,
        }
    }
    if best == 0 {
        // One whose pin can be watched and whose count cannot be read.
        for _ in 0..3 {
            let hz = watch_once(cycles() + ALL / 4);
            if plausible(hz) && (best == 0 || hz < best) {
                best = hz;
            }
        }
    }
    DOUBT.store(doubt, Ordering::Relaxed);
    HZ.store(best, Ordering::Relaxed);
    best
}

static DOUBT: AtomicU64 = AtomicU64::new(u64::MAX);
static TRIES: AtomicU64 = AtomicU64::new(0);

/// How many measurements it took.
pub fn tries() -> u64 {
    TRIES.load(Ordering::Relaxed)
}

/// How far off the calibration may be, in millionths of it, if that is
/// known.
pub fn doubt() -> Option<u64> {
    Some(DOUBT.load(Ordering::Relaxed)).filter(|d| *d != u64::MAX)
}

const PIT_HZ: u64 = 1_193_182;

/// Channel 2 set to count down from `from`, once, with its pin low until it
/// is through. What port 0x61 held comes back, to be put back; `None` is a
/// machine that has no channel 2 there.
///
/// SAFETY: the ports are the PIT's own, and nothing else uses the channel.
unsafe fn count_down(from: u16) -> Option<u8> {
    use x86_64::instructions::port::Port;
    /// How long the pin may take to be seen low, which it is at once: well
    /// inside the 10 ms of the shortest count.
    const FALLS: u64 = 5_000_000;
    unsafe {
        let mut gate = Port::<u8>::new(0x61);
        let mut mode = Port::<u8>::new(0x43);
        let mut ch2 = Port::<u8>::new(0x42);

        // Gate on, speaker off - we want the counter, not the noise.
        // In mode 0 the gate simply enables counting, so it is raised
        // once here and left alone; the old code toggled it to retrigger
        // a one-shot it did not mean to be using.
        let old = gate.read();
        gate.write((old & 0xFC) | 0x01);

        // Channel 2, lobyte then hibyte, mode 0, binary. Writing this
        // drives the output pin low and leaves it there until the count
        // runs out, which is the unambiguous start state the previous
        // version lacked.
        mode.write(0xB0);

        // In mode 0 the low byte halts the counter and the high byte
        // starts it, so the clock starts the instant after this pair.
        ch2.write((from & 0xFF) as u8);
        ch2.write((from >> 8) as u8);

        // Confirm the pin, rather than trusting it. A machine with no
        // channel 2 wired to port 0x61 - and laptops without a speaker are
        // the obvious candidate - never clears this bit, and saying "no
        // calibration" is worth more than a fabricated frequency.
        //
        // After the count and not before: a real chip drops the pin on the
        // control word, but QEMU works it out from the last count loaded,
        // which has run out. Looked at before, only the first measurement
        // of a boot ever came to anything there, and each one after it
        // waited for seconds.
        let falls = cycles() + FALLS;
        while gate.read() & 0x20 != 0 {
            if cycles() >= falls {
                gate.write(old);
                return None;
            }
            core::hint::spin_loop();
        }
        Some(old)
    }
}

/// The clock by two readings of the count, 20 ms or more apart, and how
/// far off it may be in millionths. (0, _) is a try that came to nothing,
/// `None` a machine without the counter.
///
/// A reading is a write that latches the count, and it happens somewhere
/// between the cycles read before it and after. When the host takes the
/// core away in the middle those are far apart, so of several readings the
/// closest pair is taken, and what is left between them is the error.
fn count_once(until: u64) -> Option<(u64, u64)> {
    use x86_64::instructions::port::Port;
    const READINGS: usize = 20;
    const APART: u64 = PIT_HZ / 50;
    let mut mode = Port::<u8>::new(0x43);
    let mut ch2 = Port::<u8>::new(0x42);
    let mut gate = Port::<u8>::new(0x61);
    let old = unsafe { count_down(u16::MAX) }?;
    // (cycles before, cycles after, ticks gone)
    let mut read = || unsafe {
        let before = cycles();
        mode.write(0x80);
        let after = cycles();
        let low = ch2.read() as u64;
        (before, after, u16::MAX as u64 - (low | (ch2.read() as u64) << 8))
    };
    let mut closest = |least: u64| {
        let mut best: Option<(u64, u64, u64)> = None;
        let mut taken = 0;
        while taken < READINGS && cycles() < until {
            let r = read();
            if r.2 < least {
                continue;
            }
            taken += 1;
            if best.is_none_or(|b| r.1 - r.0 < b.1 - b.0) {
                best = Some(r);
            }
        }
        best
    };
    // From the second tick on: the first loads the count.
    let first = closest(2);
    let second = first.and_then(|f| closest(f.2 + APART));
    unsafe {
        // The pin goes up when the count is through, and it starts again
        // from the top: then nobody knows how often it went round.
        let through = gate.read() & 0x20 != 0;
        gate.write(old);
        let (Some(a), Some(b), false) = (first, second, through) else { return Some((0, u64::MAX)) };
        let ticks = b.2 - a.2;
        let took = (b.0 + b.1) / 2 - (a.0 + a.1) / 2;
        // Half of either's width, and a tick for where in one it was.
        let off = ((b.1 - b.0) + (a.1 - a.0)) / 2 + took / ticks;
        Some(((took as u128 * PIT_HZ as u128 / ticks as u128) as u64, (off as u128 * 1_000_000 / took.max(1) as u128) as u64))
    }
}

/// The clock by watching the pin until 10 ms are over: too large by
/// however late the last look was.
fn watch_once(until: u64) -> u64 {
    use x86_64::instructions::port::Port;
    const TICKS: u16 = (PIT_HZ / 100) as u16;
    unsafe {
        let mut gate = Port::<u8>::new(0x61);
        let Some(old) = count_down(TICKS) else { return 0 };
        let start = cycles();
        // Bit 5 of port 0x61 follows channel 2's output.
        while gate.read() & 0x20 == 0 {
            if cycles() >= until {
                gate.write(old);
                return 0;
            }
            core::hint::spin_loop();
        }
        let took = cycles() - start;
        gate.write(old);

        took * 100
    }
}

pub fn hz() -> u64 {
    HZ.load(Ordering::Relaxed)
}

/// Cycles in a given number of milliseconds, once calibrated. Falls back
/// to a 3 GHz guess rather than returning nonsense.
///
/// The guard is `plausible` and not `hz != 0` deliberately. A timeout of
/// zero is indistinguishable from a device that answered instantly, so a
/// bad calibration does not announce itself here - it reports healthy
/// hardware as broken, several subsystems at a time. Guessing 3 GHz is
/// wrong by a factor of two at worst; trusting a bad measurement is
/// wrong by a factor of a million.
pub fn ms(n: u64) -> u64 {
    let hz = HZ.load(Ordering::Relaxed);
    if plausible(hz) { hz / 1000 * n } else { n * 3_000_000 }
}

/// Actual versus reference cycles, from APERF and MPERF.
///
/// The timestamp counter is invariant: it ticks at a fixed rate whatever
/// the core clock is doing. That is what makes it a clock and what makes
/// it useless for saying how much work a core did — the same instructions
/// take fewer TSC ticks when the core boosts.
///
/// APERF counts cycles the core actually ran; MPERF counts them at the
/// base rate. Their ratio over a window is the real frequency multiplier,
/// which turns "did the clock move?" from a suspicion into a number.
pub struct Freq {
    aperf: u64,
    mperf: u64,
}

const IA32_MPERF: u32 = 0xE7;
const IA32_APERF: u32 = 0xE8;

/// Whether this part has them. Intel reports it in CPUID.06H:ECX[0], and
/// AMD has implemented them since family 10h.
pub fn freq_available() -> bool {
    let r = unsafe { core::arch::x86_64::__cpuid_count(6, 0) };
    r.ecx & 1 != 0
}

impl Freq {
    pub fn start() -> Self {
        use x86_64::registers::model_specific::Msr;
        unsafe {
            Self {
                aperf: Msr::new(IA32_APERF).read(),
                mperf: Msr::new(IA32_MPERF).read(),
            }
        }
    }

    /// Multiplier against base clock, in hundredths. 100 is base speed,
    /// 150 is one and a half times it.
    pub fn ratio(&self) -> u64 {
        use x86_64::registers::model_specific::Msr;
        unsafe {
            let a = Msr::new(IA32_APERF).read().wrapping_sub(self.aperf);
            let m = Msr::new(IA32_MPERF).read().wrapping_sub(self.mperf);
            if m == 0 { 100 } else { a * 100 / m }
        }
    }
}

/// How many milliseconds have passed since a reading of `cycles`.
///
/// For diagnostics, where "it took a while" is the difference between
/// a timeout that is too short and a device that is not answering.
pub fn ms_since(then: u64) -> u64 {
    let now = cycles();
    if now <= then {
        return 0;
    }
    let per_ms = ms(1).max(1);
    (now - then) / per_ms
}

/// Busy-waits for a number of milliseconds.
///
/// For device bring-up, where there is no scheduler to yield to yet and
/// the wait is a handful of milliseconds once. Anything in the running
/// system should sleep instead - this holds the core.
pub fn spin_ms(n: u64) {
    let began = cycles();
    while ms_since(began) < n {
        core::hint::spin_loop();
    }
}

/// Cycles in a given number of microseconds, with the same fallback
/// as [`ms`].
///
/// Multiplied before it is divided, which [`ms`] does the other way
/// round. At milliseconds the truncation does not matter; at
/// microseconds the divisor is a thousand times larger and throws
/// away a thousand times more. On this machine `hz / 1_000_000` loses
/// 297 Hz, and a thousand microseconds built from it came out 297
/// cycles short of the millisecond it should equal exactly. Caught by
/// asserting the two agree.
///
/// `saturating_mul` because a caller asking for more than about five
/// seconds in microseconds would otherwise overflow, and a wait that
/// wrapped to nearly nothing is the worst of the available failures.
pub fn us(n: u64) -> u64 {
    let hz = HZ.load(Ordering::Relaxed);
    if plausible(hz) { hz.saturating_mul(n) / 1_000_000 } else { n * 3_000 }
}

/// How many microseconds have passed since a cycle count.
pub fn us_since(then: u64) -> u64 {
    us_between(then, cycles())
}

/// How many microseconds lie between two cycle counts.
///
/// Separate from `us_since` so a span can be measured at the moment it
/// ends and reported later. Reporting it with `us_since` instead
/// measures up to the report, which is a different span, and on the
/// GSP sequencer those two differ by five hundred milliseconds.
pub fn us_between(then: u64, now: u64) -> u64 {
    let hz = HZ.load(Ordering::Relaxed);
    let cycles = now.wrapping_sub(then);
    if plausible(hz) { cycles / (hz / 1_000_000).max(1) } else { cycles / 3_000 }
}

/// Busy-waits for a number of microseconds.
///
/// Counted in cycles rather than by asking how many milliseconds have
/// passed: the device waits the firmware asks for are tens of
/// microseconds, and a wait measured in whole milliseconds is either
/// zero of them or a thousand times too long.
pub fn spin_us(n: u64) {
    let began = cycles();
    let want = us(n);
    while cycles().wrapping_sub(began) < want {
        core::hint::spin_loop();
    }
}

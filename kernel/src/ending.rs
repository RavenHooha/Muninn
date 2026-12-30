//! Going down so that somebody can say why.
//!
//! A panic stopped the core it was on and nothing else. The others went on:
//! drawing over what was being said, holding locks it needed, driving the
//! controller it wanted to write through. And one that had locked up with
//! interrupts off could not even be asked where it was.
//!
//! There is one interrupt that cannot be put off. Every core answers it from
//! wherever it is, by writing its registers where they can be read and, if
//! the machine is going down, by never coming back. So the end is:
//!
//! 1. this core takes no more interrupts, and nobody else may end it too;
//! 2. the song (`song.rs`), which needs nobody;
//! 3. the stick's lock, for as long as somebody may be about to let go of
//!    it - the others still run, so a transfer that is under way finishes;
//! 4. every other core stops, and says where it was;
//! 5. what happened, on the screen;
//! 6. the same into the black box (`blackbox.rs`), if the stick was had and
//!    everybody stopped. If not, nothing is written: a command sent into the
//!    middle of another could be taken for its data.
//!
//! From 4 on, no lock is waited for: whoever holds it is not coming back.

use crate::interrupts::Frame;
use crate::percpu::{core_index, MAX_CPUS};
use core::fmt::Write;
use core::sync::atomic::{fence, AtomicBool, AtomicU64, AtomicUsize, Ordering};

const NOBODY: usize = usize::MAX;
/// The core that is ending it.
static ENDING: AtomicUsize = AtomicUsize::new(NOBODY);
/// Whether the others have been told to stop, so that no lock is to be
/// waited for.
static ALONE: AtomicBool = AtomicBool::new(false);

/// Whether this core is the one that is ending the machine.
#[cold]
pub fn here() -> bool {
    ENDING.load(Ordering::Relaxed) == core_index()
}

/// Whether the end has begun.
pub fn begun() -> bool {
    TIMES.load(Ordering::Relaxed) != 0
}

/// Whether this machine is going down and the others have stopped.
#[inline]
pub fn alone() -> bool {
    ALONE.load(Ordering::Relaxed)
}

// ---- the interrupt that cannot be put off -----------------------------------

const WORDS: usize = core::mem::size_of::<Frame>() / 8;

/// Where one core was when it was asked.
#[repr(align(64))]
struct Caught {
    /// The last question it has answered.
    answered: AtomicU64,
    cr3: AtomicU64,
    frame: [AtomicU64; WORDS],
}
static CAUGHT: [Caught; MAX_CPUS] = [const {
    Caught { answered: AtomicU64::new(0), cr3: AtomicU64::new(0), frame: [const { AtomicU64::new(0) }; WORDS] }
}; MAX_CPUS];
static ASKED: AtomicU64 = AtomicU64::new(0);
/// Cores that are to stop for good when they are next asked.
static STOP: AtomicBool = AtomicBool::new(false);

/// The handler's body. On a stack of its own, since it may have come at any
/// instruction, one that changes stacks among them. No lock, no heap, no
/// word printed, and nothing through GS.
pub extern "C" fn asked(f: *mut Frame) {
    let core = core_index();
    if let Some(c) = CAUGHT.get(core) {
        let from = f as *const u64;
        for (i, to) in c.frame.iter().enumerate() {
            to.store(unsafe { from.add(i).read() }, Ordering::Relaxed);
        }
        c.cr3.store(x86_64::registers::control::Cr3::read_raw().0.start_address().as_u64(), Ordering::Relaxed);
        c.answered.store(ASKED.load(Ordering::Acquire), Ordering::Release);
    }
    if STOP.load(Ordering::Acquire) && ENDING.load(Ordering::Relaxed) != core {
        crate::interrupts::stop_for_good();
    }
}

/// Asks some cores where they are, and waits a while for each. Which
/// answered.
fn ask(cores: impl Fn(usize) -> bool, ms: u64) -> (u64, u64) {
    let question = ASKED.fetch_add(1, Ordering::AcqRel) + 1;
    fence(Ordering::SeqCst);
    let me = core_index();
    let mut sent = 0u64;
    for c in crate::percpu::all() {
        let i = c.index as usize;
        if i != me && i < MAX_CPUS && crate::smp::listens(i) && cores(i) {
            crate::apic::ipi_unmaskable(c.apic_id);
            sent |= 1 << i;
        }
    }
    let mut answered = 0u64;
    let began = crate::time::cycles();
    while answered != sent && crate::time::cycles() - began < crate::time::ms(ms) {
        for i in (0..MAX_CPUS).filter(|i| sent & 1 << i != 0) {
            if CAUGHT[i].answered.load(Ordering::Acquire) >= question {
                answered |= 1 << i;
            }
        }
        crate::lock::wait_a_little();
    }
    (sent, answered)
}

/// Where a core is, as it said itself: its registers and its page tables.
pub fn where_is(core: usize) -> Option<(Frame, u64)> {
    let (_, answered) = ask(|c| c == core, 20);
    (answered & 1 << core != 0).then(|| caught(core))
}

fn caught(core: usize) -> (Frame, u64) {
    let mut f = core::mem::MaybeUninit::<Frame>::uninit();
    let to = f.as_mut_ptr() as *mut u64;
    for (i, from) in CAUGHT[core].frame.iter().enumerate() {
        unsafe { to.add(i).write(from.load(Ordering::Relaxed)) };
    }
    (unsafe { f.assume_init() }, CAUGHT[core].cr3.load(Ordering::Relaxed))
}

// ---- the end --------------------------------------------------------------------

type Stacks = crate::lock::MutexGuard<'static, alloc::vec::Vec<crate::usb::Stack>>;

/// What there is to end it with. Not on the stack of whoever began: it may
/// fault while saying why, and what it had is still good.
struct Means {
    stick: Option<Stacks>,
    /// Cores that were asked to stop, and those that did.
    sent: u64,
    stopped: u64,
    /// Where in the log what is said from here on begins.
    from: u64,
}
struct Kept(core::cell::UnsafeCell<Means>);
/// Only ever touched by the core that is ending it.
unsafe impl Sync for Kept {}
static MEANS: Kept = Kept(core::cell::UnsafeCell::new(Means { stick: None, sent: 0, stopped: 0, from: 0 }));
/// How many times it has been begun: once, and once more for each fault
/// while saying why.
static TIMES: AtomicUsize = AtomicUsize::new(0);

/// That it has begun. Only `finish` can be done with it.
pub struct Ending(());

/// It is to go wrong once more on the way (`crash twice`).
pub static TWICE: AtomicBool = AtomicBool::new(false);

/// Where the first fault was: instruction, stack, and what CR2 held. Kept
/// before anything else is tried, for the end that goes wrong itself.
static FIRST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
pub fn fault_at(rip: u64, rsp: u64) {
    if !begun() && FIRST[0].compare_exchange(0, rip, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
        FIRST[1].store(rsp, Ordering::Relaxed);
        FIRST[2].store(x86_64::registers::control::Cr2::read_raw(), Ordering::Relaxed);
    }
}

/// Steps 1 to 4. Everything printed after this is part of why. A second end
/// on the same core - a fault while saying why - says so where nothing can
/// go wrong and goes straight to writing it down; on another core, it does
/// not come back from here.
///
/// `waits` is whether what went wrong did so where a thread may be put
/// aside: then the wait for the stick lets the others on this core run,
/// because one of them may be who has it.
pub fn begin(how: crate::song::Chord, waits: bool) -> Ending {
    let waits = waits && crate::thread::can_wait();
    x86_64::instructions::interrupts::disable();
    let me = core_index();
    static BEGUN: AtomicUsize = AtomicUsize::new(NOBODY);
    match BEGUN.compare_exchange(NOBODY, me, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => {}
        Err(who) if who == me => {
            ENDING.store(me, Ordering::Release);
            core::mem::forget(crate::thread::NoPreempt::new());
            open_the_output();
            match TIMES.fetch_add(1, Ordering::Relaxed) {
                1 => {
                    crate::heap::ending();
                    // The first may not have come as far as stopping the
                    // others, and they went on with this one gone
                    // (2026-12-30).
                    if !STOP.swap(true, Ordering::AcqRel) {
                        crate::commands::desktop_halt();
                        let means = unsafe { &mut *MEANS.0.get() };
                        (means.sent, means.stopped) = ask(|_| true, 100);
                        crate::screen::abandon_window();
                        means.from = crate::blackbox::upto();
                        if means.stick.is_none() {
                            means.stick = crate::usb::STACK.try_lock();
                        }
                    }
                    ALONE.store(true, Ordering::Release);
                    let [rip, rsp, touching] = [0, 1, 2].map(|i| FIRST[i].load(Ordering::Relaxed));
                    crate::serial_println!("\n  This went wrong while saying what went wrong before it: {} at {:#x}, stack {:#x}, touching {:#x}",
                        if rip == 0 { "a panic" } else { "a fault" }, rip, rsp, touching);
                    return Ending(());
                }
                // And again while writing it down: that is all there is.
                _ => crate::interrupts::stop_for_good(),
            }
        }
        Err(_) => crate::interrupts::stop_for_good(),
    }
    TIMES.store(1, Ordering::Relaxed);
    let means = unsafe { &mut *MEANS.0.get() };
    if TWICE.load(Ordering::Relaxed) {
        panic!("asked for, before the others were stopped");
    }
    crate::song::last(how);
    let began = crate::time::cycles();
    while means.stick.is_none() && crate::time::cycles() - began < crate::time::ms(300) {
        means.stick = crate::usb::STACK.try_lock();
        if means.stick.is_some() {
            break;
        }
        if waits {
            x86_64::instructions::interrupts::enable();
            crate::thread::yield_now();
            x86_64::instructions::interrupts::disable();
        }
        crate::lock::wait_a_little();
    }
    core::mem::forget(crate::thread::NoPreempt::new());
    ENDING.store(me, Ordering::Release);
    crate::heap::ending();
    // The glass is the compositor's until it has let go of it.
    crate::commands::desktop_halt();
    crate::scanout::let_a_flip_end();
    STOP.store(true, Ordering::Release);
    (means.sent, means.stopped) = ask(|_| true, 100);
    ALONE.store(true, Ordering::Release);
    open_the_output();
    crate::screen::abandon_window();
    means.from = crate::blackbox::upto();
    Ending(())
}

/// Whether it went wrong again while saying why, and the screen and
/// everything behind it is not to be trusted.
pub fn again() -> bool {
    TIMES.load(Ordering::Relaxed) > 1
}

/// Takes the screen and the serial port from whoever had them.
fn open_the_output() {
    unsafe {
        crate::screen::break_lock();
        crate::serial::break_lock();
    }
}

/// Steps 5 and 6, after whoever began it has said its piece.
pub fn finish(_: Ending) -> ! {
    let e = unsafe { &mut *MEANS.0.get() };
    static mut CAUSE: [u8; 48 << 10] = [0; 48 << 10];
    let mut cause = crate::blackbox::Line { to: unsafe { &mut *(&raw mut CAUSE) }, n: 0 };
    {
        // What was said since it began, as it was said.
        let said = (crate::blackbox::upto() - e.from).min(16 << 10) as usize;
        let _ = write!(cause, "{} s after it was started, on core {}:\n", crate::time::cycles() / crate::time::hz().max(1), core_index());
        let n = cause.n;
        crate::blackbox::said(e.from, &mut cause.to[n..n + said]);
        cause.n += said;
        // The ring is bytes, and this must be text.
        for b in &mut cause.to[n..n + said] {
            if !b.is_ascii() {
                *b = b'?';
            }
        }
        let _ = write!(cause, "\n");
        crate::mca::here(&mut cause);
        let _ = write!(cause, "\nThe other cores:\n");
        for core in (0..MAX_CPUS).filter(|c| e.sent & 1 << c != 0) {
            if e.stopped & 1 << core == 0 {
                let _ = write!(cause, "  core {:>2}  did not answer\n", core);
                continue;
            }
            let (f, cr3) = caught(core);
            let _ = write!(cause, "  core {:>2}  {} at {:#x}, stack {:#x}, tables {:#x}{}\n", core,
                if f.cs & 3 == 3 { "a program" } else if crate::idle::asleep(core) { "asleep" } else { "the kernel" },
                f.rip, f.rsp, cr3, if f.rflags & 1 << 9 == 0 { ", interrupts off" } else { "" });
        }
        let _ = write!(cause, "\nWhat happened before, newest first (cycles before the one above, core):\n");
        let (mut left, mut last) = (160, 0u64);
        crate::trace::back(|ev| {
            let gap = if last == 0 { 0 } else { last.saturating_sub(ev.when) };
            last = ev.when;
            let _ = write!(cause, "  {}\n", crate::trace::Told(ev, gap));
            left -= 1;
            left > 0
        });
    }
    let missing = e.sent & !e.stopped;
    let told: Result<(), &str> = match e.stick.as_mut() {
        _ if missing != 0 => Err("a core did not stop, and may still be using the stick"),
        None => Err("the stick was in use"),
        Some(stacks) => {
            let text = core::str::from_utf8(&cause.to[..cause.n]).unwrap_or("what was to be said here is not text");
            crate::blackbox::finish(&mut Held(stacks), text)
        }
    };
    match told {
        Ok(()) => crate::serial_println!("  it is written down: LASTWORD.TXT on the stick says why."),
        Err(why) => crate::serial_println!("  not written down: {}. Take a picture.", why),
    }
    if !again() {
        page(core::str::from_utf8(&cause.to[..cause.n]).unwrap_or(""), told);
    }
    crate::interrupts::stop_for_good()
}

/// The whole screen, for whoever sits in front of it: that it has stopped,
/// what to do now, and then what it was. Last of all, since the box is
/// written by then, and nothing is lost if this goes wrong. What was said
/// before stood in the desktop's last picture, as far down as the terminal
/// reached, and was taken for a window that would not open.
fn page(cause: &str, told: Result<(), &str>) {
    use crate::screen::_print as say;
    let (across, down) = crate::screen::whole();
    say(format_args!("\n  \x1b[1;33mMUNINN HAS STOPPED\x1b[0m\n\n"));
    say(format_args!("  Something went wrong in the kernel, and it is safer to stop than to go on.\n"));
    match told {
        Ok(()) => say(format_args!("  What happened is written down on the stick. It is safe to turn it off.\n\n")),
        Err(why) => say(format_args!("  It could not be written down: {}. Take a picture of this.\n\n", why)),
    }
    say(format_args!("  \x1b[1;32mHold the power button until it is off, and start again.\x1b[0m\n\n"));
    // The rest is for whoever mends it. The trace is in the box, and long.
    let lines = cause.lines().take_while(|l| !l.starts_with("What happened before"))
        // Nor what lay on the stack, which only the kernel's file can read.
        .filter(|l| !l.starts_with("    ") && !l.contains("---- trace") && !l.trim().is_empty() && l.trim() != "stack");
    for l in lines.take(down.saturating_sub(12)) {
        // Text of ours, and every byte of it a letter.
        say(format_args!("  {}\n", &l[..l.len().min(across.saturating_sub(4))]));
    }
}

/// The stick, with its lock held for good.
struct Held<'a>(&'a mut Stacks);
impl Held<'_> {
    fn with(&mut self, stick: usize, f: impl FnOnce(&mut crate::msc::UsbDisk) -> bool) -> bool {
        self.0.get_mut(stick).and_then(|s| {
            let d = s.disk.as_mut()?;
            Some(f(&mut crate::msc::UsbDisk { c: &mut s.c, s: d }))
        }).unwrap_or(false)
    }
}
impl crate::blackbox::Stick for Held<'_> {
    fn read(&mut self, stick: usize, lba: u64, into: &mut [u8]) -> bool {
        use crate::fat::Blocks;
        self.with(stick, |d| d.read_many(lba, into))
    }
    fn write(&mut self, stick: usize, lba: u64, from: &[u8]) -> bool {
        use crate::fat::Blocks;
        self.with(stick, |d| d.write_many(lba, from))
    }
    fn flush(&mut self, stick: usize) -> bool {
        use crate::fat::Blocks;
        self.with(stick, |d| d.flush())
    }
}

/// Every core stops where it is, this one last, and nothing is said: a
/// machine that has frozen, to see what is left of it.
pub fn freeze() -> ! {
    x86_64::instructions::interrupts::disable();
    ENDING.store(core_index(), Ordering::Release);
    STOP.store(true, Ordering::Release);
    ask(|_| true, 100);
    crate::interrupts::stop_for_good()
}

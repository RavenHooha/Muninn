//! The mixer: what stands between every program that plays something and
//! the one sound chip.
//!
//! `hda.rs` is the controller and `audio.rs` the codec behind it. This
//! keeps one of the controller's DMA engines fed with the sum of all the
//! streams programs have open. What a program sees of it on Windows'
//! terms is `mmdevapi.dll`; `design/SOUND.md` is the whole picture.
//!
//! ## The chip's ring
//!
//! 256 periods of 480 frames - 2.56 s at 48 kHz, and as many as a list may
//! have - that the engine reads round and round, interrupting at the end of
//! each period. The mixer uses the first few hundredths of a second ahead
//! of it; the rest is there for `song.rs`. The engine has no idea
//! of "no more data": it plays whatever is in the memory when it gets
//! there. So three positions are kept, in frames since it started, and
//! everything here is about their order:
//!
//! - `clean`: everything before it has been played and zeroed again. If
//!   nobody comes in time the engine plays silence, not the last trip
//!   round. A gap is honest and a loop is not.
//! - `played`: where the engine is reading, from a register that wraps.
//! - `mixed`: up to where the streams have been added up.
//!
//! ## In the interrupt, and nowhere else
//!
//! Each interrupt mixes the period that comes after the one now starting,
//! with a margin of a few milliseconds for the next interrupt to be late
//! in. In the handler itself: a thread would first have to be given a
//! core, and then how the machine sounds would depend on what else it is
//! doing. The work is bounded by the size of the table.
//!
//! So `OUTPUT` is only ever taken with interrupts off, and while it is
//! held nothing is allocated, freed, logged or asked of the codec: each of
//! those takes a lock that somebody may be holding who this interrupt has
//! interrupted. `CARD`, which owns the codec, is a thread's.
//!
//! ## What a program hands over
//!
//! A section of its own making: a page that says how far it has written
//! and how loud it wants to be, and after it the ring, 48 kHz, two
//! channels, 32-bit integers with 1.0 at 2^27. The kernel keeps a hold on
//! its frames for as long as the stream lives, reads them through its own
//! mapping, and takes no number from the page without cutting it to what
//! is possible. Any bits at all are a valid sample.

use crate::audio;
use crate::hda;
use crate::lock::Mutex;
use crate::thread::{self, Wait};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use x86_64::structures::paging::{PhysFrame, Size4KiB};

/// What the chip is given, always: 48 kHz, sixteen bits, two channels.
/// Every program's rate and format is turned into this in the program.
pub const RATE: u32 = 48_000;
const BITS: u8 = 16;
const CHANNELS: u8 = 2;
/// Bytes of one frame in the chip's ring.
const FRAME: usize = 4;
/// Ten milliseconds, which is what Windows' engine works in, so what its
/// programs expect between two events.
pub const PERIOD: usize = 480;
const PERIODS: usize = 256;
const FRAMES: usize = PERIOD * PERIODS;
const _: () = assert!(FRAMES as u64 == crate::arith::FRAMES);

/// How long the next interrupt may be late before there is a gap, to begin
/// with, in frames: 3 ms. Every time it proves too little it grows a
/// millisecond, up to a whole period.
const MARGIN: u64 = 144;
const MARGIN_STEP: u64 = 48;

/// How long the chip goes on after the last stream has stopped. A game
/// that stops and starts its streams should not start and stop the chip.
const LINGER: u64 = 2 * RATE as u64;

/// How many streams there may be, and how many of them one program may
/// have, so that it cannot take them all.
const MOST: usize = 64;
const MOST_EACH: usize = 32;
/// The longest ring a stream may have, in frames: twenty seconds.
const LONGEST: u64 = 20 * RATE as u64;
/// Bytes of a frame in a stream's ring, and how many fit a page.
const WIDE: usize = 8;
const PER_PAGE: u64 = 4096 / WIDE as u64;

/// Full volume, as every gain here is written.
const FULL: u32 = 1 << 16;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_NOT_READY: u32 = 21;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NO_SYSTEM_RESOURCES: u32 = 1450;
const ERROR_NOACCESS: u32 = 998;

/// The first page of a stream's section. The offsets are what the program
/// side is written against (`userland/common/sound.rs`).
mod head {
    /// Frames written since the stream was made: the program's, u64.
    pub const WRITTEN: u64 = 0;
    /// How loud each channel is to be, 65536 for all of it: the
    /// program's, two u32.
    pub const GAIN: u64 = 8;
    /// Everything from here on is the kernel's. Frames taken, u64.
    pub const READ: u64 = 64;
    /// Odd while the kernel is changing the ones below, u32.
    pub const SEQ: u64 = 72;
    /// The frame that is heard at the moment `HEARD_AT`, a reading of the
    /// cycle counter: from the two and the clock, where the stream is.
    pub const HEARD: u64 = 80;
    pub const HEARD_AT: u64 = 88;
    /// Frames that were wanted and not there, u64.
    pub const STARVED: u64 = 96;
    /// The loudest sample of each channel in the last period, two u32.
    pub const PEAK: u64 = 104;
}

/// One stream of a program's.
struct Stream {
    owner: u64,
    generation: u32,
    /// The section it lives in, which this holds (`shm::close`).
    region: u64,
    pages: Vec<PhysFrame<Size4KiB>>,
    /// How many frames its ring holds.
    ring: u64,
    running: bool,
    /// The kernel's own count of frames taken. The one in the page is only
    /// a copy for the program to read.
    read: u64,
    starved: u64,
    /// How loud each channel is right now, in 1/2^32: a change is spread
    /// over a period so that it does not click.
    gain: [i64; 2],
}

impl Stream {
    fn page(&self, i: usize) -> u64 {
        (crate::memory::phys_offset() + self.pages[i].start_address().as_u64()).as_u64()
    }
    fn get64(&self, o: u64) -> u64 {
        unsafe { ((self.page(0) + o) as *const u64).read_volatile() }
    }
    fn get32(&self, o: u64) -> u32 {
        unsafe { ((self.page(0) + o) as *const u32).read_volatile() }
    }
    fn put64(&self, o: u64, v: u64) {
        unsafe { ((self.page(0) + o) as *mut u64).write_volatile(v) }
    }
    fn put32(&self, o: u64, v: u32) {
        unsafe { ((self.page(0) + o) as *mut u32).write_volatile(v) }
    }

    /// How many frames are there to be taken. What the program says it has
    /// written is a claim: less than was taken is nothing, and more than
    /// the ring holds is the ring.
    fn ready(&self) -> u64 {
        let ahead = self.get64(head::WRITTEN).wrapping_sub(self.read) as i64;
        ahead.clamp(0, self.ring as i64) as u64
    }

    fn wanted_gain(&self) -> [i64; 2] {
        [0, 4].map(|o| (self.get32(head::GAIN + o).min(FULL) as i64) << 16)
    }

    /// Adds its next frames to `sum`. The first of them is heard at
    /// `heard_at`.
    fn add_to(&mut self, sum: &mut [[i64; 2]], heard_at: u64) {
        let take = self.ready().min(sum.len() as u64);
        let first = self.read;
        let want = self.wanted_gain();
        let step = [0, 1].map(|c| (want[c] - self.gain[c]) / sum.len() as i64);
        let mut peak = [0u64; 2];
        let mut done = 0u64;
        while done < take {
            let at = (first + done) % self.ring;
            let within = at % PER_PAGE;
            let run = (PER_PAGE - within).min(self.ring - at).min(take - done);
            let from = (self.page(1 + (at / PER_PAGE) as usize) + within * WIDE as u64) as *const i32;
            for i in 0..run as usize {
                for c in 0..2 {
                    // Volatile: the program may be writing it this moment.
                    let s = unsafe { from.add(i * 2 + c).read_volatile() } as i64;
                    let v = (s * (self.gain[c] >> 16)) >> 16;
                    self.gain[c] += step[c];
                    sum[done as usize + i][c] += v;
                    peak[c] = peak[c].max(v.unsigned_abs());
                }
            }
            done += run;
        }
        self.gain = want;
        self.read += take;
        self.starved += sum.len() as u64 - take;

        let seq = self.get32(head::SEQ) | 1;
        self.put32(head::SEQ, seq);
        core::sync::atomic::fence(Ordering::Release);
        // With nothing taken, what was said last still holds: the last
        // frames there were are heard, and then it stands still.
        if take > 0 {
            self.put64(head::HEARD, first);
            self.put64(head::HEARD_AT, heard_at);
        }
        self.put64(head::READ, self.read);
        self.put64(head::STARVED, self.starved);
        for c in 0..2 {
            self.put32(head::PEAK + c as u64 * 4, peak[c].min(u32::MAX as u64) as u32);
        }
        core::sync::atomic::fence(Ordering::Release);
        self.put32(head::SEQ, seq.wrapping_add(1));
    }

    /// Nothing played any more, and nothing waiting to be.
    fn forget_position(&mut self) {
        self.read = 0;
        self.put64(head::WRITTEN, 0);
        self.settle();
    }

    /// Says where it stands, for a stream that is not moving.
    fn settle(&mut self) {
        let seq = self.get32(head::SEQ) | 1;
        self.put32(head::SEQ, seq);
        core::sync::atomic::fence(Ordering::Release);
        self.put64(head::HEARD, self.read);
        self.put64(head::HEARD_AT, 0);
        self.put64(head::READ, self.read);
        self.put64(head::PEAK, 0);
        core::sync::atomic::fence(Ordering::Release);
        self.put32(head::SEQ, seq.wrapping_add(1));
    }
}

/// What the interrupt works with. See the top of the file for how it may
/// be locked.
struct Output {
    /// The engine and where its ring is, while the card is held.
    engine: Option<hda::Engine>,
    ring: *mut u32,
    /// Frames the engine reads ahead of the position it reports.
    fifo: u64,
    /// Whether it is fetching.
    on: bool,
    clean: u64,
    played: u64,
    mixed: u64,
    /// The last position read, in frames round the ring, and when.
    at: u64,
    looked: u64,
    margin: u64,
    /// `played` when a stream was last running.
    busy: u64,
    /// Times the engine had passed what was mixed.
    late: u64,
    /// Times it said that it ran out, or could not read its list.
    trouble: u64,
    /// The endpoint's volume, by channel: what a program set (its own
    /// number, handed back as it was) and the gain that is; whether it is
    /// muted, how loud it is right now, and how often any of it changed.
    level: [u32; 2],
    gain: [u32; 2],
    muted: bool,
    now: [i64; 2],
    changes: u32,
    peak: [u32; 2],
    /// Cycles spent mixing, the most in one go, and how many goes.
    spent: u64,
    longest: u64,
    goes: u64,
    sum: [[i64; 2]; PERIOD],
    streams: [Option<Stream>; MOST],
}

unsafe impl Send for Output {}

const LEVEL_FULL: u32 = 0x3F80_0000; // 1.0f32

static OUTPUT: Mutex<Output> = Mutex::new(Output {
    engine: None,
    ring: core::ptr::null_mut(),
    fifo: 0,
    on: false,
    clean: 0,
    played: 0,
    mixed: 0,
    at: 0,
    looked: 0,
    margin: MARGIN,
    busy: 0,
    late: 0,
    trouble: 0,
    level: [LEVEL_FULL; 2],
    gain: [FULL; 2],
    muted: false,
    now: [(FULL as i64) << 16; 2],
    changes: 0,
    peak: [0; 2],
    spent: 0,
    longest: 0,
    goes: 0,
    sum: [[0; 2]; PERIOD],
    streams: [const { None }; MOST],
});

/// How many times something was mixed: what a thread waiting for the next
/// period compares.
static MIXED: AtomicU64 = AtomicU64::new(0);
/// How often the mixer had to begin again (`crash sound`).
static BEGUN_AGAIN: AtomicU32 = AtomicU32::new(0);
static TRIP: AtomicU32 = AtomicU32::new(0);
pub fn trip() {
    TRIP.fetch_add(1, Ordering::Relaxed);
}
pub fn begun_again() -> u32 {
    BEGUN_AGAIN.load(Ordering::Relaxed)
}
/// Interrupts that came.
static CAME: AtomicU64 = AtomicU64::new(0);
/// Whether the chip's interrupt cannot be relied on, so that whoever waits
/// for a period has to look for it.
static DEAF: AtomicBool = AtomicBool::new(false);
static MISSED: AtomicU32 = AtomicU32::new(0);
/// Whether the engine is running, for whoever may not take `OUTPUT`.
static FETCHING: AtomicBool = AtomicBool::new(false);
/// The engine and its ring, written once each time the card is taken.
static RING: Mutex<Option<(hda::Engine, usize)>> = Mutex::new(None);

/// The engine, its ring and how many frames that is, while it runs. For
/// `song.rs`, which asks with interrupts off, holds a lock of its own that
/// `end` and `release` wait for, and may be asking on behalf of a core that
/// has died with `OUTPUT`.
pub fn ring() -> Option<(hda::Engine, *mut u32, usize)> {
    if !FETCHING.load(Ordering::Acquire) {
        return None;
    }
    let (engine, at) = (*RING.try_lock()?)?;
    Some((engine, at as *mut u32, FRAMES))
}

/// Starts the chip though nothing plays, with the way to the loudspeakers
/// open, for as long as `song::wanted`.
pub fn keep_going() -> bool {
    if ready().is_none() {
        return false;
    }
    open_the_way();
    with(|o| {
        if !o.on {
            o.begin();
        }
        o.on
    })
}

/// The way to the loudspeakers, which comes up closed.
fn open_the_way() {
    let mut card = thread::hold(&CARD);
    if let Some(c) = card.as_mut().filter(|c| !c.audible) {
        audio::loudspeaker(&mut c.rig.controller, &c.rig.graph, &c.rig.route);
        c.audible = true;
    }
}

fn with<T>(f: impl FnOnce(&mut Output) -> T) -> T {
    x86_64::instructions::interrupts::without_interrupts(|| f(&mut OUTPUT.lock()))
}

impl Output {
    /// Zeroes the ring from one position up to another, a whole trip at
    /// the most.
    fn wipe(&mut self, from: u64, to: u64) {
        let from = from.max(to.saturating_sub(FRAMES as u64));
        for f in from..to {
            unsafe { self.ring.add((f % FRAMES as u64) as usize).write_volatile(0) };
        }
    }

    fn begin(&mut self) {
        let Some(e) = self.engine else { return };
        if self.on {
            return;
        }
        // The ring is all zero. Where the engine stands is read and not
        // assumed: it goes on from where it was stopped, and an emulator
        // may keep the position of whoever had this engine before.
        e.clear_status();
        self.at = (e.position() as usize / FRAME % FRAMES) as u64;
        self.played = self.at;
        self.clean = self.at;
        self.busy = self.at;
        FETCHING.store(true, Ordering::Release);
        self.mixed = self.at + self.fifo + MARGIN_STEP;
        self.looked = crate::time::cycles();
        // From the first sample as loud as it is to be.
        self.now = self.wanted();
        self.on = true;
        e.run(true);
    }

    /// After something went wrong in the middle of the mixing: a gap, and
    /// from where the engine is now on as before. The streams stay where
    /// they are.
    fn begin_again(&mut self) {
        BEGUN_AGAIN.fetch_add(1, Ordering::Relaxed);
        self.on = false;
        self.sum = [[0; 2]; PERIOD];
        self.wipe(0, FRAMES as u64);
        flush();
        self.begin();
    }

    fn wanted(&self) -> [i64; 2] {
        if self.muted { [0; 2] } else { self.gain.map(|g| (g as i64) << 16) }
    }

    fn end(&mut self) {
        if let Some(e) = self.engine {
            e.run(false);
        }
        self.on = false;
        FETCHING.store(false, Ordering::Release);
        crate::song::let_go();
        self.wipe(0, FRAMES as u64);
        self.peak = [0; 2];
        flush();
    }

    /// Looks where the engine is and mixes what is due. Whether anything
    /// was.
    fn service(&mut self) -> bool {
        let Some(e) = self.engine else { return false };
        if !self.on || crate::song::over() {
            return false;
        }
        if TRIP.load(Ordering::Relaxed) != 0 {
            self.tripped();
        }
        let began = crate::time::cycles();
        if e.status() & hda::TROUBLE != 0 {
            self.trouble += 1;
        }
        e.clear_status();

        // The register counts round the ring. A look a whole trip late
        // would not show in it, so the clock says how many trips.
        let at = (e.position() as usize / FRAME % FRAMES) as u64;
        let around = FRAMES as u64;
        let step = (at + around - self.at) % around;
        let hz = crate::time::hz().max(1);
        let gone = (began.saturating_sub(self.looked) as u128 * RATE as u128 / hz as u128) as u64;
        let trips = gone.saturating_sub(step).saturating_add(around / 2) / around;
        self.played += step + trips * around;
        self.at = at;
        self.looked = began;

        self.wipe(self.clean, self.played);
        self.clean = self.played;

        let running = self.streams.iter().flatten().any(|s| s.running);
        if running || crate::song::wanted() {
            self.busy = self.played;
        } else if self.played - self.busy > LINGER {
            self.end();
            return false;
        }

        if self.mixed < self.played + self.fifo {
            if running {
                self.late += 1;
                self.margin = (self.margin + MARGIN_STEP).min(PERIOD as u64);
            }
            self.mixed = self.played + self.fifo + MARGIN_STEP;
        }
        // To the end of the period after the one it is in - the nearest
        // boundary, since the interrupt for one may be seen a few frames
        // before the position gets there - and the margin.
        let period = PERIOD as u64;
        let due = (self.played + period / 2) / period * period + period + self.margin + self.fifo;
        let mut news = false;
        while self.mixed < due {
            let n = (due - self.mixed).min(period) as usize;
            self.mix(n, hz, running);
            news = true;
        }
        flush();
        if news {
            MIXED.fetch_add(1, Ordering::Release);
        }
        let took = crate::time::cycles().saturating_sub(began);
        self.spent += took;
        self.longest = self.longest.max(took);
        self.goes += 1;
        news
    }

    /// A gigabyte beside the ring, as a processor once did it.
    #[cold]
    #[inline(never)]
    fn tripped(&mut self) {
        TRIP.fetch_sub(1, Ordering::Relaxed);
        unsafe { self.ring.wrapping_byte_sub(1 << 30).write_volatile(0) };
    }

    /// Adds up the next `n` frames and puts them in the ring.
    fn mix(&mut self, n: usize, hz: u64, running: bool) {
        let to = self.mixed;
        self.mixed += n as u64;
        let want = self.wanted();
        if !running {
            // The ring is zero there already.
            self.now = want;
            self.peak = [0; 2];
            return;
        }
        let sum = &mut self.sum[..n];
        sum.fill([0; 2]);
        let heard_at = self.looked + (to - self.played) * hz / RATE as u64;
        for s in self.streams.iter_mut().flatten().filter(|s| s.running) {
            s.add_to(sum, heard_at);
        }
        let step = [0, 1].map(|c| (want[c] - self.now[c]) / n as i64);
        let mut peak = [0u64; 2];
        // Counted round from here and not worked out anew for each: the
        // multiplication in that came out wrong three times (arith.rs), and
        // this is quicker. A place outside the ring is a panic, which the
        // fence catches however often.
        let mut place = (to % FRAMES as u64) as usize;
        assert!(place < FRAMES);
        for both in sum.iter() {
            let mut frame = 0u32;
            for c in 0..2 {
                let v = (both[c] * (self.now[c] >> 16)) >> 16;
                self.now[c] += step[c];
                peak[c] = peak[c].max(v.unsigned_abs());
                // From 1.0 at 2^27 to 1.0 at 2^15, to the nearest.
                let s = ((v + (1 << 11)) >> 12).clamp(i16::MIN as i64, i16::MAX as i64);
                frame |= (s as u16 as u32) << (16 * c);
            }
            unsafe { self.ring.add(place).write_volatile(frame) };
            place += 1;
            if place == FRAMES {
                place = 0;
            }
        }
        crate::arith::check(to, n as u64, self.looked);
        self.now = want;
        self.peak = peak.map(|p| p.min(i32::MAX as u64) as u32);
    }

    fn find(&mut self, owner: u64, id: u32) -> Result<&mut Stream, u32> {
        self.streams.get_mut((id & 0xFF) as usize)
            .and_then(|s| s.as_mut())
            .filter(|s| s.owner == owner && s.generation == id >> 8)
            .ok_or(ERROR_INVALID_HANDLE)
    }
}

/// The ring is write-combining: what was written to it may be waiting in
/// the processor, and the engine reads memory.
fn flush() {
    unsafe { core::arch::asm!("sfence", options(nostack, preserves_flags)) };
}

/// The chip has finished a period.
fn period_over() {
    CAME.fetch_add(1, Ordering::Relaxed);
    // Interrupts are off in here already.
    let mut o = OUTPUT.lock();
    // Behind a fence: it is one table, and calls nothing that keeps anything.
    let news = match crate::fence::run_even_faulting(|| o.service()) {
        Some(news) => news,
        None => {
            o.begin_again();
            true
        }
    };
    drop(o);
    if news {
        thread::wake(Wait::Sound);
    }
}

/// The codec and what else belongs to the card, which only threads touch.
struct Card {
    rig: audio::Rig,
    stream: hda::Stream,
    vector: Option<u8>,
    msi: Option<crate::msi::Msi>,
    /// Whether the way to the loudspeakers has been opened. It comes up
    /// closed, so that the check at boot is not heard; the first program
    /// that plays opens it.
    audible: bool,
    about: About,
}

static CARD: Mutex<Option<Card>> = Mutex::new(None);
/// That there is no sound chip: looked once, and it will not grow one.
static NONE: AtomicBool = AtomicBool::new(false);

/// A chip whose codec did not answer is another matter: it is there, and
/// may answer later. Linux found that of AMD's controller, whose codec
/// fails "at the early boot" on some machines for a reason nobody has
/// given, and asks again every second for a minute. Here whoever next
/// wants sound asks again, no sooner than `AGAIN_MS` after the last time
/// and `MOST_AGAIN` times at the most: each asking is a second and a half
/// of resets and of waiting, with the card held.
///
/// When it may next be asked, in milliseconds since the start, and how
/// often it has been asked in vain.
static AGAIN_AT: AtomicU64 = AtomicU64::new(0);
static IN_VAIN: AtomicU32 = AtomicU32::new(0);
const AGAIN_MS: u64 = 10_000;
const MOST_AGAIN: u32 = 6;

/// What there is to say about the device. A program reads this as it is.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct About {
    pub present: u32,
    pub rate: u32,
    pub period: u32,
    /// What the way out leads to, as the codec's pins say it: 0 a line
    /// out, 1 speakers, 2 headphones.
    pub leads_to: u32,
    /// Who made the codec, and which one it is.
    pub codec: u32,
    /// Where the controller is: bus, device, function.
    pub place: u32,
}

/// Makes sure the card is held and its engine ready, and says what it is.
/// None when this machine has nothing to play on.
///
/// The machine's own sound chip only. A display's audio function is never
/// opened from here, for the reasons in `audio.rs`.
pub fn ready() -> Option<About> {
    if NONE.load(Ordering::Relaxed) {
        return None;
    }
    let mut card = thread::hold(&CARD);
    if let Some(c) = card.as_ref() {
        return Some(c.about);
    }
    let now = crate::time::ms_since(0);
    if now < AGAIN_AT.load(Ordering::Relaxed) {
        return None;
    }
    let mut mapper = unsafe { crate::memory::page_table(crate::memory::phys_offset()) };
    let devices = crate::pci::scan();
    let (own, _) = audio::controllers(&devices);
    if own.is_empty() {
        NONE.store(true, Ordering::Relaxed);
        return None;
    }
    let mut frames = crate::memory::GlobalFrames;
    let mut found = None;
    let mut silent = false;
    for d in &own {
        // One that would not so much as start its rings counts too.
        let Some(c) = hda::open(d, &mut mapper, &mut frames) else {
            silent = true;
            continue;
        };
        silent |= !c.answers;
        if let Some(r) = audio::rig(c) {
            found = Some((r, d.at));
            break;
        }
    }
    let in_vain = IN_VAIN.load(Ordering::Relaxed);
    let Some((mut rig, at)) = found else {
        crate::log_println!("  sound: a controller, and no way out of it that is connected");
        if silent && in_vain < MOST_AGAIN {
            IN_VAIN.store(in_vain + 1, Ordering::Relaxed);
            AGAIN_AT.store(now + AGAIN_MS, Ordering::Relaxed);
            crate::log_println!("  sound: its codec did not answer, {} s after the start; it is asked again when something \
                next wants sound, {} times more at the most", now / 1000, MOST_AGAIN - in_vain);
        } else {
            NONE.store(true, Ordering::Relaxed);
        }
        return None;
    };
    if in_vain > 0 {
        crate::log_println!("  sound: the codec answers, {} s after the start, having been asked {} time(s) in vain",
            now / 1000, in_vain);
    }
    let fmt = hda::format(RATE, BITS, CHANNELS)?;
    let index = rig.controller.first_output();
    let tag = 1;
    let mut stream = hda::stream_in(&mut rig.controller, &mut mapper, index, tag, fmt,
        FRAMES * FRAME, PERIODS, crate::dma::Caching::WriteCombining)?;
    // An engine started on uninitialised memory plays uninitialised
    // memory, loudly.
    audio::mute(&mut stream);
    flush();
    if !audio::route(&mut rig.controller, &rig.graph, &rig.route, tag, fmt, false) {
        crate::log_println!("  sound: the converter would not take the format or the tag");
        unsafe { stream.free(&mut mapper) };
        rig.controller.close(&mut mapper);
        return None;
    }

    let engine = rig.controller.engine(index);
    let (vector, msi) = listen(at);
    engine.announce(vector.is_some());

    let codec = rig.controller.parameter(rig.graph.codec, 0, hda::VENDOR_ID).unwrap_or(0);
    let leads_to = rig.graph.widget(rig.route.pin()).and_then(|w| w.pin).map_or(1, |p| p.device() as u32);
    let about = About {
        present: 1, rate: RATE, period: PERIOD as u32, leads_to, codec,
        place: (at.bus as u32) << 16 | (at.device as u32) << 8 | at.function as u32,
    };
    let ring = stream.samples.at.as_mut_ptr::<u32>();
    // What it reads ahead is part of every distance here. A controller
    // that says something absurd gets at most what a real one has.
    let fifo = (engine.fifo() as u64 / FRAME as u64).min(192);
    with(|o| {
        o.engine = Some(engine);
        o.ring = ring;
        o.fifo = fifo;
        o.on = false;
        *RING.lock() = Some((engine, ring as usize));
    });
    *card = Some(Card { rig, stream, vector, msi, audible: false, about });
    Some(about)
}

/// Has the controller's interrupts sent to the first core.
fn listen(at: crate::pci::Address) -> (Option<u8>, Option<crate::msi::Msi>) {
    let aimed = (|| {
        let mut msi = crate::msi::Msi::open(at)?;
        let apic = crate::percpu::get(0)?.apic_id;
        let vector = crate::interrupts::claim_vector(period_over)?;
        if msi.aim(apic, vector, 1) == 0 {
            crate::interrupts::release_vector(vector);
            return None;
        }
        msi.enable();
        Some((vector, msi))
    })();
    DEAF.store(aimed.is_none(), Ordering::Relaxed);
    MISSED.store(0, Ordering::Relaxed);
    match aimed {
        Some((vector, msi)) => (Some(vector), Some(msi)),
        None => {
            crate::log_println!("  sound: the controller cannot interrupt, so its position is \
                looked at by whoever waits for it");
            (None, None)
        }
    }
}

/// Stops the chip at once when nothing plays, rather than in a while: for
/// the check at boot, after which interrupts are off again for some time
/// and the chip would go round what is left in its ring.
pub fn rest() {
    with(|o| {
        if o.on && !crate::song::wanted() && !o.streams.iter().flatten().any(|s| s.running) {
            o.end();
        }
    });
}

/// Lets go of the card, for a command that wants it to itself. Not while
/// anything plays.
pub fn release() -> bool {
    crate::song::end();
    let mut held = thread::hold(&CARD);
    let free = with(|o| {
        if o.streams.iter().flatten().any(|s| s.running) {
            return false;
        }
        if o.engine.is_some() {
            o.end();
        }
        if let Some(e) = o.engine.take() {
            e.announce(false);
        }
        *RING.lock() = None;
        true
    });
    if !free {
        return false;
    }
    let Some(mut card) = held.take() else { return true };
    if let Some(msi) = &card.msi {
        msi.disable();
    }
    if let Some(v) = card.vector {
        crate::interrupts::release_vector(v);
    }
    audio::hush(&mut card.rig.controller, &card.rig.graph, &card.rig.route);
    let mut mapper = unsafe { crate::memory::page_table(crate::memory::phys_offset()) };
    // The engine has been stopped above, and is waited for: its memory
    // goes to somebody else next.
    if card.rig.controller.engine(card.stream.index).stopped() {
        unsafe { card.stream.free(&mut mapper) };
        card.rig.controller.close(&mut mapper);
    }
    true
}

/// Stops the engine and nothing else, whatever is locked: for a kernel
/// that is going down, whose last 20 ms would otherwise be played over and
/// over until somebody pulls the plug.
pub fn silence() {
    x86_64::instructions::interrupts::without_interrupts(|| {
        for _ in 0..1000 {
            if let Some(o) = OUTPUT.try_lock() {
                if let Some(e) = o.engine {
                    e.run(false);
                }
                return;
            }
            crate::lock::wait_a_little();
        }
    });
}

/// Makes a stream of a section: `mapping` is the program's number for it.
fn open(process: &crate::process::Process, mapping: u64, ring: u64) -> Result<u32, u32> {
    ready().ok_or(ERROR_NOT_READY)?;
    if ring < PERIOD as u64 || ring > LONGEST {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let (held, _, pages) = process.hold_mapping(mapping).ok_or(ERROR_INVALID_HANDLE)?;
    // The kernel writes into it, so the program must be allowed to.
    let answer = if held.access & crate::shm::MAP_WRITE == 0 {
        Err(ERROR_ACCESS_DENIED)
    } else {
        add(process.id, held.region, pages, ring)
    };
    if answer.is_err() {
        crate::shm::close(held.region);
    }
    answer
}

/// Puts a stream in the table. The hold on its region goes with it, unless
/// it is refused.
fn add(owner: u64, region: u64, pages: Vec<PhysFrame<Size4KiB>>, ring: u64) -> Result<u32, u32> {
    if (pages.len() as u64) < 1 + ring.div_ceil(PER_PAGE) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    static GENERATION: AtomicU32 = AtomicU32::new(0);
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed) % 0xFFFF + 1;
    let mut s = Stream {
        owner, generation, region, pages, ring,
        running: false, read: 0, starved: 0, gain: [0; 2],
    };
    s.settle();
    let mut s = Some(s);
    let answer = with(|o| {
        if o.streams.iter().flatten().filter(|s| s.owner == owner).count() >= MOST_EACH {
            return Err(ERROR_NO_SYSTEM_RESOURCES);
        }
        let slot = o.streams.iter().position(|s| s.is_none()).ok_or(ERROR_NO_SYSTEM_RESOURCES)?;
        o.streams[slot] = s.take();
        Ok(slot as u32 | generation << 8)
    });
    // Dropped out here if it was refused: its list of pages is the heap's.
    drop(s);
    answer
}

fn start(owner: u64, id: u32, audible: bool) -> Result<(), u32> {
    ready().ok_or(ERROR_NOT_READY)?;
    if audible {
        open_the_way();
    }
    let news = with(|o| -> Result<bool, u32> {
        let silent = !o.streams.iter().flatten().any(|s| s.running);
        let s = o.find(owner, id)?;
        // From the first sample as loud as it is to be.
        s.gain = s.wanted_gain();
        s.running = true;
        if silent {
            // The device's volume too, which may have been turned down since
            // the last period: a moment of the old one would be heard.
            o.now = o.wanted();
        }
        if o.on {
            // Its first frames go in with the next period.
            return Ok(false);
        }
        o.begin();
        Ok(o.service())
    })?;
    if news {
        thread::wake(Wait::Sound);
    }
    Ok(())
}

fn stop(owner: u64, id: u32) -> Result<(), u32> {
    with(|o| {
        let s = o.find(owner, id)?;
        s.running = false;
        s.settle();
        Ok(())
    })
}

fn close(owner: u64, id: u32) -> Result<(), u32> {
    let gone = with(|o| -> Result<_, u32> {
        o.find(owner, id)?;
        Ok(o.streams[(id & 0xFF) as usize].take())
    })?;
    if let Some(s) = gone {
        crate::shm::close(s.region);
    }
    Ok(())
}

/// A program has ended: whatever it was playing stops.
pub fn close_all(owner: u64) {
    loop {
        let gone = with(|o| {
            o.streams.iter_mut().find(|s| s.as_ref().is_some_and(|s| s.owner == owner))
                .and_then(|s| s.take())
        });
        match gone {
            Some(s) => { crate::shm::close(s.region); }
            None => return,
        }
    }
}

/// Waits until something has been mixed since the count was `seen`, or 20
/// ms, and answers what it is now.
pub fn wait(seen: u64) -> u64 {
    let count = || MIXED.load(Ordering::Acquire);
    if count() != seen {
        return count();
    }
    if !thread::can_wait() {
        crate::time::spin_ms(1);
        with(|o| o.service());
        return count();
    }
    thread::arm(Wait::Sound);
    if count() != seen {
        thread::disarm();
        return count();
    }
    let deaf = DEAF.load(Ordering::Relaxed);
    thread::sleep_at_most(if deaf { 3 } else { 20 });
    thread::disarm();
    if count() == seen {
        // Nobody came. The chip may be stopped; or its interrupt was lost,
        // or never comes at all, and then this thread does the mixing.
        let news = with(|o| o.service());
        if news {
            thread::wake(Wait::Sound);
            if !deaf && CAME.load(Ordering::Relaxed) == 0 && MISSED.fetch_add(1, Ordering::Relaxed) == 4 {
                DEAF.store(true, Ordering::Relaxed);
                crate::log_println!("  sound: the controller's interrupt does not arrive, so its \
                    position is looked at by whoever waits for it");
            }
        }
    }
    count()
}

/// `SYS_SOUND`: everything mmdevapi asks. An error is a Windows one.
pub fn call(op: u64, a: u64, b: u64) -> Result<u64, u32> {
    let me = crate::process::current().ok_or(ERROR_INVALID_HANDLE)?;
    let id = a as u32;
    match op {
        // What device there is, written to `a`. 0 when there is none.
        0 => {
            let Some(about) = ready() else { return Ok(0) };
            if !crate::user::writable(a, core::mem::size_of::<About>() as u64) {
                return Err(ERROR_NOACCESS);
            }
            unsafe { (a as *mut About).write_unaligned(about) };
            Ok(1)
        }
        1 => open(me, a, b).map(|id| id as u64),
        2 => match b {
            0 => stop(me.id, id).map(|_| 0),
            1 => start(me.id, id, true).map(|_| 0),
            2 => with(|o| {
                let s = o.find(me.id, id)?;
                if s.running {
                    return Err(ERROR_ACCESS_DENIED);
                }
                s.forget_position();
                Ok(0)
            }),
            _ => Err(ERROR_INVALID_PARAMETER),
        },
        3 => close(me.id, id).map(|_| 0),
        4 => Ok(wait(a)),
        // The endpoint's volume for channel `a`: the level in the low
        // half, how often any changed above it, and the top bit for mute.
        5 => Ok(with(|o| {
            o.level[a as usize & 1] as u64 | ((o.changes & 0x7FFF_FFFF) as u64) << 32 | (o.muted as u64) << 63
        })),
        // `a` is the level, and the channel above it.
        6 => {
            let gain = b as u32;
            // Every program reads the level back, so it is one: the bits
            // of the floats from 0 to 1 are in their order.
            if gain > FULL || a as u32 > LEVEL_FULL {
                return Err(ERROR_INVALID_PARAMETER);
            }
            with(|o| {
                let channel = (a >> 32) as usize & 1;
                o.level[channel] = a as u32;
                o.gain[channel] = gain;
                o.changes = o.changes.wrapping_add(1);
            });
            Ok(0)
        }
        7 => {
            with(|o| {
                o.muted = a != 0;
                o.changes = o.changes.wrapping_add(1);
            });
            Ok(0)
        }
        // How loud it is right now, a channel in each half.
        8 => Ok(with(|o| o.peak[0] as u64 | (o.peak[1] as u64) << 32)),
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

/// The endpoint's volume in hundredths, as the slider Windows shows has it,
/// and whether it is muted.
pub fn volume() -> (u32, bool) {
    with(|o| (percent_of(o.level[0].max(o.level[1])), o.muted))
}

/// Sets it from the prompt, on the curve `IAudioEndpointVolume` has
/// (`mmdevapi/src/endpoint.rs`): level^1.75, which is the level squared
/// over its fourth root.
pub fn set_volume(percent: u32) {
    let p = percent.min(100) as u64;
    // The roots in 1/2^16: of a number in 1/2^32, twice.
    let quarter = (((p << 32) / 100).isqrt() << 16).isqrt().max(1);
    let gain = (((p * p) << 32) / 10_000 / quarter) as u32;
    with(|o| {
        o.level = [level_of(p as u32); 2];
        o.gain = [gain; 2];
        o.muted = false;
        o.changes = o.changes.wrapping_add(1);
    });
}

/// `n` hundredths as the bits of an f32, which is what programs give and
/// get: made by hand, since the kernel has no floating point.
fn level_of(n: u32) -> u32 {
    if n == 0 {
        return 0;
    }
    // n / 100 in 1/2^30, then its highest bit brought to bit 23.
    let v = ((n as u64) << 30) / 100;
    let top = 63 - v.leading_zeros();
    let mantissa = if top >= 23 { v >> (top - 23) } else { v << (23 - top) } as u32 & 0x7F_FFFF;
    (127 + top - 30) << 23 | mantissa
}

fn percent_of(level: u32) -> u32 {
    let e = (level >> 23) & 0xFF;
    // Below 2^-20 it is nothing, and a program may say no more than one.
    if level >> 31 != 0 || e < 107 {
        return 0;
    }
    if e >= 127 {
        return 100;
    }
    let v = ((level & 0x7F_FFFF | 0x80_0000) as u64) * 100;
    ((v + (1u64 << (149 - e))) >> (150 - e)) as u32
}

/// How it is going, for `audio` at the prompt and the check at boot.
#[derive(Clone, Copy)]
pub struct State {
    pub on: bool,
    pub streams: usize,
    pub running: usize,
    pub played: u64,
    pub late: u64,
    pub trouble: u64,
    pub margin: u64,
    pub fifo: u64,
    pub goes: u64,
    pub spent: u64,
    pub longest: u64,
    pub interrupts: u64,
    pub deaf: bool,
    /// The last frame mixed, as the chip will get it.
    pub last: u32,
}

pub fn state() -> State {
    let interrupts = CAME.load(Ordering::Relaxed);
    let deaf = DEAF.load(Ordering::Relaxed);
    with(|o| State {
        on: o.on,
        streams: o.streams.iter().flatten().count(),
        running: o.streams.iter().flatten().filter(|s| s.running).count(),
        played: o.played, late: o.late, trouble: o.trouble, margin: o.margin, fifo: o.fifo,
        goes: o.goes, spent: o.spent, longest: o.longest, interrupts, deaf,
        last: if o.on && !o.ring.is_null() {
            unsafe { o.ring.add(((o.mixed - 1) % FRAMES as u64) as usize).read_volatile() }
        } else {
            0
        },
    })
}

/// The file called `audio`: a stream whose ring the kernel fills from what
/// is written to the file. For a program that has samples and wants to
/// know nothing of Windows - sixteen bits, two channels, 48 kHz.
pub mod file {
    use super::*;

    /// A sixth of a second.
    const RING: u64 = 8192;
    /// How much has to be there before it starts, so that a writer a
    /// little slow to begin with does not begin with a gap.
    const PRIME: u64 = 4 * PERIOD as u64;

    /// Its number, never zero.
    pub fn open(owner: u64) -> Option<u32> {
        ready()?;
        let made = crate::shm::Made { bytes: 4096 + RING * WIDE as u64, how: 0, grant: 0 };
        let (region, _, _) = crate::shm::create(None, made, 0).ok()?;
        let id = crate::shm::frames_and_hold(region)
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)
            .and_then(|(_, pages)| {
                let id = add(owner, region, pages, RING);
                if id.is_err() {
                    crate::shm::close(region);
                }
                id
            });
        // The stream has its own hold on it.
        crate::shm::close(region);
        let id = id.ok()?;
        with(|o| {
            if let Ok(s) = o.find(owner, id) {
                s.put32(head::GAIN, FULL);
                s.put32(head::GAIN + 4, FULL);
            }
        });
        Some(id)
    }

    /// Takes what there is room for, and waits for room when there is
    /// none. How many bytes were taken: a caller loops.
    pub fn write(owner: u64, id: u32, data: &[u8], audible: bool) -> usize {
        for _ in 0..50 {
            let Ok((taken, ahead, running)) = with(|o| {
                let s = o.find(owner, id)?;
                let written = s.get64(head::WRITTEN);
                let room = s.ring - s.ready();
                let n = room.min((data.len() / FRAME) as u64);
                for i in 0..n {
                    let at = (written + i) % s.ring;
                    let to = (s.page(1 + (at / PER_PAGE) as usize) + at % PER_PAGE * WIDE as u64) as *mut i32;
                    for c in 0..2 {
                        let b = i as usize * FRAME + c * 2;
                        let v = i16::from_le_bytes([data[b], data[b + 1]]) as i32;
                        unsafe { to.add(c).write_volatile(v << 12) };
                    }
                }
                s.put64(head::WRITTEN, written + n);
                Ok::<_, u32>((n as usize * FRAME, s.ready(), s.running))
            }) else {
                return 0;
            };
            if !running && ahead >= PRIME {
                let _ = start(owner, id, audible);
            }
            if taken > 0 || data.len() < FRAME {
                return taken;
            }
            wait(MIXED.load(Ordering::Acquire));
        }
        0
    }

    /// Waits until what was written has been heard, and lets go. A program
    /// that wrote a sound and closed the file meant it to be heard.
    pub fn finish(owner: u64, id: u32, audible: bool) -> bool {
        let left = || with(|o| o.find(owner, id).map(|s| (s.ready(), s.running)));
        if matches!(left(), Ok((ready, false)) if ready > 0) {
            let _ = start(owner, id, audible);
        }
        // At most a second: the ring is a sixth of one. Two more periods
        // after the last frame was taken, since it is heard later than
        // that.
        let mut after = 0;
        for _ in 0..100 {
            match left() {
                Ok((0, _)) if after >= 2 => break,
                Ok((0, true)) => after += 1,
                Ok((_, true)) => {}
                _ => break,
            }
            wait(MIXED.load(Ordering::Acquire));
        }
        close(owner, id).is_ok()
    }
}

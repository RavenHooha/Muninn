//! What the machine sings when nobody is left to keep it quiet.
//!
//! The sound chip reads its ring of memory by itself. It goes on doing so
//! when every core has stopped, which is why a crashed game buzzes. So a
//! song is kept in the ring, a little more than a second ahead of what is
//! playing, and for as long as anything here is alive it is pushed further
//! ahead. If nothing is alive nobody pushes, the engine gets there, and the
//! machine sings. Nothing has to notice that it has stopped: the silence
//! was the work.
//!
//! The song is the last things it did, newest first, a chord for each -
//! read off the trace (`trace.rs`), which is written anyway. So the way to
//! the end is heard backwards. `tools/songear.py` hears it from a recording.
//!
//! ## In the ring
//!
//! ```text
//!   playing -> | mixed | silence, GUARD | hail | how | six deeds | silence |
//! ```
//!
//! and round again for ever, once it is left alone.
//!
//! ## Who pushes
//!
//! Any core. One that has nothing to do and is about to stop does it for
//! the rest (`idle`); if they are all busy, the timer of whoever comes
//! first (`tick`). A core in a long system call takes no timer interrupt,
//! and it does not matter, since it is enough that one of them is awake.
//! One core that is stuck among others that are well is therefore not
//! heard. That is a watcher's to notice.
//!
//! It costs a look at a number for each timer interrupt, and a copy of a
//! quarter of a megabyte ten times a second by a core that was idle. The
//! chip has to run all the time, too, which it otherwise does not
//! (`sound.rs`), so there is a switch: `audio song on`.
//!
//! ## Why it is not with the mixer
//!
//! `OUTPUT` is held by whoever is mixing, and that may be the very core that
//! died. What is here takes one lock of its own and never waits for it, and
//! touches a part of the ring the mixer is a second away from.

use crate::hda::Engine;
use crate::lock::Mutex;
use crate::trace::Event;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const RATE: usize = crate::sound::RATE as usize;
/// One chord: 160 ms.
pub const NOTE: usize = RATE * 16 / 100;
/// How many: the hail, how it ended, and six deeds.
const NOTES: usize = 8;
const DEEDS: usize = NOTES - 2;
const SONG: usize = NOTE * NOTES;
/// How far ahead of the playing point it is put.
const GUARD: usize = RATE * 12 / 10;
/// How much of what lies ahead is the mixer's: three periods.
const LIVE: usize = 3 * crate::sound::PERIOD;
const EVERY_MS: u64 = 100;
/// How long the busy leave it to the idle.
const PATIENCE_MS: u64 = 100;

/// The chords, in the order their samples are kept. The first says that
/// this is where the song begins and the next three how it ended; the rest
/// are deeds. `tools/songear.py` has the same list.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub enum Chord {
    Hail = 0,
    Froze,
    Panicked,
    Faulted,
    Rest,
    Files,
    Memory,
    Network,
    Sound,
    Screen,
    Programs,
    Waiting,
    Talk,
    Trouble,
}
const CHORDS: usize = 14;

/// Each chord's notes, in Hz. All of them lie where a laptop's loudspeaker
/// can be heard, and no two chords share more than two.
const NOTES_OF: [[u16; 4]; CHORDS] = [
    [1175, 1760, 2349, 0],   // hail: d a d, high
    [294, 440, 523, 698],    // froze: d minor seventh
    [330, 466, 622, 880],    // panicked: two tritones
    [277, 392, 554, 1109],   // faulted
    [294, 587, 0, 0],        // rest: d alone
    [392, 494, 587, 740],    // files: g major seventh
    [349, 440, 659, 784],    // memory
    [415, 523, 622, 932],    // network
    [370, 554, 659, 988],    // sound
    [466, 698, 880, 1047],   // screen: b flat major seventh
    [523, 659, 988, 1319],   // programs: c major seventh
    [311, 466, 784, 0],      // waiting
    [440, 740, 1109, 1480],  // talk: a with everything above it
    [349, 494, 831, 1175],   // trouble
];

struct Song {
    /// The samples of every chord, one after the other.
    bank: Vec<u32>,
    /// Where in the ring the song now begins.
    from: usize,
}

static SONG_LOCK: Mutex<Song> = Mutex::new(Song { bank: Vec::new(), from: 0 });
static ON: AtomicBool = AtomicBool::new(false);
/// The machine is going down, and what is in the ring is meant.
static LAST: AtomicBool = AtomicBool::new(false);
/// When it is next to be pushed, in cycles. Never, while it is off.
static NEXT: AtomicU64 = AtomicU64::new(u64::MAX);
static PUSHES: AtomicU64 = AtomicU64::new(0);
static SPENT: AtomicU64 = AtomicU64::new(0);
/// The longest there has ever been between two, in cycles.
static LONGEST: AtomicU64 = AtomicU64::new(0);
static PUSHED: AtomicU64 = AtomicU64::new(0);

/// Whether the chip is to go on when nothing plays.
#[inline]
pub fn wanted() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Whether the mixer is to leave the ring as it is.
#[inline]
pub fn over() -> bool {
    LAST.load(Ordering::Relaxed)
}

/// From the timer, on every core.
#[inline(always)]
pub fn tick() {
    let next = NEXT.load(Ordering::Relaxed);
    if next != u64::MAX && crate::time::cycles() > next.saturating_add(crate::time::ms(PATIENCE_MS)) {
        push();
    }
}

/// From a core that has nothing to do, on its way to stopping.
#[inline(always)]
pub fn idle() {
    let next = NEXT.load(Ordering::Relaxed);
    if next != u64::MAX && crate::time::cycles() > next {
        push();
    }
}

/// Makes the chords and lets the song begin. False without a sound chip or
/// the memory.
pub fn begin(loud: i32) -> bool {
    end();
    let Some(mut bank) = crate::heap::filled(CHORDS * NOTE, 0u32) else { return false };
    for c in 0..CHORDS {
        strike(&mut bank[c * NOTE..(c + 1) * NOTE], &NOTES_OF[c], loud, c == Chord::Hail as usize);
    }
    let old = x86_64::instructions::interrupts::without_interrupts(|| {
        let mut s = SONG_LOCK.lock();
        s.from = 0;
        core::mem::replace(&mut s.bank, bank)
    });
    drop(old);
    ON.store(true, Ordering::Release);
    if !crate::sound::keep_going() {
        ON.store(false, Ordering::Release);
        return false;
    }
    PUSHED.store(crate::time::cycles(), Ordering::Relaxed);
    LONGEST.store(0, Ordering::Relaxed);
    NEXT.store(crate::time::cycles(), Ordering::Release);
    true
}

/// Takes the song out of the ring again.
pub fn end() {
    NEXT.store(u64::MAX, Ordering::Release);
    if ON.swap(false, Ordering::AcqRel) {
        crate::sound::rest();
    }
}

/// The ring is about to be zeroed or given away: waits for whoever is
/// writing in it. Called with interrupts off.
pub fn let_go() {
    drop(SONG_LOCK.lock());
}

pub struct State {
    pub on: bool,
    pub pushes: u64,
    pub spent: u64,
    pub longest: u64,
}

pub fn state() -> State {
    State {
        on: wanted(),
        pushes: PUSHES.load(Ordering::Relaxed),
        spent: SPENT.load(Ordering::Relaxed),
        longest: LONGEST.load(Ordering::Relaxed),
    }
}

/// Puts the song GUARD ahead of where the engine is now, and silence where
/// it was.
#[cold]
fn push() {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let Some(mut s) = SONG_LOCK.try_lock() else { return };
        let now = crate::time::cycles();
        // Somebody was here a moment ago; or it has been told to end.
        if now < NEXT.load(Ordering::Acquire) || over() {
            return;
        }
        let Some((engine, ring, frames)) = crate::sound::ring() else { return };
        let playing = at(&engine, frames);
        let old = s.from;
        let new = (playing + GUARD) % frames;
        lay(&s.bank, ring, frames, new, &song(Chord::Froze));
        // From the old beginning to the new one, and never what the mixer
        // has written: nobody may have been here for a while.
        let step = (new + frames - old) % frames;
        let from = if step <= GUARD - LIVE { old } else { (playing + LIVE) % frames };
        zero(ring, frames, from, (new + frames - from) % frames);
        flush();
        s.from = new;
        let since = now.saturating_sub(PUSHED.swap(now, Ordering::Relaxed));
        LONGEST.fetch_max(since, Ordering::Relaxed);
        SPENT.fetch_add(crate::time::cycles().saturating_sub(now), Ordering::Relaxed);
        PUSHES.fetch_add(1, Ordering::Relaxed);
        NEXT.store(now + crate::time::ms(EVERY_MS), Ordering::Release);
    });
}

/// How far ahead of the engine the song begins, by looking for the hail's
/// samples in the ring. None if they are not there.
pub fn ahead_ms() -> Option<u64> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let s = SONG_LOCK.lock();
        let (engine, ring, frames) = crate::sound::ring()?;
        let there = (0..NOTE).step_by(97).all(|i| {
            unsafe { ring.add((s.from + i) % frames).read_volatile() == s.bank[i] }
        });
        there.then(|| ((s.from + frames - at(&engine, frames)) % frames * 1000 / RATE) as u64)
    })
}

/// The kernel is going down and can still say so: the song at once, with
/// how it ended, and nothing else in the ring. With the song off, or nothing
/// running, silence as before. Waits for nobody.
pub fn last(how: Chord) {
    if LAST.swap(true, Ordering::AcqRel) {
        return;
    }
    if !wanted() {
        crate::sound::silence();
        return;
    }
    x86_64::instructions::interrupts::without_interrupts(|| {
        // Whoever has it is copying a quarter of a megabyte, or is dead.
        let mut held = None;
        for _ in 0..200_000 {
            held = SONG_LOCK.try_lock();
            if held.is_some() {
                break;
            }
            core::hint::spin_loop();
        }
        let (Some(s), Some((engine, ring, frames))) = (held, crate::sound::ring()) else { return };
        let begins = (at(&engine, frames) + RATE / 20) % frames;
        lay(&s.bank, ring, frames, begins, &song(how));
        zero(ring, frames, (begins + SONG) % frames, frames - SONG);
        flush();
    });
}

fn at(engine: &Engine, frames: usize) -> usize {
    engine.position() as usize / 4 % frames
}

/// Copies the chords into the ring, one after the other from `from`.
fn lay(bank: &[u32], ring: *mut u32, frames: usize, from: usize, chords: &[Chord; NOTES]) {
    if bank.len() < CHORDS * NOTE {
        return;
    }
    for (n, c) in chords.iter().enumerate() {
        let to = (from + n * NOTE) % frames;
        let first = NOTE.min(frames - to);
        let samples = &bank[*c as usize * NOTE..][..NOTE];
        unsafe {
            core::ptr::copy_nonoverlapping(samples.as_ptr(), ring.add(to), first);
            core::ptr::copy_nonoverlapping(samples.as_ptr().add(first), ring, NOTE - first);
        }
    }
}

fn zero(ring: *mut u32, frames: usize, from: usize, len: usize) {
    let first = len.min(frames - from);
    unsafe {
        core::ptr::write_bytes(ring.add(from), 0, first);
        core::ptr::write_bytes(ring, 0, len - first);
    }
}

fn flush() {
    unsafe { core::arch::asm!("sfence", options(nostack, preserves_flags)) };
}

/// The hail, how it ended, and what it was doing: each kind of deed once,
/// where it was last done, newest first.
fn song(how: Chord) -> [Chord; NOTES] {
    let mut out = [Chord::Rest; NOTES];
    out[0] = Chord::Hail;
    out[1] = how;
    let mut n = 0;
    crate::trace::back(|kind, a| {
        let Some(c) = deed(kind, a) else { return true };
        if !out[2..2 + n].contains(&c) {
            out[2 + n] = c;
            n += 1;
        }
        n < DEEDS
    });
    out
}

/// Which chord an event is, if it is one.
fn deed(kind: Event, a: u64) -> Option<Chord> {
    use crate::syscall as s;
    match kind {
        Event::Deed => [Chord::Files, Chord::Network, Chord::Programs, Chord::Screen, Chord::Memory]
            .get(a as usize).copied(),
        Event::Fault => Some(Chord::Trouble),
        Event::Enter | Event::Leave => Some(Chord::Programs),
        Event::CallIn => match a {
            s::SYS_OPEN | s::SYS_READ | s::SYS_CLOSE | s::SYS_SIZE | s::SYS_SEEK | s::SYS_STAT..=s::SYS_ENTRY
            | s::SYS_TRUNCATE | s::SYS_FILEINFO | s::SYS_FOPEN..=s::SYS_FCTL => Some(Chord::Files),
            s::SYS_ALLOC | s::SYS_MAP | crate::vm::SYS_VM | s::SYS_SECTION => Some(Chord::Memory),
            s::SYS_SOCKET..=s::SYS_NETINFO | s::SYS_SOCKREADY | s::SYS_ADDRESS
            | s::SYS_SENDTO..=s::SYS_ACCEPTINTO => Some(Chord::Network),
            s::SYS_SOUND => Some(Chord::Sound),
            s::SYS_WINDOW | s::SYS_GPU | s::SYS_GLYPH | s::SYS_MOUSE | s::SYS_KEY => Some(Chord::Screen),
            s::SYS_EXIT | s::SYS_SPAWN..=s::SYS_LEAVE | s::SYS_LIBRARY | s::SYS_MODULE | s::SYS_FUNCTIONS
            | crate::start::SYS_CREATE | crate::life::SYS_PROCESS | crate::job::SYS_JOB => Some(Chord::Programs),
            s::SYS_YIELD | s::SYS_REST | crate::signals::SYS_SYNC | crate::wait::SYS_WAIT => Some(Chord::Waiting),
            s::SYS_WRITE | s::SYS_PIPE | s::SYS_WRITE_TO | s::SYS_PIPES | s::SYS_LOG
            | crate::handles::SYS_HANDLE | s::SYS_REGISTRY => Some(Chord::Talk),
            _ => None,
        },
        _ => None,
    }
}

/// One struck chord: each note a sine with a little of its octave, up in
/// 4 ms and then dying away, and nothing left at the end. The hail plays its
/// notes in turn, so that it can be told from every chord.
fn strike(out: &mut [u32], notes: &[u16; 4], loud: i32, in_turn: bool) {
    let sounding = notes.iter().filter(|n| **n != 0).count().max(1);
    // How long one stroke lasts.
    let len = if in_turn { out.len() / sounding } else { out.len() };
    for (i, frame) in out.iter_mut().enumerate() {
        let (stroke, within) = (i / len, i % len);
        // From one down to nothing, cubed: quick at first, then slow.
        let left = (len - within) as i64 * 65_536 / len as i64;
        let fade = left * left >> 16;
        let fade = fade * left >> 16;
        let rise = (within as i64 * 65_536 / (RATE as i64 / 250)).min(65_536);
        let envelope = fade * rise >> 16;
        let mut v = 0i64;
        for (k, hz) in notes.iter().take(sounding).enumerate() {
            if in_turn && stroke != k {
                continue;
            }
            let hz = *hz as u32;
            v += sine(i as u32, hz) as i64 + (sine(i as u32, hz * 2) as i64 * left >> 18);
        }
        if !in_turn {
            v /= sounding as i64;
        }
        let s = (v * envelope >> 16) * loud as i64 / 32_767;
        let s = s.clamp(i16::MIN as i64, i16::MAX as i64) as i16 as u16 as u32;
        *frame = s << 16 | s;
    }
}

/// A sine of `hz` at frame `i`, 32767 at the top. `audio::sine` takes a
/// whole number of frames for a period, and these are not.
fn sine(i: u32, hz: u32) -> i32 {
    // Where in its period, in 1/65536.
    let phase = (i as u64 * hz as u64 * 65_536 / RATE as u64) as u32 & 0xFFFF;
    crate::audio::sine(phase, 65_536, 32_767) as i32
}

//! Where a running program's processor time goes, thread by thread.
//!
//! The card's profile (the Vulkan driver's profile.rs) said HDRPTest's
//! frame is 12 ms of card work in 77 ms: the rest is the processor's, and
//! nothing said whose (2026-12-27). This says it, from outside the
//! program, from kernel memory alone: every thread's glimpse and the
//! system call or interruption its landing stack holds.
//!
//! A sample, every `EVERY_MS` for `SAMPLES` samples, notes for each
//! thread what it is doing - running in ring 3, ready for a core, inside
//! a system call (which), or asleep on a wait (what kind) - and the
//! program address of it: where it runs, or where it made the call. A
//! running thread's address is from its last way into the kernel, a
//! timer tick ago, which is where it is to within a tick. Then the log
//! gets each thread's share of a core over the window and its commonest
//! states and addresses, named by image and offset - for the build
//! machine to name by function.
//!
//! The first version walked each thread's stack, which meant borrowing
//! the program's address space a hundred times a second while the
//! program ran. A program thread unmapping memory waits for every core
//! with that space loaded; HDRPTest froze at the first samples and a core
//! stopped answering (2026-12-27). Nothing here touches the program's
//! memory.

use crate::process::Process;
use crate::thread::{Glimpse, Wait};
use alloc::string::String;
use alloc::vec::Vec;

/// Samples and the time between them.
pub const SAMPLES: u32 = 500;
pub const EVERY_MS: u64 = 10;

/// Addresses are kept to this granularity: a function's hot loop, not
/// each instruction of it.
const GRAIN: u64 = 0x40;

/// States shown for each thread, and threads shown.
const STATES: usize = 8;
const THREADS: usize = 16;

/// What a thread was doing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Running,
    Ready,
    Call(u64),
    Waiting(u8),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    state: State,
    at: u64,
}

struct Thread {
    handle: crate::thread::Handle,
    name: &'static str,
    ran_first: u64,
    ran_last: u64,
    samples: u32,
    keys: Vec<(Key, u32)>,
}

/// The samples so far.
pub struct Profile {
    threads: Vec<Thread>,
    began: u64,
    taken: u32,
}

fn wait_kind(w: Wait) -> u8 {
    match w {
        Wait::PipeData(_) | Wait::PipeRoom(_) | Wait::PipeNews(_) | Wait::Card => 0,
        Wait::Thread(_) => 1,
        Wait::Disk(_) => 2,
        Wait::Gpu => 3,
        Wait::Address(_) => 4,
        Wait::Until(_) => 5,
        Wait::Net(_) => 6,
        Wait::Sound => 7,
        Wait::Object(_) | Wait::Any => 8,
    }
}

fn wait_name(k: u8) -> &'static str {
    match k {
        0 => "a pipe",
        1 => "another thread to finish",
        2 => "the disk",
        3 => "the graphics card",
        4 => "a word to change (a lock, an event, a condition)",
        6 => "the network",
        7 => "the sound chip",
        8 => "something it has a handle to, or several",
        _ => "the clock",
    }
}

impl Profile {
    pub fn new() -> Profile {
        Profile { threads: Vec::new(), began: crate::time::cycles(), taken: 0 }
    }

    pub fn taken(&self) -> u32 {
        self.taken
    }

    /// One sample of every thread of `p`. Called with `p` running.
    pub fn sample(&mut self, p: &Process) {
        for g in &crate::thread::threads_of(p) {
            self.note(g);
        }
        self.taken += 1;
    }

    fn note(&mut self, g: &Glimpse) {
        let (state, frame) = match crate::syscall::entered(g.landing_top) {
            Some(crate::syscall::Entered::Call { number, frame, .. }) => {
                let s = match (g.waiting, g.asleep) {
                    (Some(w), true) => State::Waiting(wait_kind(w)),
                    _ if !g.on_core && g.waiting.is_none() => State::Ready,
                    _ => State::Call(number),
                };
                (s, Some(frame))
            }
            Some(crate::syscall::Entered::Interrupted { frame }) => {
                (if g.on_core { State::Running } else { State::Ready }, Some(frame))
            }
            None => (State::Ready, None),
        };
        let at = frame.map(|f| f.rip & !(GRAIN - 1)).unwrap_or(0);
        let key = Key { state, at };
        let t = match self.threads.iter_mut().position(|t| t.handle == g.handle) {
            Some(i) => &mut self.threads[i],
            None => {
                self.threads.push(Thread {
                    handle: g.handle, name: g.name, ran_first: g.ran_cycles, ran_last: g.ran_cycles,
                    samples: 0, keys: Vec::new(),
                });
                self.threads.last_mut().unwrap()
            }
        };
        t.ran_last = g.ran_cycles;
        t.samples += 1;
        match t.keys.iter_mut().find(|e| e.0 == key) {
            Some(e) => e.1 += 1,
            None => t.keys.push((key, 1)),
        }
    }

    /// The report, to the log. Called with `p` running.
    pub fn report(&mut self, p: &Process) {
        let window = crate::time::cycles().saturating_sub(self.began);
        let hz_ms = (crate::time::hz() / 1000).max(1);
        crate::log_println!("  processor profile of {}: {} samples over {} ms, {} thread(s)",
                            p.name(), self.taken, window / hz_ms, self.threads.len());
        self.threads.sort_unstable_by(|a, b| (b.ran_last - b.ran_first).cmp(&(a.ran_last - a.ran_first)));
        {
            {
                for t in self.threads.iter_mut().take(THREADS) {
                    let ran = t.ran_last - t.ran_first;
                    crate::log_println!("  thread {} \"{}\": {} ms on a core ({}%), {} samples",
                                        t.handle, t.name, ran / hz_ms, ran * 100 / window.max(1), t.samples);
                    t.keys.sort_unstable_by(|a, b| b.1.cmp(&a.1));
                    for &(key, n) in t.keys.iter().take(STATES) {
                        let what = match key.state {
                            State::Running => String::from("running"),
                            State::Ready => String::from("ready, no core"),
                            State::Call(c) => alloc::format!("in call {} ({})", c, crate::syscall::call_name(c)),
                            State::Waiting(k) => alloc::format!("waiting for {}", wait_name(k)),
                        };
                        let place = if key.at == 0 { String::from("-") } else { p.place(key.at) };
                        crate::log_println!("    {:>3}%  {}  at {}", n * 100 / t.samples.max(1), what, place);
                    }
                }
            }
        }
    }
}

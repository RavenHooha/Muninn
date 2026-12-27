//! Where a running program's processor time goes, thread by thread.
//!
//! The card's profile (the Vulkan driver's profile.rs) said HDRPTest's
//! frame is 12 ms of card work in 77 ms: the rest is the processor's, and
//! nothing said whose (2026-12-27). This says it, from outside the
//! program, the way `hang` says where a stuck one is - and with the same
//! parts: every thread's glimpse, the system call or interruption its
//! landing stack holds, and a walk of its stack named against each
//! image's own unwind tables.
//!
//! A sample, every `EVERY_MS` for `SAMPLES` samples, notes for each
//! thread what it is doing - running in ring 3, ready for a core, inside
//! a system call (which), or asleep on a wait (what kind) - and the
//! first `DEPTH` functions of its stack: where it runs, or who asked for
//! the call or the wait. A running thread's frame is from its last way
//! into the kernel, a timer tick ago, which is where it is to within a
//! tick. Then the log gets each thread's share of a core over the
//! window and its commonest states with their stacks.

use crate::process::Process;
use crate::thread::{Glimpse, Wait};
use alloc::string::String;
use alloc::vec::Vec;

/// Samples and the time between them.
pub const SAMPLES: u32 = 500;
pub const EVERY_MS: u64 = 10;

/// Functions of each stack kept.
const DEPTH: usize = 4;

/// States shown for each thread, and threads shown.
const STATES: usize = 6;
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
    stack: [u64; DEPTH],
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
        Wait::PipeData(_) | Wait::PipeRoom(_) => 0,
        Wait::Thread(_) => 1,
        Wait::Disk(_) => 2,
        Wait::Gpu => 3,
        Wait::Address(_) => 4,
        Wait::Until(_) => 5,
    }
}

fn wait_name(k: u8) -> &'static str {
    match k {
        0 => "a pipe",
        1 => "another thread to finish",
        2 => "the disk",
        3 => "the graphics card",
        4 => "a word to change (a lock, an event, a condition)",
        _ => "the clock",
    }
}

/// The function holding `at` - its first byte, by its image's unwind
/// table - or the address itself where no table says.
fn function_of(p: &Process, at: u64) -> u64 {
    if let Some((image, table, base)) = p.image_for(at) {
        let rva = at.wrapping_sub(base) as u32;
        if let Some(f) = crate::unwind::function_for(image, table, rva) {
            return base + f.begin as u64;
        }
    }
    at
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
        let glimpses = crate::thread::threads_of(p);
        let me = p as *const Process as *mut Process;
        unsafe {
            crate::user::borrow_space(me, || {
                for g in &glimpses {
                    self.note(p, g);
                }
            });
        }
        self.taken += 1;
    }

    fn note(&mut self, p: &Process, g: &Glimpse) {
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
        let mut stack = [0u64; DEPTH];
        if let Some(frame) = frame {
            crate::unwind::walk_images(
                |at| p.image_for(at),
                |at| (crate::user::PE_SHIM..crate::user::HEAP).contains(&at),
                frame,
                DEPTH - 1,
                |n, f, _| {
                    if n < DEPTH {
                        // Past the first frame an address is a return
                        // address, named by the call before it.
                        let at = if n == 0 { f.rip } else { f.rip.wrapping_sub(1) };
                        stack[n] = function_of(p, at);
                    }
                },
            );
        }
        let key = Key { state, stack };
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
        let me = p as *const Process as *mut Process;
        let threads = &mut self.threads;
        unsafe {
            crate::user::borrow_space(me, || {
                for t in threads.iter_mut().take(THREADS) {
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
                        crate::log_println!("    {:>3}%  {}", n * 100 / t.samples.max(1), what);
                        for &f in key.stack.iter().take_while(|f| **f != 0) {
                            crate::log_println!("            {}", p.place(f));
                        }
                    }
                }
            });
        }
    }
}

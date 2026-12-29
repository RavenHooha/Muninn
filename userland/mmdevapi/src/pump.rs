//! The thread that sets programs' events.
//!
//! An event is memory of the program's own here (kernel32), so the kernel
//! cannot set one when it has mixed a period. This thread can: it waits in
//! the kernel for the period and then sets the event of every stream that
//! runs. There is one for the program however many streams it has, urgent
//! as the threads it wakes are, and asleep for good while none runs.

use alloc::vec::Vec;
use core::ffi::c_void;

use crate::sound;
use crate::sync::{self, Bell, INFINITE, Lock};

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetEvent(event: Handle) -> i32;
}

struct Pump {
    started: bool,
    /// The event of each running stream that has one, by whose it is.
    events: Vec<(usize, usize)>,
}

static PUMP: Lock<Pump> = Lock::new(Pump { started: false, events: Vec::new() });
static BELL: Bell = Bell::new();

/// Has `event` set at every period from the next one on. Before the stream
/// is started, so that its first is not missed. False when there is no
/// thread to be had.
pub fn add(whose: usize, event: Handle) -> bool {
    let ready = PUMP.with(|p| {
        if !p.started {
            p.started = sync::begin(run, core::ptr::null_mut());
        }
        if p.started {
            p.events.push((whose, event as usize));
        }
        p.started
    });
    BELL.ring();
    ready
}

/// After this the event is not set any more, and may be closed.
pub fn remove(whose: usize) {
    PUMP.with(|p| p.events.retain(|e| e.0 != whose));
}

extern "system" fn run(_: *mut c_void) -> u32 {
    sound::urgent(true);
    // Not a count there ever is, so that the first answer comes at once.
    let mut seen = u64::MAX;
    loop {
        let bell = BELL.read();
        if PUMP.with(|p| p.events.is_empty()) {
            BELL.wait(bell, INFINITE);
            seen = sound::wait(u64::MAX);
            // One may have been started between the two, and its first
            // period is then in the count already.
            set_all();
            continue;
        }
        let count = sound::wait(seen);
        if count != seen {
            seen = count;
            set_all();
        }
    }
}

fn set_all() {
    // Inside the lock: setting one takes no time, and none is closed
    // meanwhile.
    PUMP.with(|p| {
        for (_, event) in &p.events {
            unsafe { SetEvent(*event as Handle) };
        }
    });
}

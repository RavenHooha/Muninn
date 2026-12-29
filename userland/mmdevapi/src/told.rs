//! The thread that tells programs what happened to their sessions and to
//! the endpoint's volume.
//!
//! Windows tells them from a thread of its own, after the call that caused
//! it has returned, and programs count on it: one that is told while it is
//! still inside `SetMasterVolume` takes its own lock twice. So everything
//! goes through a list here.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering::*};

use crate::object::Lock;
use crate::pump::{self, Bell};

type Job = Box<dyn FnOnce()>;

struct Told {
    started: bool,
    jobs: Vec<Job>,
}

static TOLD: Lock<Told> = Lock::new(Told { started: false, jobs: Vec::new() });
static BELL: Bell = Bell::new();
/// Whether somebody wants to hear of what other programs do to the volume,
/// for which there is nothing to wait on.
static WATCH: AtomicBool = AtomicBool::new(false);
/// How often that is looked at.
const LOOK_MS: u32 = 200;

/// Runs `job` on that thread, after everything given to it before.
pub fn later(job: impl FnOnce() + 'static) {
    let job: Job = Box::new(job);
    TOLD.with(|t| {
        if !t.started {
            t.started = pump::begin(run);
        }
        t.jobs.push(job);
    });
    BELL.ring();
}

pub fn watch_volume(on: bool) {
    if WATCH.swap(on, AcqRel) != on {
        later(|| {});
    }
}

extern "system" fn run(_: *mut c_void) -> u32 {
    const INFINITE: u32 = u32::MAX;
    loop {
        let bell = BELL.read();
        let jobs = TOLD.with(|t| core::mem::take(&mut t.jobs));
        let nothing = jobs.is_empty();
        for job in jobs {
            job();
        }
        let watching = WATCH.load(Acquire);
        if watching {
            crate::endpoint::look();
        }
        if nothing {
            BELL.wait(bell, if watching { LOOK_MS } else { INFINITE });
        }
    }
}

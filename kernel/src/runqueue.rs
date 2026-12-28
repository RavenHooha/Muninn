//! Per-core run queues, and stealing between them.
//!
//! The free-pool half of the design. Leased cores are governed
//! explicitly; everything else is governed by nobody. There is no
//! balancer, no central list, and no decision taken anywhere about where
//! work should go — an idle core takes work from a busy neighbour and
//! that is the entire algorithm.
//!
//! Cooperative by construction, which is the point. A core only steals
//! when it has nothing of its own, and only from someone who has more
//! than one item. Nothing is ever taken from a core that is using it.
//!
//! A double-ended queue so the two halves do not meet. The owner pushes
//! and pops its own **back**; a thief takes from the **front**. On a
//! queue of any depth they touch different cache lines and never contend
//! at all, which is the difference between stealing being free and
//! stealing being the reason you are slow.

use alloc::collections::VecDeque;
use core::sync::atomic::Ordering;
use crate::lock::Mutex;

use crate::percpu::MAX_CPUS;

/// What a core is asked to do.
///
/// A function and an argument, which is the smallest thing that is
/// actually *work* rather than a token standing in for it. Phase 4 makes
/// these real tasks with their own address spaces; until then this is
/// enough to prove that a queue drains and who drained it.
#[derive(Clone, Copy)]
pub struct Work {
    pub run: fn(u64),
    pub arg: u64,
}

#[repr(align(64))]
struct Queue(Mutex<VecDeque<Work>>);

/// One queue per core, each on its own cache line. Sharing a line here
/// would mean a core pushing to its own queue invalidates a neighbour's,
/// which is contention invented out of nothing but layout.
static QUEUES: [Queue; MAX_CPUS] = [const { Queue(Mutex::new(VecDeque::new())) }; MAX_CPUS];

/// How much work exists anywhere, as one counter.
///
/// Needed on the hot path to answer "is this core idle because there is
/// nothing to do, or idle because stealing failed?" — and those are
/// completely different, one being correct and the other a bug. Summing
/// the queues would mean taking sixteen locks to ask, which is the
/// contention this design exists to avoid. One relaxed load instead.
static OUTSTANDING: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

#[inline]
pub fn outstanding() -> u64 {
    OUTSTANDING.load(Ordering::Relaxed)
}

/// The owner's end.
/// Any core may take it, so whoever has pushed what there is to push says
/// so to the ones that have stopped: `idle::kick_all`, once.
pub fn push(cpu: u32, w: Work) {
    OUTSTANDING.fetch_add(1, Ordering::Relaxed);
    QUEUES[cpu as usize].0.lock().push_back(w);
}

pub fn pop(cpu: u32) -> Option<Work> {
    QUEUES[cpu as usize].0.lock().pop_back()
}

pub fn len(cpu: u32) -> usize {
    QUEUES[cpu as usize].0.lock().len()
}

/// Takes one item from the far end of another core's queue.
///
/// Refuses to take the last item. A core down to one task is not a core
/// with work to spare, and taking it means the victim immediately goes
/// looking for work itself — two cores doing nothing but passing a
/// single task back and forth.
fn steal_from(victim: u32) -> Option<Work> {
    let mut q = QUEUES[victim as usize].0.lock();
    if q.len() < 2 {
        return None;
    }
    q.pop_front()
}

/// Something to do, from this core or from a neighbour.
///
/// The scan starts at the next core along rather than always at zero, so
/// that sixteen idle cores do not all descend on cpu 0 together. Nothing
/// coordinates this; the offset is enough.
pub fn take(cpu: u32, cores: u32) -> Option<Work> {
    if let Some(w) = pop(cpu) {
        OUTSTANDING.fetch_sub(1, Ordering::Relaxed);
        return Some(w);
    }
    // Nothing in the free pool runs while something holds silence. This
    // is the expensive lever and the honest one: cores idle on purpose,
    // and the memory bus belongs to whoever asked for it.
    if crate::lease::quiet_held() && crate::lease::is_free(cpu) {
        return None;
    }
    if !crate::lease::is_free(cpu) {
        // A leased core does not go hunting. Its holder decides what it
        // runs, and wandering off to help the free pool is exactly the
        // interference a lease exists to prevent.
        return None;
    }

    for i in 1..cores {
        let victim = (cpu + i) % cores;
        // Never steal from a leased core. Its queue is not ours to touch.
        if !crate::lease::is_free(victim) {
            continue;
        }
        if let Some(w) = steal_from(victim) {
            if let Some(me) = crate::percpu::get(cpu as usize) {
                me.stolen_by.fetch_add(1, Ordering::Relaxed);
            }
            if let Some(them) = crate::percpu::get(victim as usize) {
                them.stolen_from.fetch_add(1, Ordering::Relaxed);
            }
            OUTSTANDING.fetch_sub(1, Ordering::Relaxed);
            return Some(w);
        }
    }
    None
}

/// The loop every core runs when it is not doing anything else.
///
/// There is nothing in here that decides where work *should* go. A core
/// takes what it has, and when it has nothing it looks at a neighbour.
/// Sixteen cores running this distribute a queue between them because of
/// what each one does alone, not because anything arranged it.
pub fn run_loop(cpu: u32, cores: u32, stop: &core::sync::atomic::AtomicBool) {
    use core::sync::atomic::Ordering;
    let mut idle: u32 = 0;
    while !stop.load(Ordering::Relaxed) {
        match take(cpu, cores) {
            Some(w) => {
                idle = 0;
                (w.run)(w.arg);
                if let Some(me) = crate::percpu::get(cpu as usize) {
                    me.ran.fetch_add(1, Ordering::Relaxed);
                }
            }
            None => {
                // Idle while work exists somewhere is the number that
                // says whether stealing is doing its job. Items per core
                // cannot: a core that ran few because it arrived late
                // and a core that ran few because it could not find work
                // look identical in that column.
                let hungry = outstanding() > 0;
                if !hungry {
                    idle = 0;
                    crate::thread::idle_once(|| outstanding() > 0 || stop.load(Ordering::Relaxed));
                    continue;
                }
                let t0 = crate::time::cycles();

                // Back off rather than hammering neighbours' locks. A
                // core with nothing to do that spends its time taking
                // other cores' locks is worse than a core that sleeps.
                idle = idle.saturating_add(1);
                for _ in 0..idle.min(1000) {
                    core::hint::spin_loop();
                }

                if hungry {
                    if let Some(me) = crate::percpu::get(cpu as usize) {
                        me.starved.fetch_add(crate::time::cycles() - t0, Ordering::Relaxed);
                    }
                }
            }
        }
    }
}

pub fn total() -> usize {
    (0..MAX_CPUS).map(|i| QUEUES[i].0.lock().len()).sum()
}

pub fn clear() {
    for q in QUEUES.iter() {
        q.0.lock().clear();
    }
    OUTSTANDING.store(0, Ordering::Relaxed);
}

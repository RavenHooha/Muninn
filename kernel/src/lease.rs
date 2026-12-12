//! Leases.
//!
//! The inversion the design rests on: resources are **granted**, not
//! multiplexed. Nothing holds a core it was not given, and "give this
//! thing the machine" is an unusually large instance of the only
//! mechanism there is — not a mode bolted on the side that every
//! subsystem has to remember to honour.
//!
//! There is no boss. The ledger is a shared table that whichever core is
//! performing a grant writes to under a lock, and grants happen seconds
//! apart. Everything asked constantly — may this thread run here, does
//! this interrupt belong to me — reads a value in the asking core's own
//! cache line and takes no lock at all.
//!
//! Deliberately thin. The plan is to commit to the *interface* now, while
//! the kernel is small enough that routing everything through it is free,
//! and leave the policy until there is a workload that can prove it
//! wrong. So `cores()` works and `watts()` returns None.

use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;

pub type LeaseId = u64;
/// Cores nobody has leased. The default owner of everything.
pub const FREE_POOL: LeaseId = 0;

/// A set of cores, as a bitmask of cpu indices.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct CoreSet(pub u64);

impl CoreSet {
    pub const fn empty() -> Self {
        Self(0)
    }
    pub const fn of(cpu: u32) -> Self {
        Self(1 << cpu)
    }
    pub fn with(self, cpu: u32) -> Self {
        Self(self.0 | 1 << cpu)
    }
    pub fn has(self, cpu: u32) -> bool {
        self.0 & (1 << cpu) != 0
    }
    pub fn count(self) -> u32 {
        self.0.count_ones()
    }
    pub fn iter(self) -> impl Iterator<Item = u32> {
        (0..64u32).filter(move |i| self.has(*i))
    }
    pub fn overlaps(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}

/// What a lease grants. Every field beyond `cores` is here so that the
/// callers exist before the implementations do — adding a dimension later
/// then touches one file instead of every subsystem that forgot to ask.
#[derive(Clone, Copy)]
pub struct Lease {
    pub id: LeaseId,
    pub name: &'static str,
    cores: CoreSet,
}

impl Lease {
    pub fn cores(&self) -> CoreSet {
        self.cores
    }

    /// The question the scheduler asks constantly.
    #[inline(always)]
    pub fn may_run(&self, cpu: u32) -> bool {
        self.cores.has(cpu)
    }

    /// Watts. There is no power governor yet.
    pub fn watts(&self) -> Option<u32> {
        None
    }

    /// L3 ways, through CAT. There is no CAT driver yet.
    pub fn cache_ways(&self) -> Option<u8> {
        None
    }

    /// Memory bandwidth share, through MBA. Not yet.
    pub fn bandwidth(&self) -> Option<u8> {
        None
    }

    /// A period and a budget, for latency-bound work. Not yet — and note
    /// that most of what will run here cannot declare one, so this will
    /// have to be inferred rather than asked for.
    pub fn deadline(&self) -> Option<(u64, u64)> {
        None
    }
}

#[derive(Default)]
struct Ledger {
    next_id: LeaseId,
    held: [Option<Lease>; 32],
}

static LEDGER: Mutex<Ledger> = Mutex::new(Ledger { next_id: 1, held: [None; 32] });

/// Which lease owns each core. Published by a grant, read without a lock
/// by everything on the fast path.
static OWNER: [AtomicU64; crate::percpu::MAX_CPUS] =
    [const { AtomicU64::new(FREE_POOL) }; crate::percpu::MAX_CPUS];

#[derive(Debug, PartialEq)]
pub enum GrantError {
    AlreadyLeased,
    NoRoom,
}

/// Takes cores out of the free pool and gives them to a new lease.
///
/// Granted from outside the process entirely. Nothing about this asks the
/// holder's permission or requires it to cooperate, because most of what
/// will eventually run here is a Windows binary compiled years ago that
/// has never heard of Heka.
pub fn grant(name: &'static str, cores: CoreSet) -> Result<Lease, GrantError> {
    let mut l = LEDGER.lock();

    for held in l.held.iter().flatten() {
        if held.cores().overlaps(cores) {
            return Err(GrantError::AlreadyLeased);
        }
    }
    let Some(slot) = l.held.iter().position(|h| h.is_none()) else {
        return Err(GrantError::NoRoom);
    };

    let lease = Lease { id: l.next_id, name, cores };
    l.next_id += 1;
    l.held[slot] = Some(lease);

    // Publish last. A core must never see itself owned by a lease the
    // ledger does not yet know about.
    for cpu in cores.iter() {
        OWNER[cpu as usize].store(lease.id, Ordering::Release);
    }
    Ok(lease)
}

/// Hands the cores back.
///
/// Revocation is where a real implementation earns its keep: a core
/// cannot be taken from under a running thread, so the published change
/// has to be acknowledged at each core's next safe point before the new
/// holder is told it owns anything. With nothing scheduled yet there is
/// nothing to acknowledge, so this is the easy half — and the hard half
/// is noted rather than pretended away.
pub fn revoke(id: LeaseId) {
    let mut l = LEDGER.lock();
    if let Some(slot) = l.held.iter().position(|h| h.map(|x| x.id) == Some(id)) {
        if let Some(lease) = l.held[slot].take() {
            for cpu in lease.cores().iter() {
                OWNER[cpu as usize].store(FREE_POOL, Ordering::Release);
            }
        }
    }
}

/// Who owns this core. One relaxed load of a line this core already has.
#[inline(always)]
pub fn owner(cpu: u32) -> LeaseId {
    OWNER[cpu as usize].load(Ordering::Acquire)
}

/// Whether this core is in the free pool, where there is no arbiter and
/// work is taken rather than assigned.
#[inline(always)]
pub fn is_free(cpu: u32) -> bool {
    owner(cpu) == FREE_POOL
}

pub fn held() -> impl Iterator<Item = Lease> {
    let l = LEDGER.lock();
    let snapshot: alloc::vec::Vec<Lease> = l.held.iter().flatten().copied().collect();
    snapshot.into_iter()
}

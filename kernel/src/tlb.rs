//! The translation cache, and how to stop throwing it away.
//!
//! Every time this kernel switched address spaces it wrote CR3, and on
//! x86 a write to CR3 empties the entire translation lookaside buffer.
//! That buffer is what makes virtual memory affordable: without it every
//! memory access would walk four levels of page table, which is four
//! more memory accesses. Emptying it means the next few thousand
//! accesses by *whatever runs next* each pay for a walk, and so does
//! everything the previous program had warmed up, when it comes back.
//!
//! Process context identifiers fix this. The processor tags each cached
//! translation with a twelve-bit number, and a switch that carries a
//! different number simply stops matching the old entries instead of
//! deleting them. Two programs taking turns keep their translations
//! across the switch. The plan has listed this since phase 2 as a
//! decision that cannot be walked back, because retrofitting it means
//! touching every path that changes a mapping - which is what this did.
//!
//! The part that makes it more than a flag: once entries survive a
//! switch, invalidating one is no longer a local matter. Before, a stale
//! entry could only exist on the core that made it, and the next CR3
//! write removed it. Now an entry for a mapping that has been taken away
//! can be sitting in another core's buffer, tagged, waiting - and that
//! core will happily use it to read memory that has been freed and
//! handed to someone else. So changing a mapping means telling every
//! other core to drop what it has cached, and waiting until they
//! confirm, before the page can be reused. That is a shootdown, it is
//! done with an interrupt, and it is most of this file.
//!
//! Two things are refused rather than worked around. If the processor
//! does not have INVPCID, this stays off: without it the only way to
//! invalidate across tags is to empty everything, which gives back the
//! cost the whole thing was for. And if a shootdown is not acknowledged
//! in a reasonable time this says so loudly, because the alternative -
//! carrying on - is a core reading freed memory.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use x86_64::instructions::tlb::{flush_pcid, InvPcidCommand, Pcid};
use x86_64::registers::control::{Cr3, Cr3Flags, Cr4, Cr4Flags};
use x86_64::structures::paging::PhysFrame;
use x86_64::VirtAddr;

/// The tag the kernel's own tables carry. One rather than zero so that
/// zero can mean "no tag of its own".
pub const KERNEL: u16 = 1;

/// Tags handed out to address spaces. Twelve bits would allow 4096; this
/// is deliberately smaller, because a page taken out of a kernel mapping
/// has to be invalidated once per tag in use and a short list keeps that
/// loop short. Nothing here runs anywhere near sixty-three processes at
/// once, and the case where it did is handled rather than assumed away.
const FIRST: u16 = 2;
const LAST: u16 = 63;

static AVAILABLE: AtomicBool = AtomicBool::new(false);
/// Which tags are handed out. Bit n is tag n.
static TAKEN: AtomicU64 = AtomicU64::new(0);

/// Why it is off, when it is off.
static REASON: spin::Mutex<Option<&'static str>> = spin::Mutex::new(None);

/// The raw words the answer is read out of, for when the answer is
/// surprising. A capability that is absent and a capability that is
/// being read out of the wrong bit look identical from the outside.
pub fn evidence() -> (u32, u32, u32) {
    use core::arch::x86_64::__cpuid_count;
    let leaves = unsafe { __cpuid_count(0, 0) }.eax;
    let one = unsafe { __cpuid_count(1, 0) }.ecx;
    let seven = if leaves >= 7 {
        unsafe { __cpuid_count(7, 0) }.ebx
    } else {
        0
    };
    (leaves, one, seven)
}

/// What the processor says it can do.
pub fn examine() -> (bool, bool) {
    use core::arch::x86_64::__cpuid_count;
    let one = unsafe { __cpuid_count(1, 0) };
    let pcid = one.ecx & (1 << 17) != 0;
    let leaves = unsafe { __cpuid_count(0, 0) }.eax;
    let invpcid = if leaves >= 7 {
        unsafe { __cpuid_count(7, 0) }.ebx & (1 << 10) != 0
    } else {
        false
    };
    (pcid, invpcid)
}

/// Switches it on for this core.
///
/// Must happen while the tag in CR3 is zero, which the processor
/// enforces - setting the bit with a tag already loaded is a general
/// protection fault. Every core comes up on the kernel's tables with a
/// zero tag, so the only correct moment is before the kernel's own tag
/// is first loaded, and that is why this is called from the early part
/// of boot and again from each core as it starts.
pub fn enable_on_this_core() -> bool {
    let (pcid, invpcid) = examine();
    if !pcid {
        *REASON.lock() = Some("the processor has no process context identifiers");
        return false;
    }
    if !invpcid {
        // Without INVPCID the only instruction that reaches another
        // tag's entries is a CR3 write, which empties the one it loads -
        // so keeping entries across a switch would mean no way to
        // invalidate them precisely, and emptying everything on every
        // change costs more than the tags save.
        *REASON.lock() = Some("the processor has no INVPCID, so tagged entries could not be invalidated precisely");
        return false;
    }

    // The tag in CR3 has to be zero for this to be allowed.
    let (frame, tag) = Cr3::read_pcid();
    if tag != Pcid::new(0).unwrap() {
        unsafe { Cr3::write(frame, Cr3Flags::empty()) };
    }
    unsafe { Cr4::write(Cr4::read() | Cr4Flags::PCID) };

    // Nothing is cached under any tag yet on this core, but a core
    // coming back from somewhere unexpected might think otherwise.
    unsafe { flush_pcid(InvPcidCommand::All) };

    // Whatever is loaded at this moment is the kernel's own tables -
    // true on the boot processor, which has not switched to anything
    // else yet, and true on every other core, which arrives on them.
    // Giving them the kernel's tag here means every core agrees about
    // which tag the kernel's translations are cached under, which is
    // what lets one core invalidate for another.
    if let Ok(kernel) = Pcid::new(KERNEL) {
        unsafe { Cr3::write_pcid(frame, kernel) };
    }

    AVAILABLE.store(true, Ordering::SeqCst);
    true
}

pub fn active() -> bool {
    AVAILABLE.load(Ordering::Relaxed)
}

pub fn why_not() -> Option<&'static str> {
    *REASON.lock()
}

/// Takes a tag for a new address space. Zero means there was none left,
/// and a space with tag zero is switched to the old way - a CR3 write
/// that empties what it loads - which is correct and merely slower.
pub fn claim() -> u16 {
    if !active() {
        return 0;
    }
    loop {
        let taken = TAKEN.load(Ordering::Relaxed);
        let mut found = 0u16;
        for candidate in FIRST..=LAST {
            if taken & (1 << candidate) == 0 {
                found = candidate;
                break;
            }
        }
        if found == 0 {
            return 0;
        }
        let next = taken | (1 << found);
        if TAKEN
            .compare_exchange(taken, next, Ordering::SeqCst, Ordering::Relaxed)
            .is_ok()
        {
            // A tag that was used before may still have entries cached
            // under it on some core. Those entries describe an address
            // space that no longer exists, so they go before anything
            // runs under this tag again.
            abandon(found);
            return found;
        }
    }
}

/// Gives a tag back, after making sure nothing cached under it survives.
pub fn release(tag: u16) {
    if tag < FIRST || tag > LAST {
        return;
    }
    abandon(tag);
    TAKEN.fetch_and(!(1 << tag), Ordering::SeqCst);
}

/// Every tag currently in use, including the kernel's.
fn in_use() -> impl Iterator<Item = u16> {
    let taken = TAKEN.load(Ordering::Relaxed);
    core::iter::once(KERNEL).chain((FIRST..=LAST).filter(move |n| taken & (1 << n) != 0))
}

/// What an address space is, as far as the processor is concerned.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Loaded {
    pub frame: PhysFrame,
    pub tag: u16,
}

/// Loads an address space.
///
/// This is the whole point. With a tag, the switch keeps what is already
/// cached for both the one being left and the one being entered. Without
/// one - either because the processor has no tags or because they ran
/// out - it is the old write, which empties the buffer.
///
/// # Safety
/// Whatever is executing has to be mapped in the space being loaded.
pub unsafe fn load(loaded: Loaded) {
    // Writing CR3 when it already holds this exact value would empty the
    // buffer for nothing, which is what happened on every switch between
    // two threads of one process.
    let (current, current_tag) = Cr3::read_pcid();
    if current == loaded.frame && current_tag.value() == loaded.tag {
        return;
    }
    if active() && loaded.tag != 0 {
        let Ok(tag) = Pcid::new(loaded.tag) else {
            unsafe { Cr3::write(loaded.frame, Cr3Flags::empty()) };
            return;
        };
        unsafe { Cr3::write_pcid_no_flush(loaded.frame, tag) };
    } else {
        unsafe { Cr3::write(loaded.frame, Cr3Flags::empty()) };
    }
}

// ---- invalidation ----------------------------------------------------

/// What one core is being asked to drop.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ask {
    /// One page, in every tag. A kernel mapping changed, and the kernel
    /// is mapped in every address space.
    Page(u64),
    /// Everything cached under one tag. An address space has gone.
    Space(u16),
    /// Everything, under every tag.
    Everything,
}

/// The request the other cores read. Plain atomics rather than a lock,
/// because the handler runs from an interrupt on a core that may already
/// hold any lock in the kernel - taking one here would be a deadlock
/// with no way to see it coming.
static WHAT: AtomicU64 = AtomicU64::new(0);
static DETAIL: AtomicU64 = AtomicU64::new(0);
static TAGS: AtomicU64 = AtomicU64::new(0);
static ACKNOWLEDGED: AtomicU32 = AtomicU32::new(0);
/// Serialises senders. The receivers never take it.
static SENDING: spin::Mutex<()> = spin::Mutex::new(());
/// How many shootdowns have been asked for and how many went unanswered,
/// for reporting.
static SENT: AtomicU64 = AtomicU64::new(0);
static UNANSWERED: AtomicU64 = AtomicU64::new(0);

const NOTHING: u64 = 0;
const PAGE: u64 = 1;
const SPACE: u64 = 2;
const EVERYTHING: u64 = 3;

/// Does the work on this core.
fn here(ask: Ask, tags: u64) {
    if !active() {
        // No tags, so there is nothing to be precise about.
        match ask {
            Ask::Page(address) => {
                x86_64::instructions::tlb::flush(VirtAddr::new(address));
            }
            _ => x86_64::instructions::tlb::flush_all(),
        }
        return;
    }
    match ask {
        Ask::Page(address) => {
            // Once per tag. The kernel's mappings are copied into every
            // address space's top-level table and are not marked global,
            // so the processor caches a separate entry for each tag -
            // and invalidating only the current one leaves the rest.
            // This was the subtle part: before tags, one `invlpg` was
            // the whole job.
            let address = VirtAddr::new(address);
            let mut drop_for = |tag: u16| {
                if let Ok(pcid) = Pcid::new(tag) {
                    unsafe { flush_pcid(InvPcidCommand::Address(address, pcid)) };
                }
            };
            // Zero, which a space gets when the tags ran out, and the
            // kernel's own, then every tag handed to a live space.
            drop_for(0);
            drop_for(KERNEL);
            for tag in FIRST..=LAST {
                if tags & (1 << tag) != 0 {
                    drop_for(tag);
                }
            }
        }
        Ask::Space(tag) => {
            if let Ok(pcid) = Pcid::new(tag) {
                unsafe { flush_pcid(InvPcidCommand::Single(pcid)) };
            }
        }
        Ask::Everything => unsafe { flush_pcid(InvPcidCommand::All) },
    }
}

/// Everything this core has cached, under every tag - this core alone,
/// for a core setting itself up before anyone could ask it anything.
pub fn everything_here() {
    here(Ask::Everything, 0);
}

/// Tells every other core, and waits for them.
fn everywhere(ask: Ask) {
    let tags = {
        let mut bits = 0u64;
        for tag in in_use() {
            bits |= 1 << tag;
        }
        bits
    };

    // Whether there is anybody to tell. Deliberately not "who has
    // tagging switched on": a core that cannot be told is a hole whether
    // or not the processor tags anything, because the flush this kernel
    // used before any of this - a CR3 reload - only ever affected the
    // core that ran it. Tagging widens the hole; it did not make it.
    if !crate::smp::others_are_running() {
        here(ask, tags);
        return;
    }

    let _held = SENDING.lock();
    let (what, detail) = match ask {
        Ask::Page(address) => (PAGE, address),
        Ask::Space(tag) => (SPACE, tag as u64),
        Ask::Everything => (EVERYTHING, 0),
    };
    ACKNOWLEDGED.store(0, Ordering::SeqCst);
    DETAIL.store(detail, Ordering::SeqCst);
    TAGS.store(tags, Ordering::SeqCst);
    // Written last: it is what makes the request visible.
    WHAT.store(what, Ordering::SeqCst);
    SENT.fetch_add(1, Ordering::Relaxed);

    // How many were actually sent to, which is how many to wait for.
    // Asking one number and waiting on another is how this failed the
    // first time.
    let others = crate::smp::poke_others(crate::interrupts::SHOOTDOWN_VECTOR);

    // This core's own buffer, while they work on theirs.
    here(ask, tags);
    if others == 0 {
        WHAT.store(NOTHING, Ordering::SeqCst);
        return;
    }

    // Then wait. A core with interrupts off does not answer until it
    // turns them back on, which is why this waits rather than gives up:
    // carrying on would mean freeing a page another core can still
    // reach. The bound exists so that a core that has stopped answering
    // altogether says so instead of hanging the machine silently.
    let deadline = crate::time::cycles() + crate::time::ms(500);
    while (ACKNOWLEDGED.load(Ordering::SeqCst) as usize) < others {
        if crate::time::cycles() > deadline {
            UNANSWERED.fetch_add(1, Ordering::Relaxed);
            crate::serial_println!(
                "  a TLB shootdown went unanswered: {} of {} cores replied. \
A mapping has been taken away that another core may still have cached.",
                ACKNOWLEDGED.load(Ordering::SeqCst),
                others
            );
            break;
        }
        core::hint::spin_loop();
    }
    WHAT.store(NOTHING, Ordering::SeqCst);
}

/// Called by the interrupt handler on the cores being told.
pub fn answer() {
    let what = WHAT.load(Ordering::SeqCst);
    let detail = DETAIL.load(Ordering::SeqCst);
    let tags = TAGS.load(Ordering::SeqCst);
    match what {
        PAGE => here(Ask::Page(detail), tags),
        SPACE => here(Ask::Space(detail as u16), tags),
        EVERYTHING => here(Ask::Everything, tags),
        // A late interrupt for a request already finished. Dropping the
        // cached entries anyway costs a little and is never wrong.
        _ => here(Ask::Everything, tags),
    }
    ACKNOWLEDGED.fetch_add(1, Ordering::SeqCst);
}

/// One page's mapping has changed - taken away, or put there where
/// something might have cached its absence.
///
/// When it is a removal this must happen *before* the frame is handed to
/// anybody else, or another core can still reach it.
pub fn page_changed(address: u64) {
    everywhere(Ask::Page(address));
}

/// Everything cached under one tag goes. For a space being torn down, or
/// a tag about to be handed to a different space.
pub fn abandon(tag: u16) {
    if tag == 0 {
        return;
    }
    everywhere(Ask::Space(tag));
}

/// Everything, under every tag. For the changes that are not about one
/// page - the memory type of a whole range, say.
pub fn everything() {
    everywhere(Ask::Everything);
}

/// Checks the part of this that is logic rather than hardware.
///
/// Two address spaces must never hold the same tag at the same time. If
/// they did, the processor would file both sets of translations under
/// one name and happily use one space's entry to resolve the other's
/// address - a program reading another program's memory through its own
/// map, which is the worst thing in this file and the quietest.
///
/// This runs whether or not the processor has tags, because it is about
/// the bookkeeping and not the instruction. When tags are off, claim
/// returns zero every time and that is what gets checked.
pub fn bookkeeping_agrees() -> bool {
    if !active() {
        // With tags off every space gets zero, and a zero-tagged space
        // is switched to with a flush - so sharing it is correct.
        return claim() == 0;
    }

    let before = TAKEN.load(Ordering::SeqCst);

    // Every tag handed out at once must be different, and none may be
    // the kernel's or zero.
    let mut held = alloc::vec::Vec::new();
    for _ in 0..(LAST - FIRST + 1) {
        let tag = claim();
        if tag == 0 {
            break;
        }
        if tag == KERNEL || held.contains(&tag) {
            for tag in held {
                release(tag);
            }
            return false;
        }
        held.push(tag);
    }
    if held.len() != (LAST - FIRST + 1) as usize {
        for tag in held {
            release(tag);
        }
        return false;
    }

    // And with all of them out, the next ask must say so rather than
    // hand out one that is already in use.
    if claim() != 0 {
        for tag in held {
            release(tag);
        }
        return false;
    }

    for tag in held {
        release(tag);
    }
    // Everything given back leaves the book as it was found.
    TAKEN.load(Ordering::SeqCst) == before
}

pub fn counts() -> (u64, u64) {
    (
        SENT.load(Ordering::Relaxed),
        UNANSWERED.load(Ordering::Relaxed),
    )
}

/// How many tags are out, for reporting.
pub fn handed_out() -> u32 {
    TAKEN.load(Ordering::Relaxed).count_ones()
}

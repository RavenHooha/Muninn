//! The address-space map (`kernel/src/vad.rs`), the heap
//! (`userland/kernel32/src/heap.rs`), the card's address allocator
//! (`kernel/src/gpuvm.rs`, which places a program's card memory), the
//! card's page-table builder (`kernel/src/nvmmu.rs`) and the decision
//! whether its memory may be compressed (`kernel/src/compression.rs`), the
//! display engine's words (`kernel/src/display.rs`),
//! tested on this computer.
//!
//! Both files are built as they are, the way `fatcheck` builds the FAT
//! driver: the kernel and kernel32 are bare-metal images with no test
//! harness of their own, and a copy made for testing would drift from
//! what runs.
//!
//!     cargo test -p memcheck --release -- --nocapture

extern crate alloc;

#[path = "../../../kernel/src/vad.rs"]
#[allow(dead_code)]
pub mod vad;

#[path = "../../../userland/kernel32/src/heap.rs"]
#[allow(dead_code)]
pub mod heap;

#[path = "../../../kernel/src/gpuvm.rs"]
#[allow(dead_code)]
pub mod gpuvm;

#[path = "../../../kernel/src/nvmmu.rs"]
#[allow(dead_code)]
pub mod nvmmu;

#[path = "../../../kernel/src/display.rs"]
#[allow(dead_code)]
pub mod display;

#[path = "../../../kernel/src/compression.rs"]
#[allow(dead_code)]
pub mod compression;

/// What the heap asks of the system, done with this computer's
/// allocator: a reservation is a zeroed, 64 KiB-aligned block, committing
/// is free, and the lock is a spin with a yield.
pub mod heap_os {
    use std::alloc::{alloc_zeroed, dealloc, Layout};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Mutex;

    static SIZES: Mutex<Option<HashMap<usize, usize>>> = Mutex::new(None);

    pub fn reserve(bytes: usize) -> usize {
        let layout = Layout::from_size_align(bytes, 0x1_0000).unwrap();
        let p = unsafe { alloc_zeroed(layout) } as usize;
        if p != 0 {
            SIZES.lock().unwrap().get_or_insert_with(HashMap::new).insert(p, bytes);
        }
        p
    }

    pub fn commit(_at: usize, _bytes: usize) -> bool {
        true
    }

    pub fn release(at: usize) -> bool {
        let size = SIZES.lock().unwrap().as_mut().and_then(|m| m.remove(&at));
        match size {
            Some(bytes) => {
                unsafe { dealloc(at as *mut u8, Layout::from_size_align(bytes, 0x1_0000).unwrap()) };
                true
            }
            None => false,
        }
    }

    pub fn readable(_at: usize) -> bool {
        true
    }

    pub unsafe fn zero(at: *mut u8, bytes: usize) {
        unsafe { core::ptr::write_bytes(at, 0, bytes) };
    }

    pub fn lock(word: &AtomicU32) {
        while word.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
            std::thread::yield_now();
        }
    }

    pub fn unlock(word: &AtomicU32) {
        word.store(0, Ordering::Release);
    }

    pub fn thread_id() -> u32 {
        use std::sync::atomic::AtomicU32 as A;
        static NEXT: A = A::new(1);
        thread_local!(static ME: u32 = NEXT.fetch_add(1, Ordering::Relaxed));
        ME.with(|m| *m)
    }
}

#[cfg(test)]
mod vad_tests {
    use super::vad::*;

    const LOW: u64 = 0x800_0000_0000;
    const HIGH: u64 = LOW + (1 << 39);
    const GIB: u64 = 1 << 30;

    fn space() -> Space {
        Space::new(LOW, HIGH, &[(LOW, LOW + 0x0A00_0000), (LOW + GIB, LOW + 6 * GIB),
                                (LOW + 0x7F_0000_0000, HIGH)])
    }

    fn known(s: &Space, at: u64) -> Info {
        match s.query(at) {
            Query::Known(i) => i,
            other => panic!("{:#x}: {:?}", at, other),
        }
    }

    #[test]
    fn four_gigabytes_reserved_then_sparse_commits() {
        let mut s = space();
        let base = s.reserve(None, 4 * GIB, false, MEM_PRIVATE, PAGE_READWRITE, false, 0).unwrap();
        assert_eq!(base % GRANULE, 0);
        // Not in the low piece, which is under a gigabyte.
        assert!(base >= LOW + 6 * GIB);
        assert_eq!(s.committed_pages(), 0);
        // Commit three scattered stretches.
        assert_eq!(s.commit(base + 0x1000, 0x2000, PAGE_READWRITE).unwrap(), 2);
        assert_eq!(s.commit(base + GIB, 0x10000, PAGE_READONLY).unwrap(), 16);
        assert_eq!(s.commit(base + 4 * GIB - 0x1000, 1, PAGE_READWRITE).unwrap(), 1);
        // Again: nothing new.
        assert_eq!(s.commit(base + 0x1000, 0x2000, PAGE_READWRITE).unwrap(), 0);
        assert_eq!(s.committed_pages(), 19);

        // The walk, region by region.
        let walk: Vec<(u64, u64, u32, u32)> = {
            let mut v = Vec::new();
            let mut at = base;
            while at < base + 4 * GIB {
                let i = known(&s, at);
                assert_eq!(i.alloc_base, base);
                assert_eq!(i.kind, MEM_PRIVATE);
                v.push((i.base - base, i.size, i.state, i.protect));
                at = i.base + i.size;
            }
            v
        };
        assert_eq!(walk, vec![
            (0, 0x1000, MEM_RESERVE, 0),
            (0x1000, 0x2000, MEM_COMMIT, PAGE_READWRITE),
            (0x3000, GIB - 0x3000, MEM_RESERVE, 0),
            (GIB, 0x10000, MEM_COMMIT, PAGE_READONLY),
            (GIB + 0x10000, 3 * GIB - 0x11000, MEM_RESERVE, 0),
            (4 * GIB - 0x1000, 0x1000, MEM_COMMIT, PAGE_READWRITE),
        ]);
        // After it, free.
        let after = known(&s, base + 4 * GIB);
        assert_eq!(after.state, MEM_FREE);

        // Decommit one, release the lot.
        let gone = s.decommit(base + GIB, 0x10000).unwrap();
        assert_eq!(gone, vec![(base + GIB, base + GIB + 0x10000)]);
        assert_eq!(s.committed_pages(), 3);
        assert!(s.release(base + 0x1000, 0).is_err());
        assert!(s.release(base, 0x1000).is_err());
        let r = s.release(base, 0).unwrap();
        assert_eq!(r.committed_pages(), 3);
        assert_eq!(s.committed_pages(), 0);
        assert_eq!(known(&s, base).state, MEM_FREE);
    }

    #[test]
    fn refusals_are_windows_refusals() {
        let mut s = space();
        let base = s.reserve(None, 0x20000, false, MEM_PRIVATE, PAGE_READWRITE, false, 0).unwrap();
        // Overlap.
        assert_eq!(s.reserve(Some(base + 0x10000), 0x1000, false, MEM_PRIVATE, PAGE_READWRITE, false, 0),
                   Err(Error::InvalidAddress));
        // Commit outside a reservation, or across its end.
        assert_eq!(s.commit(base + 0x20000, 0x1000, PAGE_READWRITE), Err(Error::InvalidAddress));
        assert_eq!(s.commit(base + 0x1F000, 0x2000, PAGE_READWRITE), Err(Error::InvalidAddress));
        // Protect pages not committed.
        assert_eq!(s.protect(base, 0x1000, PAGE_READONLY), Err(Error::InvalidAddress));
        s.commit(base, 0x2000, PAGE_READWRITE).unwrap();
        assert_eq!(s.protect(base, 0x1000, PAGE_READONLY), Ok(PAGE_READWRITE));
        assert_eq!(s.protect(base, 0x2000, PAGE_NOACCESS), Ok(PAGE_READONLY));
        // In the loader's ranges.
        assert_eq!(s.reserve(Some(LOW + GIB + 0x10000), 0x1000, false, MEM_PRIVATE, PAGE_READWRITE, false, 0),
                   Err(Error::InvalidAddress));
        assert!(matches!(s.query(LOW + 2 * GIB), Query::System { .. }));
        assert_eq!(s.query(HIGH), Query::Outside);
        // An address that is not a granule rounds down to one.
        let at = s.reserve(Some(LOW + 0x2_0000_1234), 0x1000, false, MEM_PRIVATE, PAGE_READWRITE, false, 0).unwrap();
        assert_eq!(at, LOW + 0x2_0000_0000);
        assert!(valid_protect(PAGE_READWRITE | PAGE_GUARD));
        assert!(!valid_protect(PAGE_NOACCESS | PAGE_GUARD));
        assert!(!valid_protect(PAGE_READWRITE | PAGE_READONLY));
        assert!(!valid_protect(0));
    }

    #[test]
    fn guard_pages_and_runs_merge() {
        let mut s = space();
        let base = s.reserve(None, 0x100000, false, MEM_PRIVATE, PAGE_READWRITE, false, 0).unwrap();
        s.commit(base, 0x100000, PAGE_READWRITE).unwrap();
        assert_eq!(s.region_at(base).unwrap().run_count(), 1);
        s.protect(base + 0x5000, 0x1000, PAGE_READWRITE | PAGE_GUARD).unwrap();
        assert_eq!(s.region_at(base).unwrap().run_count(), 3);
        assert_eq!(s.lookup(base + 0x5800).unwrap().1, PAGE_READWRITE | PAGE_GUARD);
        s.clear_guard(base + 0x5800);
        assert_eq!(s.lookup(base + 0x5800).unwrap().1, PAGE_READWRITE);
        assert_eq!(s.region_at(base).unwrap().run_count(), 1);
    }

    #[test]
    fn ranges_split_merge_and_scale() {
        let mut r = Ranges::new();
        // A gigabyte of guard in one go: one entry, not 262,144.
        r.set(LOW, LOW + GIB, Some(PAGE_READWRITE));
        assert_eq!(r.len(), 1);
        assert_eq!(r.get(LOW + 0x5000), Some(PAGE_READWRITE));
        assert_eq!(r.get(LOW + GIB), None);
        // One page taken out of the middle splits it.
        assert_eq!(r.take(LOW + 0x5000), Some(PAGE_READWRITE));
        assert_eq!(r.get(LOW + 0x5000), None);
        assert_eq!(r.get(LOW + 0x4000), Some(PAGE_READWRITE));
        assert_eq!(r.get(LOW + 0x6000), Some(PAGE_READWRITE));
        assert_eq!(r.len(), 2);
        // Overwritten across both pieces.
        r.set(LOW + 0x1000, LOW + 0x10000, Some(PAGE_READONLY));
        assert_eq!(r.get(LOW), Some(PAGE_READWRITE));
        assert_eq!(r.get(LOW + 0x5000), Some(PAGE_READONLY));
        assert_eq!(r.get(LOW + 0x10000), Some(PAGE_READWRITE));
        // Cleared entirely.
        r.set(LOW, LOW + GIB, None);
        assert_eq!(r.len(), 0);
        let started = std::time::Instant::now();
        for i in 0..100_000u64 {
            r.set(LOW + i * 0x2000, LOW + i * 0x2000 + 0x1000, Some(1));
        }
        r.set(LOW, LOW + GIB, None);
        assert_eq!(r.len(), 0);
        assert!(started.elapsed().as_secs() < 5);
    }

    #[test]
    fn top_down_and_reuse() {
        let mut s = space();
        let top = s.reserve(None, 0x10000, true, MEM_PRIVATE, PAGE_READWRITE, false, 0).unwrap();
        assert_eq!(top, LOW + 0x7F_0000_0000 - 0x10000);
        let a = s.reserve(None, 0x30000, false, MEM_PRIVATE, PAGE_READWRITE, false, 0).unwrap();
        let b = s.reserve(None, 0x10000, false, MEM_PRIVATE, PAGE_READWRITE, false, 0).unwrap();
        assert_eq!(a, LOW + 0x0A00_0000);
        assert_eq!(b, a + 0x30000);
        s.release(a, 0).unwrap();
        // First fit: the hole is reused, not the end extended.
        let c = s.reserve(None, 0x20000, false, MEM_PRIVATE, PAGE_READWRITE, false, 0).unwrap();
        assert_eq!(c, a);
        // Something larger than the low piece goes past the loader's
        // middle range.
        let big = s.reserve(None, 2 * GIB, false, MEM_PRIVATE, PAGE_READWRITE, false, 0).unwrap();
        assert_eq!(big, LOW + 6 * GIB);
        let free_before = s.free_bytes();
        s.release(big, 0).unwrap();
        assert_eq!(s.free_bytes(), free_before + 2 * GIB);
    }

    #[test]
    fn many_regions_fill_and_drain() {
        let mut s = space();
        let mut all = Vec::new();
        for i in 0..20000u64 {
            let size = 0x1000 * (1 + i % 37);
            let a = s.reserve(None, size, false, MEM_PRIVATE, PAGE_READWRITE, false, 0).unwrap();
            s.commit(a, size, PAGE_READWRITE).unwrap();
            all.push(a);
        }
        for (i, a) in all.iter().enumerate() {
            if i % 2 == 0 {
                s.release(*a, 0).unwrap();
            }
        }
        for a in all.iter().skip(1).step_by(2) {
            s.release(*a, 0).unwrap();
        }
        assert_eq!(s.committed_pages(), 0);
        assert_eq!(s.region_count(), 0);
    }
}

#[cfg(test)]
mod heap_tests {
    use super::heap::*;
    use std::time::Instant;

    #[test]
    fn classes_are_ordered_and_found() {
        for w in CLASS_SIZE.windows(2) {
            assert!(w[0] < w[1]);
        }
        for total in (17..=CLASS_SIZE[CLASS_SIZE.len() - 1]).step_by(7) {
            let c = class_of(total);
            assert!(CLASS_SIZE[c] >= total, "{} -> {}", total, CLASS_SIZE[c]);
            if c > 0 {
                assert!(CLASS_SIZE[c - 1] < total, "{} not the smallest", total);
            }
            // At most a quarter wasted above the first classes.
            if total > 64 {
                assert!(CLASS_SIZE[c] * 4 <= total * 5 + 64, "{} -> {}", total, CLASS_SIZE[c]);
            }
        }
    }

    fn fill(p: *mut u8, n: usize, v: u8) {
        unsafe { core::ptr::write_bytes(p, v, n) };
    }

    fn check(p: *const u8, n: usize, v: u8) -> bool {
        (0..n).all(|i| unsafe { *p.add(i) } == v)
    }

    #[test]
    fn blocks_are_what_was_asked_for() {
        let h = process_heap();
        let mut live: Vec<(*mut u8, usize, u8)> = Vec::new();
        let mut seed = 12345u64;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for i in 0..200_000usize {
            let r = rnd();
            if live.len() > 2000 || (r % 3 == 0 && !live.is_empty()) {
                let k = (r as usize / 3) % live.len();
                let (p, n, v) = live.swap_remove(k);
                assert!(check(p, n, v), "block {} corrupted", i);
                assert_eq!(size(p), Some(n));
                assert!(free(p));
                continue;
            }
            let n = match r % 100 {
                0 => (r >> 8) as usize % 2_000_000,
                1..=9 => (r >> 8) as usize % 65536,
                _ => (r >> 8) as usize % 512,
            };
            let p = alloc(h, if r % 7 == 0 { HEAP_ZERO_MEMORY } else { 0 }, n);
            assert!(!p.is_null());
            assert_eq!(p as usize % 16, 0);
            if r % 7 == 0 {
                assert!(check(p, n, 0));
            }
            let v = (i % 251) as u8;
            fill(p, n, v);
            live.push((p, n, v));
            if r % 11 == 0 {
                // Grow or shrink it.
                let (p, n, v) = live.pop().unwrap();
                let m = (rnd() as usize) % (n * 2 + 100);
                let q = realloc(h, 0, p, m);
                assert!(!q.is_null());
                assert!(check(q, n.min(m), v));
                fill(q, m, v);
                live.push((q, m, v));
            }
        }
        for (p, n, v) in live {
            assert!(check(p, n, v));
            assert!(free(p));
        }
        // A pointer that is not a block, and a block freed twice.
        let p = alloc(h, 0, 100);
        assert!(free(p));
        assert!(!free(p));
        assert!(validate(h, core::ptr::null()));
    }

    #[test]
    fn walking_finds_every_block() {
        let h = create(0, 0);
        assert!(!h.is_null());
        let mut mine = Vec::new();
        for n in [1usize, 17, 100, 1000, 5000, 70000, 600_000, 3_000_000] {
            mine.push((alloc(h, 0, n), n));
        }
        let mut seen = 0;
        let mut at = 0;
        while let Some(e) = walk(h, at) {
            if e.busy {
                assert!(mine.iter().any(|&(p, n)| p as usize == e.data && n == e.size), "{:?}", e);
                seen += 1;
            }
            at = e.data;
        }
        assert_eq!(seen, mine.len());
        assert!(validate(h, core::ptr::null()));
        assert!(destroy(h));
    }

    #[test]
    fn realloc_in_place_when_it_fits() {
        let h = process_heap();
        let p = alloc(h, 0, 100);
        // 100 is in the 128 class: up to 112 fits.
        assert_eq!(realloc(h, HEAP_REALLOC_IN_PLACE_ONLY, p, 112), p);
        assert!(realloc(h, HEAP_REALLOC_IN_PLACE_ONLY, p, 200).is_null());
        let big = alloc(h, 0, 1_000_000);
        fill(big, 1_000_000, 7);
        // A large block grows in its own reservation.
        let bigger = realloc(h, 0, big, 1_500_000);
        assert_eq!(bigger, big);
        assert!(check(bigger, 1_000_000, 7));
        assert!(free(bigger));
        assert!(free(p));
    }

    #[test]
    fn a_million_of_them_on_four_threads() {
        let started = Instant::now();
        let threads: Vec<_> = (0..4)
            .map(|t| {
                std::thread::spawn(move || {
                    let h = process_heap();
                    let mut ring = vec![core::ptr::null_mut::<u8>(); 512];
                    for i in 0..250_000usize {
                        let k = (i * 7 + t) % ring.len();
                        if !ring[k].is_null() {
                            assert!(free(ring[k]));
                        }
                        let n = 16 + (i * 31 + t * 7) % 2000;
                        let p = alloc(h, 0, n);
                        assert!(!p.is_null());
                        unsafe { *p = t as u8 };
                        ring[k] = p;
                    }
                    for p in ring {
                        if !p.is_null() {
                            assert!(free(p));
                        }
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let took = started.elapsed();
        println!("1,000,000 alloc/free pairs on 4 threads: {:?} ({:.0} ns per pair)",
                 took, took.as_nanos() as f64 / 1e6);
        let (used, _) = totals();
        let _ = used;
    }
}

/// A program's card window, the way `gpu::window_space` makes it:
/// sixteen gigabytes, first fit, page-granular. The address is the
/// window's real one in a program's slot (USER_BASE + 0x7A_0000_0000).
#[cfg(test)]
mod window_tests {
    use super::gpuvm::Space;

    const AT: u64 = 0x800_0000_0000 + 0x7A_0000_0000;
    const SPAN: u64 = 16 << 30;
    const MIB: u64 = 1 << 20;

    fn window() -> Space {
        Space::new(AT, AT + SPAN)
    }

    /// What a bump allocator lost: 256 MiB taken and given back, ten
    /// thousand times. The bump refused at the sixty-fifth.
    #[test]
    fn churn_never_runs_out() {
        let mut w = window();
        let keep = w.reserve(100 * MIB, 0x1000, "kept").unwrap();
        for round in 0..10_000 {
            let at = w.reserve(256 * MIB, 0x1000, "churn")
                .unwrap_or_else(|| panic!("refused at round {}", round));
            assert!(at >= AT && at + 256 * MIB <= AT + SPAN);
            assert!(w.release(at).is_some());
        }
        assert_eq!(w.used(), 100 * MIB);
        assert_eq!(w.areas().len(), 1);
        assert_eq!(w.areas()[0].gpu, keep);
    }

    /// The boot that found this: 944 MiB allocated, then 96 MiB more.
    #[test]
    fn the_request_that_was_refused() {
        let mut w = window();
        let mut total = 0;
        while total < 944 * MIB {
            w.reserve(16 * MIB, 0x1000, "chunk").unwrap();
            total += 16 * MIB;
        }
        assert!(w.reserve(96 * MIB, 0x1000, "the one refused").is_some());
    }

    /// Freed gaps are found first: every other piece given back, and
    /// the same sizes asked again all land below the old high-water
    /// mark; and the window fills to the last page and refuses the
    /// next, rather than wrapping.
    #[test]
    fn freed_gaps_first_then_full() {
        let mut w = window();
        let sizes = [96 * MIB, 0x1000, 256 * MIB, MIB + 0x1000, 64 * MIB, 0x3000];
        let mut given = Vec::new();
        for k in 0..60 {
            let size = sizes[k % sizes.len()];
            given.push((w.reserve(size, 0x1000, "piece").unwrap(), size));
        }
        let high = given.iter().map(|&(a, n)| a + n).max().unwrap();
        for &(at, _) in given.iter().step_by(2) {
            w.release(at).unwrap();
        }
        for &(_, size) in given.iter().step_by(2) {
            let at = w.reserve(size, 0x1000, "again").unwrap();
            assert!(at + size <= high, "{:#x} past {:#x}", at, high);
        }
        let rest = AT + SPAN - high;
        assert_eq!(w.largest_gap(), rest);
        assert!(w.reserve(rest, 0x1000, "the rest").is_some());
        assert!(w.reserve(0x1000, 0x1000, "one more").is_none());
        assert_eq!(w.used(), SPAN - (high - AT) + given.iter().map(|g| g.1).sum::<u64>());
    }

    /// Random takes and gives: nothing overlaps, nothing leaves the
    /// window, and the bytes in use are exactly what is held.
    #[test]
    fn random_never_overlaps() {
        let mut w = window();
        let mut held: Vec<(u64, u64)> = Vec::new();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..20_000 {
            if held.len() > 40 || (!held.is_empty() && next() % 3 == 0) {
                let i = (next() % held.len() as u64) as usize;
                let (at, _) = held.swap_remove(i);
                assert!(w.release(at).is_some());
            } else {
                let size = (next() % (512 * MIB)).max(1);
                if let Some(at) = w.reserve(size, 0x1000, "random") {
                    let size = size.div_ceil(0x1000) * 0x1000;
                    assert!(at % 0x1000 == 0 && at >= AT && at + size <= AT + SPAN);
                    assert!(held.iter().all(|&(b, n)| at + size <= b || b + n <= at));
                    held.push((at, size));
                }
            }
            assert_eq!(w.used(), held.iter().map(|h| h.1).sum::<u64>());
        }
    }
}

/// The page-table builder writing out only what changed: after any
/// sequence of maps and unmaps, with `write_changed` after each step,
/// the card's copy must be exactly what writing every table would give.
#[cfg(test)]
mod table_tests {
    use super::nvmmu::{Aperture, Builder, SMALL_WALK};
    use std::collections::HashMap;

    struct Card {
        pages: HashMap<u64, Vec<u64>>,
        next: u64,
    }

    impl Card {
        fn place(&mut self, bytes: u64) -> u64 {
            let at = self.next;
            self.next += bytes.max(0x1000);
            self.pages.insert(at, vec![0; bytes as usize / 8]);
            at
        }
        fn write(&mut self, b: &Builder, all: bool) -> usize {
            let ptrs: HashMap<u64, *mut u64> =
                self.pages.iter_mut().map(|(k, v)| (*k, v.as_mut_ptr())).collect();
            let find = |at: u64| ptrs.get(&at).copied();
            if all { b.write_out(find).unwrap() } else { b.write_changed(find).unwrap() }
        }
    }

    fn map(b: &mut Builder, card: &mut Card, va: u64, phys: u64) {
        let mut place = |_level: usize, bytes: u64| Some(card.place(bytes));
        assert!(b.map(va, phys, Aperture::SystemCoherent, true, false, &mut place));
    }

    #[test]
    fn changed_tables_add_up_to_all_of_them() {
        let mut b = Builder::new(false);
        let mut card = Card { pages: HashMap::new(), next: 0x10_0000 };
        let base = 0x10_0000_0000u64;
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut mapped = Vec::new();
        for step in 0..400 {
            if !mapped.is_empty() && next() % 3 == 0 {
                let va = mapped.swap_remove((next() % mapped.len() as u64) as usize);
                assert!(b.unmap(va));
            } else {
                // Runs of pages anywhere in 32 GiB, so tables at every
                // level are made as it goes.
                let va = base + (next() % (8 << 20)) * 0x1000;
                for p in 0..(next() % 600) {
                    map(&mut b, &mut card, va + p * 0x1000, 0x1_0000_0000 + (step * 1000 + p) * 0x1000);
                    mapped.push(va + p * 0x1000);
                }
            }
            let written = card.write(&b, false);
            let dirty = b.tables.iter().filter(|t| t.dirty).map(|t| t.entries.len()).sum::<usize>();
            assert_eq!(written, dirty);
            b.mark_written();
            // The incremental copy against a full write into a fresh card.
            let mut whole = Card { pages: card.pages.keys().map(|&k| (k, vec![0; card.pages[&k].len()])).collect(),
                                   next: card.next };
            whole.write(&b, true);
            assert!(card.pages == whole.pages, "step {}: the changed tables did not add up", step);
            // And the index finds what a walk of every table finds.
            for t in &b.tables {
                assert_eq!(b.find(t.level, t.covers).map(|i| b.tables[i].at), Some(t.at));
            }
        }
        // Something was written, at every level.
        for level in 0..SMALL_WALK.len() {
            assert!(b.tables.iter().any(|t| t.level == level));
        }
        // A second write with nothing changed writes nothing.
        assert_eq!(card.write(&b, false), 0);
    }
}

#[cfg(test)]
mod compressed {
    use super::compression::{answer as told, groups, learned, offered, overlaps, possible, set, set_groups, set_in_the_way, Config, Store,
                             Terms, ALL, BYTES, STORE_BYTES};
    use super::nvmmu::{decode, entry, kind_allowed, kind_compressible, Aperture};

    /// The firmware's answer as the structure's offsets have it, every
    /// field another value, so a wrong offset is another number.
    fn answer() -> [u8; BYTES] {
        let mut a = [0u8; BYTES];
        a[2] = 1; // raw mode
        a[8..16].copy_from_slice(&(3u64 << 20).to_le_bytes());
        a[17] = 1; // bFbpaPresent
        a[20..24].copy_from_slice(&0x4_0000u32.to_le_bytes());
        a[24..28].copy_from_slice(&18u32.to_le_bytes());
        a[28..30].copy_from_slice(&512u16.to_le_bytes());
        a[32..36].copy_from_slice(&17u32.to_le_bytes());
        a[36..40].copy_from_slice(&6u32.to_le_bytes());
        a[40..44].copy_from_slice(&4u32.to_le_bytes());
        a
    }

    #[test]
    fn the_answer_is_read_where_the_structure_has_it() {
        let c = Config::read(&answer()).unwrap();
        assert_eq!(c, Config { one_to_one: false, one_to_four: false, raw_mode: true, no_backing: false,
                               no_plc: false, l2_bytes: 3 << 20, page: 0x4_0000, page_shift: 18, ram_type: 17,
                               slices: 24, plc_bug: false });
        assert_eq!(Config::read(&answer()[..BYTES - 1]), None);
        assert_eq!(c.terms(true), Ok(Terms { page: 0x4_0000, plc: true }));
    }

    #[test]
    fn anything_not_as_it_must_be_is_no_compression() {
        let with = |at: usize, v: u8| {
            let mut a = answer();
            a[at] = v;
            Config::read(&a).unwrap()
        };
        assert!(with(2, 0).terms(true).is_err(), "no raw mode");
        assert!(with(3, 1).terms(true).is_err(), "no backing store");
        assert!(with(0, 0).terms(false).is_err(), "the region cannot be compressed");
        assert!(with(24, 17).terms(true).is_err(), "size and shift disagree");
        assert!(with(24, 200).terms(true).is_err(), "a shift past the word");
        assert!(Config::read(&[0; BYTES]).unwrap().terms(true).is_err(), "an answer of zeros");
        // These two only take post-L2 compression away.
        assert_eq!(with(4, 1).terms(true), Ok(Terms { page: 0x4_0000, plc: false }));
        assert_eq!(with(44, 1).terms(true), Ok(Terms { page: 0x4_0000, plc: false }));
    }

    #[test]
    fn a_small_compression_page_is_a_big_page() {
        let mut a = answer();
        a[20..24].copy_from_slice(&0x1000u32.to_le_bytes());
        a[24] = 12;
        assert_eq!(Config::read(&a).unwrap().terms(true), Ok(Terms { page: 0x1_0000, plc: true }));
    }

    /// Nothing is offered until the firmware has answered; from then on it
    /// is, unless the switch takes it away or the picture is on the tags.
    #[test]
    fn the_switch() {
        assert_eq!((possible(), offered()), (None, None));
        let t = Terms { page: 0x4_0000, plc: true };
        learned(t);
        assert_eq!((possible(), offered()), (Some(t), Some(t)));
        assert_eq!(told(), 0x4_0000 | 1 << 32 | (ALL as u64) << 33);
        // One group, and nothing that is not a group.
        set_groups(0b100 | 1 << 31);
        assert_eq!((groups(), told() >> 33), (0b100, 0b100));
        // Not while the picture is on the tags, whatever the switch says.
        set_in_the_way(true);
        assert_eq!((possible(), offered(), told()), (Some(t), None, 0));
        set_in_the_way(false);
        assert_eq!(offered(), Some(t));
        set(false);
        assert_eq!((possible(), offered(), told()), (Some(t), None, 0));
        set(true);
        assert_eq!(offered(), Some(t));
    }

    /// The laptop's picture and the regions its firmware keeps, and the
    /// edges.
    #[test]
    fn the_picture_on_the_tags() {
        let kept = [(0, 0x190_0000), (0x1_716e_0000, 0x30b_0000)];
        assert!(overlaps((0, 0x168_0000), &kept));
        assert!(!overlaps((0x190_0000, 0x168_0000), &kept));
        assert!(overlaps((0x18f_ffff, 1), &kept));
        assert!(overlaps((0x1_716d_f000, 0x1001), &kept) && !overlaps((0x1_716d_f000, 0x1000), &kept));
        assert!(!overlaps((0, 0x168_0000), &[]));
    }

    #[test]
    fn where_the_tags_are() {
        let mut a = [0u8; STORE_BYTES];
        a[..8].copy_from_slice(&0x180_0000u64.to_le_bytes());
        a[8..16].copy_from_slice(&0x10_0000u64.to_le_bytes());
        a[16] = 2;
        a[40..48].copy_from_slice(&0x1_0000_0001u64.to_le_bytes());
        a[52] = 7;
        a[56] = 3;
        assert_eq!(Store::read(&a), Some(Store { at: 0x10_0000, bytes: 0x180_0000, space: 2,
                                                 base: 0x1_0000_0001, cbc_base: 7, policy: 3 }));
        assert_eq!(Store::read(&a[..71]), None);
    }

    /// The tag line is in a compressible video page's entry, in no other,
    /// and never in the address read back.
    #[test]
    fn the_tag_line_is_only_where_it_belongs() {
        let top = (1u64 << 37) - 0x1_0000;
        for kind in 0..=0xffu64 {
            assert!(!(kind_allowed(kind) && kind_compressible(kind)));
            for (aperture, at) in [(Aperture::Video, 0x19_0000), (Aperture::Video, top),
                                   (Aperture::SystemCoherent, 0x12_3456_0000)] {
                let e = entry(at, aperture, true, false, false, kind);
                assert!(decode(e) == Some((at, aperture)), "kind {kind:#x} at {at:#x}");
                assert_eq!(e >> 56, kind);
                if aperture == Aperture::Video {
                    assert_eq!((e >> 36) & 0xf_ffff, kind_compressible(kind) as u64, "kind {kind:#x}");
                }
            }
        }
    }
}

#[path = "../../../kernel/src/pool.rs"]
#[allow(dead_code)]
pub mod pool;

/// The kernel's allocator (`kernel/src/pool.rs`), over a piece of this
/// computer's memory, against a record of who has what.
#[cfg(test)]
mod pool_tests {
    use super::pool::*;
    use std::collections::BTreeMap;

    struct Memory(*mut u8, std::alloc::Layout);
    impl Memory {
        fn new(bytes: usize) -> (Self, usize) {
            let l = std::alloc::Layout::from_size_align(bytes, 1 << 21).unwrap();
            let p = unsafe { std::alloc::alloc(l) };
            (Memory(p, l), p as usize)
        }
    }
    impl Drop for Memory {
        fn drop(&mut self) {
            unsafe { std::alloc::dealloc(self.0, self.1) }
        }
    }
    struct Dice(u64);
    impl Dice {
        fn roll(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    /// Whoever has a block writes its own address all over it, and finds it
    /// there when it gives it back.
    fn mark(at: usize, len: usize) {
        for w in 0..len / 8 {
            unsafe { ((at + w * 8) as *mut u64).write((at ^ w) as u64) };
        }
    }
    fn unharmed(at: usize, len: usize) -> bool {
        (0..len / 8).all(|w| unsafe { ((at + w * 8) as *const u64).read() } == (at ^ w) as u64)
    }

    #[test]
    fn classes_hold_what_is_put_in_them() {
        for align in [1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096] {
            for size in 0..=2100 {
                match class_of(size, align) {
                    Some(c) => {
                        let s = size_of_class(c);
                        assert!(s >= size && s % align == 0, "{size} at {align} in {s}");
                        assert!(c == 0 || size_of_class(c - 1) < size.max(align), "{size} at {align} wastes");
                    }
                    None => assert!(size.max(align) > LARGEST),
                }
            }
        }
    }

    #[test]
    fn a_list_neither_loses_nor_overlaps() {
        const ALL: usize = 32 << 20;
        let (_m, base) = Memory::new(ALL);
        let mut l = List::new();
        unsafe { l.add(base, ALL) };
        let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
        let mut held: BTreeMap<usize, usize> = BTreeMap::new();
        for _ in 0..200_000 {
            if dice.roll(100) < 52 || held.is_empty() {
                let most = if dice.roll(20) == 0 { 2 << 20 } else { 40_000 };
                let size = align_up(1 + dice.roll(most), 64);
                let align = 64 << dice.roll(8);
                let Some(at) = l.take(size, align) else { continue };
                assert!(at % align == 0 && at >= base && at + size <= base + ALL);
                let before = held.range(..=at).next_back();
                assert!(before.is_none_or(|(a, s)| a + s <= at), "over the one before");
                assert!(held.range(at..).next().is_none_or(|(a, _)| at + size <= *a), "over the one after");
                mark(at, size.min(256));
                held.insert(at, size);
            } else {
                let n = dice.roll(held.len());
                let (&at, &size) = held.iter().nth(n).unwrap();
                assert!(unharmed(at, size.min(256)));
                held.remove(&at);
                unsafe { l.add(at, size) };
            }
            assert_eq!(l.free + held.values().sum::<usize>(), ALL);
        }
        for (at, size) in held {
            unsafe { l.add(at, size) };
        }
        assert_eq!((l.free, l.blocks, l.largest()), (ALL, 1, ALL), "all of it back in one piece");
    }

    #[test]
    fn a_block_a_few_bytes_off_is_not_refused() {
        let (_m, base) = Memory::new(1 << 21);
        let mut l = List::new();
        unsafe { l.add(base + 8, (1 << 21) - 8) };
        assert_eq!(l.take(320, 64), Some(base + 64));
        assert_eq!(l.free, (1 << 21) - 8 - 320);
        // Nor one that asks for more than an address can hold.
        assert_eq!(l.take(usize::MAX - 100, 64), None);
    }

    #[test]
    fn what_is_given_up_is_gone_and_the_rest_is_not() {
        let (_m, base) = Memory::new(8 << 20);
        let mut l = List::new();
        unsafe { l.add(base, 8 << 20) };
        let a = l.take(5000, 64).unwrap();
        let mut pages = std::collections::BTreeSet::new();
        let given = l.give_up(base + (2 << 20)..usize::MAX, 4096, 3 << 20, |p| assert!(pages.insert(p)));
        assert_eq!((given, pages.len()), (3 << 20, 768));
        assert!(pages.iter().all(|p| p % 4096 == 0 && *p >= base + (2 << 20)));
        assert_eq!(l.free, (8 << 20) - 5000 - given);
        // All that is left above, and no more; and nothing below.
        let rest = l.give_up(base + (2 << 20)..usize::MAX, 4096, usize::MAX, |p| assert!(pages.insert(p)));
        assert_eq!(rest, 3 << 20);
        assert_eq!(l.give_up(base + (2 << 20)..usize::MAX, 4096, 4096, |_| panic!()), 0);
        // Nor of what lies above, though it would do.
        assert_eq!(l.give_up(base..base + 4096, 4096, usize::MAX, |_| panic!()), 0);
        assert_eq!(l.give_up(0..base, 4096, usize::MAX, |_| panic!()), 0);
        unsafe { l.add(a, 5000) };
        assert_eq!((l.free, l.blocks), (2 << 20, 1));
    }

    /// Four cores that take and give back what they and the others took.
    #[test]
    fn cells_are_one_owners_at_a_time() {
        const ALL: usize = 64 << 20;
        let (_m, base) = Memory::new(ALL);
        let mut l = List::new();
        unsafe { l.add(base, ALL) };
        let mut shared = Shared::new();
        let mut cores = [const { Cells::new() }; 4];
        let mut dice = Dice(88172645463325252);
        let mut held: Vec<(usize, usize)> = Vec::new();
        let mut out = std::collections::HashSet::new();
        for turn in 0..400_000 {
            let core = dice.roll(4);
            // Now one that mostly takes, now one that mostly gives.
            if dice.roll(100) < if turn / 50_000 % 2 == 0 { 60 } else { 40 } || held.is_empty() {
                let class = dice.roll(CLASSES);
                let cell = cores[core].pop(class).unwrap_or_else(|| {
                    if !cores[core].fill(class, &mut shared) {
                        let slab = l.take(1 << 16, 1 << 16).unwrap();
                        unsafe { shared.slab(class, slab, 1 << 16) };
                        assert!(cores[core].fill(class, &mut shared));
                    }
                    cores[core].pop(class).unwrap()
                }) as usize;
                assert_eq!(cell % size_of_class(class), 0);
                assert!(out.insert(cell), "handed out twice");
                mark(cell, size_of_class(class));
                held.push((cell, class));
            } else {
                let (cell, class) = held.swap_remove(dice.roll(held.len()));
                assert!(unharmed(cell, size_of_class(class)), "somebody wrote in it");
                out.remove(&cell);
                if unsafe { cores[core].push(class, cell as *mut u8) } {
                    cores[core].spill(class, &mut shared);
                }
                assert!(cores[core].count(class) <= 2 * batch(class));
            }
        }
        let live: usize = held.iter().map(|(_, c)| size_of_class(*c)).sum();
        assert_eq!(cores.iter().map(|c| c.live).sum::<isize>(), live as isize);
        let kept: usize = cores.iter().map(|c| (0..CLASSES).map(|k| c.count(k) * size_of_class(k)).sum::<usize>()).sum();
        assert_eq!(shared.slabs, live + kept + shared.spare(), "every byte of slab accounted for");
    }
}

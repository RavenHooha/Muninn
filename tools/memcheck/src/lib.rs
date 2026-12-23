//! The address-space map (`kernel/src/vad.rs`) and the heap
//! (`userland/kernel32/src/heap.rs`), tested on this computer.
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

//! The benchmark harness.
//!
//! Phase 2 reported single samples, which was sloppy: one sample of a
//! microbenchmark measures whatever the machine happened to be doing. This
//! warms up, repeats, and reports the **minimum** — for a deterministic
//! piece of code every sample above the floor is noise added by something
//! else, so the floor is the honest number. The median is printed beside
//! it, and a large gap between them is itself a finding.

use crate::time::cycles;
use crate::{pmu, serial_println};

const WARMUP: usize = 3;
const RUNS: usize = 15;

pub struct Report {
    pub min: u64,
    pub median: u64,
    pub max: u64,
    pub per: u64,
}

/// Runs `f` repeatedly and reports cycles. `n` is how many units of work
/// one call does, so the result can be stated per unit.
pub fn bench<F: FnMut()>(label: &str, n: u64, mut f: F) -> Report {
    for _ in 0..WARMUP {
        f();
    }
    let mut s = [0u64; RUNS];
    for slot in s.iter_mut() {
        let a = cycles();
        f();
        *slot = cycles() - a;
    }
    s.sort_unstable();
    let r = Report {
        min: s[0],
        median: s[RUNS / 2],
        max: s[RUNS - 1],
        per: if n > 0 { s[0] / n } else { s[0] },
    };
    if n > 1 {
        serial_println!(
            "  {:<44} {:>10} cyc  ({:>6} per op, median {:>10})",
            label, r.min, r.per, r.median
        );
    } else {
        serial_println!(
            "  {:<44} {:>10} cyc  (median {:>10}, max {:>10})",
            label, r.min, r.median, r.max
        );
    }
    r
}

/// The same, with two hardware counters attached. Falls back to plain
/// timing when the PMU is absent, which is the normal case under
/// emulation.
pub fn bench_pmu<F: FnMut()>(label: &str, n: u64, caps: pmu::Caps, a: pmu::Event, b: pmu::Event, mut f: F) {
    let r = bench(label, n, &mut f);
    let _ = r;
    if !(caps.has(a) && caps.has(b) && caps.counters >= 2) {
        return;
    }
    unsafe {
        pmu::arm(0, a);
        pmu::arm(1, b);
        pmu::start(0b11);
        f();
        pmu::stop();
        let (x, y) = (pmu::read(0), pmu::read(1));
        serial_println!(
            "  {:<44} {:>10} {}, {} {}",
            "", x, a.name(), y, b.name()
        );
    }
}

/// Walks a pointer cycle through buffers of growing size.
///
/// This is the classic cache-hierarchy probe and it needs no PMU at all —
/// the latency per access jumps at each level boundary, so the curve draws
/// L1, L2, L3 and memory using nothing but a cycle counter. On hardware.
/// Under emulation there is no cache being modelled and the curve is flat,
/// which is itself worth seeing printed.
/// One pointer-chase measurement over a buffer. Cycles per access.
///
/// Split out of the sweep so the same probe can be used to compare a
/// core on its own against the same core with neighbours.
pub fn chase(buf: &mut [usize]) -> u64 {
    use alloc::vec::Vec;
    let stride = 64 / core::mem::size_of::<usize>();
    let slots = buf.len() / stride;
    if slots < 8 {
        return 0;
    }
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut rand = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut perm: Vec<usize> = (0..slots).collect();
    for i in (1..slots).rev() {
        let j = (rand() as usize) % i;
        perm.swap(i, j);
    }
    for k in 0..slots {
        buf[perm[k] * stride] = perm[(k + 1) % slots] * stride;
    }
    drop(perm);

    const HOPS: u64 = 300_000;
    let mut p = 0usize;
    for _ in 0..slots {
        p = buf[p];
    }
    let a = cycles();
    for _ in 0..HOPS {
        p = buf[p];
    }
    let took = cycles() - a;
    core::hint::black_box(p);
    took / HOPS
}

pub fn latency_sweep(buf: &mut [usize]) -> (u64, u64) {
    use alloc::vec::Vec;

    serial_println!("  pointer chase - latency by working set");
    let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
    let mut rand = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    // One slot per cache line, so each hop is a separate line.
    let stride = 64 / core::mem::size_of::<usize>();
    let mut bytes = 4 * 1024usize;
    let mut first = 0u64;
    let mut last = 0u64;

    while bytes <= buf.len() * core::mem::size_of::<usize>() {
        let slots = bytes / 64;
        if slots < 8 {
            bytes *= 4;
            continue;
        }

        // The permutation is built in its own array. The first version of
        // this wrote the links into the same buffer it was reading the
        // shuffle from, so the two corrupted each other and produced a
        // short cycle - which read as 4-cycle L1 latency at every size,
        // because that is exactly what a short cycle is.
        let mut perm: Vec<usize> = (0..slots).collect();
        // Sattolo's algorithm: guarantees one single cycle of full length,
        // where a plain shuffle would give several shorter ones.
        for i in (1..slots).rev() {
            let j = (rand() as usize) % i;
            perm.swap(i, j);
        }

        for k in 0..slots {
            buf[perm[k] * stride] = perm[(k + 1) % slots] * stride;
        }
        drop(perm);

        const HOPS: u64 = 200_000;
        let mut p = 0usize;
        // Warm the translation structures without timing them.
        for _ in 0..slots {
            p = buf[p];
        }
        let a = cycles();
        for _ in 0..HOPS {
            p = buf[p];
        }
        let took = cycles() - a;
        core::hint::black_box(p);

        let per = took / HOPS;
        if first == 0 {
            first = per;
        }
        last = per;
        serial_println!("    {:>6} KiB   {:>5} cycles per access", bytes / 1024, per);
        bytes *= 4;
    }
    (first, last)
}

/// What an address-space switch costs, in cycles, measured rather than
/// argued about.
///
/// The question this answers: when the processor throws away its cached
/// translations - which it does on every switch between address spaces
/// unless it is tagging them - how much does the next program pay to
/// refill them?
///
/// The method separates translations from data, which is the only way
/// the number means anything. A chain of pointers is laid out one link
/// per 4 KiB page, so following it needs one translation per page and
/// touches one cache line per page. With a few thousand pages that is a
/// few hundred kilobytes of data - small enough to stay in L2 across
/// every run - while the translation footprint is the whole chain. So
/// the difference between following it with the translations cached and
/// following it just after a flush is the refill cost and almost nothing
/// else.
///
/// The chain is walked in a shuffled order rather than in address order,
/// because a walk straight up through memory is exactly what the
/// hardware prefetcher and the page-table walker are built to hide. A
/// stride of 1009 pages - prime, so it visits every page before
/// repeating - defeats that cheaply.
///
/// Reading the result: the per-page cost should stay roughly flat while
/// the whole chain fits in the processor's translation buffer, and then
/// fall away once it does not - because beyond that size the warm case
/// is missing too, and a flush takes away something that was already
/// gone. Where it falls away is this machine's TLB capacity, measured
/// instead of looked up.
/// How many pages the window below holds, once boot has mapped them.
/// Zero until then, which is how the shell command knows to say so
/// rather than read unmapped memory.
static PAGES: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Somewhere nothing else uses. Sixteen megabytes of it.
    ///
/// Two goes at picking this were wrong, both quietly.
///
/// 0x5555 is where the cache-latency measurement that runs immediately
/// before this one maps its buffer, and it leaves it mapped - so every
/// page here came back already mapped and nothing was measured. The
/// addresses in this kernel are chosen by hand and there is no list of
/// which are taken: 0x4444 is the heap, 0x5555 and 0x6666 are in
/// main.rs, 0x7777 is where device registers go.
///
/// Then 0x8888, which is worse, because it is not a valid address at
/// all. Only the low 48 bits of a pointer are translated and the rest
/// must repeat bit 47 - so with bit 47 set, which 0x8888 has, the
/// address has to be written 0xFFFF_8888_0000_0000 or the processor
/// refuses it. That is why every window in this kernel is below
/// 0x8000_0000_0000, and not by accident.
const WINDOW: u64 = 0x_3333_0000_0000;
const MOST: usize = 4096;
/// Prime, so stepping by it reaches every page before repeating.
const STRIDE: usize = 1009;

/// Maps the pages the measurement walks. Once, at boot, because it needs
/// a page mapper and the shell has none - and because leaving them
/// mapped is what lets the measurement be re-run from the prompt.
pub fn flush_cost_prepare(
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
    frames: &mut (impl x86_64::structures::paging::FrameAllocator<
        x86_64::structures::paging::Size4KiB,
    > + ?Sized),
) {
    use x86_64::structures::paging::{Mapper, Page, PageTableFlags, Size4KiB};
    use x86_64::VirtAddr;

    // Each page gets its own 4 KiB frame deliberately: a program's memory
    // is mapped this way, and a measurement taken on the kernel's own
    // heap would be taken through 2 MiB entries, where sixteen megabytes
    // needs eight translations instead of four thousand and there is
    // nothing to measure.
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
    let mut mapped = 0usize;
    while mapped < MOST {
        let Some(frame) = frames.allocate_frame() else {
            serial_println!("  ran out of frames after {}", mapped);
            break;
        };
        let page: Page<Size4KiB> =
            Page::containing_address(VirtAddr::new(WINDOW + (mapped as u64) * 4096));
        match unsafe { mapper.map_to(page, frame, flags, frames) } {
            Ok(flush) => flush.flush(),
            Err(e) => {
                serial_println!("  page {} would not map: {:?}", mapped, e);
                break;
            }
        }
        mapped += 1;
    }
    PAGES.store(mapped, core::sync::atomic::Ordering::SeqCst);
}

/// Runs the measurement and prints it.
///
/// Separate from the mapping so it can be run again from the prompt.
/// Boot prints it once into the log, and the log is the only copy if the
/// screen has scrolled past - which it does, because there is no
/// scrollback yet.
pub fn flush_cost() {
    use x86_64::registers::control::{Cr3, Cr3Flags};

    serial_println!("");
    serial_println!("  ---- what a flushed translation buffer costs ----");

    let mapped = PAGES.load(core::sync::atomic::Ordering::SeqCst);
    if mapped < 64 {
        serial_println!("  only {} page(s) mapped - nothing to measure with", mapped);
        return;
    }

    // Where page `n`'s link sits. The offset within the page matters as
    // much as the page does, and the first version got it wrong: every
    // link was at offset zero, so all four thousand addresses differed
    // only above bit 11.
    //
    // A cache picks its set out of the middle bits of the address - bits
    // 6 to 11 for a 32 KiB eight-way L1 with 64-byte lines, 6 to 15 for
    // a 512 KiB L2. With offset zero, bits 6 to 11 are always zero, so
    // every link in the chain landed in *one* L1 set with eight ways to
    // share, and in sixteen L2 sets. The chain thrashed the cache
    // against itself and the measurement was dominated by conflict
    // misses, which is why its own numbers were not monotonic: three
    // thousand pages took longer than four thousand.
    //
    // Stepping the offset by one cache line per page spreads them: the
    // offset supplies sets 0..63 and the page number the rest, which
    // covers every set in both levels. Then the data stays cached, only
    // the translations are thrown away, and the difference is the thing
    // this is for.
    let at = |page: usize| -> *mut usize {
        let within = (page * 64) % 4096;
        (WINDOW as usize + page * 4096 + within) as *mut usize
    };


    serial_println!("  Only meaningful on real hardware. Under a hypervisor a write to");
    serial_println!("  CR3 is an exit into the host, which costs more than the refill");
    serial_println!("  being measured, and the emulator's own translation buffer is");
    serial_println!("  nothing like the guest's.");
    serial_println!("");
    serial_println!("     pages     kept    flushed   difference   per page   spread");
    for &count in &[64usize, 256, 512, 1024, 1536, 2048, 2560, 3072, 3584, 4096] {
        if count > mapped {
            continue;
        }
        // The chain: every page points at the next one in shuffled
        // order, and the last points back at the first.
        let mut where_now = 0usize;
        for _ in 0..count {
            let next = (where_now + STRIDE) % count;
            unsafe { at(where_now).write_volatile(at(next) as usize) };
            where_now = next;
        }

        // Interrupts off for the timed part. A timer tick landing inside
        // one run shows up as a sample far above the floor, and the
        // harness takes the minimum so it would survive - but a tick
        // also leaves the handler's own translations in the buffer,
        // which is the one thing this is trying to measure the absence
        // of.
        let follow = || {
            x86_64::instructions::interrupts::without_interrupts(|| {
                let mut p = at(0);
                for _ in 0..count {
                    p = unsafe { p.read_volatile() } as *mut usize;
                }
                core::hint::black_box(p);
            })
        };

        // Kept: the harness calls this many times over, so after the
        // first the translations are already there.
        let kept = bench(&alloc::format!("  {} pages, translations kept", count),
                         count as u64, follow);
        // Flushed: a write to CR3 with the value it already holds, which
        // is exactly what a switch between address spaces does.
        let flushed = bench(&alloc::format!("  {} pages, after a flush", count),
                            count as u64, || {
            let (frame, _) = Cr3::read();
            unsafe { Cr3::write(frame, Cr3Flags::empty()) };
            follow();
        });

        let difference = flushed.min.saturating_sub(kept.min);
        // How far the median sits above the floor, as a percentage. The
        // floor is the honest number for deterministic code, but a wide
        // spread means the runs were not measuring the same thing twice
        // - and then the difference between two floors is not evidence
        // of anything. Printed rather than judged here, because a reader
        // can see 200% and know to disbelieve the row.
        let spread = if kept.min > 0 {
            (kept.median.saturating_sub(kept.min)) * 100 / kept.min
        } else {
            0
        };
        serial_println!("  {:>8}  {:>7}  {:>9}  {:>11}  {:>9}  {:>6}%",
            count, kept.min, flushed.min, difference, difference / count as u64, spread);
    }

    serial_println!("");
    serial_println!("  The last column is what one page's translation costs to fetch");
    serial_println!("  again. Multiply by the pages a program touches between switches");
    serial_println!("  to get what a switch costs it.");
    serial_println!("");
    serial_println!("  It should fall towards zero at the right-hand end. That is not");
    serial_println!("  the flush getting cheaper - it is the buffer running out of room,");
    serial_println!("  so the kept case is missing too and the flush takes away");
    serial_println!("  something that had already gone. Where it starts falling is this");
    serial_println!("  processor's capacity for 4 KiB translations.");
    serial_println!("");
    serial_println!("  The spread column is how far the median run sat above the");
    serial_println!("  fastest one. A wide spread means the runs were not doing the");
    serial_println!("  same work twice, and the difference between two floors is then");
    serial_println!("  not evidence of anything - disbelieve that row.");
    counted_by_the_hardware();

    serial_println!("");
    serial_println!("  Past the capacity the kept column stops being orderly: a cyclic");
    serial_println!("  walk a little larger than a set-associative structure misses on");
    serial_println!("  every access, while a much larger one spreads across the sets");
    serial_println!("  and does slightly better. So the rows above the knee are not");
    serial_println!("  monotonic and are not meant to be. The rows below it are the");
    serial_println!("  ones that answer anything.");
}


/// The same question, asked of the hardware instead of inferred from a
/// stopwatch.
///
/// Subtracting one timing from another gives the refill cost only if
/// everything else about the two runs is identical, and past a few
/// hundred pages it is not: one link per page means the chain's data
/// grows with its translation footprint, so both walks end up bound by
/// second-level cache latency and the part being measured is a small
/// share of a large number. The difference repeats to within a percent
/// and still bounces by a factor of three between neighbouring sizes,
/// which is what a small signal under a large one looks like.
///
/// A counter does not have that problem. It counts translation reloads,
/// so the answer is the thing itself rather than the gap between two
/// proxies for it.
///
/// And it checks itself. Walking a chain of N pages with the buffer
/// emptied first must reload about N translations - that number is known
/// before the counter is read, from the shape of the test. An event
/// number read out of a manual and typed in wrong produces a plausible
/// number with nothing to compare it against; here there is something to
/// compare it against, which is the only reason the result below can be
/// believed at all.
fn counted_by_the_hardware() {
    use x86_64::registers::control::{Cr3, Cr3Flags};

    let Some(pmu) = crate::pmu::amd() else {
        return;
    };
    let mapped = PAGES.load(core::sync::atomic::Ordering::SeqCst);
    if mapped < 64 {
        return;
    }

    serial_println!("");
    serial_println!("  ---- the same, counted by the hardware ----");
    serial_println!("  {} AMD counter(s){}", pmu.counters,
        if pmu.extended { ", the extended block" } else { ", the original four" });

    let at = |page: usize| -> *mut usize {
        let within = (page * 64) % 4096;
        (WINDOW as usize + page * 4096 + within) as *mut usize
    };

    // One counter, reprogrammed between questions rather than four at
    // once, because nothing else here needs them and a single counter
    // cannot disagree with itself about when the region started.
    let measure = |event: crate::pmu::AmdEvent, count: usize, flush_first: bool| -> (u64, u64) {
        let mut cycles = [0u64; 5];
        let mut events = [0u64; 5];
        for round in 0..5 {
            unsafe { crate::pmu::amd_program(&pmu, 0, event) };
            x86_64::instructions::interrupts::without_interrupts(|| unsafe {
                if flush_first {
                    let (frame, _) = Cr3::read();
                    Cr3::write(frame, Cr3Flags::empty());
                }
                crate::pmu::amd_run(&pmu, 0, true);
                let started = crate::time::cycles();
                let mut p = at(0);
                for _ in 0..count {
                    p = p.read_volatile() as *mut usize;
                }
                core::hint::black_box(p);
                cycles[round] = crate::time::cycles() - started;
                crate::pmu::amd_run(&pmu, 0, false);
                events[round] = crate::pmu::amd_read(&pmu, 0);
            });
        }
        cycles.sort_unstable();
        events.sort_unstable();
        (cycles[2], events[2])
    };

    // Does the counter count at all? If cycles-not-halted comes back
    // zero, nothing below means anything and saying so is the whole of
    // what this can report.
    let (spent, ticked) = measure(crate::pmu::CYCLES, 1024, false);
    if ticked == 0 {
        serial_println!("  the counters read zero - they are not running, so nothing");
        serial_println!("  below would mean anything and none of it is reported.");
        return;
    }
    serial_println!("  counters live: {} cycles by the counter over {} by the clock",
        ticked, spent);

    // Counted as *walks*, not as reloads.
    //
    // The reload count was the first thing measured and it came back the
    // same flushed or not, which looked like the counter being wrong and
    // was the counter being right: the first-level buffer holds 64
    // entries, so a chain of 256 pages misses it on every access either
    // way. What a flush changes is not whether the first level has the
    // translation - it never does - but whether the second level does,
    // or whether the processor has to walk four levels of page table to
    // find it. That walk is the cost, and it has its own unit mask,
    // identified below by what it does rather than by a table.
    serial_println!("");
    serial_println!("     pages    walks kept   walks flushed   expected   cycles per walk");
    for &count in &[256usize, 1024, 2048, 3072, 4096] {
        if count > mapped {
            continue;
        }
        // Rebuild the chain for this length.
        let mut where_now = 0usize;
        for _ in 0..count {
            let next = (where_now + STRIDE) % count;
            unsafe { at(where_now).write_volatile(at(next) as usize) };
            where_now = next;
        }

        let event = crate::pmu::L1_DTLB_RELOAD_4K_L2_MISS;
        let (kept_cycles, kept_walks) = measure(event, count, false);
        let (flush_cycles, flush_walks) = measure(event, count, true);

        let extra_walks = flush_walks.saturating_sub(kept_walks);
        let extra_cycles = flush_cycles.saturating_sub(kept_cycles);
        let each = if extra_walks > 0 { extra_cycles / extra_walks } else { 0 };
        serial_println!("  {:>8}  {:>12}  {:>15}  {:>9}  {:>15}",
            count, kept_walks, flush_walks, count, each);
    }

    // Which unit mask means what, decided by what the bits do rather
    // than by what a table says they do.
    //
    // This is here because the first attempt took the eight bits of this
    // event's unit mask from documentation and got a split that did not
    // add up to the total it was split from. Rather than find better
    // documentation: the test knows what should happen. Walking a chain
    // longer than the first-level buffer but shorter than the second
    // means every access reloads the first level - which is why the
    // reload totals above are the same flushed or not - and the
    // difference is where the reload comes *from*. Emptying the buffer
    // forces a walk down the page tables; not emptying it does not.
    //
    // So the bit that reads near zero when nothing was flushed and near
    // the page count when something was is the one that counts walks.
    // No manual required, and the answer is checkable against a number
    // known in advance.
    serial_println!("");
    serial_println!("  ---- which unit mask is which, by experiment ----");
    let count = 2048.min(mapped);
    let mut where_now = 0usize;
    for _ in 0..count {
        let next = (where_now + STRIDE) % count;
        unsafe { at(where_now).write_volatile(at(next) as usize) };
        where_now = next;
    }
    serial_println!("  {} pages, so {} reloads expected either way", count, count);
    serial_println!("     umask   translations kept   after a flush   reads as");
    let mut sum_kept = 0u64;
    let mut sum_flushed = 0u64;
    for bit in 0..8u8 {
        let umask = 1u8 << bit;
        let event = crate::pmu::AmdEvent { event: 0x045, umask, name: "" };
        let (_, kept) = measure(event, count, false);
        let (_, flushed) = measure(event, count, true);
        sum_kept += kept;
        sum_flushed += flushed;
        // A tenth of the page count is the line between "this bit is
        // where the traffic went" and "this bit saw nothing".
        let floor = (count as u64) / 10;
        let reads = if kept <= floor && flushed <= floor {
            "nothing"
        } else if flushed > kept.saturating_mul(2) {
            "the walks a flush forces"
        } else if kept > flushed.saturating_mul(2) {
            "entries the second level still had"
        } else {
            "reloads either way, so not about the flush"
        };
        serial_println!("  {:>8}  {:>17}  {:>14}  {}",
            alloc::format!("{:#04x}", umask), kept, flushed, reads);
    }
    let (_, all_kept) = measure(crate::pmu::L1_DTLB_RELOAD, count, false);
    let (_, all_flushed) = measure(crate::pmu::L1_DTLB_RELOAD, count, true);
    serial_println!("      0xff  {:>17}  {:>14}  every bit at once", all_kept, all_flushed);
    serial_println!("     bits summed: {} kept, {} flushed", sum_kept, sum_flushed);
    if all_flushed > 0 && (sum_flushed > all_flushed + all_flushed / 8
        || sum_flushed + all_flushed / 8 < all_flushed)
    {
        serial_println!("  The eight bits do not sum to all eight set, so this event's");
        serial_println!("  unit mask is not eight independent categories and the rows");
        serial_println!("  above cannot be read as a breakdown.");
    }
}

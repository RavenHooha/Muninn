//! Runs the kernel's interrupt-tree driver on this computer.
//!
//! The driver is `kernel/src/nvintr.rs` and this builds **that file** -
//! not a copy. A copy drifts, and a bug that only exists in the copy is
//! worse than no harness at all. Same arrangement as `tools/amlcheck`,
//! for the same reason and after the same lesson.
//!
//! Why it exists: in one day this driver grew two storm guards that
//! would each have masked the tree at the moment the card started
//! working, a vector that was enabled before it was claimed, a test
//! that cleared other engines' pending interrupts, and a listening
//! window that exited in microseconds on the driver's own signal. Every
//! one of them was found by a person reading the code, hours apart,
//! after a reboot that cost a working display. None of them needed a
//! card to find.
//!
//! The emulator cannot help: QEMU has no GA106 in it, so the two
//! GPU checks that run in the suite are pure arithmetic against
//! NVIDIA's headers and everything else prints "no NVIDIA display
//! adapter on this machine". This is the part that can be tested
//! without one.
//!
//!     cargo run -p intrcheck
//!
//! What it cannot test: the firmware handshake, the signed boot, the
//! sequencer, and whether this card behaves as its documentation says.
//! Those need the laptop. This covers the logic, which is where the
//! bugs have actually been.

mod model;

#[path = "../../../kernel/src/nvintr.rs"]
mod nvintr;

use std::sync::atomic::{AtomicUsize, Ordering};

static PASSED: AtomicUsize = AtomicUsize::new(0);
static FAILED: AtomicUsize = AtomicUsize::new(0);

fn check(name: &str, ok: bool, detail: String) {
    if ok {
        PASSED.fetch_add(1, Ordering::Relaxed);
        println!("  [ok  ] {:<44} {}", name, detail);
    } else {
        FAILED.fetch_add(1, Ordering::Relaxed);
        println!("  [FAIL] {:<44} {}", name, detail);
    }
}

/// A window address the model ignores but the driver needs non-zero.
const WINDOW: u64 = 0x1_0000_0000;
const GSP: usize = 155;

fn bring_up() {
    model::reset();
    assert!(nvintr::start(WINDOW, 0x100_0000));
    nvintr::quieten();
    assert!(nvintr::also_clear(GSP, model::IRQSCLR, 1 << 6));
    assert!(nvintr::rearm_at(model::REARM));
    assert!(nvintr::retrigger_at(model::RETRIGGER));
}

/// Deliver whatever the card has to send, running the real handler.
fn deliver() -> usize {
    let mut n = 0;
    while model::take_message() {
        nvintr::serviced();
        n += 1;
        if n > 50_000 {
            break;
        }
    }
    n
}

fn main() {
    println!("intrcheck: the kernel's own nvintr.rs, against a model of the \
block\n");

    // ---- the register semantics the driver assumes -------------------
    bring_up();
    nvintr::arm(GSP);
    let (status, enabled) = model::with(|b| (b.status[4], b.enabled[4]));
    check("arming enables and clears", status & (1 << 27) == 0
        && enabled & (1 << 27) != 0,
        format!("leaf 4 status {:#010x}, enables {:#010x}", status, enabled));

    // The ordering bug that was live until an agent read the file.
    //
    // The window is a few instructions wide and invisible from outside
    // the driver - so the model watches from inside the write that
    // opens it: when a vector is newly enabled, is it already claimed?
    let unclaimed = model::with(|b| b.enabled_unclaimed);
    check("claimed before enabled", unclaimed == 0,
        format!("{} vector(s) enabled while unclaimed - a message in that \
            window re-arms the pci side and clears nothing", unclaimed));

    // ---- what the driver must not touch ------------------------------
    bring_up();
    model::with(|b| {
        b.owned_by_driver[4] = 1 << 27;
        // The display and an unenabled engine, pending and not ours.
        b.status[4] |= 1 << 26;
        b.status[5] = 0x1ee;
    });
    nvintr::arm(GSP);
    model::firmware_signals();
    model::with(|b| b.top_enabled = 0xf);
    let passes = deliver();
    let (left4, left5, foreign) =
        model::with(|b| (b.status[4], b.status[5], b.foreign_clears));
    check("clears only what it owns", foreign == 0
        && left4 & (1 << 26) != 0 && left5 == 0x1ee,
        format!("{} pass(es); display bit and leaf 5 survived, {} foreign \
            clear(s)", passes, foreign));

    // ---- once per edge -----------------------------------------------
    bring_up();
    nvintr::arm(GSP);
    model::with(|b| b.top_enabled = 0xf);
    let mut delivered = 0;
    for _ in 0..5 {
        model::firmware_signals();
        delivered += deliver();
    }
    let rearms = model::with(|b| b.rearms);
    check("re-arms the pci side every time", delivered == 5 && rearms >= 5,
        format!("{} of 5 signals delivered, {} re-arm(s)", delivered, rearms));

    // The failure this models is the one that cost a whole day: a
    // driver that never re-arms gets exactly one interrupt and then
    // silence that looks like a dead card.
    bring_up();
    nvintr::arm(GSP);
    model::with(|b| b.top_enabled = 0xf);
    assert!(nvintr::rearm_at(0xDEAD_0000) == false || true);
    model::reset();
    assert!(nvintr::start(WINDOW, 0x100_0000));
    nvintr::quieten();
    nvintr::arm(GSP);
    model::with(|b| b.top_enabled = 0xf);
    let mut without = 0;
    for _ in 0..5 {
        model::firmware_signals();
        while model::take_message() {
            // No handler registrations at all: clear the leaf by hand,
            // the way a driver that did not know about the re-arm would.
            nvintr::clear(4, 1 << 27);
            without += 1;
            break;
        }
    }
    check("without the re-arm, exactly one arrives", without == 1,
        format!("{} message(s) in five signals - the symptom this driver had \
            for a day", without));

    // A pass that finds nothing of ours must still re-arm, and the
    // reason is the whole point: the PCI side carries one message per
    // edge, so a handler that skips the re-arm on its quiet path is as
    // silent afterwards as a dead card and much harder to diagnose.
    //
    // This check exists because the harness did not have it, the bug
    // was reintroduced deliberately to see whether the harness noticed,
    // and it did not. Fifteen of fifteen against a driver that would
    // have gone deaf on the first spurious interrupt.
    bring_up();
    nvintr::arm(GSP);
    model::with(|b| {
        b.top_enabled = 0xf;
        b.owned_by_driver[4] = 1 << 27;
        // Somebody else's vector, enabled and pending: an interrupt
        // this driver is obliged to take and has nothing to do about.
        b.status[0] = 1;
        b.enabled[0] = 1;
    });
    model::take_message();
    nvintr::serviced();
    let armed_after_empty = model::with(|b| b.pci_armed);
    // The foreign vector goes quiet now. Left pending it asserts for
    // ever, nobody can clear it, and the driver's own empty-pass guard
    // correctly masks the tree after a thousand - which is the guard
    // working and not the thing under test. The first version of this
    // check left it set and then blamed the driver for the 1001 passes
    // that followed.
    model::with(|b| {
        b.status[0] = 0;
        b.enabled[0] = 0;
    });
    // And then a real one, which can only arrive if the quiet pass
    // left the door open.
    model::firmware_signals();
    let after_empty = deliver();
    check("a quiet pass still re-arms", armed_after_empty && after_empty == 1,
        format!("pci armed after an empty pass: {}; the next real signal \
            delivered {} time(s)", armed_after_empty, after_empty));

    // ---- the storm guards --------------------------------------------
    // A working card: many passes, each with something of ours, and the
    // window closed by whoever is watching. The tree must survive.
    bring_up();
    nvintr::arm(GSP);
    model::with(|b| b.top_enabled = 0xf);
    let mut busy = 0;
    for round in 0..40 {
        for _ in 0..500 {
            model::firmware_signals();
            busy += deliver();
        }
        // What `drain_until` does on entry.
        nvintr::close_the_window();
        let _ = round;
    }
    check("a busy card is not mistaken for a storm", !nvintr::stormed()
        && busy == 20_000,
        format!("{} passes across 40 windows, stormed {}", busy,
            nvintr::stormed()));

    // The same traffic with nobody closing the window is what the
    // driver did for half a day: the count accumulates and the tree is
    // masked in the middle of ordinary work.
    bring_up();
    nvintr::arm(GSP);
    model::with(|b| b.top_enabled = 0xf);
    let mut until_masked = 0;
    for _ in 0..20_000 {
        model::firmware_signals();
        until_masked += deliver();
        if nvintr::stormed() {
            break;
        }
    }
    check("without closing it, the guard eventually fires",
        nvintr::stormed(),
        format!("masked after {} pass(es) with nobody closing the window - \
            which is why drain_until closes it", until_masked));

    // A source nothing can acknowledge: the guard must fire, and must
    // leave the tree masked rather than spinning forever.
    bring_up();
    nvintr::arm(GSP);
    model::with(|b| {
        b.top_enabled = 0xf;
        b.level_source = true;
    });
    // Register a clear that goes nowhere, so the cause never clears.
    assert!(nvintr::also_clear(GSP, model::BASE + 0x1F00, 1 << 6));
    model::firmware_signals();
    let spun = deliver();
    check("an unacknowledgeable source is stopped", nvintr::stormed()
        && spun < 50_000,
        format!("{} pass(es) then masked, instead of forever", spun));

    // A storm trip must be recoverable, because nothing else puts the
    // subtrees back: TOP_EN_SET is written by the handler's normal exit
    // and by `quieten`, and `quieten` is unreachable once the tree is
    // up. Without recovery a trip leaves the tree silently off for the
    // life of the boot while the log keeps saying it is armed.
    bring_up();
    nvintr::arm(GSP);
    model::with(|b| {
        b.top_enabled = 0xf;
        b.level_source = true;
    });
    assert!(nvintr::also_clear(GSP, model::BASE + 0x1F00, 1 << 6));
    model::firmware_signals();
    deliver();
    let masked = model::with(|b| b.top_enabled) == 0 && nvintr::stormed();
    // Put it right the way the driver does, and check the card agrees.
    model::with(|b| {
        b.level_source = false;
        b.source = 0;
        b.status[4] = 0;
    });
    assert!(nvintr::also_clear(GSP, model::IRQSCLR, 1 << 6));
    nvintr::arm(GSP);
    let recovered = model::with(|b| b.top_enabled) == 0xf && !nvintr::stormed();
    model::firmware_signals();
    let after_storm = deliver();
    check("a storm is recoverable", masked && recovered && after_storm == 1,
        format!("masked {}, subtrees back {}, next signal delivered {} time(s)",
            masked, recovered, after_storm));

    // ---- the retrigger -------------------------------------------------
    bring_up();
    nvintr::arm(GSP);
    model::with(|b| b.top_enabled = 0xf);
    model::firmware_signals();
    deliver();
    let (retriggers, source) = model::with(|b| (b.retriggers, b.source));
    check("a handled pass retriggers", retriggers >= 1 && source == 0,
        format!("{} retrigger(s), falcon cause now {:#x} - cleared before the \
            leaf", retriggers, source));

    bring_up();
    nvintr::arm(GSP);
    model::with(|b| b.top_enabled = 0xf);
    // An interrupt with nothing of ours pending.
    model::with(|b| {
        b.status[0] = 1;
        b.enabled[0] = 1;
        b.owned_by_driver[0] = 0;
    });
    let before = model::with(|b| b.retriggers);
    let empties_before = nvintr::empty_passes();
    model::take_message();
    nvintr::serviced();
    let after = model::with(|b| b.retriggers);
    check("an empty pass does not retrigger", after == before
        && nvintr::empty_passes() > empties_before,
        format!("{} retrigger(s) on a pass that found nothing of ours - \
            retriggering one would be a loop", after - before));

    // ---- bounds --------------------------------------------------------
    bring_up();
    check("an offset past the window is refused",
        !nvintr::also_clear(GSP, 0x100_0000, 1 << 6)
        && !nvintr::rearm_at(0x100_0000) && !nvintr::retrigger_at(0x100_0000),
        "the handler cannot bounds-check, so registration does".to_string());
    check("a vector past the last one is refused",
        !nvintr::also_clear(nvintr::VECTORS, model::IRQSCLR, 1),
        format!("{} vectors on this part", nvintr::VECTORS));
    check("a window too small to hold the block is refused",
        !nvintr::start(WINDOW, 0x1000),
        format!("needs {:#x}", nvintr::LEAF_TRIGGER + 4));

    // ---- wake marks ----------------------------------------------------
    //
    // A wake-marked vector's delivery raises the flag the host wrapper
    // turns into a scheduler wake; an unmarked one does not, and the
    // flag reads once per taking.
    bring_up();
    nvintr::arm(GSP);
    nvintr::wake_on(GSP);
    model::with(|b| b.top_enabled = 0xf);
    model::firmware_signals();
    deliver();
    let first = nvintr::take_wake();
    let second = nvintr::take_wake();
    check("a wake-marked delivery raises the flag once",
        first && !second,
        format!("first take {}, second take {}", first, second));
    bring_up();
    nvintr::arm(GSP);
    model::with(|b| b.top_enabled = 0xf);
    model::firmware_signals();
    deliver();
    check("an unmarked delivery does not",
        !nvintr::take_wake(),
        "the same vector, serviced without the mark".to_string());

    // ---- the arithmetic ------------------------------------------------
    let mapping_ok = (0..nvintr::VECTORS).all(|v| {
        let (l, b) = (nvintr::leaf_of(v), nvintr::bit_of(v));
        l < nvintr::LEAVES && b.trailing_zeros() as usize == v % 32
            && nvintr::subtree_of(l) < nvintr::SUBTREES
    });
    check("every vector maps into the block", mapping_ok,
        format!("{} vectors, {} leaves, {} subtrees", nvintr::VECTORS,
            nvintr::LEAVES, nvintr::SUBTREES));
    check("vector 155 is leaf 4 bit 27",
        nvintr::leaf_of(GSP) == 4 && nvintr::bit_of(GSP) == 1 << 27
            && nvintr::subtree_of(4) == 2,
        "what the card's own interrupt table says".to_string());

    let (passed, failed) = (PASSED.load(Ordering::Relaxed),
                            FAILED.load(Ordering::Relaxed));
    println!("\n  ---- intrcheck: {} of {} ----", passed, passed + failed);
    if failed > 0 {
        std::process::exit(1);
    }
}

//! `gpu display`: what the display engine is showing, the firmware's
//! account of it, and taking it over, a step at a time (design/DISPLAY.md,
//! section 7). The first two steps change nothing. Each of the others runs
//! only when the one before it went well, says what it found, saves the log
//! before and after, and asks whether the screen can be read: with no
//! answer it goes back to the picture the UEFI set up, and with none to that
//! either it turns the machine off.

use crate::commands::{desktop_card, status_name, with_firmware_within, Firmware};
use crate::display::*;
use crate::gsp::alloc::{OUR_DEVICE, OUR_PREFIX};
use crate::gsp::regs::pramin;
use crate::nvidia::{answered, show, Card};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use ::core::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};

pub fn command(words: &[&str], ctx: &mut crate::shell::Ctx) {
    let Some(card) = desktop_card() else {
        crate::log_println!("  display: the desktop holds no card");
        return;
    };
    // One at a time, whichever terminal it is typed in: a step holds what the
    // display was given while it runs.
    if BUSY.swap(true, SeqCst) {
        crate::println!("  display: a step is running");
        return;
    }
    let seen = match words {
        [] => { read(&card); true }
        ["ask"] => { ask(&card); true }
        ["on"] => on(&card),
        ["flips", how @ ("on" | "off")] => {
            if *how == "on" { may_flip(); } else { still(); }
            crate::println!("  display: the desktop {}", if FLIPS.load(SeqCst) { "flips between two screens" }
                else { "copies its frames to the glass" });
            true
        }
        [step] if *step == "ours" || STEPS.iter().any(|s| s.0 == *step) => take_step(&card, step, true),
        _ => { crate::println!("  gpu display [ask | on | flips on | flips off | take | core | window | same | desktop | ours]"); true }
    };
    BUSY.store(false, SeqCst);
    if !seen {
        crate::log_println!("  display: nobody can read the screen; turning the machine off");
        crate::commands::poweroff(&[], ctx);
    }
}

/// The desktop put on memory of ours as it starts, before it has drawn
/// anything and while the boot's text is on the panel: the same steps as
/// `gpu display on`, watched for a few frames each instead of a fifth of a
/// second, and nobody asked. False, with the panel where it was, when one
/// does not go well. `gpu booter 0 uefi` leaves it out.
///
/// The console follows in `settle_at_boot`, when BAR1 reaches the memory.
pub fn at_boot() -> bool {
    let Some(card) = desktop_card() else { return false };
    if crate::commands::glass().is_none() || BUSY.swap(true, SeqCst) {
        return false;
    }
    let began = crate::time::cycles();
    crate::serial::save_now("before the display is taken at boot");
    BRIEF.store(true, SeqCst);
    let good = begin(&card).is_some_and(|mut o| {
        // All but the last, which has the desktop on the glass already.
        let mut good = STEPS[..ANSWERS].iter().all(|(name, step)| {
            let good = step(&card, &mut o);
            crate::log_println!("  display: at boot, {} {}", name, if good { "went well" } else { "DID NOT GO WELL" });
            good
        });
        if good {
            good = move_desktop(&card, &mut o);
        } else if o.window.is_some() {
            show_at(&card, &mut o, 0, true);
        }
        // The last step is over when the console has followed.
        o.reached = good.then_some(ANSWERS);
        *OURS.lock() = Some(o);
        good
    });
    BRIEF.store(false, SeqCst);
    BUSY.store(false, SeqCst);
    crate::log_println!("  display: at boot, {} after {} ms", if good { "the desktop is on memory of ours" }
        else { "LEFT AS THE UEFI HAD IT" }, crate::time::ms_since(began));
    crate::serial::save_now("after the display was taken at boot");
    good
}

/// The console after the desktop, and the first picture's memory cleared.
pub fn settle_at_boot() {
    let Some(card) = desktop_card() else { return };
    if BUSY.swap(true, SeqCst) {
        return;
    }
    let good = settle(&card);
    if let Some(o) = OURS.lock().as_mut() {
        o.reached = good.then_some(STEPS.len());
    }
    if good {
        may_flip();
    }
    BUSY.store(false, SeqCst);
    crate::log_println!("  display: at boot, the console {}; the desktop {}", if good { "followed" } else { "DID NOT FOLLOW" },
        if FLIPS.load(SeqCst) { "flips" } else { "copies its frames" });
}

/// The desktop shows a frame by pointing the panel at it, and copies none.
static FLIPS: AtomicBool = AtomicBool::new(false);
/// The compositor is at it.
static IN_FLIP: AtomicBool = AtomicBool::new(false);
/// One was not taken: which screen the panel shows has to be asked, and
/// nothing flips again this boot.
static LOST: AtomicBool = AtomicBool::new(false);

/// Flips from now on, where everything they need is there.
fn may_flip() {
    if SHOWS_OURS.load(SeqCst) && ON_GLASS.load(SeqCst) && !LOST.load(SeqCst) && crate::commands::two_screens() {
        FLIPS.store(true, SeqCst);
    }
}

/// No flip is under way after this and none comes: the window is whoever's
/// asks. What is on the glass stays there, and frames are copied to it.
fn still() {
    FLIPS.store(false, SeqCst);
    let began = crate::time::cycles();
    while IN_FLIP.load(SeqCst) && crate::time::ms_since(began) < 3000 {
        rest(1);
    }
}

/// For a panic, which has stopped the desktop: a flip under way is over, or
/// a few frames have gone by. No lock, no sleep.
pub fn let_a_flip_end() {
    let began = crate::time::cycles();
    while IN_FLIP.load(SeqCst) && crate::time::us_since(began) < 20_000 {
        ::core::hint::spin_loop();
    }
}

pub enum Flip {
    /// On the glass, so many microseconds after it was asked for.
    Shown(u64),
    /// Nothing was asked for: the frame is to be copied.
    NotNow,
    /// Asked for, and not taken in time.
    Lost,
}

/// Point the panel at the card's address `at` and wait until it shows that,
/// asleep: the blank after next at the latest. For the compositor alone.
pub fn flip(card: &Card, at: u64) -> Flip {
    // In this order, and `still` in the other: one of the two sees the other.
    IN_FLIP.store(true, SeqCst);
    let how = if FLIPS.load(SeqCst) && crate::commands::desktop_runs() { flip_now(card, at) } else { Flip::NotNow };
    IN_FLIP.store(false, SeqCst);
    how
}

fn flip_now(card: &Card, at: u64) -> Flip {
    let sent = OURS.lock().as_mut().and_then(|o| {
        let taken = o.notifier();
        // Before it is asked for: a panic from here on is read there.
        words_go_to(at);
        let note = send(card, o, &flip_words(at, taken).0);
        if note.is_none() {
            shown_at(card).map(words_go_to);
        }
        Some((note?, o.put * 4))
    });
    let Some((note, put)) = sent else { return Flip::NotNow };
    let (began, mut told) = (crate::time::cycles(), false);
    loop {
        rest(1);
        let us = crate::time::us_since(began);
        if begun(pramin::read(card, note).unwrap_or(0)) {
            return Flip::Shown(us);
        }
        if us > 100_000 {
            if told {
                break;
            }
            told = true;
            crate::log_println!("  display: a flip to {:#x} is not taken after {} us", at, us);
            unstick(card, put);
        }
    }
    LOST.store(true, SeqCst);
    FLIPS.store(false, SeqCst);
    if let Some(at) = shown_at(card) {
        words_go_to(at);
    }
    crate::log_println!("  display: NO MORE FLIPS this boot; the panel shows {:x?}, the channel is at {} of {:#x}, \
        exception {}", shown_at(card), show(card.read(0x69_0004)), put, show(card.read(0x61_102c)));
    Flip::Lost
}

/// The console and a panic draw to that screen when they next draw to one.
/// Nothing else is a screen: BAR1 maps nothing at the UEFI's picture's own
/// address.
fn words_go_to(at: u64) {
    if let Some((_, bar, _)) = crate::nvidia::bar1().filter(|_| crate::commands::is_a_screen(at)) {
        // The pool is mapped at its own addresses, and both screens are of it.
        unsafe { crate::screen::will_be_at(bar + at) };
    }
}

fn flip_words(at: u64, taken: Notifier) -> Push {
    crate::display::flip(Surface { name: ALL, at }, taken)
}

/// Where the memory the panel shows begins, once a flip has been lost: it
/// may still be taken later.
pub fn after_a_lost_flip(card: &Card) -> Option<u64> {
    let at = if LOST.load(SeqCst) { shown_at(card) } else { None };
    at.map(words_go_to);
    at
}

/// Where the memory the panel shows begins, as the window has it.
fn shown_at(card: &Card) -> Option<u64> {
    let offset = card.read(window_armed(0, OFFSET));
    answered(offset).then_some((offset as u64) << 8)
}

/// Looks are short, and the log is not saved between them.
static BRIEF: AtomicBool = AtomicBool::new(false);

fn save(why: &str) {
    if !BRIEF.load(SeqCst) {
        crate::serial::save_now(why);
    }
}

static BUSY: AtomicBool = AtomicBool::new(false);
/// The firmware may hold objects of the display's: made, or asked for with
/// no answer.
static HELD_BY_FIRMWARE: AtomicBool = AtomicBool::new(false);

fn wait(ms: u64) {
    let began = crate::time::cycles();
    while crate::time::us_since(began) < ms * 1000 {
        rest(5);
    }
}

fn rest(ms: u64) {
    crate::thread::arm(crate::thread::Wait::Until(crate::time::cycles() + crate::time::ms(ms)));
    crate::thread::sleep();
}

/// Whether the picture lives and nobody complained (section 5). Said before
/// and after anything that could change it. True when the head counts frames.
fn witness(card: &Card, why: &str) -> bool {
    let (before, began) = (card.read(0x61_6330), crate::time::cycles());
    // Eight frames or so, or thirty.
    wait(if BRIEF.load(SeqCst) { 50 } else { 200 });
    let (after, us) = (card.read(0x61_6330), crate::time::us_since(began));
    let frames = frames_between(before, after);
    let alive = answered(before) && answered(after) && frames > 0;
    crate::log_println!("  display: witness, {}: {} frame(s) in {} us, line {}, head mode {} - {}", why,
        frames, us, after & 0xffff, card.read(0x61_2078) >> 8 & 3,
        if alive { "the head counts" } else { "THE HEAD STANDS STILL" });
    crate::log_println!("  display:   window 0 offset {} context {} put {} get {}; states: core {} window {}",
        show(card.read(window_armed(0, OFFSET))), show(card.read(window_armed(0, CONTEXT_DMA_ISO))),
        show(card.read(0x69_0000)), show(card.read(0x69_0004)),
        show(card.read(0x61_0630)), show(card.read(0x61_0664)));
    for channel in 0..2u64 {
        let at = 0x61_1020 + 12 * channel;
        crate::log_println!("  display:   channel {} exception {} {} {}", channel, show(card.read(at)),
            show(card.read(at + 4)), show(card.read(at + 8)));
    }
    crate::log_println!("  display:   supervisor {} interrupts {} super {} blank enable {}",
        show(card.read(0x61_1c30)), show(card.read(0x61_1ec0)), show(card.read(0x61_07a8)),
        show(card.read(0x61_1d80)));
    alive
}

/// One table of methods, armed beside assembly. A method that is 0 in both
/// is only named. How many did not have the value they were due.
fn say_methods(card: &Card, what: &str, table: &[Method], armed: impl Fn(u32) -> u64,
               assembly: impl Fn(u32) -> u64) -> u32 {
    let mut zero = Vec::new();
    let mut wrong = 0;
    for Method(at, name, due) in table {
        let (a, b) = (card.read(armed(*at)), card.read(assembly(*at)));
        let as_due = due.map_or(true, |d| d == a);
        wrong += !as_due as u32;
        if (a, b) == (0, 0) && as_due {
            zero.push(*name);
            continue;
        }
        crate::log_println!("  display: {} {:#06x} {:<24} armed {} assembly {}{}", what, at, name, show(a),
            show(b), match due {
                Some(d) if !as_due => format!(" - {:#010x} was due", d),
                Some(_) => String::from(" - as due"),
                None => String::new(),
            });
    }
    crate::log_println!("  display: {} 0 in both: {}", what, zero.join(", "));
    wrong
}

/// The names the UEFI gave its memory, from its own table. The pieces with
/// their names, for whoever wants to look one up.
fn names(card: &Card) -> Vec<(Name, Piece)> {
    let (place, at) = (card.read(0x61_0010), card.read(0x61_0014));
    crate::log_println!("  display: instance memory: {} at {}", show(place), show(at));
    let mut found = Vec::new();
    if !answered(place) || !answered(at) || place & 0xb != 0x9 {
        crate::log_println!("  display:   not in the card's memory, or not in use: no names to read");
        return found;
    }
    let base = (at as u64) << 16;
    let read = |offset: u64| pramin::read(card, base + offset).filter(|v| answered(*v));
    for slot in 0..HASH_ENTRIES as u64 {
        let (Some(handle), Some(context)) = (read(slot * 8), read(slot * 8 + 4)) else {
            crate::log_println!("  display:   slot {} could not be read; stopping", slot);
            break;
        };
        let Some(name) = Name::read(handle, context) else { continue };
        let mut words = [0; 5];
        for (i, w) in words.iter_mut().enumerate() {
            // One at the very end has its last words past the end.
            if name.at as u64 + i as u64 * 4 < INSTANCE_BYTES {
                *w = read(name.at as u64 + i as u64 * 4).unwrap_or(0);
            }
        }
        let piece = Piece::read(words);
        if found.len() < 40 {
            crate::log_println!("  display:   slot {} name {:#010x} client {:#x} channel {} at {:#x}: {:x?}, \
                {:#x}-{:#x} in {}{}", slot, handle, name.client, name.channel, name.at, words, piece.first,
                piece.last, piece.place(),
                if hash_slot(name.client, name.channel, handle) as u64 == slot { "" }
                else { " - not the slot it hashes to" });
        }
        found.push((name, piece));
    }
    crate::log_println!("  display:   {} name(s)", found.len());
    found
}

fn read(card: &Card) {
    crate::serial::save_now("before reading the display engine");
    let counts = witness(card, "before reading");
    crate::log_println!("  display: owner {} lock {}", show(card.read(0x62_54e8)), show(card.read(0x62_5f04)));
    say_methods(card, "core", CORE, core_armed, core_assembly);
    let head_wrong = say_methods(card, "head 0", HEAD, core_armed, core_assembly);
    let window_wrong = say_methods(card, "window 0", WINDOW, |a| window_armed(0, a), |a| window_assembly(0, a));
    let other = card.read(window_armed(1, CONTEXT_DMA_ISO));
    crate::log_println!("  display: window 1 context dma, surface: {}", show(other));
    for sor in 0..4 {
        let v = card.read(core_armed(0x300 + sor * 0x20));
        if answered(v) && v & 0xff != 0 {
            let (heads, how) = output(v);
            crate::log_println!("  display: output {} has heads {:#x} by {}", sor, heads, how);
        }
    }
    let mode = Mode::of(|a| card.read(core_armed(a)));
    let names = names(card);

    let surface = card.read(window_armed(0, CONTEXT_DMA_ISO));
    let offset = card.read(window_armed(0, OFFSET));
    // Window 0 is channel 1.
    let base = names.iter().find(|(n, _)| n.handle == surface && n.channel == 1).map(|(_, p)| p.first);
    match mode {
        Some(m) => crate::println!("  display: head 0 is {}x{} at {}.{:03} Hz, {} of its words not as due",
            m.width, m.height, m.millihertz() / 1000, m.millihertz() % 1000, head_wrong),
        None => crate::println!("  display: head 0 has no mode"),
    }
    if surface == 0 || !answered(surface) || !answered(offset) {
        crate::println!("  display: window 0 names no surface: {} {}", show(surface), show(offset));
    } else {
        crate::println!("  display: window 0 shows {:#x} into {:#010x}, which {}; {} of its words not as due",
            (offset as u64) << 8, surface, match base {
                Some(b) => format!("begins at {:#x}", b),
                None => String::from("is a name not found"),
            }, window_wrong);
    }
    let still = witness(card, "after reading");
    crate::println!("  display: the head {}", if counts && still { "counts frames" } else { "STANDS STILL" });
    crate::serial::save_now("the display engine is read");
}

/// `NV04_DISPLAY_COMMON`, and the handle ours goes by.
const COMMON: u32 = 0x73;
const OUR_COMMON: u32 = OUR_PREFIX | 0xd73;

/// A status, or that none came: then nothing more is asked this boot.
fn heard(status: u32) -> u32 {
    if status == u32::MAX && !crate::commands::firmware_gone() {
        crate::commands::give_the_firmware_up();
    }
    status
}

/// Ask, and say how it went. The answer when it is one.
fn asked(fw: &mut Firmware, name: &str, cmd: u32, bytes: usize, words: &[(usize, u32)]) -> Option<Vec<u8>> {
    let p = params(bytes, words);
    // The two of the 0x2080 class are the firmware's own, for its own
    // client; the rest are for the display object.
    let (status, answer) = match cmd >> 16 {
        0x2080 => fw.internal(cmd, &p),
        _ => fw.control(OUR_COMMON, cmd, &p),
    };
    heard(status);
    let words: Vec<u32> = (0..bytes / 4).filter_map(|i| word(&answer, i * 4)).collect();
    crate::log_println!("  display: {} ({:#x}): {} {:x?}", name, cmd, status_name(status), words);
    (status == 0 && answer.len() >= bytes).then_some(answer)
}

fn ask(card: &Card) {
    if OURS.lock().is_some() {
        crate::println!("  display: the display object is in use; ask before `take`");
        return;
    }
    crate::serial::save_now("before asking the firmware about the display");
    let before = witness(card, "before asking");
    let made = with_firmware_within(2000, |fw| {
        let version = asked(fw, "ip version", 0x2080_0a4b, 4, &[]);
        let facts = asked(fw, "static info", 0x2080_0a01, 28, &[]);
        if version.is_none() || facts.is_none() {
            crate::println!("  display: the firmware will not speak of the display to its own client");
        }
        let status = fw.make(OUR_DEVICE, OUR_COMMON, COMMON, &[]);
        crate::println!("  display: the display object: {}", status_name(status));
        if status != 0 {
            return false;
        }
        asked(fw, "heads", 0x73_0102, 12, &[]);
        asked(fw, "head mask", 0x73_0287, 8, &[]);
        let at = |a: &Option<Vec<u8>>, i| a.as_ref().and_then(|a| word(a, i)).unwrap_or(0);
        let supported = at(&asked(fw, "displays there can be", 0x73_0120, 12, &[]), 4);
        // 1 at 4: from what is known already, without asking the cables.
        let there = at(&asked(fw, "displays there are", 0x73_0122, 16, &[(4, 1), (8, supported)]), 8);
        let lit = at(&asked(fw, "displays lit at boot", 0x73_0166, 8, &[]), 4);
        for head in 0..4 {
            asked(fw, &format!("head {} shows", head), 0x73_0126, 16, &[(4, head)]);
        }
        for display in (0..32).map(|i| 1u32 << i).filter(|d| (supported | there | lit) & d != 0) {
            asked(fw, &format!("display {:#x} output", display), 0x73_028b, 56, &[(4, display)]);
            let flags = at(&asked(fw, &format!("display {:#x} panel", display), 0x73_1140, 16, &[(4, display)]), 8);
            // Bit 15: a panel built in. Only that has a light, and only a
            // lit one has a link.
            if flags >> 15 & 1 != 0 || lit & display != 0 {
                asked(fw, &format!("display {:#x} link", display), 0x73_1360, 16, &[(4, display)]);
                asked(fw, &format!("display {:#x} light", display), 0x73_0291, 16, &[(4, display)]);
            }
        }
        crate::log_println!("  display: the display object given back: {}", status_name(fw.free(OUR_COMMON)));
        true
    });
    let after = witness(card, "after asking");
    match made {
        None => crate::println!("  display: no firmware to ask"),
        Some(made) => crate::println!("  display: {}; the head {}",
            if made { "asked" } else { "the object was refused" },
            if before && after { "counts frames" } else { "STANDS STILL" }),
    }
    crate::serial::save_now("the firmware has been asked about the display");
}

/// `NVC670_DISPLAY`, its core channel and its window channels.
const DISPLAY: u32 = 0xc670;
const CORE_CHANNEL: u32 = 0xc67d;
const WINDOW_CHANNEL: u32 = 0xc67e;
const OUR_DISPLAY: u32 = OUR_PREFIX | 0xd70;
const OUR_CORE: u32 = OUR_PREFIX | 0xd7d;
const OUR_WINDOW: u32 = OUR_PREFIX | 0xd7e;
/// The names of the memory pictures may be in, and of the notifiers' page.
const ALL: u32 = OUR_PREFIX | 0xd00;
const NOTIFIERS: u32 = OUR_PREFIX | 0xd01;

const PAGE: u64 = 0x1000;

/// What the display was given.
struct Ours {
    /// 64 KiB of instance memory, then the notifiers' page.
    instance: u64,
    /// The window as the UEFI left it, before any of this.
    armed: Vec<(u32, u32)>,
    /// The name it gave its picture.
    name: u32,
    /// The window channel's push page, by its physical address.
    window: Option<u64>,
    /// How far that is written, in words.
    put: u32,
    updates: u32,
    /// The last step that went well. None once one did not.
    reached: Option<usize>,
}

impl Ours {
    /// Where the card says that it has taken the next update.
    fn notifier(&self) -> Notifier {
        Notifier { name: NOTIFIERS, at: (self.updates % 256) * 16 }
    }
}

/// Taken out for a step and put back after: a step waits and calls the
/// firmware, which nobody may do holding a lock.
static OURS: crate::lock::Mutex<Option<Ours>> = crate::lock::Mutex::new(None);

type Step = fn(&Card, &mut Ours) -> bool;
const STEPS: [(&str, Step); 5] =
    [("take", take), ("core", core), ("window", window), ("same", same), ("desktop", desktop)];
/// How many of them the window answers to us after: enough for `ours`, a
/// test beside them.
const ANSWERS: usize = 4;

/// The panel shows memory of ours, the desktop's.
static SHOWS_OURS: AtomicBool = AtomicBool::new(false);
/// And what is drawn straight to the glass goes there.
static ON_GLASS: AtomicBool = AtomicBool::new(false);
/// Where the processor reaches the UEFI's picture: where the screen was.
static FIRST: AtomicU64 = AtomicU64::new(0);

/// All of the steps not yet taken, and one question at the end.
fn on(card: &Card) -> bool {
    let from = OURS.lock().as_ref().map_or(Some(0), |o| o.reached);
    let Some(from) = from else {
        crate::println!("  display: a step did not go well; not this boot");
        return true;
    };
    if from == STEPS.len() {
        crate::println!("  display: it is on");
        return true;
    }
    STEPS[from..].iter().all(|s| {
        let seen = take_step(card, s.0, s.0 == "desktop");
        // One that did not go well has asked already.
        seen && OURS.lock().as_ref().is_some_and(|o| o.reached.is_some())
    }) || !NOBODY.load(SeqCst)
}

/// Nobody answered a question.
static NOBODY: AtomicBool = AtomicBool::new(false);

/// False when nobody could read the screen after it. `question`: ask even
/// when it went well.
fn take_step(card: &Card, name: &str, question: bool) -> bool {
    let test = name == "ours";
    let n = STEPS.iter().position(|s| s.0 == name).unwrap_or(ANSWERS);
    let mut held = OURS.lock().take();
    if n == 0 && held.is_none() {
        held = begin(card);
    }
    let Some(mut o) = held else {
        crate::println!("  display: {} comes after {}", name, STEPS[n.max(1) - 1].0);
        return true;
    };
    if o.reached != Some(n) {
        crate::println!("  display: not {}: {}", name, match o.reached {
            None => "a step before it did not go well",
            Some(_) => "it is not the next step",
        });
        *OURS.lock() = Some(o);
        return true;
    }
    crate::println!("  display: step {}", name);
    crate::serial::save_now(&format!("before gpu display {}", name));
    let good = if test { ours(card, &mut o) } else { STEPS[n].1(card, &mut o) };
    o.reached = good.then_some(if test { n } else { n + 1 });
    crate::println!("  display: step {} {}", name, if good { "went well" } else { "DID NOT GO WELL" });
    crate::serial::save_now(&format!("after gpu display {}", name));
    let seen = !question && good || can_be_read(card, &mut o);
    NOBODY.store(!seen, SeqCst);
    let all = o.reached == Some(STEPS.len());
    *OURS.lock() = Some(o);
    if seen && all {
        may_flip();
    }
    seen
}

/// Ask for a digit, and wait for that one: any other key is what somebody
/// in front of a black panel would try.
fn asked_for_a_digit(question: &str) -> bool {
    let digit = (b'1' + (crate::time::cycles() / 977 % 9) as u8) as char;
    crate::println!("  display: {} Press {}. (20 seconds)", question, digit);
    let (mut keys, began) = (crate::input::typed().0, crate::time::cycles());
    while crate::time::ms_since(began) < 20_000 {
        let (now, last) = crate::input::typed();
        if now != keys {
            keys = now;
            if last == Some(digit) {
                return true;
            }
        }
        rest(10);
    }
    false
}

/// Ask whoever is there. The way back is the window's own, so before the
/// window is ours there is none.
fn can_be_read(card: &Card, o: &mut Ours) -> bool {
    if asked_for_a_digit("CAN YOU READ THIS?") {
        crate::println!("  display: good.");
        return true;
    }
    crate::log_println!("  display: no answer");
    crate::serial::save_now("nobody answered");
    o.reached = None;
    if o.window.is_some() {
        let back = home(card, o);
        crate::log_println!("  display: back to the first picture: {}", back);
        crate::serial::save_now("went back to the UEFI's picture");
    }
    asked_for_a_digit("CAN YOU READ THIS NOW? With no answer the machine turns off.")
}

/// What there is to begin with. Only from the state step 1 found: the
/// UEFI's picture at 0, on a head that counts.
fn begin(card: &Card) -> Option<Ours> {
    let armed: Vec<(u32, u32)> = WINDOW.iter().map(|m| (m.0, card.read(window_armed(0, m.0)))).collect();
    let word = |at| armed.iter().find(|w| w.0 == at).map_or(0, |w| w.1);
    let name = word(CONTEXT_DMA_ISO);
    if armed.iter().any(|w| !answered(w.1)) || name == 0 || word(OFFSET) != 0
        || WINDOW.iter().any(|m| m.2.is_some_and(|d| d != word(m.0))) {
        crate::println!("  display: window 0 is not as the UEFI leaves it; `gpu display` says how");
        return None;
    }
    let Some(instance) = crate::commands::vram_take(INSTANCE_BYTES * 2, INSTANCE_BYTES, "the display's names") else {
        crate::println!("  display: no memory of the card's for its names");
        return None;
    };
    Some(Ours { instance, armed, name, window: None, put: 0, updates: 0,
                reached: Some(0) })
}

/// What the firmware says of the channels, and whether the head ran dry
/// since last asked.
fn states(fw: &mut Firmware) {
    for (what, class) in [("core", CORE_CHANNEL), ("window 0", WINDOW_CHANNEL)] {
        let (status, a) = fw.control(OUR_DISPLAY, 0xc370_0104, &params(20, &[(4, class)]));
        heard(status);
        crate::log_println!("  display:   the firmware on {}: {}, state {:#x}", what, status_name(status),
            word(&a, 16).unwrap_or(0));
    }
    let (status, a) = fw.control(OUR_DISPLAY, 0x5070_0203, &params(24, &[]));
    heard(status);
    crate::log_println!("  display:   head 0 ran dry: {}, {} {}", status_name(status), word(&a, 12).unwrap_or(0),
        word(&a, 16).unwrap_or(0));
}

/// Alive, and neither channel complains.
fn well(card: &Card, why: &str) -> bool {
    let alive = witness(card, why);
    let complaint = (0..2).any(|c| complains(card.read(0x61_1020 + 12 * c)));
    if complaint {
        crate::log_println!("  display:   A CHANNEL COMPLAINS");
    }
    alive && !complaint
}

/// Step 3: names of our own, and the display object.
fn take(card: &Card, o: &mut Ours) -> bool {
    // From the UEFI's picture at 0 to the end of what is ours to hand out,
    // and not the firmware's own memory above that.
    let Some(end) = crate::commands::vram_bounds().map(|b| b.1 & !0xff) else { return false };
    let notifiers = o.instance + INSTANCE_BYTES;
    let mut m = Instance::new();
    let client = crate::gsp::alloc::OUR_CLIENT;
    let laid = m.piece(0x2020, &Piece { kind: CARDS_OWN, first: 0, last: end - 1 })
        && m.piece(0x2040, &Piece { kind: CARDS_OWN, first: notifiers, last: notifiers + PAGE - 1 })
        && m.name(client, 1, ALL, 0x2020)
        && m.name(client, 1, NOTIFIERS, 0x2040)
        && m.name(client, 0, NOTIFIERS, 0x2040)
        // The UEFI's own table is gone; its picture begins where the card's
        // memory does, so its name can go on meaning what it did.
        && m.name(client, 1, o.name, 0x2020);
    let lay = |m: &Instance| m.words.chunks(256).enumerate().all(|(i, words)| {
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        pramin::write(card, o.instance + i as u64 * 1024, &bytes)
    });
    if !laid || !pramin::fill(card, notifiers, PAGE, 0) || !lay(&m) {
        crate::println!("  display: the names would not go in at {:#x}", o.instance);
        return false;
    }
    crate::log_println!("  display: names at {:#x}, notifiers at {:#x}, pictures end by {:#x}", o.instance,
        notifiers, end);
    if !well(card, "before the names are given") {
        return false;
    }
    save("before WRITE_INST_MEM");
    let place = params(24, &[(0, o.instance as u32), (4, (o.instance >> 32) as u32), (8, INSTANCE_BYTES as u32),
                             // In the card's memory, write-combined.
                             (16, 2), (20, 2)]);
    let said = with_firmware_within(2000, |fw| heard(fw.internal(0x2080_0a49, &place).0));
    crate::println!("  display: names given: {}", said.map_or("no firmware".into(), status_name));
    crate::log_println!("  display: instance memory: {} at {}", show(card.read(0x61_0010)), show(card.read(0x61_0014)));
    let good = well(card, "the names are given");
    if said != Some(0) || !good {
        return false;
    }
    let kept = m.words.iter().enumerate().filter(|(_, w)| **w != 0)
        .all(|(i, w)| pramin::read(card, o.instance + i as u64 * 4) == Some(*w));
    crate::log_println!("  display: the names were {}", if kept { "kept" } else { "wiped; written again" });
    if !kept && !lay(&m) {
        return false;
    }
    save("before the display object");
    HELD_BY_FIRMWARE.store(true, SeqCst);
    let made = with_firmware_within(2000, |fw| {
        let common = heard(fw.make(OUR_DEVICE, OUR_COMMON, COMMON, &[]));
        let display = if common == 0 { heard(fw.make(OUR_DEVICE, OUR_DISPLAY, DISPLAY, &[])) } else { common };
        crate::println!("  display: the common object: {}; the display: {}", status_name(common), status_name(display));
        if display == 0 {
            states(fw);
        }
        display == 0
    }) == Some(true);
    well(card, "the display object is made") && made
}

/// Give a channel its push page and make it. Nothing is sent.
fn make_channel(class: u32, handle: u32) -> Option<u64> {
    let page = crate::memory::allocate_run(1, 1)?.start_address().as_u64();
    let at = crate::memory::phys_offset().as_u64() + page;
    unsafe { ::core::ptr::write_bytes(at as *mut u8, 0, PAGE as usize) };
    let where_ = params(40, &[(0, 1), (8, page as u32), (12, (page >> 32) as u32), (16, PAGE as u32 - 1), (24, 1),
                              (28, class), (32, 0), (36, 1)]);
    let made = with_firmware_within(2000, |fw| {
        let told = heard(fw.internal(0x2080_0a58, &where_).0);
        let made = if told == 0 { heard(fw.make(OUR_DISPLAY, handle, class, &params(32, &[]))) } else { told };
        crate::println!("  display: channel {:#x}: its page {}, itself {}", class, status_name(told), status_name(made));
        states(fw);
        made == 0
    });
    // A page the card may have been told of is not given back.
    (made == Some(true)).then_some(page)
}

/// Where a channel's next state differs from the one that shows.
fn differences(card: &Card, what: &str, table: &[Method], armed: impl Fn(u32) -> u64,
               assembly: impl Fn(u32) -> u64) {
    let mut n = 0;
    for Method(at, name, _) in table {
        let (a, b) = (card.read(armed(*at)), card.read(assembly(*at)));
        if a != b {
            n += 1;
            crate::log_println!("  display:   {} {:#06x} {:<24} armed {} assembly {}", what, at, name, show(a), show(b));
        }
    }
    crate::log_println!("  display:   {}: {} of {} differ", what, n, table.len());
}

/// Step 4: the core channel. It is only held: nothing is ever sent to it.
fn core(card: &Card, _: &mut Ours) -> bool {
    let made = make_channel(CORE_CHANNEL, OUR_CORE).is_some();
    let good = well(card, "the core channel is ours");
    differences(card, "core", CORE, core_armed, core_assembly);
    differences(card, "head 0", HEAD, core_armed, core_assembly);
    with_firmware_within(2000, |fw| {
        asked(fw, "head 0 shows", 0x73_0126, 16, &[(4, 0)]);
        asked(fw, "display 0x400 output", 0x73_028b, 56, &[(4, 0x400)]);
    });
    good && made
}

/// Step 5: the window channel. If making it takes the picture off the
/// glass, putting it back is the next step's work, and is done at once.
fn window(card: &Card, o: &mut Ours) -> bool {
    o.window = make_channel(WINDOW_CHANNEL, OUR_WINDOW);
    let good = well(card, "the window channel is ours");
    differences(card, "window 0", WINDOW, |a| window_armed(0, a), |a| window_assembly(0, a));
    let mut changed = 0;
    for (at, was) in &o.armed {
        let now = card.read(window_armed(0, *at));
        if now != *was {
            changed += 1;
            crate::log_println!("  display:   window 0 {:#06x} was {:#010x}, now {}", at, was, show(now));
        }
    }
    crate::println!("  display: the window's state: {} word(s) changed", changed);
    if o.window.is_none() {
        return false;
    }
    if changed != 0 {
        crate::serial::save_now("before putting the picture back");
        return show_at(card, o, 0, true) && well(card, "the picture is put back");
    }
    good
}

/// Step 6: tell the window everything it shows already. Nothing is seen.
fn same(card: &Card, o: &mut Ours) -> bool {
    show_at(card, o, 0, true) && well(card, "the same picture again")
}

/// Send the window an update that tells `o.notifier()`. The address in the
/// card's memory of what it will write there.
fn send(card: &Card, o: &mut Ours, words: &[u32]) -> Option<u64> {
    let page = o.window?;
    let note = o.instance + INSTANCE_BYTES + o.notifier().at as u64;
    if !pramin::write(card, note, &[0; 16]) {
        return None;
    }
    let (from, jump) = room(o.put, words.len() as u32, PAGE as u32 / 4);
    let to = (crate::memory::phys_offset().as_u64() + page) as *mut u32;
    let put = |i: u32, w: u32| unsafe { to.add(i as usize).write_volatile(w) };
    if jump {
        put(o.put, JUMP);
    }
    for (i, w) in (from..).zip(words) {
        put(i, *w);
    }
    o.put = from + words.len() as u32;
    o.updates = o.updates.wrapping_add(1);
    unsafe { ::core::arch::asm!("sfence", options(nostack, preserves_flags)) };
    card.write(0x69_0000, o.put * 4);
    Some(note)
}

/// Send the window an update and wait until the card has taken it.
/// `whole`: every word of its state, not only the address.
fn show_at(card: &Card, o: &mut Ours, at: u64, whole: bool) -> bool {
    let taken = o.notifier();
    let armed = |m: u32| o.armed.iter().find(|w| w.0 == m).map_or(0, |w| w.1);
    let surface = Surface { name: ALL, at };
    let push = if whole { window_whole(armed, surface, taken) } else { Some(flip_words(at, taken)) };
    let Some(Push(words)) = push else {
        crate::println!("  display: the window does something this cannot say");
        return false;
    };
    let began = crate::time::cycles();
    let Some(note) = send(card, o, &words) else { return false };
    let mut said = 0;
    while crate::time::us_since(began) < 100_000 {
        said = pramin::read(card, note).unwrap_or(0);
        if begun(said) {
            break;
        }
        ::core::hint::spin_loop();
    }
    let us = crate::time::us_since(began);
    if card.read(0x69_0004) != o.put * 4 {
        unstick(card, o.put * 4);
    }
    let (get, name, offset) = (card.read(0x69_0004), card.read(window_armed(0, CONTEXT_DMA_ISO)),
                               card.read(window_armed(0, OFFSET)));
    let good = begun(said) && get == o.put * 4 && name == ALL && offset as u64 == at >> 8;
    crate::log_println!("  display: update {} to {:#x}, {} words: notifier {:#010x} after {} us, get {} of {:#x}, \
        armed {} at {} - {}", o.updates, at, words.len(), said, us, show(get), o.put * 4, show(name), show(offset),
        if good { "taken" } else { "NOT TAKEN" });
    good
}

/// A window channel that does not move: told once to skip what it may be
/// waiting for - the present interval, a semaphore, another channel
/// (`NVC370_CTRL_CMD_SET_ACCL`) - given a tenth of a second, and told to
/// mind them again.
fn unstick(card: &Card, put: u32) {
    const SKIP: u32 = 1 << 0 | 1 << 2 | 1 << 3;
    let set = |which: u32| with_firmware_within(2000, |fw| heard(fw.control(OUR_DISPLAY, 0xc370_0102,
        &params(20, &[(4, WINDOW_CHANNEL), (12, which), (16, SKIP)])).0));
    crate::log_println!("  display:   the channel is stuck at {} of {:#x}", show(card.read(0x69_0004)), put);
    let told = set(SKIP);
    wait(100);
    let get = card.read(0x69_0004);
    let after = set(0);
    crate::log_println!("  display:   told to skip its waits: {}, now at {}; told to mind them: {}",
        told.map_or("no firmware".into(), status_name), show(get), after.map_or("no firmware".into(), status_name));
}

/// Step 7: a picture in memory of our own, for ten seconds.
fn ours(card: &Card, o: &mut Ours) -> bool {
    const PITCH: u64 = 16384;
    let (w, h) = (2560u64, 1440u64);
    let Some((_, bar, _)) = crate::nvidia::bar1().filter(|_| crate::gpu::bar1_ready()) else {
        crate::println!("  display: the processor cannot reach the card's memory");
        return false;
    };
    let Some(at) = crate::commands::vram_take(PITCH * h, INSTANCE_BYTES, "a picture for the display") else {
        crate::println!("  display: no memory of the card's for a picture");
        return false;
    };
    let began = crate::time::cycles();
    draw(bar + at, PITCH, w, h);
    crate::log_println!("  display: a picture drawn at {:#x} in {} us; corners {:?} {:?}", at,
        crate::time::us_since(began), pramin::read(card, at), pramin::read(card, at + PITCH * (h - 1) + w * 4 - 4));
    crate::serial::save_now("before the window shows memory of ours");
    let shown = show_at(card, o, at, false);
    let good = well(card, "our own picture is on the glass");
    if shown {
        crate::serial::save_now("our own picture is on the glass");
        wait(10_000);
    }
    let back = show_at(card, o, 0, false);
    let after = well(card, "back to the first picture");
    if back {
        // Off the glass at the blank that took the update.
        crate::commands::vram_give(at);
    }
    shown && good && back && after
}

/// The desktop, in memory of ours. It draws a whole frame there while the
/// panel stands still on the last one, and then the panel is pointed at it.
/// What was under the UEFI's picture is the compression tags' again.
fn desktop(card: &Card, o: &mut Ours) -> bool {
    if !crate::gpu::picture_ready() {
        // The way back draws there, and the clearing goes there.
        crate::println!("  display: the first picture is not mapped - the desktop stays on it");
        return false;
    }
    move_desktop(card, o) && settle(card)
}

/// The desktop drawn in memory of ours, and the panel pointed at it.
fn move_desktop(card: &Card, o: &mut Ours) -> bool {
    let Some(at) = crate::commands::glass() else {
        crate::println!("  display: no memory for a screen of our own");
        return false;
    };
    let began = crate::time::cycles();
    if !crate::commands::desktop_draws_to(true) {
        crate::println!("  display: the desktop did not draw into {:#x}", at);
        crate::commands::desktop_draws_to(false);
        return false;
    }
    let drawn = crate::time::us_since(began);
    let shown = show_at(card, o, at, false);
    crate::log_println!("  display: the desktop drawn at {:#x} in {} us, on the glass after {} us", at, drawn,
        crate::time::us_since(began));
    if !shown || !well(card, "the desktop from memory of ours") {
        home(card, o);
        return false;
    }
    SHOWS_OURS.store(true, SeqCst);
    true
}

/// What is drawn straight to the glass sent after the desktop, and the
/// memory of the first picture given back to the tags.
fn settle(card: &Card) -> bool {
    let (Some(at), Some((_, bar, _))) = (crate::commands::glass(), crate::nvidia::bar1().filter(|_| crate::gpu::picture_ready()))
    else {
        crate::println!("  display: no way to the screen's memory");
        return false;
    };
    let (first, bytes) = crate::screen::where_it_is();
    FIRST.store(first, SeqCst);
    // The pool is mapped at its own addresses, and this is of the pool.
    unsafe { crate::screen::move_to(bar + at) };
    ON_GLASS.store(true, SeqCst);
    // The card's memory was zeros when the firmware laid the tags out, and
    // the UEFI's picture was drawn over them since. No image is compressed
    // yet: nothing is, while the picture is in the way.
    unsafe {
        ::core::ptr::write_bytes(first as *mut u8, 0, bytes as usize);
        ::core::arch::asm!("sfence", options(nostack, preserves_flags));
    }
    // Read back the way it was written, a word in every 4 KiB: what did not
    // land leaves the tags full of the picture.
    let left = (0..bytes / 4096).filter(|i| unsafe {
        ::core::ptr::read_volatile((first + i * 4096) as *const u32) != 0
    }).count();
    let jammed = crate::gpu::bar1_mend(card, "the old picture is cleared");
    crate::log_println!("  display: {} KiB at 0 cleared: {} of {} words looked at are not zero; from the side {:?} {:?}",
        bytes >> 10, left, bytes / 4096, pramin::read(card, 0), pramin::read(card, bytes - 4));
    if left == 0 && !jammed {
        crate::compression::set_in_the_way(false);
    } else {
        crate::println!("  display: the old picture did not clear - compression stays off");
    }
    well(card, "the old picture is cleared")
}

/// Back to the UEFI's picture, drawn anew if the desktop had left it.
fn home(card: &Card, o: &mut Ours) -> bool {
    still();
    crate::compression::set_in_the_way(true);
    let drawn = crate::commands::desktop_draws_to(false);
    SHOWS_OURS.store(false, SeqCst);
    if ON_GLASS.swap(false, SeqCst) {
        unsafe { crate::screen::move_to(FIRST.load(SeqCst)) };
    }
    show_at(card, o, 0, true) && drawn
}

/// The desktop has stopped, and the console is about to be given the glass:
/// on the UEFI's picture again, which `leave` puts there.
pub fn stopping() {
    still();
    if ON_GLASS.load(SeqCst) {
        unsafe { crate::screen::move_to(FIRST.load(SeqCst)) };
    }
}

/// The test card: a green border with straight edges, a slope of grey, and
/// words. Red, green and blue bars say the colours are in their order.
fn draw(to: u64, pitch: u64, w: u64, h: u64) {
    // At most a line of the screen.
    let mut row = alloc::vec![0u32; w as usize];
    let put = |y: u64, row: &[u32]| unsafe {
        ::core::ptr::copy_nonoverlapping(row.as_ptr(), (to + y * pitch) as *mut u32, row.len());
    };
    const EDGE: u64 = 32;
    for y in 0..h {
        for x in 0..w {
            row[x as usize] = if x < EDGE || x >= w - EDGE || y < EDGE || y >= h - EDGE {
                0xff00_ff00
            } else if (h - 240..h - 140).contains(&y) {
                0xff00_0000 | (x * 256 / w) as u32 * 0x1_0101
            } else if (h - 380..h - 280).contains(&y) {
                [0xffff_0000, 0xff00_ff00, 0xff00_00ff][(x * 3 / w) as usize]
            } else {
                0xff10_1828
            };
        }
        put(y, &row);
    }
    let mut ink = [0u8; 4096];
    for (line, scale, y) in [("THIS IS MUNINN'S OWN MEMORY", 4u64, 400u64),
                             ("The green border should have straight edges on all four sides.", 2, 620),
                             ("It goes back by itself in ten seconds.", 2, 700)] {
        let Some((gw, gh)) = crate::screen::glyph('M', &mut ink) else { return };
        let left = (w - line.len() as u64 * gw as u64 * scale) / 2;
        for gy in 0..gh as u64 * scale {
            // At most a line of the screen.
            let mut part = alloc::vec![0xff10_1828u32; line.len() * gw * scale as usize];
            for (i, c) in line.chars().enumerate() {
                crate::screen::glyph(c, &mut ink);
                for gx in 0..gw as u64 * scale {
                    let v = ink[(gy / scale) as usize * gw + (gx / scale) as usize] as u32;
                    if v > 40 {
                        part[i * gw * scale as usize + gx as usize] = 0xff00_0000 | v * 0x1_0101;
                    }
                }
            }
            unsafe {
                ::core::ptr::copy_nonoverlapping(part.as_ptr(),
                    (to + (y + gy) * pitch + left * 4) as *mut u32, part.len());
            }
        }
    }
    unsafe { ::core::arch::asm!("sfence", options(nostack, preserves_flags)) };
}

/// At poweroff: everything given back, the picture left on the glass. The
/// firmware puts a head out when its channel goes, unless told not to just
/// before each (section 6).
pub fn leave() {
    // All of them by name, made or not: one asked for from another terminal
    // a moment ago, or whose answer came too late, is there all the same.
    if !HELD_BY_FIRMWARE.swap(false, SeqCst) {
        return;
    }
    ON_GLASS.store(false, SeqCst);
    if SHOWS_OURS.swap(false, SeqCst) {
        let mut o = OURS.lock().take();
        let back = match (desktop_card(), o.as_mut()) {
            (Some(card), Some(o)) => show_at(&card, o, 0, false),
            _ => false,
        };
        if !back {
            // The panel stays where it is, and the last words go there.
            let shown = desktop_card().and_then(|c| shown_at(&c)).filter(|at| crate::commands::is_a_screen(*at));
            if let Some(at) = shown.or_else(crate::commands::glass) {
                words_go_to(at);
                crate::screen::windowed(false);
            }
        }
        crate::println!("    the panel shows the first picture again: {}", back);
    }
    with_firmware_within(2000, |fw| {
        for (what, handle) in [("window channel", OUR_WINDOW), ("core channel", OUR_CORE), ("display", OUR_DISPLAY)] {
            let (flag, _) = fw.control(OUR_DISPLAY, 0x5070_0117, &params(8, &[(4, 1)]));
            heard(flag);
            crate::println!("    the {} is freed: {} (its picture kept: {})", what, status_name(fw.free(handle)),
                status_name(flag));
        }
        fw.free(OUR_COMMON);
    });
}

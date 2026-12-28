//! How fast the card runs when nobody asks anything of it.
//!
//! Left to itself this card never slows down: at an idle desktop it filled
//! its own memory at 41 GB/s from the first try, and sat at 71 to 76
//! degrees (2026-12-28). It has one lever that works - the ceiling a
//! laptop's firmware asks for through ACPI, D1 (none) to D5 (the slowest),
//! which NVIDIA's driver passes on as it is given it. At D5 the same card
//! filled at 14 GB/s, was ten degrees cooler in five seconds, and was at
//! full speed again after D1 with nothing on the panel to show for it.
//!
//! But D5 is where the card's memory slows as well, and with it there the
//! wallpaper had long lines across its top; at D4 it fills at 37 GB/s and
//! is four degrees warmer than at D5. The display says when it runs out of
//! pixels (`ran_dry`), which is how the next boot tells whether that is
//! what the lines were.
//!
//! So: D4 once nothing has been asked of the card for five seconds, D1 as
//! soon as a program asks. The desktop counts too when it draws frame upon
//! frame - at D4 a whole screen takes it 4 ms and the panel wants one
//! every 6 - but not for the frame a second it draws by itself.
//!
//! Refused by firmware 535.113.01 as not supported, and so not here:
//! PERF_GPU_IS_IDLE, PERF_AGGRESSIVE_PSTATE_NOTIFY, PERF_GET_CURRENT_PSTATE
//! and PERF_GET_POWERSTATE. That is why the card is timed, not asked.
//!
//! The deciding is plain arithmetic, tested by tools/amlcheck.

/// How often the thread looks while the card runs free.
pub const EVERY_MS: u64 = 1000;

/// When the card may slow down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pace {
    still: u32,
}

impl Pace {
    /// One look: whether it is time to slow down. `asked` is what programs
    /// submitted since the last look, `working` whether any of it is still
    /// running, `frames` what the desktop drew.
    pub fn look(&mut self, asked: u64, working: bool, frames: u64) -> bool {
        let still = asked == 0 && !working && frames < 10;
        self.still = if still { self.still + 1 } else { 0 };
        self.still >= 5
    }
}

/// Whether the desktop's frames come one upon another: the fourth within a
/// tenth of a second. A window dragged is that; a clock or a key is not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Burst {
    began: u64,
    frames: u32,
}

impl Burst {
    pub fn frame(&mut self, now_ms: u64) -> bool {
        if now_ms.saturating_sub(self.began) > 100 {
            *self = Burst { began: now_ms, frames: 0 };
        }
        self.frames += 1;
        self.frames >= 4
    }
}

#[cfg(target_os = "none")]
pub use driving::{asked, command, desktop_drew, leave, ran_dry, slow, start};

#[cfg(target_os = "none")]
mod driving {
    use super::*;
    use crate::gsp::alloc::OUR_SUBDEVICE;
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};

    /// `NV2080_CTRL_CMD_PERF_SET_AUX_POWER_STATE` (ctrl2080perf.h, NVIDIA's
    /// open kernel modules 535.183.01, MIT): one word, 0 for D1 to 4 for D5.
    const SET_CEILING: u32 = 0x2080_2092;
    const FREE: u32 = 1;
    const RESTING: u32 = 4;
    const SLOWEST: u32 = 5;

    /// Whether this looks after itself. Off once a ceiling is set by hand,
    /// or refused, and for good at poweroff.
    static BY_ITSELF: AtomicBool = AtomicBool::new(true);
    /// The card is held slow, or is just about to be.
    static SLOW: AtomicBool = AtomicBool::new(false);
    /// Somebody wants it fast. Set before the thread is woken.
    static WANTED: AtomicBool = AtomicBool::new(false);
    static ASKED: AtomicU64 = AtomicU64::new(0);
    static DRAWN: AtomicU64 = AtomicU64::new(0);

    /// What the ceiling is, and when it was last changed.
    static CEILING: AtomicU64 = AtomicU64::new(FREE as u64);
    static CHANGED: AtomicU64 = AtomicU64::new(0);
    static DRY: AtomicU64 = AtomicU64::new(0);

    /// Whether the card is held slow, by itself or by hand.
    pub fn slow() -> bool {
        CEILING.load(Relaxed) != FREE as u64
    }

    /// The display ran out of pixels: `during` says what the desktop was
    /// at. A line each time, up to a hundred; the count goes on.
    pub fn ran_dry(during: &str) {
        if DRY.fetch_add(1, Relaxed) < 100 {
            let changed = CHANGED.load(Relaxed);
            crate::log_println!("  display: ran out of pixels {}, the card at D{} since {} ms",
                during, CEILING.load(Relaxed),
                if changed == 0 { 0 } else { crate::time::ms_since(changed) });
        }
    }

    fn here() -> crate::thread::Wait {
        crate::thread::Wait::Address(&raw const WANTED as u64)
    }

    fn want() {
        if SLOW.load(SeqCst) && !WANTED.swap(true, SeqCst) {
            crate::thread::wake(here());
        }
    }

    /// A program is about to use the card: one count and one look at a flag
    /// unless it is slow.
    pub fn asked() {
        ASKED.fetch_add(1, SeqCst);
        want();
    }

    /// The desktop drew a frame. `burst` is its own.
    pub fn desktop_drew(burst: &mut Burst) {
        DRAWN.fetch_add(1, Relaxed);
        if burst.frame(crate::time::us_since(0) / 1000) {
            want();
        }
    }

    /// Set the ceiling; the firmware's status and how long it took to say it.
    fn ceiling(d: u32) -> (Option<u32>, u64) {
        let began = crate::time::cycles();
        let status = crate::commands::with_firmware_within(2000, |fw|
            fw.control(OUR_SUBDEVICE, SET_CEILING, &(d - 1).to_le_bytes()).0);
        if status == Some(0) {
            CEILING.store(d as u64, Relaxed);
            CHANGED.store(crate::time::cycles(), Relaxed);
        }
        (status, crate::time::us_since(began))
    }

    fn said(status: Option<u32>) -> alloc::string::String {
        status.map_or_else(|| "no firmware to ask".into(), crate::commands::status_name)
    }

    pub fn start() {
        static STARTED: AtomicBool = AtomicBool::new(false);
        if !STARTED.swap(true, AcqRel) {
            crate::thread::spawn("card pace", pace);
        }
    }

    extern "C" fn pace() -> ! {
        let mut p = Pace::default();
        let mut seen = (0, 0);
        loop {
            crate::thread::arm(here());
            if !(SLOW.load(SeqCst) && WANTED.load(SeqCst)) {
                crate::thread::sleep_at_most(EVERY_MS);
            }
            crate::thread::disarm();
            let now = (ASKED.load(SeqCst), DRAWN.load(Relaxed));
            let since = (now.0 - seen.0, now.1 - seen.1);
            seen = now;
            if SLOW.load(SeqCst) {
                if WANTED.load(SeqCst) && BY_ITSELF.load(SeqCst) {
                    let (status, us) = ceiling(FREE);
                    p = Pace::default();
                    SLOW.store(false, SeqCst);
                    crate::log_println!("  card: full speed again, {} in {} us - {}", said(status), us,
                        if since.0 > 0 { "a program asked" } else { "the desktop is busy" });
                }
                continue;
            }
            if !p.look(since.0, crate::gpu::at_work(), since.1) || !BY_ITSELF.load(SeqCst) {
                continue;
            }
            WANTED.store(false, SeqCst);
            SLOW.store(true, SeqCst);
            // Whoever asked before SLOW was up woke nobody.
            if ASKED.load(SeqCst) != seen.0 {
                WANTED.store(true, SeqCst);
                continue;
            }
            let (status, us) = ceiling(RESTING);
            crate::log_println!("  card: nothing to do, slowed down, {} in {} us", said(status), us);
            if status != Some(0) {
                // A card that does not know the word is left as it was.
                BY_ITSELF.store(false, SeqCst);
                SLOW.store(false, SeqCst);
            }
        }
    }

    /// At poweroff, while there is a firmware to tell: the next system
    /// finds the card as this one did.
    pub fn leave() {
        BY_ITSELF.store(false, SeqCst);
        if SLOW.swap(false, SeqCst) {
            let (status, us) = ceiling(FREE);
            crate::log_println!("  card: full speed again for whoever is next, {} in {} us", said(status), us);
        }
    }

    /// One line: how fast the card fills its own memory from idle and once
    /// it has been at it, and how hot everything is.
    fn line() -> alloc::string::String {
        let speed = match crate::gpu::own_fill_speed() {
            Ok((first, best)) => alloc::format!("fills its memory at {} MB/s at first, {} at best", first, best),
            Err(why) => alloc::format!("fill not timed, {}", why),
        };
        alloc::format!("{}; {}; the display ran out of pixels {} times", speed, crate::gpu::heat(),
            DRY.load(Relaxed))
    }

    /// `gpu power [auto | ceiling <1-5> | watch <seconds>]`.
    pub fn command(words: &[&str]) {
        let number = words.get(1).and_then(|w| w.parse::<u32>().ok());
        match (words.first().copied(), number) {
            (None, _) => {}
            (Some("auto"), _) => {
                // From full speed, whatever was set by hand.
                let (status, _) = ceiling(FREE);
                SLOW.store(false, SeqCst);
                BY_ITSELF.store(status == Some(0), SeqCst);
            }
            (Some("ceiling"), Some(d @ FREE..=SLOWEST)) => {
                BY_ITSELF.store(false, SeqCst);
                SLOW.store(false, SeqCst);
                let (status, us) = ceiling(d);
                crate::log_println!("  gpu power: the ceiling set to D{} by hand, {} in {} us", d, said(status), us);
                return;
            }
            (Some("watch"), Some(seconds)) => {
                let began = crate::time::cycles();
                loop {
                    let gone = crate::time::us_since(began) / 1_000_000;
                    crate::log_println!("  gpu power {:>3} s: {}", gone, line());
                    if gone >= seconds.min(600) as u64 {
                        return;
                    }
                    crate::thread::arm(crate::thread::Wait::Until(
                        crate::time::cycles() + crate::time::ms(5000)));
                    crate::thread::sleep();
                    crate::thread::disarm();
                }
            }
            _ => {
                crate::println!("  gpu power [auto | ceiling <1-5> | watch <seconds>]");
                return;
            }
        }
        crate::log_println!("  gpu power: {}, {}; {}",
            if BY_ITSELF.load(SeqCst) { "looks after itself" } else { "left as it was set" },
            if SLOW.load(SeqCst) { "held slow" } else { "not held" }, line());
    }
}

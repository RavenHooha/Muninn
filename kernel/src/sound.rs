//! Sound as something a program can open and write to.
//!
//! `hda.rs` is the controller and `audio.rs` is the codec. Both of
//! them are driven by the kernel deciding to make a noise. This is the
//! part that hands that over: a name a program opens, and bytes it
//! writes, with the kernel keeping a DMA engine fed from the other
//! side.
//!
//! ## Why a device and not a `waveOut`
//!
//! The obvious move in a kernel with a Win32 personality is
//! `waveOutOpen` and `waveOutWrite`, which is what a Windows program
//! of the right era would call. It is also the wrong layer to start
//! at. A name in the filesystem is reached by `CreateFile` and
//! `WriteFile` on one side and `open` and `write` on the other,
//! without either personality needing to know anything new - so one
//! implementation serves both, and `waveOut` becomes a wrapper over
//! it later rather than a second path beside it.
//!
//! ## The hard part, which is not the writing
//!
//! A DMA engine walks a circular buffer forever. It does not stop at
//! the end of what has been written and it has no concept of "no more
//! data" - it plays whatever is in the memory when it gets there. So
//! the whole job is staying ahead of it:
//!
//! **Where it is.** The link position register counts bytes through
//! the cycle and wraps. Counting wraps turns that into a monotonic
//! number of bytes played, which is what a write position can be
//! compared against.
//!
//! **How far ahead to stay.** Writing into the region the engine is
//! reading right now produces a tear - half a buffer of new audio and
//! half of old, in the middle of a sample. So a guard band sits in
//! front of the play cursor and writes stop at it rather than racing
//! into it.
//!
//! **What happens when the program stops.** Nothing, as far as the
//! engine is concerned: it reaches the end of the written data, keeps
//! going, and plays the previous trip round the buffer again. An
//! underrun that sounds like a stutter rather than a silence is worse
//! than one that sounds like nothing, so when the play cursor passes
//! the write cursor the buffer is zeroed and the two are resynchronised.
//! A gap is honest. A loop is not.

use crate::audio;
use crate::hda;

/// 48 kHz, sixteen bits, two channels. Not configurable yet, and
/// saying so is better than pretending: a program that wants another
/// rate has to be resampled by somebody, and nobody here does that.
pub const RATE: u32 = 48_000;
pub const BITS: u8 = 16;
pub const CHANNELS: u8 = 2;
/// Bytes per frame, both channels together.
pub const FRAME: usize = 4;

/// How much the ring holds: a third of a second, which is long enough
/// that a program can be slow and short enough that a program can stop
/// and be heard to stop.
const RING: usize = 64 * 1024;

/// How far in front of the play cursor writing stops.
///
/// The engine reads ahead of what is audible - `SD_FIFOS` says how far,
/// and it is typically a couple of hundred bytes - so the true
/// untouchable region is larger than the play position suggests. This
/// is four kilobytes, which is twenty milliseconds and comfortably
/// more than any controller's appetite.
const GUARD: u64 = 4096;

/// How much has to be in the ring before the engine is allowed to
/// start.
///
/// The first version started it on the first write, which put a DMA
/// engine that consumes 192,000 bytes a second behind two kilobytes of
/// audio - about ten milliseconds. It overtook the writer immediately
/// and the device reported an underrun before a program had done
/// anything wrong.
///
/// Eighty-five milliseconds, which is a quarter of the ring. A player
/// that cannot stay ahead of the hardware by that much is going to
/// stutter whatever this does, and one that can never notices.
const PRIME: u64 = 16 * 1024;

pub struct Device {
    rig: audio::Rig,
    stream: hda::Stream,
    index: u8,
    /// Total bytes handed to the ring since it opened. Monotonic.
    written: u64,
    /// Total bytes the engine has read. Monotonic, reconstructed from
    /// a register that wraps.
    played: u64,
    /// The last raw link position, for spotting the wrap.
    last: u32,
    running: bool,
    /// Whether the speaker path has been opened. The route comes up
    /// quiet so boot checks make no sound; the first caller who means
    /// to be heard flips this.
    audible: bool,
    /// How many times the engine has got ahead of the writer.
    pub underruns: u64,
}

static DEVICE: crate::lock::Mutex<Option<Device>> = crate::lock::Mutex::new(None);

/// Whether anything has it open.
pub fn open() -> bool {
    DEVICE.lock().is_some()
}

/// Take the sound hardware and leave it ready to be fed.
///
/// Idempotent: a second caller gets the device that is already there
/// rather than a second stream on the same codec, which would be two
/// DMA engines feeding one converter and neither of them right.
pub fn acquire(
    devices: &[crate::pci::Device],
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
) -> bool {
    if DEVICE.lock().is_some() {
        return true;
    }

    // The machine's own sound chip only. A display's audio function is
    // never opened from here, for the reasons in `audio.rs`.
    let (own, _) = audio::controllers(devices);
    let mut frames = crate::memory::GlobalFrames;
    let mut found = None;
    for d in &own {
        let Some(c) = hda::open(d, mapper, &mut frames) else { continue };
        if let Some(r) = audio::rig(c) {
            found = Some(r);
            break;
        }
    }
    let Some(mut rig) = found else { return false };
    let Some(fmt) = hda::format(RATE, BITS, CHANNELS) else { return false };
    let index = rig.controller.first_output();
    let tag = 1;
    let Some(mut stream) = hda::stream(&mut rig.controller, mapper, index, tag, fmt, RING)
    else {
        return false;
    };
    // Silence to begin with. An engine started on uninitialised memory
    // plays uninitialised memory, loudly.
    audio::mute(&mut stream);
    // Quiet: the boot check that exercises this device feeds it a
    // pattern, and a pattern through open amplifiers is a beep at
    // every boot. The speaker path opens on the first write a program
    // makes - see `loudspeaker` below.
    if !audio::route(&mut rig.controller, &rig.graph, &rig.route, tag, fmt,
                     false) {
        return false;
    }
    rig.controller.clear_status(index);

    // Where the engine says it is, rather than where a fresh one would
    // be.
    //
    // This was zero, on the reasoning that a stream descriptor just
    // taken out of reset starts at the beginning. The register did not
    // agree - under the emulator it keeps the position left by whoever
    // used that descriptor before, and this kernel uses it twice in
    // one boot. So the first write computed tens of thousands of bytes
    // already played, concluded the engine had overrun the writer,
    // zeroed the buffer and resynchronised - all before a single
    // sample had moved.
    //
    // A baseline is a thing to read, not a thing to assume.
    let last = rig.controller.position(index) % RING as u32;

    *DEVICE.lock() = Some(Device {
        rig,
        stream,
        index,
        written: 0,
        played: 0,
        last,
        running: false,
        audible: false,
        underruns: 0,
    });
    true
}

/// Give it back: stop the engine and let go of the codec.
pub fn release() {
    let mut held = DEVICE.lock();
    if let Some(d) = held.as_mut() {
        d.rig.controller.run_stream(d.index, false);
        audio::hush(&mut d.rig.controller, &d.rig.graph, &d.rig.route);
    }
    *held = None;
}

impl Device {
    /// How many bytes the engine has read, as a number that only goes
    /// up.
    ///
    /// The register itself counts through the cycle and starts again,
    /// so every time it is seen to decrease a whole cycle has passed.
    /// Which assumes it is read more often than once per trip round the
    /// buffer - a third of a second here, and nothing in this kernel
    /// goes that long between writes while playing.
    fn advance(&mut self) -> u64 {
        let now = self.rig.controller.position(self.index) % RING as u32;
        if now < self.last {
            self.played += RING as u64 - self.last as u64 + now as u64;
        } else {
            self.played += (now - self.last) as u64;
        }
        self.last = now;
        self.played
    }

    /// Let the engine run, and take the position baseline again.
    ///
    /// Starting a stream can reset the link position, and reading it
    /// afterwards is the only way to know. Without this the first
    /// `advance` after a start sees the counter go backwards, reads
    /// that as a trip round the buffer, and credits the engine with
    /// tens of thousands of bytes it never played - which looks exactly
    /// like the writer having fallen behind, so the device zeroes the
    /// buffer and resynchronises in the middle of a perfectly healthy
    /// start.
    ///
    /// Twice now in this file a baseline has been assumed instead of
    /// read, and both times the symptom was a phantom underrun rather
    /// than anything that looked like a wrong number.
    fn start(&mut self) {
        self.rig.controller.run_stream(self.index, true);
        self.running = true;
        self.last = self.rig.controller.position(self.index) % RING as u32;
    }

    /// Room for more, in bytes.
    fn room(&mut self) -> usize {
        let played = self.advance();
        let ahead = self.written.saturating_sub(played);
        (RING as u64).saturating_sub(ahead + GUARD) as usize
    }
}

/// Open the speaker path, once.
///
/// Called by whoever means the sound to be heard - the write system
/// call, not the boot checks. Idempotent and cheap after the first
/// time.
pub fn loudspeaker() {
    let mut held = DEVICE.lock();
    let Some(d) = held.as_mut() else { return };
    if !d.audible {
        audio::loudspeaker(&mut d.rig.controller, &d.rig.graph,
                           &d.rig.route);
        d.audible = true;
    }
}

/// Put samples in front of the engine. Returns how many were taken,
/// which may be none and may be fewer than offered.
///
/// A short write is not an error and a caller loops - the same contract
/// as a pipe, and for the same reason: the thing on the other end
/// consumes at its own pace and there is nowhere to put what will not
/// fit. Here the pace is exactly 192,000 bytes a second and nothing can
/// hurry it.
pub fn write(data: &[u8]) -> usize {
    let mut held = DEVICE.lock();
    let Some(d) = held.as_mut() else { return 0 };

    // Has the engine got past the writer? If so it is replaying stale
    // audio, and the kind thing is to make it silence and start again
    // from where the engine actually is.
    let played = d.advance();
    if played > d.written {
        d.underruns += 1;
        audio::mute(&mut d.stream);
        d.written = played;
    }

    let room = d.room();
    let take = data.len().min(room);
    if take == 0 {
        return 0;
    }

    // Into the ring, in up to two pieces: the tail of it and then the
    // head, because a circular buffer written linearly is a bug that
    // sounds like a click once per trip.
    let at = (d.written % RING as u64) as usize;
    let first = take.min(RING - at);
    unsafe {
        let base = d.stream.samples.at.as_mut_ptr::<u8>();
        core::ptr::copy_nonoverlapping(data.as_ptr(), base.add(at), first);
        if take > first {
            core::ptr::copy_nonoverlapping(
                data.as_ptr().add(first),
                base,
                take - first,
            );
        }
    }
    d.written += take as u64;

    // Started once there is enough in front of it, and not at open:
    // a program that opens the device and thinks about it should not
    // spend that time playing silence out of a running engine, and one
    // that has written ten milliseconds of audio should not have the
    // hardware eat it before the eleventh arrives.
    if !d.running && d.written >= PRIME {
        d.start();
    }
    take
}

/// How it is going: bytes written, bytes played, and how many times
/// the engine ran out of them.
pub fn state() -> Option<(u64, u64, u64, bool)> {
    let mut held = DEVICE.lock();
    let d = held.as_mut()?;
    let played = d.advance();
    Some((d.written, played, d.underruns, d.running))
}

/// Wait until everything written has been played, then stop.
///
/// Up to a second, because a buffer is a third of one and a caller
/// that asked to drain is entitled to an answer rather than a wait
/// without end.
pub fn drain() {
    // Anything written but never started - a program that wrote less
    // than the priming amount and closed - is played now rather than
    // discarded. It asked for a sound and there is no later.
    {
        let mut held = DEVICE.lock();
        if let Some(d) = held.as_mut() {
            if !d.running && d.written > 0 {
                d.start();
            }
        }
    }
    for _ in 0..100 {
        let done = {
            let mut held = DEVICE.lock();
            match held.as_mut() {
                Some(d) => d.advance() >= d.written,
                None => true,
            }
        };
        if done {
            break;
        }
        crate::time::spin_ms(10);
    }
    let mut held = DEVICE.lock();
    if let Some(d) = held.as_mut() {
        d.rig.controller.run_stream(d.index, false);
        d.running = false;
    }
}

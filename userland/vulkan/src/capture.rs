//! One frame of one program, captured: what every command buffer of it
//! asked for, in order, and what every image it wrote held when it was
//! done.
//!
//! Monsters & Memories draws on the card without a fault and presents a
//! black picture with only its UI on top. Which of HDRP's passes first
//! makes black is the question, and the card answers nothing on its own:
//! every image is memory the program can read, so the answer is to read
//! them, once, after a frame the game has settled into.
//!
//! **Which frame.** The first heavy one - `HEAVY` draws and dispatches or
//! more - ending with a present from `START` on, to a swapchain at least
//! `MIN_WIDTH` wide (the Vulkan test programs before the game draw into
//! small windows and are skipped); present `LAST` if none comes first. A
//! fixed present was tried first and caught a loading screen.
//!
//! **The trace.** A command buffer is recorded before it is submitted,
//! and DXVK records the next frame's on its own thread while the last
//! one is still being submitted and presented, so which frame a command
//! buffer belongs to is not known while it is recorded. It is known when
//! it is submitted: everything submitted between two presents is a frame.
//! So from `WARM` presents before `START`, every command buffer keeps a
//! line for each command as it is recorded (`Trace`, a few strings,
//! discarded when it begins again); each submission's traces are kept
//! until the present that ends the frame, which writes them to the log
//! if the frame is the one, and drops them if not. A command buffer
//! begun before tracing keeps nothing, and says so if it is in the frame.
//!
//! **The images.** Each image gets a small number when it is made (`id`),
//! and the trace names images by it; an image's description is written
//! the first time the frame's trace names it - not when it is made, which
//! for a game's thousands of textures would bury the log. Every image the
//! frame drew into, cleared, wrote from a shader or copied into, and the
//! image presented, is read back at the frame's present, after its work
//! is done, and written to the stick as a BMP with its numbers in the log
//! (`read`). An image destroyed before then is dropped from the list as
//! it goes (`forget`): the list holds pointers.
//!
//! **Verified as it runs.** Reading a block-linear image is the
//! processor's job here and nobody else's (pixels.rs), and the host tests
//! check it only against this project's own reading of the layout. So
//! each image is also copied out by the copy engine into pitch-linear
//! memory - the card's own de-tiling - and the two compared, row by row,
//! in the log. A swapchain image has no program address at all; the copy
//! engine's copy is the only way to read it.

use crate::device::{card_memory, submit_words, wait_for, Device, Waited, COPY_AT};
use crate::image::{Image, POOL_ENTRIES};
use crate::pixels::{bmp_header, decoder, detile_row, name_of, sci, Stats, Tiled};
use crate::{log, muninn_gpu, op, Lock};
use alloc::string::String;
use alloc::vec::Vec;
use ash::vk;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};

/// The capture's switch. On while M&M's frames come out black and the
/// pass that makes them so is unknown; off, nothing is recorded, nothing
/// read, and the only cost is an image's number when it is made.
///
/// Off unless a frame is being hunted: writing a frame's images to the
/// stick held HDRPTest's render thread for over a minute, and one
/// read-back never came back, so the window stayed blank (2026-12-27).
pub const ON: bool = false;

/// Which frame: the first heavy one - at least `HEAVY` draws and
/// dispatches - ending with a present from `START` on, counting presents
/// to wide swapchains only; if none is by present `LAST`, that one.
///
/// It was a fixed present, the fortieth, and on the card that frame was
/// the game's loading screen: four command buffers, one quad, nothing of
/// the scene (2026-12-25). Where the scene starts depends on how long the
/// game loads, so the frame is chosen by what it holds.
pub const START: u32 = 60;
pub const HEAVY: u32 = 100;
pub const LAST: u32 = 600;

/// The present the captured frame ended with, for the log (0 before).
static AT: AtomicU32 = AtomicU32::new(0);

/// The narrowest swapchain whose presents count: the test programs'
/// windows are smaller, the game's 2560 wide.
const MIN_WIDTH: u32 = 1280;

/// Presents before `START` from which command buffers keep a trace. DXVK
/// records at most a few frames ahead of the one it submits; eight is
/// room to spare. From then until the capture every command buffer is
/// traced, which is formatting a frame's worth of lines each frame.
const WARM: u32 = 8;

/// Lines the frame's trace may write to the log, and one command
/// buffer may keep: a bound on a log that is saved to the stick while
/// the program runs.
const MAX_LINES: u32 = 3000;
const MAX_CB_LINES: usize = 2000;

/// Images read back at most, and the largest: no side past 4096, no more
/// than 64 MiB of level 0.
const MAX_IMAGES: usize = 96;
const MAX_SIDE: u32 = 4096;
const MAX_BYTES: u64 = 64 << 20;

/// Bytes of picture written to a file at a time.
const CHUNK: usize = 256 * 1024;

/// A swapchain wide enough was made and the frame is not captured yet.
static ARMED: AtomicBool = AtomicBool::new(false);
/// Presents to wide swapchains so far.
static PRESENTS: AtomicU32 = AtomicU32::new(0);
/// The next image's number.
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
/// The frame's trace so far: lines written, lines not, command buffers.
static LINES: AtomicU32 = AtomicU32::new(0);
static DROPPED: AtomicU32 = AtomicU32::new(0);
static BUFFERS: AtomicU32 = AtomicU32::new(0);
/// Set while `FrameState::targets` may hold an image: `forget` takes
/// the lock only then.
static PENDING: AtomicBool = AtomicBool::new(false);

/// Each storage view's texture header, by index: the image it is a view
/// of (zero for none). A dispatch's descriptor sets name storage images
/// by header index; this is how the trace knows which image a shader
/// wrote.
static STORAGE: [AtomicUsize; POOL_ENTRIES as usize] = [const { AtomicUsize::new(0) }; POOL_ENTRIES as usize];

/// What the frame has named: the images to read back (number, image,
/// in the order the trace first named them as written) and every image
/// described so far.
struct Inner {
    targets: Vec<(u32, *mut Image)>,
    seen: Vec<u32>,
    /// The frame being submitted: each command buffer's trace (none for
    /// one begun before tracing), and its draws and dispatches so far.
    frame: Vec<Option<Trace>>,
    ops: u32,
}

struct FrameState {
    lock: Lock,
    inner: UnsafeCell<Inner>,
}

unsafe impl Sync for FrameState {}

static STATE: FrameState = FrameState {
    lock: Lock::new(),
    inner: UnsafeCell::new(Inner { targets: Vec::new(), seen: Vec::new(), frame: Vec::new(), ops: 0 }),
};

/// A new image's number.
pub fn new_id() -> u32 {
    NEXT_ID.fetch_add(1, Relaxed)
}

/// A swapchain was made: wide enough, and the capture is armed.
pub fn swapchain_made(width: u32) {
    if ON && width >= MIN_WIDTH && PRESENTS.load(Relaxed) < LAST && !ARMED.swap(true, Relaxed) {
        log!("vulkan: frame capture armed - the first frame from present {START} on with at least {HEAVY} \
              draws and dispatches (or present {LAST}), to a swapchain at least {MIN_WIDTH} wide, is traced \
              and its images written to \\FRAMES");
    }
}

/// Whether a command buffer begun now keeps a trace.
pub fn recording() -> bool {
    ON && ARMED.load(Relaxed) && PRESENTS.load(Relaxed) + WARM >= START
}

/// A storage view was made, its header `tic`, of `image`.
pub fn storage_view(tic: u32, image: *mut Image) {
    if ON {
        if let Some(s) = STORAGE.get(tic as usize) {
            s.store(image as usize, Relaxed);
        }
    }
}

/// A storage view went.
pub fn storage_view_gone(tic: u32) {
    if let Some(s) = STORAGE.get(tic as usize) {
        s.store(0, Relaxed);
    }
}

/// The image a storage descriptor's header index names, if any.
pub fn storage_image(tic: u32) -> Option<*mut Image> {
    let at = STORAGE.get(tic as usize)?.load(Relaxed);
    (at != 0).then_some(at as *mut Image)
}

/// An image is going: off the list of images to read, if it is there.
pub fn forget(image: *mut Image) {
    if ON && PENDING.load(Relaxed) {
        let _held = STATE.lock.hold();
        let inner = unsafe { &mut *STATE.inner.get() };
        inner.targets.retain(|t| t.1 != image);
    }
}

// ---- the trace ------------------------------------------------------------

/// A command buffer's record of what it was asked, while the capture is
/// near: a line for each command (a run of the same line kept once, with
/// a count), and each image it named - whether it wrote to it.
#[derive(Default, Clone)]
pub struct Trace {
    lines: Vec<(String, u32)>,
    images: Vec<(u32, *mut Image, bool)>,
    dropped: u32,
}

impl Trace {
    pub fn line(&mut self, text: String) {
        if let Some(last) = self.lines.last_mut() {
            if last.0 == text {
                last.1 += 1;
                return;
            }
        }
        if self.lines.len() < MAX_CB_LINES {
            self.lines.push((text, 1));
        } else {
            self.dropped += 1;
        }
    }

    /// An image the command names; `written`, if it writes it.
    pub fn image(&mut self, image: *const Image, written: bool) {
        let Some(i) = (unsafe { image.as_ref() }) else { return };
        match self.images.iter_mut().find(|e| e.0 == i.id) {
            Some(e) => e.2 |= written,
            None => self.images.push((i.id, image as *mut Image, written)),
        }
    }
}

/// An attachment or a copy's side: the image, the format it is seen in,
/// the level's extent, the level, and the first layer and how many.
pub fn subresource(image: &Image, format: vk::Format, level: u32, layer: u32, layers: u32) -> String {
    let (w, h, d) = image.layout.level_extent(level.min(image.layout.levels.saturating_sub(1)));
    let depth = if d > 1 { alloc::format!("x{d}") } else { String::new() };
    alloc::format!("I{} {} {w}x{h}{depth} m{level} l{layer}+{layers}", image.id, name_of(format))
}

pub fn load_name(op: vk::AttachmentLoadOp) -> &'static str {
    match op {
        vk::AttachmentLoadOp::LOAD => "LOAD",
        vk::AttachmentLoadOp::CLEAR => "CLEAR",
        vk::AttachmentLoadOp::DONT_CARE => "DONT_CARE",
        _ => "NONE",
    }
}

pub fn store_name(op: vk::AttachmentStoreOp) -> &'static str {
    match op {
        vk::AttachmentStoreOp::STORE => "STORE",
        vk::AttachmentStoreOp::DONT_CARE => "DONT_CARE",
        _ => "NONE",
    }
}

/// A colour clear value as the format takes it: integers for an integer
/// format, floats for every other.
pub fn color_value(format: vk::Format, words: &[u32; 4]) -> String {
    let integer = crate::format::info(format).is_some_and(|i| i.integer);
    let parts: Vec<String> = words.iter()
        .map(|w| if integer { alloc::format!("{}", *w as i32) } else { sci(f32::from_bits(*w)) })
        .collect();
    alloc::format!("({})", parts.join(" "))
}

/// A float for a trace line.
pub fn float(v: f32) -> String {
    sci(v)
}

/// One line of the frame's trace into the log, if the bound allows.
fn say(text: &str) {
    if LINES.fetch_add(1, Relaxed) < MAX_LINES {
        log!("vulkan: FC {text}");
    } else {
        DROPPED.fetch_add(1, Relaxed);
    }
}

/// An image, described the first time the frame names it: its number,
/// format, extent, levels, layers, samples, usage, and how its memory is
/// laid out.
fn describe(id: u32, image: &Image) -> String {
    let l = &image.layout;
    let tiling = if l.linear {
        let at = if image.cpu == 0 { ", no program address (a swapchain's: read through the copy engine)" }
                 else { "" };
        alloc::format!("linear, pitch {}{at}", image.pitch())
    } else {
        let t = l.level[0].tiling;
        let deep = if t.z_log2 > 0 { alloc::format!(" and {} deep", 1u32 << t.z_log2) } else { String::new() };
        alloc::format!("block-linear, tiles {} GOBs tall{deep}, row stride {}", 1u32 << t.y_log2, l.level[0].row_stride)
    };
    alloc::format!("image I{id}: {} {}x{}x{}, {} levels, {} layers, 1 sample, usage {:#x}, {tiling}",
                   name_of(image.format), l.width, l.height, l.depth, l.levels, l.layers, image.usage.as_raw())
}

/// A submission's command buffers, in order: in the frame, each writes
/// its trace to the log - the images it names described first, the
/// images it writes put on the list to read back.
pub fn submitted(buffers: &[&crate::cmd::CommandBuffer]) {
    if !ON || !ARMED.load(Relaxed) || PRESENTS.load(Relaxed) + 1 < START {
        return;
    }
    // Kept until the present says whether this is the frame (`presenting`).
    let _held = STATE.lock.hold();
    let inner = unsafe { &mut *STATE.inner.get() };
    for b in buffers {
        let t = b.trace().cloned();
        if let Some(t) = &t {
            inner.ops += t.lines.iter()
                .filter(|(text, _)| text.starts_with("draw ") || text.starts_with("dispatch "))
                .map(|(_, times)| *times)
                .sum::<u32>();
        }
        inner.frame.push(t);
    }
}

/// The kept frame into the log: each command buffer's trace, the images
/// it names described first, the images it writes put on the list to
/// read back.
fn emit(inner: &mut Inner) {
    let frame = core::mem::take(&mut inner.frame);
    for t in frame {
        let n = BUFFERS.fetch_add(1, Relaxed);
        let Some(t) = t else {
            say(&alloc::format!("command buffer {n}: not traced - begun before the trace did"));
            continue;
        };
        for &(id, image, written) in &t.images {
            if !inner.seen.contains(&id) {
                inner.seen.push(id);
                say(&describe(id, unsafe { &*image }));
            }
            if written && !inner.targets.iter().any(|x| x.0 == id) {
                inner.targets.push((id, image));
                PENDING.store(true, Relaxed);
            }
        }
        let dropped = if t.dropped > 0 { alloc::format!(", {} more not kept", t.dropped) } else { String::new() };
        say(&alloc::format!("command buffer {n}: {} lines{dropped}", t.lines.len()));
        for (text, times) in &t.lines {
            if *times > 1 {
                say(&alloc::format!("{text} x{times}"));
            } else {
                say(text);
            }
        }
    }
}

/// A present of `image` to a swapchain `width` wide: counted, and if it
/// is present `FRAME`, the frame's images are read and written before it
/// is shown - on the presenting thread, after the frame's work is done,
/// once. The game stalls for the seconds that takes.
pub fn presenting(dev: &mut Device, image: *mut Image, width: u32) {
    if !ON || width < MIN_WIDTH || !ARMED.load(Relaxed) {
        return;
    }
    let n = PRESENTS.fetch_add(1, Relaxed) + 1;
    if n + WARM == START {
        log!("vulkan: frame capture - command buffers begun from now on keep a trace");
    }
    if n < START {
        return;
    }
    let chosen = {
        let _held = STATE.lock.hold();
        let inner = unsafe { &mut *STATE.inner.get() };
        let heavy = inner.ops >= HEAVY || n >= LAST;
        if heavy {
            ARMED.store(false, Relaxed);
            AT.store(n, Relaxed);
            log!("vulkan: FC - the frame ending with present {n}: {} draws and dispatches in {} command \
                  buffers (image ids: I<n>; draws name their shaders by dump number, vertex/fragment)",
                 inner.ops, inner.frame.len());
            emit(inner);
        } else {
            inner.frame.clear();
        }
        inner.ops = 0;
        heavy
    };
    if chosen {
        capture(dev, image);
    }
}

#[inline(never)]
fn capture(dev: &mut Device, presented: *mut Image) {
    let start = unsafe { crate::device::GetTickCount() };
    let (lines, dropped) = (LINES.load(Relaxed).min(MAX_LINES), DROPPED.load(Relaxed));
    let cut = if dropped > 0 { alloc::format!(" - TRUNCATED, {dropped} lines not written") } else { String::new() };
    log!("vulkan: FC - end of the trace: {} command buffers, {lines} lines{cut}", BUFFERS.load(Relaxed));
    if wait_for(dev.last, u64::MAX) != Waited::Reached {
        log!("vulkan: FC - the device was lost before the frame finished; nothing read");
        PENDING.store(false, Relaxed);
        return;
    }
    let _held = STATE.lock.hold();
    let inner = unsafe { &mut *STATE.inner.get() };
    if let Some(p) = unsafe { presented.as_ref() } {
        if !inner.seen.contains(&p.id) {
            inner.seen.push(p.id);
            log!("vulkan: FC presented {}", describe(p.id, p));
        }
        if !inner.targets.iter().any(|t| t.0 == p.id) {
            inner.targets.push((p.id, presented));
        }
        log!("vulkan: FC - the image presented is I{}", p.id);
    }
    let skipped = inner.targets.len().saturating_sub(MAX_IMAGES);
    if skipped > 0 {
        log!("vulkan: FC - {} images written to, the first {MAX_IMAGES} read: {skipped} not", inner.targets.len());
    }
    unsafe { crate::CreateDirectoryW(wide("\\FRAMES").as_ptr(), core::ptr::null_mut()) };
    let mut written = 0;
    for &(id, image) in inner.targets.iter().take(MAX_IMAGES) {
        if let Some(image) = unsafe { image.as_ref() } {
            written += read(dev, id, image) as u32;
        }
    }
    let n = inner.targets.len().min(MAX_IMAGES);
    inner.targets.clear();
    PENDING.store(false, Relaxed);
    let ms = unsafe { crate::device::GetTickCount() }.wrapping_sub(start);
    log!("vulkan: FC - {written} of {n} images written to \\FRAMES in {ms} ms");
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

/// A Vec of `n` zero bytes, or None if the heap has not got them.
fn bytes(n: usize) -> Option<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).ok()?;
    v.resize(n, 0);
    Some(v)
}

/// Level 0 of layer 0 copied out by the copy engine into memory both
/// sides see, rows `pitch` apart: (program address, pitch). The frame's
/// work is done, so the copy waits for nothing but itself.
fn copy_out(dev: &mut Device, image: &Image, row_bytes: u32, rows: u32) -> Option<(u64, u32)> {
    use nvpush::depth::{ce_copy, Side};
    let pitch = row_bytes.next_multiple_of(256);
    let (cpu, gpu) = card_memory(pitch as u64 * rows as u64)?;
    let word = dev.scratch.1 + COPY_AT;
    let mut w = Vec::with_capacity(64);
    w.extend_from_slice(&nvpush::gpfifo::release(word, 0));
    w.extend_from_slice(&ce_copy(dev.ce, crate::cmd::image_side(image, 0, 0, 0, 0, 0), Side::Pitch { va: gpu, pitch },
                                 row_bytes, rows, word, 1));
    w.extend_from_slice(&nvpush::gpfifo::acquire(word, 1));
    match submit_words(dev, &w).map(|seq| wait_for(seq, 10_000_000_000)) {
        Some(Waited::Reached) => Some((cpu, pitch)),
        _ => {
            log!("vulkan: FC - the copy engine's copy of an image did not finish");
            unsafe { muninn_gpu(op::FREE, cpu, 0) };
            None
        }
    }
}

/// A file on the stick, written a piece at a time.
struct File(*mut core::ffi::c_void);

impl File {
    fn create(path: &str) -> Option<File> {
        const GENERIC_WRITE: u32 = 0x4000_0000;
        const CREATE_ALWAYS: u32 = 2;
        let p = wide(path);
        let h = unsafe {
            crate::CreateFileW(p.as_ptr(), GENERIC_WRITE, 0, core::ptr::null_mut(), CREATE_ALWAYS, 0,
                               core::ptr::null_mut())
        };
        (!h.is_null() && h as usize != usize::MAX).then_some(File(h))
    }

    fn write(&mut self, data: &[u8]) -> bool {
        let mut done = 0u32;
        let ok = unsafe { crate::WriteFile(self.0, data.as_ptr(), data.len() as u32, &mut done, core::ptr::null_mut()) };
        ok != 0 && done as usize == data.len()
    }
}

impl Drop for File {
    fn drop(&mut self) {
        unsafe { crate::CloseHandle(self.0) };
    }
}

/// One image read back and written: level 0 of layer 0, row by row - out
/// of its memory (de-tiled a row of tiles at a time) or, with no program
/// address, out of the copy engine's copy - each row checked against the
/// copy engine's where there are both, each texel counted and made a
/// pixel. Whether a file was written.
#[inline(never)]
fn read(dev: &mut Device, id: u32, image: &Image) -> bool {
    let l = &image.layout;
    let name = name_of(image.format);
    let head = alloc::format!("I{id} {name} {}x{}", l.width, l.height);
    let Some(d) = decoder(image.format) else {
        log!("vulkan: FC {head}: not read - a format the capture does not decode");
        return false;
    };
    let (w, h) = (l.width, l.height);
    let el = d.bytes;
    let row_bytes = w * el;
    if w > MAX_SIDE || h > MAX_SIDE || row_bytes as u64 * h as u64 > MAX_BYTES {
        log!("vulkan: FC {head}: not read - larger than {MAX_SIDE}x{MAX_SIDE} or 64 MiB");
        return false;
    }
    if image.gpu == 0 {
        log!("vulkan: FC {head}: not read - no memory bound");
        return false;
    }
    let copy = copy_out(dev, image, row_bytes, h);
    if copy.is_none() && image.cpu == 0 {
        log!("vulkan: FC {head}: not read - no program address and no copy engine copy");
        return false;
    }
    let t = Tiled::of_level(l, 0);
    let band_len = if l.linear || image.cpu == 0 { 0 } else { t.band_bytes() as usize };
    let (Some(mut band), Some(mut row), Some(mut out)) = (bytes(band_len), bytes(row_bytes as usize), bytes(0)) else {
        log!("vulkan: FC {head}: not read - no heap for its rows");
        free(copy);
        return false;
    };
    if out.try_reserve_exact(CHUNK + w as usize * 4).is_err() {
        log!("vulkan: FC {head}: not read - no heap for its rows");
        free(copy);
        return false;
    }
    let path = alloc::format!("\\FRAMES\\FC-I{id}-{name}.BMP");
    let Some(mut file) = File::create(&path) else {
        log!("vulkan: FC {head}: {path} could not be made");
        free(copy);
        return false;
    };
    let mut ok = file.write(&bmp_header(w, h));
    let mut stats = Stats::default();
    let channels = d.channels().len();
    let (mut differ, mut first) = (0u32, None);
    for y in 0..h {
        let from_copy = |row: &mut [u8], (cpu, pitch): (u64, u32)| unsafe {
            core::ptr::copy_nonoverlapping((cpu + y as u64 * pitch as u64) as *const u8, row.as_mut_ptr(), row.len());
        };
        if image.cpu == 0 {
            from_copy(&mut row, copy.unwrap_or((0, 0)));
        } else if l.linear {
            unsafe {
                core::ptr::copy_nonoverlapping((image.cpu + y as u64 * image.pitch() as u64) as *const u8,
                                               row.as_mut_ptr(), row.len());
            }
        } else {
            if y % t.band_rows() == 0 {
                let at = image.cpu + (y / t.band_rows()) as u64 * t.band_bytes();
                unsafe { core::ptr::copy_nonoverlapping(at as *const u8, band.as_mut_ptr(), band.len()) };
            }
            detile_row(&band, &t, y, &mut row);
        }
        // The card's de-tiling against the processor's.
        if let (Some((cpu, pitch)), true) = (copy, image.cpu != 0) {
            let theirs = unsafe {
                core::slice::from_raw_parts((cpu + y as u64 * pitch as u64) as *const u8, row.len())
            };
            if let Some(x) = row.iter().zip(theirs).position(|(a, b)| a != b) {
                differ += 1;
                first.get_or_insert((y, x, row[x], theirs[x]));
            }
        }
        for x in 0..w as usize {
            let v = d.decode(&row[x * el as usize..(x + 1) * el as usize]);
            stats.add(&v, channels);
            out.extend_from_slice(&d.preview(&v));
        }
        if out.len() >= CHUNK || y + 1 == h {
            ok &= file.write(&out);
            out.clear();
        }
    }
    drop(file);
    free(copy);
    let layers = if l.layers > 1 { alloc::format!(" (layer 0 of {})", l.layers) } else { String::new() };
    let check = match (copy.is_some(), image.cpu != 0, first) {
        (true, true, None) => String::from("the copy engine's copy agrees on every row"),
        (true, true, Some((y, x, a, b))) => alloc::format!(
            "the copy engine's copy DISAGREES on {differ} of {h} rows, first row {y} byte {x} \
             ({a:#04x} read here, {b:#04x} by the copy engine)"),
        (true, false, _) => String::from("read through the copy engine"),
        _ => String::from("no copy engine copy to check against"),
    };
    let status = if ok { "" } else { " - THE FILE WAS NOT WRITTEN WHOLE" };
    log!("vulkan: FC {head}{layers} -> {path}{status}; {check}");
    log!("vulkan: FC I{id} numbers: {}", stats.summary(&d));
    ok
}

fn free(copy: Option<(u64, u32)>) {
    if let Some((cpu, _)) = copy {
        unsafe { muninn_gpu(op::FREE, cpu, 0) };
    }
}

//! A library in memory once, for every program that has it.
//!
//! Each process used to read its libraries from the disk, put their addresses
//! right and keep the result to itself. For Chromium that is 345 MiB of
//! chrome.dll and 8.7 seconds, for each of its seven processes.
//!
//! Now the first one to want a library makes a copy with the addresses put
//! right for where it goes, and that copy is what everybody has: the pages
//! nobody may write are the same pages. A process gets its own of the ones
//! that can be written, of the ones its imports are put into, and of any
//! other the moment it asks to be allowed to write there (`vm::protect`).
//!
//! A library lands at the same address in every process that loads the same
//! things in the same order, which the processes of one program do. At
//! another address it is another copy.
//!
//! One that nobody has any more is kept for the next, until there is an
//! eighth of the memory of those or somebody needs it. A file that is written
//! to, moved or removed is forgotten here (`changed`); whoever runs from it
//! goes on with what it was.

use crate::pe::{Bytes, Image};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use x86_64::structures::paging::{FrameAllocator, FrameDeallocator, PhysFrame};
use x86_64::PhysAddr;

/// Shorter than this it is not worth a list.
const LEAST: u32 = 64 << 10;
const PAGE: usize = 4096;
const PIECE: usize = 1 << 20;

/// What a page of a template is besides where it is: the low bits.
pub const WRITABLE: u64 = 1;
pub const RUNS: u64 = 2;
pub const AT: u64 = !0xFFF;

pub struct Template {
    /// One word a page. Zero for one with nothing in it.
    pub pages: Vec<u64>,
    pub fixed: usize,
}

impl Drop for Template {
    fn drop(&mut self) {
        let mut frames = crate::memory::GlobalFrames;
        for p in self.pages.iter().filter(|p| **p != 0) {
            unsafe { frames.deallocate_frame(PhysFrame::containing_address(PhysAddr::new(p & AT))) };
        }
    }
}

struct Entry {
    path: String,
    size: u64,
    base: u64,
    /// None while somebody is making it.
    made: Option<Arc<Template>>,
    used: u64,
}

static KEPT: crate::lock::Mutex<Vec<Entry>> = crate::lock::Mutex::new(Vec::new());
static MADE: AtomicU64 = AtomicU64::new(0);
static FOUND: AtomicU64 = AtomicU64::new(0);

/// One spelling for each file.
fn spelled(path: &str) -> String {
    // At most the path.
    let mut out = String::with_capacity(path.len());
    for c in path.trim_start_matches(['\\', '/']).chars() {
        out.push(if c == '/' { '\\' } else { c.to_ascii_lowercase() });
    }
    out
}

/// `image`, from `src`, which is the file at `path`, as it is at `base`. None
/// when it is not one that can be had this way; then it is loaded as ever.
pub fn of<B: Bytes + ?Sized>(path: &str, src: &B, image: &Image, base: u64) -> Option<Arc<Template>> {
    if image.size_in_memory < LEAST || image.section_alignment < 0x1000 || image.sections.iter().any(|s| s.rva & 0xFFF != 0) {
        return None;
    }
    let (path, size) = (spelled(path), src.len() as u64);
    let is = |e: &Entry| e.base == base && e.size == size && e.path == path;
    // Somebody may be at it. Whoever that is has nothing we have.
    let began = crate::time::cycles();
    loop {
        let mut kept = crate::thread::hold(&KEPT);
        match kept.iter_mut().find(|e| is(e)) {
            Some(Entry { made: Some(t), used, .. }) => {
                *used = crate::time::cycles();
                FOUND.fetch_add(1, Ordering::Relaxed);
                return Some(t.clone());
            }
            Some(_) => {}
            None => {
                kept.push(Entry { path: path.clone(), size, base, made: None, used: began });
                break;
            }
        }
        drop(kept);
        if crate::time::ms_since(began) > 60_000 || !crate::thread::can_wait() {
            return None;
        }
        crate::thread::arm(crate::thread::Wait::Until(crate::time::cycles() + crate::time::ms(2)));
        crate::thread::sleep();
        crate::thread::disarm();
    }
    // Somebody who can write to it now may do so when nobody is looking.
    let steady = !crate::vfs::open_for_writing(&path);
    let made = if steady { build(src, image, base).map(Arc::new) } else { None };
    let mut kept = crate::thread::hold(&KEPT);
    match (&made, kept.iter().position(|e| is(e) && e.made.is_none())) {
        (Some(t), Some(i)) => {
            kept[i].made = Some(t.clone());
            MADE.fetch_add(1, Ordering::Relaxed);
        }
        // It was changed meanwhile: this one is for whoever asked.
        (_, Some(i)) => {
            kept.swap_remove(i);
        }
        _ => {}
    }
    drop(kept);
    tidy(crate::memory::frame_stats().1 / PAGE as u64 / 8);
    made
}

fn build<B: Bytes + ?Sized>(src: &B, image: &Image, base: u64) -> Option<Template> {
    let count = (image.size_in_memory as usize).div_ceil(PAGE);
    let mut t = Template { pages: Vec::new(), fixed: 0 };
    t.pages.try_reserve_exact(count).ok()?;
    if !crate::vm::take(count as u64) {
        tidy(0);
        if !crate::vm::take(count as u64) {
            return None;
        }
    }
    // At most a word for each page of an image that the parser let through.
    t.pages.resize(count, 0);
    let off = crate::memory::phys_offset().as_u64();
    let mut buffer = crate::heap::zeroed(PIECE.min(src.len()))?;
    // The headers, and each section as much of it as the file has.
    let headers = (0u32, image.headers_size, 0usize, (image.headers_size as usize).min(src.len()), 0u64);
    let sections = image.sections.iter().map(|s| {
        let room = image.size_in_memory.saturating_sub(s.rva).min(s.file_size) as usize;
        let len = if s.zero_filled() { 0 } else { room.min(src.len().saturating_sub(s.file_offset as usize)) };
        (s.rva, s.virtual_size.max(s.file_size), s.file_offset as usize, len, s.writable() as u64 * WRITABLE | s.executable() as u64 * RUNS)
    });
    for (rva, whole, from, len, is) in core::iter::once(headers).chain(sections) {
        // Pages that can be written and have nothing in them are given to
        // each process as empty ones.
        let first = rva as usize / PAGE;
        let last = first + if is & WRITABLE != 0 { len.div_ceil(PAGE) } else { (whole as usize).div_ceil(PAGE) };
        for (n, p) in t.pages.iter_mut().enumerate().take(last).skip(first) {
            if *p == 0 {
                let f = crate::memory::GlobalFrames.allocate_frame()?.start_address().as_u64();
                unsafe { core::ptr::write_bytes((off + f) as *mut u8, 0, PAGE) };
                *p = f;
            }
            *p = *p & AT | is;
            if n % 256 == 0 {
                crate::thread::give_way();
            }
        }
        let mut done = 0;
        while done < len {
            let n = (len - done).min(buffer.len());
            if !src.read(from + done, &mut buffer[..n]) {
                return None;
            }
            // Every section starts on a page.
            for (i, part) in buffer[..n].chunks(PAGE).enumerate() {
                let p = *t.pages.get(first + done / PAGE + i)? & AT;
                unsafe { core::ptr::copy_nonoverlapping(part.as_ptr(), (off + p) as *mut u8, part.len()) };
            }
            done += n;
            crate::thread::give_way();
        }
    }
    let moved = base.wrapping_sub(image.preferred_base);
    let pages = &t.pages;
    let size = image.size_in_memory as u64;
    let (fixed, _) = crate::pe::relocations(src, image, |rva| {
        let rva = rva as usize;
        if rva as u64 + 8 > size {
            return;
        }
        let (n, at) = (rva / PAGE, rva % PAGE);
        // One that is in nobody's section, or an empty page: nothing to put
        // right there.
        if pages[n] == 0 {
            return;
        }
        if at + 8 <= PAGE {
            let to = (off + (pages[n] & AT) + at as u64) as *mut u64;
            unsafe { to.write_unaligned(to.read_unaligned().wrapping_add(moved)) };
        } else if pages[n + 1] != 0 {
            let byte = |i: usize| (off + (pages[n + (at + i) / PAGE] & AT) + ((at + i) % PAGE) as u64) as *mut u8;
            let mut v = [0u8; 8];
            for (i, b) in v.iter_mut().enumerate() {
                *b = unsafe { *byte(i) };
            }
            for (i, b) in u64::from_le_bytes(v).wrapping_add(moved).to_le_bytes().into_iter().enumerate() {
                unsafe { *byte(i) = b };
            }
        }
    });
    t.fixed = fixed;
    Some(t)
}

/// Lets go of what nobody has, the longest unused first, until there are at
/// most `most` pages of those. How many went.
pub fn tidy(most: u64) -> u64 {
    let mut gone = Vec::new();
    {
        let mut kept = crate::thread::hold(&KEPT);
        let idle = |e: &Entry| e.made.as_ref().filter(|t| Arc::strong_count(t) == 1).map(|t| t.pages.len() as u64);
        let mut have: u64 = kept.iter().filter_map(idle).sum();
        while have > most {
            let Some(i) = (0..kept.len()).filter(|&i| idle(&kept[i]).is_some()).min_by_key(|&i| kept[i].used) else { break };
            have -= idle(&kept[i]).unwrap_or(0);
            gone.push(kept.swap_remove(i));
        }
    }
    // The pages themselves, with nothing held.
    gone.iter().filter_map(|e| e.made.as_ref()).map(|t| t.pages.len() as u64).sum()
}

/// A file, or everything in a directory, is not what it was, or may not be
/// from now on.
pub fn changed(path: &str) {
    let path = spelled(path);
    let mut gone = Vec::new();
    {
        let mut kept = crate::thread::hold(&KEPT);
        let mut i = 0;
        while i < kept.len() {
            let e = &kept[i].path;
            // A short name with a number could be any of them.
            let is = path.is_empty() || path.contains('~') || e.starts_with(&path) && matches!(e.as_bytes().get(path.len()), None | Some(b'\\'));
            if is {
                gone.push(kept.swap_remove(i));
            } else {
                i += 1;
            }
        }
    }
    drop(gone);
}

/// How many there are, the pages of them, the pages of those nobody has;
/// how many were made and how many times one was there already.
pub fn state() -> (usize, u64, u64, u64, u64) {
    let kept = crate::thread::hold(&KEPT);
    let pages = |all: bool| kept.iter().filter_map(|e| e.made.as_ref()).filter(|t| all || Arc::strong_count(t) == 1)
        .map(|t| t.pages.iter().filter(|p| **p != 0).count() as u64).sum();
    (kept.len(), pages(true), pages(false), MADE.load(Ordering::Relaxed), FOUND.load(Ordering::Relaxed))
}

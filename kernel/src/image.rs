//! A program or library file, read where it lies.
//!
//! The loader used to read every image whole into the kernel heap and
//! copy its sections out of that copy. The heap is 256 MiB and a Unity
//! game's `GameAssembly.dll` can be a good part of that, `UnityPlayer.dll`
//! tens of megabytes more, and the copy existed only to be copied again.
//! An image is now an open file: the parser reads its headers and tables
//! at offsets (`pe::Bytes`), and each section goes from the file into the
//! process's own pages a megabyte at a time, through `vm::copy_to_user`,
//! so at most a megabyte of any image is ever in the kernel at once.

use alloc::vec::Vec;

/// An image's bytes: a file kept open, or (for the few callers that
/// already hold one, such as a check's fixture) the whole thing in memory.
pub enum Source {
    Whole(Vec<u8>),
    File { handle: u64, size: u64 },
}

impl Source {
    /// Opens a file to load from. None if it is not there or is a
    /// directory.
    pub fn open(path: &str) -> Option<Source> {
        let (directory, size) = crate::vfs::stat_size(path)?;
        if directory {
            return None;
        }
        let handle = crate::vfs::open(path)?;
        Some(Source::File { handle, size })
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Source::File { handle, .. } = self {
            crate::vfs::close(*handle);
        }
    }
}

impl crate::pe::Bytes for Source {
    fn len(&self) -> usize {
        match self {
            Source::Whole(v) => v.len(),
            Source::File { size, .. } => usize::try_from(*size).unwrap_or(usize::MAX),
        }
    }
    fn read(&self, at: usize, into: &mut [u8]) -> bool {
        match self {
            Source::Whole(v) => v.as_slice().read(at, into),
            Source::File { handle, size } => {
                if (at as u64).checked_add(into.len() as u64).is_none_or(|end| end > *size) {
                    return false;
                }
                let mut done = 0usize;
                while done < into.len() {
                    match crate::vfs::read_at(*handle, (at + done) as u64, &mut into[done..]) {
                        Some(n) if n > 0 => done += n,
                        _ => return false,
                    }
                }
                true
            }
        }
    }
}

/// The most of an image held in the kernel at once while it is placed.
const PIECE: usize = 1 << 20;

/// Copies `len` bytes of an image, from file offset `from`, into the
/// current process at `to`. Through a kernel buffer of at most `PIECE`
/// bytes and `vm::copy_to_user`, which refuses memory that is not the
/// program's to write rather than faulting the kernel on it. False if
/// the file could not be read or the memory was not there.
pub fn place<B: crate::pe::Bytes + ?Sized>(src: &B, from: usize, to: u64, len: usize) -> bool {
    let Some(mut buf) = crate::heap::zeroed(len.min(PIECE)) else { return false };
    let mut done = 0usize;
    while done < len {
        let n = (len - done).min(PIECE);
        if !src.read(from + done, &mut buf[..n]) || !crate::vm::copy_to_user(to + done as u64, &buf[..n]) {
            return false;
        }
        done += n;
        crate::thread::give_way();
    }
    true
}

/// The headers and every section of `image` from `src` into the current
/// process at `base`, each section as much as its file part holds (the
/// rest of its pages stay the zeros they were mapped with). False if any
/// part could not be read or placed.
pub fn place_sections<B: crate::pe::Bytes + ?Sized>(src: &B, image: &crate::pe::Image, base: u64) -> bool {
    let headers = (image.headers_size as usize).min(src.len());
    let mut ok = place(src, 0, base, headers);
    for sec in image.sections.iter() {
        if sec.zero_filled() || sec.file_size == 0 {
            continue;
        }
        let from = sec.file_offset as usize;
        // The part the file has, and never past the end of the image in
        // memory - the next section's copy covers any overlap with it.
        let room = image.size_in_memory.saturating_sub(sec.rva).min(sec.file_size);
        let take = (room as usize).min(src.len().saturating_sub(from));
        ok &= place(src, from, base + sec.rva as u64, take);
    }
    ok
}

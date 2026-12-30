//! kernel32, loaded rather than compiled in.
//!
//! A Windows program calls `WriteConsoleA`. Something has to be at
//! that address, and it cannot be kernel code: the program runs in
//! ring 3 and the kernel's pages are not user-accessible, so a call
//! into one faults before it does anything. Whatever the import table
//! points at has to be ring 3 code that makes a system call.
//!
//! The first version of this was three naked functions here, copied
//! into a user page. That is the right shape for moving registers from
//! where Windows puts them to where a system call wants them, and the
//! wrong shape for anything with logic in it - `CreateFileW` takes a
//! UTF-16 path and has to narrow it, `HeapAlloc` has flags,
//! `GetLastError` has state. Those are programs, not thunks, and
//! hand-assembling thirty of them was never going to happen.
//!
//! So the shim is `userland/kernel32`, compiled, linked for the
//! address it is mapped at, and read off a disk like anything else.
//! What is left here is reading the export directory at the front of that
//! image - it starts as any Windows library does - which says where each
//! function ended up. The kernel does not know the list and does not need
//! rebuilding when it changes.

use alloc::string::String;
use alloc::vec::Vec;

/// One function the shim provides, as its export directory says.
pub struct Export {
    pub name: String,
    pub address: u64,
}

/// The shim image, as read off a disk.
pub struct Shim {
    /// By name, in the order of their bytes.
    pub exports: Vec<Export>,
    /// Which parts of it are code and which are data.
    pub sections: Vec<crate::pe::Section>,
    pub bytes: Vec<u8>,
}

impl Shim {
    pub fn find(&self, name: &str) -> Option<u64> {
        // An import by ordinal has no name, and no entry is nameless.
        if name.is_empty() {
            return None;
        }
        match self.exports.binary_search_by(|e| e.name.as_str().cmp(name)) {
            Ok(i) => Some(self.exports[i].address),
            Err(_) => self.exports.iter().find(|e| e.name.eq_ignore_ascii_case(name)).map(|e| e.address),
        }
    }
}

/// Reads the front of the image.
///
/// It says where each function ended up, because only the linker knows that
/// and `tools/mkshim.py` writes it in from the symbols the link actually
/// produced. Reading it here rather than compiling the addresses into the
/// kernel means a function can be added to the shim without the kernel
/// knowing it happened.
pub fn parse(bytes: Vec<u8>) -> Option<Shim> {
    let image = crate::pe::parse(&bytes[..]).ok()?;
    // Laid out for one address, and laid out in the file as it is there.
    if image.preferred_base != crate::user::PE_SHIM || image.exports.is_empty()
        || image.sections.iter().any(|s| s.rva != s.file_offset)
    {
        return None;
    }
    let mut exports: Vec<Export> = image.exports.into_iter()
        .map(|e| Export { name: e.name, address: crate::user::PE_SHIM + e.rva as u64 })
        .collect();
    exports.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Some(Shim { exports, sections: image.sections, bytes })
}

/// The one loaded this boot.
static LOADED: crate::lock::Mutex<Option<Shim>> = crate::lock::Mutex::new(None);

pub fn load() -> bool {
    let Some(bytes) = crate::vfs::read("KERNEL32.SHM") else {
        return false;
    };
    let size = bytes.len();
    match parse(bytes) {
        Some(shim) => {
            *LOADED.lock() = Some(shim);
            true
        }
        None => {
            crate::serial_println!(
                "  KERNEL32.SHM is there ({} bytes) but its front was refused - \
                 not a library, not for that address, or with no exports", size);
            false
        }
    }
}

/// Runs `f` with the loaded shim, if there is one.
pub fn with<T>(f: impl FnOnce(&Shim) -> T) -> Option<T> {
    let held = LOADED.lock();
    held.as_ref().map(f)
}

pub fn provides() -> usize {
    LOADED.lock().as_ref().map_or(0, |s| s.exports.len())
}

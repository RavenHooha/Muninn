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
//! What is left here is reading the table at the front of that image,
//! which says where each function ended up. The kernel does not know
//! the list and does not need rebuilding when it changes.

use alloc::string::String;
use alloc::vec::Vec;

/// One function the shim provides, as its table says.
pub struct Export {
    pub name: String,
    pub address: u64,
}

/// The shim image, as read off a disk.
pub struct Shim {
    pub exports: Vec<Export>,
    pub bytes: Vec<u8>,
}

impl Shim {
    pub fn find(&self, name: &str) -> Option<u64> {
        // An import by ordinal has no name, and no entry is nameless.
        if name.is_empty() {
            return None;
        }
        self.exports
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(name))
            .map(|e| e.address)
    }
}

const MAGIC: &[u8; 4] = b"SHIM";
const HEADER: usize = 8;
/// A name and an address. Sixty-four bytes for the name, because the
/// C runtime exports `_register_thread_local_exe_atexit_callback` and
/// thirty-two silently truncated it into an import that never matched
/// anything.
const ENTRY: usize = 72;

/// Reads the table at the front of the image.
///
/// The table says where each function ended up, because only the
/// linker knows that and it is written in by the build tool from the
/// symbols the link actually produced. Reading it here rather than
/// compiling the addresses into the kernel means a function can be
/// added to the shim without the kernel knowing it happened.
pub fn parse(bytes: Vec<u8>) -> Option<Shim> {
    if bytes.len() < HEADER || &bytes[0..4] != MAGIC {
        return None;
    }
    let count = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    // As many as the table the shim's linker script reserves can hold:
    // 0x10000 bytes, the same number as TABLE_SIZE in tools/mkshim.py
    // and `. += 0x10000` in userland/kernel32/link.ld. It was a bare 256
    // here, which the shim passed the day it learned what PuTTY asks
    // for, and the only symptom was "no kernel32 shim".
    const TABLE_SIZE: usize = 0x10000;
    if count == 0 || HEADER + count * ENTRY > TABLE_SIZE || bytes.len() < HEADER + count * ENTRY {
        return None;
    }
    let mut exports = Vec::new();
    for i in 0..count {
        let at = HEADER + i * ENTRY;
        let raw = &bytes[at..at + 64];
        let end = raw.iter().position(|c| *c == 0).unwrap_or(64);
        let name = core::str::from_utf8(&raw[..end]).ok()?;
        let mut addr = [0u8; 8];
        addr.copy_from_slice(&bytes[at + 64..at + 72]);
        exports.push(Export {
            name: String::from(name),
            address: u64::from_le_bytes(addr),
        });
    }
    Some(Shim { exports, bytes })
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
                "  KERNEL32.SHM is there ({} bytes) but its table was refused - \
                 bad magic, no exports, or more than the table can hold", size);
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

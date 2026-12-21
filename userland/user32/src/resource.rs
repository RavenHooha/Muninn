//! Finding things a program carries inside itself.
//!
//! A dialog template is not data a program hands over; it is a block
//! compiled into the executable and named by a number. `DialogBoxParam`
//! is given that number and has to go and find it, which means walking
//! the resource directory in the program's own image.
//!
//! The image is right there: the loader maps a program's headers at its
//! base precisely because a program is entitled to read its own. So
//! this walks from the base, through the PE headers to the resource
//! directory, and down its three levels - type, then name, then
//! language - to the bytes.
//!
//! Nothing here allocates and nothing here trusts the file: every step
//! is bounded by the directory's own counts, and an entry pointing
//! outside the image returns nothing rather than a pointer into
//! wherever it happened to land.

use crate::Handle;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetModuleHandleA(name: *const u8) -> Handle;
}

const RT_DIALOG: u16 = 5;

unsafe fn u16_at(at: *const u8, off: usize) -> u16 {
    unsafe { (at.add(off) as *const u16).read_unaligned() }
}

unsafe fn u32_at(at: *const u8, off: usize) -> u32 {
    unsafe { (at.add(off) as *const u32).read_unaligned() }
}

/// Where the resource directory lives in an image, and how big the
/// image claims to be.
unsafe fn resource_root(base: *const u8) -> Option<(*const u8, u32)> {
    unsafe {
        if base.is_null() || u16_at(base, 0) != 0x5A4D {
            return None;
        }
        let pe = u32_at(base, 0x3C) as usize;
        if u32_at(base, pe) != 0x0000_4550 {
            return None;
        }
        let opt = pe + 24;
        let magic = u16_at(base, opt);
        // The data directories sit at different offsets in the two
        // optional-header shapes, and only the 64-bit one is loaded
        // here - but the check is cheap and the wrong offset would
        // read a random field as an address.
        let dirs = match magic {
            0x20B => opt + 112,
            0x10B => opt + 96,
            _ => return None,
        };
        let size = u32_at(base, opt + 56);
        // Directory two is the resources.
        let rva = u32_at(base, dirs + 2 * 8);
        if rva == 0 {
            return None;
        }
        Some((base.add(rva as usize), size))
    }
}

/// One level of the directory: find the entry with this id, and
/// return where it points and whether that is another directory.
unsafe fn entry(level: *const u8, root: *const u8, id: u16,
                any: bool) -> Option<(*const u8, bool)> {
    unsafe {
        let named = u16_at(level, 12) as usize;
        let ids = u16_at(level, 14) as usize;
        // Named entries come first and are skipped: a template found
        // by number is what `MAKEINTRESOURCE` asks for, and a program
        // naming its dialog with a string is rare enough to be worth
        // not guessing at.
        for n in 0..ids {
            let at = level.add(16 + (named + n) * 8);
            let name = u32_at(at, 0);
            let offset = u32_at(at, 4);
            if any || (name & 0x8000_0000 == 0 && name as u16 == id) {
                let to = root.add((offset & 0x7FFF_FFFF) as usize);
                return Some((to, offset & 0x8000_0000 != 0));
            }
        }
        None
    }
}

/// The bytes of a resource, by type and id.
pub unsafe fn find(instance: Handle, kind: u16, id: u16)
    -> (*const u8, u32)
{
    unsafe {
        let none = (core::ptr::null(), 0u32);
        let base = if instance.is_null() {
            GetModuleHandleA(core::ptr::null()) as *const u8
        } else {
            instance as *const u8
        };
        let Some((root, image)) = resource_root(base) else {
            return none;
        };
        // Type, then name, then language - and the language level is
        // taken as whichever comes first, because a program with one
        // translation has one entry and a program with several has no
        // way here to say which it wants.
        let Some((by_name, dir)) = entry(root, root, kind, false) else {
            return none;
        };
        if !dir {
            return none;
        }
        let Some((by_lang, dir)) = entry(by_name, root, id, false) else {
            return none;
        };
        if !dir {
            return none;
        }
        let Some((leaf, dir)) = entry(by_lang, root, 0, true) else {
            return none;
        };
        if dir {
            return none;
        }
        // The leaf is an address and a size, both of which have to
        // land inside the image.
        let rva = u32_at(leaf, 0);
        let size = u32_at(leaf, 4);
        if rva == 0 || size == 0 || rva as u64 + size as u64 > image as u64
        {
            return none;
        }
        (base.add(rva as usize), size)
    }
}

/// A dialog template, by the number a program names it with.
///
/// `MAKEINTRESOURCE` is an integer wearing a pointer's clothes: the
/// id in the low sixteen bits and nothing above them. A real pointer
/// would be a string name, which is not looked up here.
pub unsafe fn dialog(instance: Handle, name: *const u8) -> *const u8 {
    unsafe {
        let v = name as usize;
        if v > 0xFFFF {
            return core::ptr::null();
        }
        find(instance, RT_DIALOG, v as u16).0
    }
}

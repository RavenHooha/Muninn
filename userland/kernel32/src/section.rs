//! What a handle on shared memory allows, and asking what it is.
//!
//! The kernel holds the regions and what each handle on them may be used
//! for (`kernel/src/shm.rs`); this is the way in to that, with Windows'
//! numbers and rules. File mappings are built on it in mem.rs.

use super::*;
use mem::MAPPING_MARK;

const SYS_SECTION: u64 = 110;
/// In the high half of an answer that is an error (`kernel/src/vm.rs`).
const FAILED: u64 = 0xFFFF_FFFF_0000_0000;

const SECTION_QUERY: u32 = 1;
const SECTION_MAP_WRITE: u32 = 2;
const SECTION_MAP_READ: u32 = 4;
const SECTION_MAP_EXECUTE: u32 = 8;
pub const SECTION_ALL_ACCESS: u32 = 0xF_001F;
/// Every right a section has, and SYNCHRONIZE, which it can carry.
const SECTION_VALID: u32 = 0x1F_001F;
const READ_CONTROL: u32 = 0x2_0000;
const WRITE_DAC: u32 = 0x4_0000;

/// As the kernel reads it: `SectionAsk` in `kernel/src/syscall.rs`.
#[repr(C)]
struct Ask {
    name: u64,
    name_len: u64,
    bytes: u64,
    how: u32,
    access: u32,
    grant: u32,
    existed: u32,
    handle: u64,
    size: u64,
}

/// What a handle is.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Is {
    /// The length it was made with, and how much memory that came to.
    pub bytes: u64,
    pub size: u64,
    /// Its page protection, and the SEC_ flags.
    pub how: u32,
    pub access: u32,
}

/// One made or opened.
pub struct Opened {
    pub handle: usize,
    pub size: u64,
    pub existed: bool,
}

unsafe fn section(op: u64, a: u64, b: u64) -> Result<u64, u32> {
    let answer = unsafe { call(SYS_SECTION, op, a, b) };
    if answer & FAILED == FAILED { Err(answer as u32) } else { Ok(answer) }
}


fn ask(op: u64, name: &[u8], bytes: u64, how: u32, access: u32, grant: u32) -> Result<Opened, u32> {
    let mut ask = Ask {
        name: name.as_ptr() as u64, name_len: name.len() as u64, bytes, how, access, grant,
        existed: 0, handle: 0, size: 0,
    };
    unsafe { section(op, &raw mut ask as u64, 0)? };
    let ask = unsafe { (&raw const ask).read_volatile() };
    Ok(Opened { handle: ask.handle as usize, size: ask.size, existed: ask.existed != 0 })
}

/// Makes one, or takes a handle on the one of that name. An empty name is
/// none, and nobody else can ask for it.
pub fn create(name: &[u8], bytes: u64, how: u32, grant: u32) -> Result<Opened, u32> {
    ask(0, name, bytes, how, made_access(how), grant)
}

pub fn open(name: &[u8], access: u32) -> Result<Opened, u32> {
    ask(1, name, 0, 0, access, 0)
}

/// A second handle by the kernel's number for the first, allowing what is
/// asked, or with None the same.
pub fn duplicate(index: usize, access: Option<u32>) -> Result<usize, u32> {
    let access = access.map_or(1 << 32, |a| a as u64);
    unsafe { section(2, index as u64, access).map(|h| h as usize) }
}

/// Settles one that was made writable to be filled as what it is to be,
/// with what its handle then allows.
pub fn settle(index: usize, how: u32) -> Result<(), u32> {
    let to = (made_access(how) as u64) << 32 | how as u64;
    unsafe { section(4, index as u64, to).map(|_| ()) }
}

/// What the kernel's number names, if anything.
pub fn is(index: usize) -> Option<Is> {
    let mut is = Is::default();
    unsafe { section(3, index as u64, &raw mut is as u64).ok()? };
    Some(unsafe { (&raw const is).read_volatile() })
}

/// Whether a view through the kernel's number could be written.
pub fn writable(index: usize) -> bool {
    is(index).is_some_and(|is| is.access & made_access(is.how) & SECTION_MAP_WRITE != 0)
}

/// What `CreateFileMapping` asks for: to write only if it was made
/// writable, and to run only if executable.
fn made_access(how: u32) -> u32 {
    use mem::{PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_READWRITE};
    let how = how & 0xFF;
    let writes = matches!(how, PAGE_READWRITE | PAGE_EXECUTE_READWRITE);
    let runs = matches!(how, PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY);
    0xF_0000 | SECTION_QUERY | SECTION_MAP_READ
        | if writes { SECTION_MAP_WRITE } else { 0 }
        | if runs { SECTION_MAP_EXECUTE } else { 0 }
}

/// Generic rights as a section's own. What a section has no such right
/// for is dropped, FILE_MAP_EXECUTE among it.
pub fn specific(access: u32) -> u32 {
    let mut out = access & SECTION_VALID;
    for (generic, means) in [
        (0x8000_0000, 0x2_0000 | SECTION_QUERY | SECTION_MAP_READ),
        (0x4000_0000, 0x2_0000 | SECTION_MAP_WRITE),
        (0x2000_0000, 0x2_0000 | SECTION_MAP_EXECUTE),
        (0x1000_0000, SECTION_ALL_ACCESS),
    ] {
        if access & generic != 0 {
            out |= means;
        }
    }
    out
}

/// What a SECURITY_ATTRIBUTES' descriptor grants. None, or one with no
/// list, grants everything; an empty list nothing past what an owner
/// always has, which is how a program makes memory whose readers cannot
/// make themselves writers.
///
/// There is one user here, so an entry that allows is taken to be about
/// them, and one that denies only when it is about everyone.
pub unsafe fn granted(attributes: *const c_void) -> u32 {
    const DACL_PRESENT: u16 = 4;
    const SELF_RELATIVE: u16 = 0x8000;
    const INHERIT_ONLY: u8 = 8;
    unsafe {
        if attributes.is_null() {
            return SECTION_ALL_ACCESS;
        }
        let descriptor = (attributes as *const u8).add(8).cast::<*const u8>().read_unaligned();
        if descriptor.is_null() {
            return SECTION_ALL_ACCESS;
        }
        let control = descriptor.add(2).cast::<u16>().read_unaligned();
        let list = if control & DACL_PRESENT == 0 {
            core::ptr::null()
        } else if control & SELF_RELATIVE != 0 {
            match descriptor.add(16).cast::<u32>().read_unaligned() {
                0 => core::ptr::null(),
                at => descriptor.add(at as usize),
            }
        } else {
            descriptor.add(32).cast::<*const u8>().read_unaligned()
        };
        if list.is_null() {
            return SECTION_ALL_ACCESS;
        }
        let end = list.add(2).cast::<u16>().read_unaligned() as usize;
        let count = list.add(4).cast::<u16>().read_unaligned();
        let (mut allowed, mut denied) = (READ_CONTROL | WRITE_DAC, 0);
        let mut at = 8;
        for _ in 0..count {
            if at + 8 > end {
                break;
            }
            let entry = list.add(at);
            let size = entry.add(2).cast::<u16>().read_unaligned() as usize;
            if size < 8 || at + size > end {
                break;
            }
            let rights = specific(entry.add(4).cast::<u32>().read_unaligned());
            match entry.read() {
                _ if entry.add(1).read() & INHERIT_ONLY != 0 => {}
                0 | 9 => allowed |= rights & !denied,
                1 if size >= 20 && everyone(entry.add(8)) => denied |= rights & !allowed,
                _ => {}
            }
            at += size;
        }
        allowed
    }
}

/// S-1-1-0.
unsafe fn everyone(sid: *const u8) -> bool {
    [1u8, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0].iter().enumerate().all(|(i, &b)| unsafe { sid.add(i).read() } == b)
}

/// The kernel's number behind a mapping's handle.
pub fn index_of(handle: Handle) -> Option<usize> {
    let h = handle as usize;
    (h & !0x00FF_FFFF == MAPPING_MARK).then_some(h & 0x00FF_FFFF)
}

/// What a section is: how it was made, and how large. A paging file's is
/// whole pages, a file's to the byte.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn NtQuerySection(
    handle: Handle, class: u32, into: *mut u8, room: usize, needed: *mut usize,
) -> i32 {
    const STATUS_INVALID_INFO_CLASS: i32 = 0xC000_0003u32 as i32;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
    const STATUS_ACCESS_VIOLATION: i32 = 0xC000_0005u32 as i32;
    const STATUS_INVALID_HANDLE: i32 = 0xC000_0008u32 as i32;
    const STATUS_ACCESS_DENIED: i32 = 0xC000_0022u32 as i32;
    const STATUS_OBJECT_TYPE_MISMATCH: i32 = 0xC000_0024u32 as i32;
    const STATUS_SECTION_NOT_IMAGE: i32 = 0xC000_0049u32 as i32;
    /// What each class answers with: a SECTION_BASIC_INFORMATION and a
    /// SECTION_IMAGE_INFORMATION.
    const SIZES: [usize; 2] = [24, 64];
    let Some(&size) = SIZES.get(class as usize) else { return STATUS_INVALID_INFO_CLASS };
    if room < size {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    if into.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    let Some(index) = index_of(handle) else {
        return if handles::kind_of(handle).is_some() { STATUS_OBJECT_TYPE_MISMATCH } else { STATUS_INVALID_HANDLE };
    };
    let Some(is) = is(index) else { return STATUS_INVALID_HANDLE };
    if is.access & SECTION_QUERY == 0 {
        return STATUS_ACCESS_DENIED;
    }
    if class != 0 {
        return STATUS_SECTION_NOT_IMAGE;
    }
    unsafe {
        (into as *mut u64).write_unaligned(0);
        (into.add(8) as *mut u32).write_unaligned(is.how & !0xFF);
        (into.add(16) as *mut u64).write_unaligned(is.bytes);
        if !needed.is_null() {
            needed.write_unaligned(size);
        }
    }
    0
}

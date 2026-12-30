//! `NtQueryObject`: what a handle is on, by the name Windows has for its
//! type, what it allows, and its flags. Chromium asks whether a handle it
//! was given on its command line is a "Section" before it will map it.

use super::*;
use crate::handles::Kind;

const STATUS_SUCCESS: i32 = 0;
const STATUS_INVALID_INFO_CLASS: i32 = 0xC000_0003_u32 as i32;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
const STATUS_ACCESS_VIOLATION: i32 = 0xC000_0005_u32 as i32;
const STATUS_INVALID_HANDLE: i32 = 0xC000_0008_u32 as i32;

/// A type as Windows describes it: its name and number there, the
/// attributes one may not be made with, and what the four general rights
/// and the most there is come to.
struct Type {
    name: &'static str,
    index: u8,
    not_with: u32,
    general: [u32; 4],
    valid: u32,
}

const fn a_type(name: &'static str, index: u8, not_with: u32, general: [u32; 4], valid: u32) -> Type {
    Type { name, index, not_with, general, valid }
}

static PROCESS: Type = a_type("Process", 8, 0xB0, [0x20410, 0x20BEA, 0x12_1001, 0x1F_FFFF], 0x1F_FFFF);
static THREAD: Type = a_type("Thread", 9, 0xB0, [0x20048, 0x20437, 0x12_1800, 0x1F_FFFF], 0x1F_FFFF);
static JOB: Type = a_type("Job", 7, 0, [0x20004, 0x2000B, 0x12_0000, 0x1F_003F], 0x1F_003F);
static TOKEN: Type = a_type("Token", 5, 0x100, [0x2001A, 0x201E0, 0x20005, 0xF_01FF], 0x1F_01FF);
static EVENT: Type = a_type("Event", 0x15, 0x100, [0x20001, 0x20002, 0x12_0000, 0x1F_0003], 0x1F_0003);
static MUTANT: Type = a_type("Mutant", 0x16, 0x100, [0x20001, 0x20000, 0x12_0000, 0x1F_0001], 0x1F_0001);
static SEMAPHORE: Type = a_type("Semaphore", 0x18, 0x100, [0x20001, 0x20002, 0x12_0000, 0x1F_0003], 0x1F_0003);
static TIMER: Type = a_type("Timer", 0x19, 0x100, [0x20001, 0x20002, 0x12_0000, 0x1F_0003], 0x1F_0003);
static PORT: Type = a_type("IoCompletion", 0x28, 0x110, [0x20001, 0x20002, 0x12_0000, 0x1F_0003], 0x1F_0003);
static FILE: Type = a_type("File", 0x2A, 0x130, [0x12_0089, 0x12_0116, 0x12_00A0, 0x1F_01FF], 0x1F_01FF);
static SECTION: Type = a_type("Section", 0x31, 0x100, [0x20005, 0x20002, 0x20008, 0xF_001F], 0x1F_001F);
static KEY: Type = a_type("Key", 0x32, 0x30, [0x20019, 0x20006, 0x20039, 0xF_003F], 0x1F_003F);

/// What a handle is on, and what it allows in Windows' words. The kernel
/// keeps less of a file's or a pipe's: reading, writing, appending,
/// deleting; and nothing of what a key's or a port's allows, which is all.
fn known(handle: Handle) -> Option<(&'static Type, u32)> {
    match handle as isize {
        -1 => return Some((&PROCESS, PROCESS.valid)),
        -2 => return Some((&THREAD, THREAD.valid)),
        _ => {}
    }
    let Some(kind) = handles::kind_of(handle) else {
        return ntkeys::path_of(handle).map(|_| (&KEY, KEY.general[3]));
    };
    let [reads, writes, _, all] = FILE.general;
    // For this many bits, from the lowest, what each stands for.
    let said = |means: &[u32]| {
        let access = handles::access_of(handle).unwrap_or(0);
        means.iter().enumerate().fold(0, |so_far, (i, m)| if access >> i & 1 != 0 { so_far | m } else { so_far })
    };
    Some(match kind {
        Kind::Process | Kind::Thread | Kind::Job | Kind::Mapping | Kind::Token => {
            let what = match kind {
                Kind::Process => &PROCESS,
                Kind::Thread => &THREAD,
                Kind::Job => &JOB,
                Kind::Token => &TOKEN,
                _ => &SECTION,
            };
            (what, handles::access_of(handle)?)
        }
        Kind::Sync => {
            let (sort, access) = handles::sync_kind(handle)?;
            let what = match sort {
                sync::KIND_EVENT_MANUAL | sync::KIND_EVENT_AUTO => &EVENT,
                sync::KIND_SEMAPHORE => &SEMAPHORE,
                sync::KIND_MUTEX => &MUTANT,
                _ => &TIMER,
            };
            (what, access)
        }
        Kind::Port => (&PORT, PORT.valid),
        // One that was opened to do nothing with the file can still ask
        // about it, and be waited on.
        Kind::File => (&FILE, 0x10_0080 | said(&files::ACCESS_SAID)),
        // Either end of one may set what it is like.
        Kind::Pipe => (&FILE, said(&[reads | 0x100, writes | 0x80])),
        Kind::Socket => (&FILE, 0x16_019F),
        Kind::Console => (&FILE, reads | writes),
        Kind::Audio => (&FILE, all),
    })
}

/// Classes 0 (what the handle allows and its flags), 2 (the type) and 4
/// (the flags alone). How many handles and pointers a thing has is not
/// kept: one of each is said. Nor are what it is charged for and how many
/// of a type there are, which are zero. The name (1) is not here.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn NtQueryObject(
    handle: Handle, class: u32, into: *mut u8, room: u32, needed: *mut u32,
) -> i32 {
    const BASIC: u32 = 0;
    const TYPE: u32 = 2;
    const HANDLE_FLAGS: u32 = 4;
    const BASIC_SIZE: usize = 56;
    /// Before the name, which is in the same memory.
    const TYPE_SIZE: usize = 104;

    if !matches!(class, BASIC | TYPE | HANDLE_FLAGS) {
        return STATUS_INVALID_INFO_CLASS;
    }
    let Some((what, access)) = known(handle) else { return STATUS_INVALID_HANDLE };
    let name = 2 * what.name.len();
    let size = match class {
        BASIC => BASIC_SIZE,
        TYPE => TYPE_SIZE + (name + 2).next_multiple_of(8),
        _ => 2,
    };
    let fits = if class == TYPE { room as usize >= size } else { room as usize == size };
    // What is needed is only said of the one whose size varies, or once
    // it is given.
    if !needed.is_null() && (fits || class != BASIC) {
        unsafe { needed.write_unaligned(size as u32) };
    }
    if !fits {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    if into.is_null() {
        return STATUS_ACCESS_VIOLATION;
    }
    let flags = handles::flags_of(handle);
    let inherits = flags & handles::HANDLE_FLAG_INHERIT != 0;
    let stays = flags & handles::HANDLE_FLAG_PROTECT_FROM_CLOSE != 0;
    unsafe {
        into.write_bytes(0, size);
        let word = |at: usize, value: u32| (into.add(at) as *mut u32).write_unaligned(value);
        match class {
            BASIC => {
                const OBJ_PROTECT_CLOSE: u32 = 1;
                const OBJ_INHERIT: u32 = 2;
                word(0, if inherits { OBJ_INHERIT } else { 0 } | if stays { OBJ_PROTECT_CLOSE } else { 0 });
                word(4, access);
                word(8, 1);
                word(12, 1);
            }
            TYPE => {
                (into as *mut u16).write_unaligned(name as u16);
                (into.add(2) as *mut u16).write_unaligned(name as u16 + 2);
                (into.add(8) as *mut u64).write_unaligned(into.add(TYPE_SIZE) as u64);
                word(64, what.not_with);
                for (i, &means) in what.general.iter().enumerate() {
                    word(68 + 4 * i, means);
                }
                word(84, what.valid);
                into.add(90).write(what.index);
                for (i, b) in what.name.bytes().enumerate() {
                    (into.add(TYPE_SIZE + 2 * i) as *mut u16).write_unaligned(b as u16);
                }
            }
            _ => {
                into.write(inherits as u8);
                into.add(1).write(stays as u8);
            }
        }
    }
    STATUS_SUCCESS
}

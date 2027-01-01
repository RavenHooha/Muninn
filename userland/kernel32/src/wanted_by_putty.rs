//! What PuTTY asked kernel32 for beyond what busybox and the test
//! programs had needed: the locale, resources, the environment as a
//! block, the clipboard's memory, times and dates, and the questions a
//! C runtime asks about the machine as it starts. Each answers the way
//! the real one does for the one locale, one drive and one user this
//! system has. Where the thing asked about does not exist here - serial
//! ports, named-pipe clients, a per-process directory - the answer is
//! an error that says so, not a success that means nothing.

use super::*;

const EINVAL: u32 = 87;
const ENOTSUP: u32 = 50;
const EBUFFER: u32 = 122;
const ENOMEM: u32 = 8;
const ENOENT: u32 = 2;

// ---- strings, both widths ------------------------------------------

pub(super) unsafe fn wide_len(s: *const u16) -> usize {
    unsafe {
        let mut n = 0;
        while s.add(n).read_unaligned() != 0 {
            n += 1;
        }
        n
    }
}

/// UTF-16 to bytes, NUL-terminated, anything past Latin-1 as '?'.
unsafe fn narrow(src: *const u16, into: &mut [u8]) -> usize {
    unsafe {
        let mut n = 0;
        if !src.is_null() {
            while n + 1 < into.len() {
                let c = src.add(n).read_unaligned();
                if c == 0 {
                    break;
                }
                into[n] = if c < 0x100 { c as u8 } else { b'?' };
                n += 1;
            }
        }
        into[n] = 0;
        n
    }
}

/// The Win32 convention for a string answer into a caller's buffer:
/// if it fits with its NUL, write it and return the length; if it
/// does not, write nothing and return the room it would need, NUL
/// included.
pub(super) unsafe fn answer_wide(text: &[u8], into: *mut u16, room: u32) -> u32 {
    unsafe {
        let n = text.len() as u32;
        if into.is_null() || room <= n {
            return n + 1;
        }
        for (i, &b) in text.iter().enumerate() {
            into.add(i).write_unaligned(b as u16);
        }
        into.add(n as usize).write_unaligned(0);
        n
    }
}

pub(super) unsafe fn answer_narrow(text: &[u8], into: *mut u8, room: u32) -> u32 {
    unsafe {
        let n = text.len() as u32;
        if into.is_null() || room <= n {
            return n + 1;
        }
        core::ptr::copy_nonoverlapping(text.as_ptr(), into, n as usize);
        into.add(n as usize).write(0);
        n
    }
}

// ---- the machine, as a C runtime asks about it ---------------------

#[unsafe(no_mangle)]
pub extern "win64" fn IsDebuggerPresent() -> i32 { 0 }

/// What the processor has, from CPUID - the same place a program that
/// asks CPUID itself looks, so the two answers cannot disagree.
///
/// The AVX family is AVX in CPUID *and* enabled by the kernel: CPUID's
/// OSXSAVE (the processor's copy of CR4.OSXSAVE) and XCR0 holding the
/// SSE and AVX state, the test Windows and every compiler's runtime
/// make. AVX-512 is never enabled here, so XCR0 never has its state and
/// it answers no. XSAVE_ENABLED is OSXSAVE.
///
/// Not the fast-fail instruction: a runtime that finds it uses `int
/// 0x29` to die, and the kernel reports a fault with no exception record
/// far less usefully than it reports the `RaiseException` path the
/// runtime takes otherwise. Not FS/GS-base instructions, which need a
/// CR4 bit this kernel does not set.
///
/// Worked out once and kept as a bit per feature: CPUID is a VM exit
/// under a hypervisor, and runtimes ask this in loops.
#[unsafe(no_mangle)]
pub extern "win64" fn IsProcessorFeaturePresent(feature: u32) -> i32 {
    use core::sync::atomic::{AtomicU64, Ordering};
    // Bit 63 says the rest has been worked out; no feature asked about
    // here is numbered that high.
    static FEATURES: AtomicU64 = AtomicU64::new(0);
    let mut known = FEATURES.load(Ordering::Relaxed);
    if known == 0 {
        known = 1 << 63;
        for n in 0..63 {
            if processor_feature(n) {
                known |= 1 << n;
            }
        }
        FEATURES.store(known, Ordering::Relaxed);
    }
    (feature < 63 && known & (1 << feature) != 0) as i32
}

fn processor_feature(feature: u32) -> bool {
    use core::arch::x86_64::__cpuid_count;
    let max = __cpuid_count(0, 0).eax;
    let one = __cpuid_count(1, 0);
    let seven = if max >= 7 { __cpuid_count(7, 0) } else { __cpuid_count(0, 0) };
    let seven_ok = max >= 7;
    let ext_max = __cpuid_count(0x8000_0000, 0).eax;
    let ext = if ext_max >= 0x8000_0001 { __cpuid_count(0x8000_0001, 0).edx } else { 0 };
    let osxsave = one.ecx & (1 << 27) != 0;
    let xcr0 = crate::context::enabled_features();
    let avx = osxsave && one.ecx & (1 << 28) != 0 && xcr0 & 6 == 6;
    let bit = |word: u32, n: u32| word & (1 << n) != 0;
    let yes = match feature {
        2 => bit(one.edx, 8),                        // COMPARE_EXCHANGE_DOUBLE (cmpxchg8b)
        3 => bit(one.edx, 23),                       // MMX
        6 => bit(one.edx, 25),                       // XMMI (SSE)
        8 => bit(one.edx, 4),                        // RDTSC
        9 => bit(one.edx, 6),                        // PAE
        10 => bit(one.edx, 26),                      // XMMI64 (SSE2)
        11 => bit(one.edx, 25) && crate::mxcsr_writable() & 0x40 != 0, // SSE_DAZ_MODE
        12 => bit(ext, 20),                          // NX
        13 => bit(one.ecx, 0),                       // SSE3
        14 => bit(one.ecx, 13),                      // COMPARE_EXCHANGE128 (cmpxchg16b)
        17 => osxsave,                               // XSAVE_ENABLED
        28 => bit(one.ecx, 30),                      // RDRAND
        32 => bit(ext, 27),                          // RDTSCP
        33 => seven_ok && bit(seven.ecx, 22),        // RDPID
        36 => bit(one.ecx, 9),                       // SSSE3
        37 => bit(one.ecx, 19),                      // SSE4_1
        38 => bit(one.ecx, 20),                      // SSE4_2
        39 => avx,                                   // AVX
        40 => avx && seven_ok && bit(seven.ebx, 5),  // AVX2
        41 => avx && seven_ok && bit(seven.ebx, 16) && xcr0 & 0xE6 == 0xE6, // AVX512F
        42 => seven_ok && bit(seven.ebx, 9),         // ERMS
        _ => false,
    };
    yes
}

/// Windows mixes a per-process secret into the pointer so that an
/// overwritten one is useless. Nothing here decodes, so the pointer is
/// its own encoding - a program that encodes and then calls through
/// the result, as the CRT does for its handlers, gets the function it
/// stored.
#[unsafe(no_mangle)]
pub extern "win64" fn EncodePointer(p: *mut c_void) -> *mut c_void { p }

/// `(a * b) / c`, rounded to nearest, in 64 bits so the product cannot
/// overflow. -1 for a zero divisor, as documented.
#[unsafe(no_mangle)]
pub extern "win64" fn MulDiv(a: i32, b: i32, c: i32) -> i32 {
    if c == 0 {
        return -1;
    }
    let product = a as i64 * b as i64;
    let half = (c as i64).abs() / 2;
    let rounded = if (product < 0) != (c < 0) { product - half } else { product + half };
    (rounded / c as i64) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OutputDebugStringW(text: *const u16) {
    unsafe {
        let mut line = [0u8; 512];
        let n = narrow(text, &mut line);
        log_line(&[b"debug: ", &line[..n]]);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn ReadConsoleW(
    handle: Handle, into: *mut u16, room: u32, read: *mut u32, _control: *mut c_void,
) -> i32 {
    unsafe {
        let mut bytes = [0u8; 512];
        let want = room.min(bytes.len() as u32);
        let mut got = 0u32;
        let ok = ReadConsoleA(handle, bytes.as_mut_ptr(), want, &mut got, core::ptr::null_mut());
        if ok == 0 {
            return 0;
        }
        for i in 0..got as usize {
            into.add(i).write_unaligned(bytes[i] as u16);
        }
        if !read.is_null() {
            read.write_unaligned(got);
        }
        1
    }
}

// ---- exceptions, the parts the CRT's startup links against --------

/// The image an address belongs to: its base, which is also its module
/// handle, or zero for an address in none.
///
/// Any image - the program, a library placed with it, one loaded later,
/// and this library itself, which stands for kernel32. It used to answer
/// for the program alone, which is what the C runtime's startup asks
/// about; but the Microsoft C++ runtime asks it at every `throw`, about
/// the thrown type's tables, and puts the answer in the exception as the
/// base those tables are offsets from. A library that links its C++
/// runtime statically - GameAssembly.dll does - got zero, its
/// `_CxxThrowException` marked the exception as one it could not
/// describe (the "pure" magic number, 0x01994000), and its own
/// `__CxxFrameHandler4` passed over every `catch` for it as foreign.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn RtlPcToFileHeader(pc: u64, base_out: *mut u64) -> u64 {
    unsafe {
        let found = if in_this_library(pc) {
            SHIM_HANDLE as u64
        } else {
            call(SYS_MODULE, pc, 0, 0)
        };
        if !base_out.is_null() {
            base_out.write_unaligned(found);
        }
        found
    }
}

/// The older unwind call: the same as `RtlUnwindEx` without a context
/// or history of the caller's.
///
/// A jump rather than a call, so `RtlUnwindEx` sees this one's caller as
/// its own - it unwinds from its caller, and a call from here would make
/// that this library, where a walk can only start over from whatever
/// exception is in flight. What it finds as the two arguments past the
/// fourth is whatever the caller's frame holds there; it reads neither.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "win64" fn RtlUnwind(
    _target_frame: u64, _target_ip: u64, _record: *mut u8, _return_value: u64,
) -> ! {
    core::arch::naked_asm!(
        "jmp {unwind}",
        unwind = sym RtlUnwindEx,
    )
}

/// The program's own filter, if it set one, decides; otherwise the
/// handler runs, which is what a program with no filter sees.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn UnhandledExceptionFilter(info: *mut c_void) -> i32 {
    let filter = UNHANDLED.load(Ordering::Relaxed);
    if filter != 0 {
        let f: extern "win64" fn(*mut c_void) -> i32 = unsafe { core::mem::transmute(filter) };
        return f(info);
    }
    1
}

// ---- libraries ------------------------------------------------------

/// Loaded libraries stay until the process ends - the kernel mapped
/// them and nothing here unmaps - so freeing is agreeing.
#[unsafe(no_mangle)]
pub extern "win64" fn FreeLibrary(_module: Handle) -> i32 { 1 }

/// By name or by path. A path is converted whole, through the same
/// rules as `CreateFileW`, so a plug-in deep in a game's folder with a
/// name past ASCII still loads; a bare name is narrowed as before - every
/// library name a program imports by is ASCII.
///
/// The flags change only where Windows looks, and the loader already
/// looks beside a library loaded by path for that library's own imports
/// (`LOAD_WITH_ALTERED_SEARCH_PATH`, `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR`)
/// whether asked or not. Loading as a data file or image resource is
/// done as a full load, which runs the library's start-up where Windows
/// would not.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LoadLibraryExW(name: *const u16, _file: Handle, _flags: u32) -> Handle {
    unsafe {
        if name.is_null() {
            set_error(EINVAL);
            return core::ptr::null_mut();
        }
        let n = wide_len(name);
        if (0..n).any(|i| matches!(name.add(i).read_unaligned(), 0x5C | 0x2F)) {
            return match crate::files::from_wide(name, crate::winpath::OPEN) {
                Ok(path) => {
                    // The kernel's spelling ends in a NUL, which is what
                    // the shim's own name test measures to.
                    if let Some(shim) = means_the_shim(path.bytes().as_ptr()) {
                        return shim;
                    }
                    load_path(path.bytes())
                }
                Err(_) => {
                    set_error(ERROR_MOD_NOT_FOUND);
                    core::ptr::null_mut()
                }
            };
        }
        let mut narrow_name = [0u8; 260];
        narrow(name, &mut narrow_name);
        LoadLibraryA(narrow_name.as_ptr())
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LoadLibraryW(name: *const u16) -> Handle {
    unsafe { LoadLibraryExW(name, core::ptr::null_mut(), 0) }
}

/// `SetDllDirectoryW`: one directory searched after the program's own
/// and before the system directory; NULL puts the default order back,
/// and an empty string does too (Windows' empty string also drops the
/// current directory, which is never searched here).
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetDllDirectoryW(dir: *const u16) -> i32 {
    unsafe {
        if dir.is_null() || dir.read_unaligned() == 0 {
            return (call(SYS_LIBRARY, 5, 0, 0) != 0) as i32;
        }
        match crate::files::from_wide(dir, crate::winpath::OPEN) {
            Ok(path) => {
                let b = path.bytes();
                if call(SYS_LIBRARY, 5, b.as_ptr() as u64, b.len() as u64) != 0 {
                    1
                } else {
                    set_error(EINVAL);
                    0
                }
            }
            Err(e) => {
                set_error(e);
                0
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SetDllDirectoryA(dir: *const u8) -> i32 {
    unsafe {
        if dir.is_null() || dir.read() == 0 {
            return SetDllDirectoryW(core::ptr::null());
        }
        match crate::files::widen_ansi(dir) {
            Ok((wide, _)) => SetDllDirectoryW(wide.get().as_ptr()),
            Err(e) => {
                set_error(e);
                0
            }
        }
    }
}

/// What `SetDllDirectoryW` set, as a path from the root of the drive
/// (`C:` and the kernel's path with `\`). Zero and nothing written when
/// none is set; the room needed when `into` is too small.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetDllDirectoryW(room: u32, into: *mut u16) -> u32 {
    unsafe {
        let mut utf8 = [0u8; 1024];
        let n = call(SYS_LIBRARY, 6, utf8.as_mut_ptr() as u64, utf8.len() as u64);
        if n == 0 || n == u64::MAX || n as usize > utf8.len() {
            if room > 0 && !into.is_null() {
                into.write_unaligned(0);
            }
            set_error(0);
            return 0;
        }
        let mut wide = [0u16; 1030];
        wide[0] = b'C' as u16;
        wide[1] = b':' as u16;
        let units = 2 + crate::winpath::utf16_from_utf8(&utf8[..n as usize], &mut wide[2..]);
        if into.is_null() || (room as usize) < units + 1 {
            return units as u32 + 1;
        }
        for (i, &u) in wide[..units].iter().enumerate() {
            into.add(i).write_unaligned(u);
        }
        into.add(units).write_unaligned(0);
        units as u32
    }
}

// ---- memory with the older names -----------------------------------
//
// Global and local memory were separate heaps once; for thirty years
// they have been the process heap under other names, with "handles"
// that are the pointers themselves. The clipboard still wants them.

const MEM_ZEROINIT: u32 = 0x40;

#[unsafe(no_mangle)]
pub extern "win64" fn GlobalAlloc(flags: u32, bytes: usize) -> Handle {
    let p = heap_alloc(bytes.max(1));
    if p.is_null() {
        set_error(ENOMEM);
        return core::ptr::null_mut();
    }
    if flags & MEM_ZEROINIT != 0 {
        unsafe { core::ptr::write_bytes(p, 0, bytes) };
    }
    p as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn LocalAlloc(flags: u32, bytes: usize) -> Handle {
    GlobalAlloc(flags, bytes)
}

#[unsafe(no_mangle)]
pub extern "win64" fn GlobalLock(mem: Handle) -> *mut c_void { mem }

#[unsafe(no_mangle)]
pub extern "win64" fn GlobalUnlock(_mem: Handle) -> i32 { 1 }

// ---- places ----------------------------------------------------------
//
// One drive, rooted at `\` and called C:. There is no per-process
// current directory: every path is resolved from the root, so the
// current directory is the root and cannot be anything else yet.

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTempPathA(room: u32, into: *mut u8) -> u32 {
    unsafe { answer_narrow(SYSTEM_ROOT, into, room) }
}

/// The root of drive C:, which is the system directory and the
/// temporary directory here - where Muninn's own system libraries are,
/// and where a temporary file lands on a volume that can be written.
/// Spelled with its drive, as Windows always spells these and as
/// `GetCurrentDirectory` spells the root; a bare `\` made
/// `GetSystemDirectory() + "\x.dll"` a UNC path.
pub(crate) const SYSTEM_ROOT: &[u8] = b"C:\\";

/// The laptop's own Windows directory, read-only through the NTFS
/// reader, when its Windows partition is there.
const WINDOWS_TREE: &[u8] = b"C:\\Windows";

/// The Windows directory: where Windows is.
///
/// Three places are named separately, and each answer is the true one:
///
/// - The **Windows directory** (`GetWindowsDirectory`, `%windir%`,
///   `%SystemRoot%`, FOLDERID_Windows) is `C:\Windows` when the laptop's
///   Windows installation is visible - it is a real Windows tree, read
///   through the NTFS reader and never written - and the root otherwise.
///   What a program looks for there is Windows' own: its fonts above all
///   (`C:\Windows\Fonts`, FOLDERID_Fonts), which Unity finds by
///   appending `Fonts` to this answer. A write under it fails with
///   ERROR_WRITE_PROTECT, as on a write-protected volume, which is what
///   it is; nothing a program is told to write goes there (the profile,
///   temporary files and AppData are on Muninn's own volumes).
/// - The **system directory** (`GetSystemDirectory`, FOLDERID_System)
///   stays the root, where Muninn's own system libraries are, and not
///   `C:\Windows\System32`: a program that loads
///   `GetSystemDirectory() + "\d3d11.dll"` must get Muninn's library,
///   never Windows' real one, which cannot run here. Windows does not
///   promise the system directory is under the Windows directory; a
///   program that assumes it is gets a path that does not exist, which
///   it is told.
/// - The **temporary directory** stays the root, which can be written.
pub(crate) fn windows_dir() -> &'static [u8] {
    if crate::files::windows_tree() { WINDOWS_TREE } else { SYSTEM_ROOT }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWindowsDirectoryA(into: *mut u8, room: u32) -> u32 {
    unsafe { answer_narrow(windows_dir(), into, room) }
}

/// The shared Windows directory of a multi-user (Terminal Services)
/// machine, which on one that is not - every machine here - is the
/// Windows directory.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSystemWindowsDirectoryA(into: *mut u8, room: u32) -> u32 {
    unsafe { answer_narrow(windows_dir(), into, room) }
}

// ---- finding files, wide --------------------------------------------

// ---- resources ------------------------------------------------------
//
// A program's resources are in its own image, which the loader maps
// headers and all. Three levels: type, name, language - each a table
// of named entries followed by numbered ones, each entry pointing at a
// table below or at a leaf that says where the bytes are.

pub(super) unsafe fn u16_at(at: *const u8, off: usize) -> u16 {
    unsafe { (at.add(off) as *const u16).read_unaligned() }
}

pub(super) unsafe fn u32_at(at: *const u8, off: usize) -> u32 {
    unsafe { (at.add(off) as *const u32).read_unaligned() }
}

pub(super) unsafe fn resource_root(base: *const u8) -> Option<(*const u8, u32)> {
    unsafe {
        if base.is_null() || u16_at(base, 0) != 0x5A4D {
            return None;
        }
        let pe = u32_at(base, 0x3C) as usize;
        if u32_at(base, pe) != 0x0000_4550 {
            return None;
        }
        let opt = pe + 24;
        let dirs = match u16_at(base, opt) {
            0x20B => opt + 112,
            0x10B => opt + 96,
            _ => return None,
        };
        let image = u32_at(base, opt + 56);
        let rva = u32_at(base, dirs + 2 * 8);
        if rva == 0 {
            return None;
        }
        Some((base.add(rva as usize), image))
    }
}

/// A MAKEINTRESOURCE value - a small number where a pointer would be -
/// or a string. Both forms of name a directory can hold.
enum Key {
    Id(u16),
    Text(*const u8),
    Any,
}

unsafe fn key_of(p: *const u8) -> Key {
    if p.is_null() {
        Key::Any
    } else if (p as usize) <= 0xFFFF {
        Key::Id(p as usize as u16)
    } else {
        Key::Text(p)
    }
}

/// Case-insensitive match of a narrow name against a directory's
/// UTF-16 string, which is a length word and then the characters.
unsafe fn same_name(root: *const u8, name_off: u32, text: *const u8) -> bool {
    unsafe {
        let s = root.add(name_off as usize);
        let len = u16_at(s, 0) as usize;
        for i in 0..len {
            let a = u16_at(s, 2 + 2 * i);
            let b = text.add(i).read() as u16;
            if b == 0 || a > 0x7F || b > 0x7F
                || (a as u8).to_ascii_lowercase() != (b as u8).to_ascii_lowercase()
            {
                return false;
            }
        }
        text.add(len).read() == 0
    }
}

unsafe fn entry(level: *const u8, root: *const u8, key: &Key) -> Option<(*const u8, bool)> {
    unsafe {
        let named = u16_at(level, 12) as usize;
        let ids = u16_at(level, 14) as usize;
        for n in 0..named + ids {
            let at = level.add(16 + n * 8);
            let name = u32_at(at, 0);
            let offset = u32_at(at, 4);
            let hit = match key {
                Key::Any => true,
                Key::Id(id) => name & 0x8000_0000 == 0 && name as u16 == *id,
                Key::Text(t) => name & 0x8000_0000 != 0
                    && same_name(root, name & 0x7FFF_FFFF, *t),
            };
            if hit {
                let to = root.add((offset & 0x7FFF_FFFF) as usize);
                return Some((to, offset & 0x8000_0000 != 0));
            }
        }
        None
    }
}

pub(super) unsafe fn module_base(module: Handle) -> *const u8 {
    if module.is_null() {
        IMAGE_BASE.load(Ordering::Relaxed) as *const u8
    } else {
        module as *const u8
    }
}

/// The leaf for a type and name: the first language there is. The leaf
/// itself is the HRSRC, since it says where the bytes are and how many,
/// which is all LoadResource and SizeofResource need.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn FindResourceA(module: Handle, name: *const u8, kind: *const u8) -> Handle {
    unsafe {
        let base = module_base(module);
        let Some((root, _)) = resource_root(base) else {
            set_error(ENOENT);
            return core::ptr::null_mut();
        };
        let want_type = key_of(kind);
        let want_name = key_of(name);
        let found = (|| {
            let (by_name, dir) = entry(root, root, &want_type)?;
            if !dir { return None; }
            let (by_lang, dir) = entry(by_name, root, &want_name)?;
            if !dir { return None; }
            let (leaf, dir) = entry(by_lang, root, &Key::Any)?;
            if dir { return None; }
            Some(leaf)
        })();
        match found {
            Some(leaf) => leaf as Handle,
            None => {
                set_error(ENOENT);
                core::ptr::null_mut()
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LoadResource(module: Handle, resource: Handle) -> Handle {
    unsafe {
        if resource.is_null() {
            set_error(EINVAL);
            return core::ptr::null_mut();
        }
        let base = module_base(module);
        let Some((_, image)) = resource_root(base) else {
            set_error(EINVAL);
            return core::ptr::null_mut();
        };
        let leaf = resource as *const u8;
        let rva = u32_at(leaf, 0);
        let size = u32_at(leaf, 4);
        if rva == 0 || rva as u64 + size as u64 > image as u64 {
            set_error(EINVAL);
            return core::ptr::null_mut();
        }
        base.add(rva as usize) as Handle
    }
}

/// Resources were movable memory once; now they are in the image and
/// locking is pointing.
#[unsafe(no_mangle)]
pub extern "win64" fn LockResource(loaded: Handle) -> *mut c_void { loaded }

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SizeofResource(_module: Handle, resource: Handle) -> u32 {
    unsafe {
        if resource.is_null() {
            set_error(EINVAL);
            return 0;
        }
        u32_at(resource as *const u8, 4)
    }
}

// ---- time ------------------------------------------------------------

/// SYSTEMTIME: eight sixteen-bit fields.
#[repr(C)]
pub struct Civil {
    pub year: u16,
    pub month: u16,
    pub weekday: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub millis: u16,
}

/// A FILETIME - hundreds of nanoseconds since 1601 - as a calendar
/// date. Days to a proleptic Gregorian date by the era arithmetic
/// (400-year cycles of 146097 days), which is exact.
pub(super) fn civil_of(filetime: u64) -> Civil {
    const TICKS_PER_DAY: u64 = 864_000_000_000;
    const DAYS_1601_TO_1970: i64 = 134_774;
    let days_since_1601 = (filetime / TICKS_PER_DAY) as i64;
    let in_day = filetime % TICKS_PER_DAY;
    let z = days_since_1601 - DAYS_1601_TO_1970 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u16;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u16;
    let year = (yoe as i64 + era * 400 + if month <= 2 { 1 } else { 0 }) as u16;
    // 1601-01-01 was a Monday.
    let weekday = ((days_since_1601 + 1).rem_euclid(7)) as u16;
    let seconds = in_day / 10_000_000;
    Civil {
        year,
        month,
        weekday,
        day,
        hour: (seconds / 3600) as u16,
        minute: ((seconds / 60) % 60) as u16,
        second: (seconds % 60) as u16,
        millis: ((in_day / 10_000) % 1000) as u16,
    }
}

/// The machine's time zone, as the kernel has it from Muninn's own
/// setting (`wallclock(2)`): a DYNAMIC_TIME_ZONE_INFORMATION, or none -
/// with no zone set, local time is universal time. Asked once.
pub(crate) fn machine_zone() -> Option<&'static [u8; 432]> {
    use core::sync::atomic::{AtomicU8, Ordering};
    static STATE: AtomicU8 = AtomicU8::new(0);
    static mut ZONE: [u8; 432] = [0; 432];
    loop {
        match STATE.load(Ordering::Acquire) {
            2 => return Some(unsafe { &*(&raw const ZONE) }),
            3 => return None,
            0 if STATE.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_ok() => {
                let mut z = [0u8; 432];
                let have = unsafe { call(SYS_WALLCLOCK, 2, z.as_mut_ptr() as u64, 0) } == 1;
                if have {
                    // Daylight time turned off is a zone with no changes
                    // in it, which is how Windows hands it out.
                    if z[428] != 0 {
                        z[68..84].fill(0);
                        z[152..168].fill(0);
                    }
                    unsafe { (&raw mut ZONE).write(z) };
                }
                STATE.store(if have { 2 } else { 3 }, Ordering::Release);
            }
            // Another thread is asking this moment.
            _ => core::hint::spin_loop(),
        }
    }
}

/// The time the machine's zone shows now.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetLocalTime(into: *mut Civil) {
    unsafe {
        if into.is_null() {
            return;
        }
        let mut now = 0u64;
        GetSystemTimeAsFileTime(&mut now);
        let mut local = 0u64;
        wanted_by_chromium::FileTimeToLocalFileTime(&now, &mut local);
        into.write_unaligned(civil_of(local));
    }
}

/// A time written in the machine's zone as universal time.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LocalFileTimeToFileTime(local: *const u64, utc: *mut u64) -> i32 {
    unsafe {
        if local.is_null() || utc.is_null() {
            set_error(EINVAL);
            return 0;
        }
        let at = local.read_unaligned();
        let (whole, rest) = (civil_of(at), at % 10_000);
        let mut out: Civil = core::mem::zeroed();
        if wanted_by_unity::TzSpecificLocalTimeToSystemTime(core::ptr::null(), &whole, &mut out) == 0 {
            return 0;
        }
        let mut ft = 0u64;
        if wanted_by_unity::SystemTimeToFileTime(&out, &mut ft) == 0 {
            return 0;
        }
        utc.write_unaligned(ft + rest);
        1
    }
}

/// TIME_ZONE_INFORMATION: a bias and two named transitions, 172 bytes -
/// the machine's zone, and which half of it the clock is in now
/// (TIME_ZONE_ID_STANDARD 1, TIME_ZONE_ID_DAYLIGHT 2, or 0 for a zone
/// that never changes). A machine with no zone to tell keeps universal
/// time: no bias, no transitions, "UTC", and 0.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetTimeZoneInformation(into: *mut u8) -> u32 {
    unsafe {
        if into.is_null() {
            set_error(EINVAL);
            return u32::MAX;
        }
        if let Some(z) = machine_zone() {
            core::ptr::copy_nonoverlapping(z.as_ptr(), into, 172);
            let mut now = 0u64;
            GetSystemTimeAsFileTime(&mut now);
            return wanted_by_unity::period(z.as_ptr(), now).1;
        }
        core::ptr::write_bytes(into, 0, 172);
        for (i, &b) in b"UTC".iter().enumerate() {
            (into.add(4 + 2 * i) as *mut u16).write_unaligned(b as u16);
        }
    }
    0
}

// ---- the locale, of which there is one ------------------------------

const LCID_US: u32 = 0x0409;

#[unsafe(no_mangle)]
pub extern "win64" fn GetUserDefaultLCID() -> u32 { LCID_US }

/// The system's locale is the user's: there is one.
#[unsafe(no_mangle)]
pub extern "win64" fn GetSystemDefaultLCID() -> u32 { LCID_US }

#[unsafe(no_mangle)]
pub extern "win64" fn IsValidLocale(lcid: u32, _flags: u32) -> i32 {
    // The invariant locale (0x007F) is valid too, as it is on Windows.
    matches!(lcid, 0x0400 | 0x0409 | 0x0800 | 0x0C00 | 0x007F) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn EnumSystemLocalesW(callback: usize, _flags: u32) -> i32 {
    if callback == 0 {
        set_error(EINVAL);
        return 0;
    }
    let f: extern "win64" fn(*const u16) -> i32 = unsafe { core::mem::transmute(callback) };
    let name: [u16; 9] = [b'0' as u16, b'0' as u16, b'0' as u16, b'0' as u16,
                          b'0' as u16, b'4' as u16, b'0' as u16, b'9' as u16, 0];
    f(name.as_ptr());
    1
}

pub(super) const DAY_NAMES: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday",
                              "Thursday", "Friday", "Saturday"];
pub(super) const MONTH_NAMES: [&str; 12] = ["January", "February", "March", "April", "May",
                                 "June", "July", "August", "September", "October",
                                 "November", "December"];

/// What the one locale says for a type, as text; the numeric ones are
/// digits here and become numbers when asked for as numbers.
fn locale_text(lctype: u32) -> Option<&'static str> {
    let t = lctype & 0xFFFF;
    Some(match t {
        0x0001 => "0409",                 // LOCALE_ILANGUAGE
        0x0002 => "English (United States)",
        0x0003 => "ENU",
        0x0004 => "English",
        0x0005 => "US",
        0x0006 => "United States",
        0x0007 => "USA",
        0x000B => "1252",                 // LOCALE_IDEFAULTCODEPAGE
        0x000C => ",",                    // LOCALE_SLIST
        0x000D => "1",                    // LOCALE_IMEASURE (US)
        0x000E => ".",                    // LOCALE_SDECIMAL
        0x000F => ",",                    // LOCALE_STHOUSAND
        0x0010 => "3;0",                  // LOCALE_SGROUPING
        0x0011 => "2",                    // LOCALE_IDIGITS
        0x0012 => "1",                    // LOCALE_ILZERO
        0x0013 => "0123456789",           // LOCALE_SNATIVEDIGITS
        0x0014 => "$",                    // LOCALE_SCURRENCY
        0x0015 => "USD",
        0x0016 => ".",
        0x0017 => ",",
        0x0018 => "3;0",
        0x0019 => "2",
        0x001A => "0",
        0x001B => "0",
        0x001C => "0",
        0x001D => "/",                    // LOCALE_SDATE
        0x001E => ":",                    // LOCALE_STIME
        0x001F => "M/d/yyyy",             // LOCALE_SSHORTDATE
        0x0020 => "dddd, MMMM d, yyyy",   // LOCALE_SLONGDATE
        0x0021 => "0",                    // LOCALE_IDATE
        0x0022 => "0",
        0x0023 => "0",                    // LOCALE_ITIME
        0x0024 => "0",
        0x0025 => "1",
        0x0026 => "1",
        0x0027 => "0",
        0x0028 => "AM",                   // LOCALE_S1159
        0x0029 => "PM",                   // LOCALE_S2359
        0x002A..=0x0030 => DAY_NAMES[((t - 0x2A) as usize + 1) % 7],
        0x0031..=0x0037 => &DAY_NAMES[((t - 0x31) as usize + 1) % 7][..3],
        0x0038..=0x0043 => MONTH_NAMES[(t - 0x38) as usize],
        0x0044..=0x004F => &MONTH_NAMES[(t - 0x44) as usize][..3],
        0x0050 => "1",
        0x0051 => "0",
        0x0052 => "1",
        0x0053 => "0",
        0x0054 => "1",
        0x0055 => "0",
        0x0056 => "1",
        0x0057 => "0",
        0x0058 => "1",
        0x0059 => "en",                   // LOCALE_SISO639LANGNAME
        0x005A => "US",                   // LOCALE_SISO3166CTRYNAME
        0x005B => "",
        0x005C => "en-US",                // LOCALE_SNAME
        0x005D => "",
        0x005E => "1",
        0x005F => "",                     // LOCALE_SPOSITIVESIGN
        0x0060 => "-",                    // LOCALE_SNEGATIVESIGN
        0x1001 => "English",              // LOCALE_SENGLANGUAGE
        0x1002 => "United States",        // LOCALE_SENGCOUNTRY
        0x1003 => "h:mm:ss tt",           // LOCALE_STIMEFORMAT
        0x1004 => "1252",                 // LOCALE_IDEFAULTANSICODEPAGE
        0x1005 => "0",
        0x1006 => "0",
        0x1007 => "0",
        0x1008 => "0",
        0x1009 => "1",
        0x100A => "0",
        0x100B => "437",                  // LOCALE_IDEFAULTOEMCODEPAGE
        0x100C => "1",
        0x100D => "0",
        0x100E => "0",
        0x100F => "0",
        0x1010 => "1",                    // LOCALE_INEGNUMBER
        0x1011 => "1252",
        0x1012..=0x1018 => "1",
        0x1019..=0x1030 => "0",
        _ => return None,
    })
}

/// LOCALE_RETURN_NUMBER wants the value as a 32-bit number in the
/// buffer instead of as digits.
const LOCALE_RETURN_NUMBER: u32 = 0x2000_0000;

fn number_of(text: &str) -> u32 {
    text.bytes().take_while(|b| b.is_ascii_digit())
        .fold(0u32, |n, b| n.wrapping_mul(10).wrapping_add((b - b'0') as u32))
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetLocaleInfoW(_lcid: u32, lctype: u32, into: *mut u16, room: i32) -> i32 {
    unsafe {
        let Some(text) = locale_text(lctype) else {
            set_error(EINVAL);
            return 0;
        };
        if lctype & LOCALE_RETURN_NUMBER != 0 {
            if into.is_null() || room == 0 {
                return 2;
            }
            if room < 2 {
                set_error(EBUFFER);
                return 0;
            }
            (into as *mut u32).write_unaligned(number_of(text));
            return 2;
        }
        let n = text.len() as i32;
        if into.is_null() || room == 0 {
            return n + 1;
        }
        if room <= n {
            set_error(EBUFFER);
            return 0;
        }
        answer_wide(text.as_bytes(), into, room as u32);
        n + 1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetLocaleInfoA(_lcid: u32, lctype: u32, into: *mut u8, room: i32) -> i32 {
    unsafe {
        let Some(text) = locale_text(lctype) else {
            set_error(EINVAL);
            return 0;
        };
        if lctype & LOCALE_RETURN_NUMBER != 0 {
            if into.is_null() || room == 0 {
                return 4;
            }
            if room < 4 {
                set_error(EBUFFER);
                return 0;
            }
            (into as *mut u32).write_unaligned(number_of(text));
            return 4;
        }
        let n = text.len() as i32;
        if into.is_null() || room == 0 {
            return n + 1;
        }
        if room <= n {
            set_error(EBUFFER);
            return 0;
        }
        answer_narrow(text.as_bytes(), into, room as u32);
        n + 1
    }
}

/// Character classes, CT_CTYPE1, for the Latin range; everything else
/// is "defined" and nothing more, which is honest for a system with
/// one font and no tables.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetStringTypeW(kind: u32, src: *const u16, count: i32, into: *mut u16) -> i32 {
    unsafe {
        if src.is_null() || into.is_null() {
            set_error(EINVAL);
            return 0;
        }
        let n = if count < 0 { wide_len(src) } else { count as usize };
        for i in 0..n {
            let c = src.add(i).read_unaligned();
            let class: u16 = if kind != 1 {
                0
            } else if c < 0x80 {
                let b = c as u8;
                let mut v = 0x200u16; // C1_DEFINED
                if b.is_ascii_uppercase() { v |= 0x001 | 0x100; }
                if b.is_ascii_lowercase() { v |= 0x002 | 0x100; }
                if b.is_ascii_digit() { v |= 0x004; }
                if b == b' ' || (9..=13).contains(&b) { v |= 0x008; }
                if b.is_ascii_punctuation() { v |= 0x010; }
                if b < 0x20 || b == 0x7F { v |= 0x020; }
                if b == b' ' || b == b'\t' { v |= 0x040; }
                if b.is_ascii_hexdigit() { v |= 0x080; }
                v
            } else {
                0x200
            };
            into.add(i).write_unaligned(class);
        }
        1
    }
}

// ---- dates and times as text -----------------------------------------
//
// GetDateFormatW and GetTimeFormatW are in nls.rs, with the locale-named
// forms Unity asks for: one picture engine for all four.

// ---- what is not here --------------------------------------------------
//
// Serial ports: none. Each refuses with the error that says so, which
// PuTTY reads as "no such port" and carries on.

#[unsafe(no_mangle)]
pub extern "win64" fn ClearCommBreak(_port: Handle) -> i32 { set_error(ENOTSUP); 0 }
#[unsafe(no_mangle)]
pub extern "win64" fn SetCommBreak(_port: Handle) -> i32 { set_error(ENOTSUP); 0 }
#[unsafe(no_mangle)]
pub extern "win64" fn GetCommState(_port: Handle, _dcb: *mut c_void) -> i32 { set_error(ENOTSUP); 0 }
#[unsafe(no_mangle)]
pub extern "win64" fn SetCommState(_port: Handle, _dcb: *const c_void) -> i32 { set_error(ENOTSUP); 0 }
#[unsafe(no_mangle)]
pub extern "win64" fn SetCommTimeouts(_port: Handle, _timeouts: *const c_void) -> i32 { set_error(ENOTSUP); 0 }

/// No speaker path yet. The duration is kept, so a program that beeps
/// for effect pauses for as long as it meant to.
#[unsafe(no_mangle)]
pub extern "win64" fn Beep(_frequency: u32, duration: u32) -> i32 {
    Sleep(duration.min(2000));
    1
}

// ---- libraries by name, at run time ------------------------------------
//
// A program that loads a library by hand - PuTTY does, for Winsock -
// asks the kernel, which reads it off the disk, places it and resolves
// its imports; then the library's DllMain runs here, once, the way the
// ones from the start ran before the program's first instruction.
// kernel32 itself is this shim, so its names are answered from the
// shim's own table rather than from any file.

/// Where the shim is: its headers, and in them the way to its export
/// directory, as link.ld and mkshim.py lay it out.
const SHIM_TABLE: usize = 0x8_0000_400000;

/// What stands for kernel32 when a program asks for it by name, and for
/// ntdll.
pub(super) const SHIM_HANDLE: Handle = SHIM_TABLE as Handle;

/// And for kernelbase: headers of its own, further into the shim's
/// front, with only the names Windows' kernelbase exports (mkshim.py's
/// KERNELBASE).
pub(super) const KERNELBASE_HANDLE: Handle = (SHIM_TABLE + 0x10000) as Handle;

/// Whether a handle is one of the shim's.
pub(super) fn is_the_shim(module: Handle) -> bool {
    module == SHIM_HANDLE || module == KERNELBASE_HANDLE
}

const ERROR_MOD_NOT_FOUND: u32 = 126;
const ERROR_PROC_NOT_FOUND: u32 = 127;

unsafe fn narrow_len(s: *const u8) -> usize {
    unsafe {
        let mut n = 0;
        while s.add(n).read() != 0 {
            n += 1;
        }
        n
    }
}

/// Whether a name means this shim - kernel32 and the names Windows
/// forwards into it - and if so which of the shim's handles it is the
/// name of.
unsafe fn means_the_shim(name: *const u8) -> Option<Handle> {
    unsafe {
        let n = narrow_len(name);
        let mut lower = [0u8; 32];
        let bare_start = {
            let mut k = n;
            while k > 0 && name.add(k - 1).read() != b'\\' && name.add(k - 1).read() != b'/' {
                k -= 1;
            }
            k
        };
        let m = (n - bare_start).min(31);
        for i in 0..m {
            lower[i] = name.add(bare_start + i).read().to_ascii_lowercase();
        }
        let bare = &lower[..m];
        // An API set is the shim's when the kernel's table says so - the
        // same table the loader binds imports by (kernel/src/apiset.rs),
        // so LoadLibrary and GetModuleHandle of a set name agree with
        // where its imports went: the registry set is advapi32.dll, the
        // COM set combase.dll, the thread-pool set this. The kernel says
        // which of Windows' libraries hosts it, too.
        if bare.starts_with(b"api-") || bare.starts_with(b"ext-") {
            let mut library = [0u8; 64];
            let answer = call_four(SYS_LIBRARY, 8, name.add(bare_start) as u64, (n - bare_start) as u64,
                                   library.as_mut_ptr() as u64);
            if answer & 0xFF != 1 {
                return None;
            }
            return Some(if library.starts_with(b"kernelbase") { KERNELBASE_HANDLE } else { SHIM_HANDLE });
        }
        if bare.starts_with(b"kernelbase") {
            Some(KERNELBASE_HANDLE)
        } else if bare.starts_with(b"kernel32") || bare.starts_with(b"ntdll") {
            Some(SHIM_HANDLE)
        } else {
            None
        }
    }
}

pub(super) unsafe fn module_handle(name: *const u8) -> Handle {
    unsafe {
        if name.is_null() {
            return IMAGE_BASE.load(Ordering::Relaxed) as Handle;
        }
        if let Some(shim) = means_the_shim(name) {
            return shim;
        }
        let base = call(SYS_LIBRARY, 1, name as u64, narrow_len(name) as u64);
        if base == 0 {
            set_error(ERROR_MOD_NOT_FOUND);
            return core::ptr::null_mut();
        }
        base as Handle
    }
}

pub(super) unsafe fn module_handle_wide(name: *const u16) -> Handle {
    unsafe {
        if name.is_null() {
            return IMAGE_BASE.load(Ordering::Relaxed) as Handle;
        }
        let mut n = [0u8; 260];
        narrow(name, &mut n);
        module_handle(n.as_ptr())
    }
}

/// `LoadLibrary`, for every name that is not the shim's own.
///
/// The kernel places the library and whatever it imports from that the
/// process does not have yet, and appends them to `DLL_TABLE` in the
/// order they must start in; `start_pending` then starts every one of
/// them, dependencies first. Asking for a library that is already here
/// appends nothing, so it starts nothing - which is what makes asking
/// twice run `DllMain` once, without a list of its own to keep.
///
/// Under the loader lock, so a second thread loading at the same moment
/// waits for this one's libraries to have started rather than finding
/// them placed and calling into them half-made.
pub(super) unsafe fn load_library(name: *const u8) -> Handle {
    unsafe {
        if name.is_null() {
            set_error(EINVAL);
            return core::ptr::null_mut();
        }
        if let Some(shim) = means_the_shim(name) {
            return shim;
        }
        // A name with a directory in it is a path, and the kernel takes
        // paths in its own spelling - no drive letter, UTF-8 - which is
        // `winpath`'s to make, the same as for every file call.
        let n = narrow_len(name);
        if (0..n).any(|i| matches!(name.add(i).read(), b'\\' | b'/')) {
            return match crate::files::from_ansi(name, crate::winpath::OPEN) {
                Ok(path) => load_path(path.bytes()),
                Err(_) => {
                    set_error(ERROR_MOD_NOT_FOUND);
                    core::ptr::null_mut()
                }
            };
        }
        load_named(name, n)
    }
}

/// A library by a kernel path: that file and no other.
unsafe fn load_path(path: &[u8]) -> Handle {
    unsafe { load_named(path.as_ptr(), path.len()) }
}

unsafe fn load_named(name: *const u8, len: usize) -> Handle {
    unsafe {
        let _held = loader::hold();
        let base = call(SYS_LIBRARY, 0, name as u64, len as u64);
        if base == 0 {
            say_missing(b"no library ", name);
            set_error(ERROR_MOD_NOT_FOUND);
            return core::ptr::null_mut();
        }
        if loader::start_pending().is_some() {
            set_error(1114); // ERROR_DLL_INIT_FAILED
            return core::ptr::null_mut();
        }
        base as Handle
    }
}

/// A name in one of the shim's export directories, which are sorted: the
/// function's address, if the library the handle stands for exports that
/// name on Windows.
///
/// kernelbase's directory holds only kernelbase's names. The one at the
/// shim's base holds every name, because the kernel binds imports by it;
/// beside it is a byte for each name saying which of Windows' libraries
/// export it (tools/shimhomes.py), and a name that neither kernel32 nor
/// ntdll exports is not found there. A program asks in order to learn
/// whether a function exists: VLC asks kernel32 for `WaitOnAddress`,
/// which is kernelbase's alone, and was told yes.
unsafe fn shim_export(module: Handle, name: *const u8) -> *mut c_void {
    unsafe {
        let base = if module == KERNELBASE_HANDLE { KERNELBASE_HANDLE } else { SHIM_HANDLE } as *const u8;
        let name = core::slice::from_raw_parts(name, narrow_len(name));
        let headers = u32_at(base, 0x3C) as usize;
        // The first data directory, 112 into the optional header.
        let directory = u32_at(base, headers + 24 + 112) as usize;
        let (functions, names, ordinals) = (
            u32_at(base, directory + 28) as usize,
            u32_at(base, directory + 32) as usize,
            u32_at(base, directory + 36) as usize,
        );
        let (mut low, mut high) = (0, u32_at(base, directory + 24) as usize);
        while low < high {
            let middle = (low + high) / 2;
            let here = base.add(u32_at(base, names + middle * 4) as usize);
            match core::slice::from_raw_parts(here, narrow_len(here)).cmp(name) {
                core::cmp::Ordering::Less => low = middle + 1,
                core::cmp::Ordering::Greater => high = middle,
                core::cmp::Ordering::Equal => {
                    // The byte for this name: bit 0 kernel32's, bit 2
                    // ntdll's. Where they are is in the DOS header's
                    // reserved words (mkshim.py's HOMES_AT).
                    const KERNEL32_OR_NTDLL: u8 = 1 | 4;
                    if module != KERNELBASE_HANDLE {
                        let homes = u32_at(base, 0x28) as usize;
                        if base.add(homes + middle).read() & KERNEL32_OR_NTDLL == 0 {
                            return core::ptr::null_mut();
                        }
                    }
                    let index = (base.add(ordinals + middle * 2) as *const u16).read_unaligned() as usize;
                    return base.wrapping_add(u32_at(base, functions + index * 4) as usize) as *mut c_void;
                }
            }
        }
        core::ptr::null_mut()
    }
}

/// A function in a library the kernel keeps, by name or by number: the
/// kernel's operation 2 or 3. A function that is another library's makes
/// the kernel load that library, so this is done with the loader lock
/// held - the kernel leaves what it placed where only the lock's holder
/// reads - and whatever came is started before the address is handed
/// back; null if one of them would not start.
unsafe fn library_export(operation: u64, module: Handle, a: u64, b: u64) -> *mut c_void {
    let _held = loader::hold();
    let address = unsafe { call_four(SYS_LIBRARY, operation, module as u64, a, b) };
    if unsafe { loader::settle() } { address as *mut c_void } else { core::ptr::null_mut() }
}

pub(super) unsafe fn proc_address(module: Handle, name: *const u8) -> *mut c_void {
    unsafe {
        if name.is_null() {
            set_error(ERROR_PROC_NOT_FOUND);
            return core::ptr::null_mut();
        }
        // An ordinal: a number where the name would be, which Windows
        // tells apart by the high bits being zero. Found in the
        // library's export table by number. The shim answers only to
        // names, and so does the program's own image here.
        if (name as usize) <= 0xFFFF {
            let ordinal = name as u64;
            let found = if module.is_null()
                || is_the_shim(module)
                || module as usize == IMAGE_BASE.load(Ordering::Relaxed)
            {
                core::ptr::null_mut()
            } else {
                library_export(3, module, ordinal, 0)
            };
            if found.is_null() {
                // The number, in decimal, written from the right.
                let mut digits = *b"00000\0";
                let mut first = 5;
                let mut v = ordinal;
                loop {
                    first -= 1;
                    digits[first] = b'0' + (v % 10) as u8;
                    v /= 10;
                    if v == 0 || first == 0 {
                        break;
                    }
                }
                say_missing(b"no function #", digits[first..].as_ptr());
                set_error(ERROR_PROC_NOT_FOUND);
            }
            return found;
        }
        let found = if module.is_null() || is_the_shim(module) {
            shim_export(module, name)
        } else if module as usize == IMAGE_BASE.load(Ordering::Relaxed) {
            core::ptr::null_mut()
        } else {
            library_export(2, module, name as u64, narrow_len(name) as u64)
        };
        if found.is_null() {
            // Said aloud, because a program treats a missing function as
            // optional or calls it anyway, and which it did is only
            // knowable with the name in the log.
            say_missing(b"no function ", name);
            set_error(ERROR_PROC_NOT_FOUND);
        }
        found
    }
}

/// A line for the log, composed from parts: the kernel writes it to
/// the serial port and nowhere else, so a program's output - which may
/// be a pipe another program is reading - never carries it.
pub(super) fn log_line(parts: &[&[u8]]) {
    let mut line = [0u8; 512];
    let mut n = 0;
    for part in parts {
        for &b in part.iter() {
            if n < line.len() {
                line[n] = b;
                n += 1;
            }
        }
    }
    unsafe { call(SYS_LOG, line.as_ptr() as u64, n as u64, 0) };
}

/// The same, for the libraries that sit on this shim.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn muninn_log(text: *const u8, len: u64) {
    unsafe {
        if !text.is_null() {
            call(SYS_LOG, text as u64, len, 0);
        }
    }
}

/// A line on the log about a name that was asked for and not there.
unsafe fn say_missing(what: &[u8], name: *const u8) {
    unsafe {
        log_line(&[b"lookup: ", what, core::slice::from_raw_parts(name, narrow_len(name))]);
    }
}

// ---- what PuTTY probes kernel32 for by name, and would use -----------

/// The newer critical-section initialiser: a spin count and flags that
/// change nothing here.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn InitializeCriticalSectionEx(
    section: *mut CriticalSection, spin: u32, _flags: u32,
) -> i32 {
    unsafe { InitializeCriticalSectionAndSpinCount(section, spin) }
}

/// Where libraries are searched for is not a program's to say here:
/// they come off the one volume by name. Agreeing is harmless, since
/// the program is narrowing the search, never widening it.
#[unsafe(no_mangle)]
pub extern "win64" fn SetDefaultDllDirectories(_flags: u32) -> i32 { 1 }

// ---- Winsock's window messages ------------------------------------------
//
// What WSAAsyncSelect tells, ws2_32 posts itself. Here are the others:
// the answers to WSAAsyncGetHostByName
// and its kind, each a single message naming the task's handle. ws2_32
// does the work and leaves the message here; user32's message loop
// posts it like a socket event; WSACancelAsyncRequest takes back one
// that has not been posted yet, which is what cancelling a task that
// has finished but not been told means.

#[derive(Clone, Copy)]
struct Reply {
    window: u64,
    message: u32,
    handle: u64,
    lparam: u64,
}

const MAX_REPLIES: usize = 16;
static mut REPLIES: [Option<Reply>; MAX_REPLIES] = [None; MAX_REPLIES];
/// Held while the table changes: ws2_32 adds from whichever thread
/// asked, user32 takes from whichever thread pumps messages.
static REPLIES_HELD: AtomicU32 = AtomicU32::new(0);

fn hold_replies() {
    while REPLIES_HELD.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
        core::hint::spin_loop();
    }
}

fn release_replies() {
    REPLIES_HELD.store(0, Ordering::Release);
}

/// Leaves a message to be posted. 1 when it was taken, 0 when the table
/// is full - which ws2_32 reports as WSAEWOULDBLOCK, Winsock's "cannot
/// be scheduled now".
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn muninn_net_reply(window: u64, message: u32, handle: u64, lparam: u64) -> u64 {
    hold_replies();
    let mut taken = 0;
    unsafe {
        let table = &raw mut REPLIES as *mut Option<Reply>;
        for i in 0..MAX_REPLIES {
            if (*table.add(i)).is_none() {
                *table.add(i) = Some(Reply { window, message, handle, lparam });
                taken = 1;
                break;
            }
        }
    }
    release_replies();
    taken
}

/// Takes back a message not yet posted. 1 when there was one.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn muninn_net_cancel(handle: u64) -> u64 {
    hold_replies();
    let mut found = 0;
    unsafe {
        let table = &raw mut REPLIES as *mut Option<Reply>;
        for i in 0..MAX_REPLIES {
            if matches!(*table.add(i), Some(r) if r.handle == handle) {
                *table.add(i) = None;
                found = 1;
            }
        }
    }
    release_replies();
    found
}

/// The oldest reply waiting - handles count up, so the lowest.
unsafe fn next_reply() -> Option<Reply> {
    hold_replies();
    let mut best: Option<usize> = None;
    let mut taken = None;
    unsafe {
        let table = &raw mut REPLIES as *mut Option<Reply>;
        for i in 0..MAX_REPLIES {
            if let Some(r) = *table.add(i) {
                if best.is_none_or(|b| matches!(*table.add(b), Some(o) if r.handle < o.handle)) {
                    best = Some(i);
                }
            }
        }
        if let Some(i) = best {
            taken = *table.add(i);
            *table.add(i) = None;
        }
    }
    release_replies();
    taken
}

/// The next socket event, as the window, message, wParam (the socket,
/// or an asynchronous task's handle) and lParam (the event, or the
/// task's length and error) to post. Zero when there is none.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn muninn_net_event(out: *mut u64) -> u64 {
    unsafe {
        if let Some(r) = next_reply() {
            out.write(r.window);
            out.add(1).write(r.message as u64);
            out.add(2).write(r.handle);
            out.add(3).write(r.lparam);
            return 1;
        }
        0
    }
}

//! Where the user's folders are: `SHGetKnownFolderPath` and the older
//! `SHGetFolderPathW` and `SHGetSpecialFolderPathW`.
//!
//! On Windows each user has a profile directory, `C:\Users\<name>`, and
//! the folders a program asks for are fixed places inside it -
//! `AppData\Local`, `AppData\LocalLow`, `Documents` and the rest. Muninn
//! has one user and no `Users` directory: kernel32 says the profile is
//! the root, `USERPROFILE=C:\` (`HOMEDRIVE=C:`, `HOMEPATH=\`), and so do
//! these. The profile is read from that environment rather than written
//! down here a second time, so the two cannot disagree - kernel32's
//! `LOCALAPPDATA` and `APPDATA` are the folders below - and a profile
//! given without a drive gets `HOMEDRIVE`'s, because a folder path is
//! always a full one. So FOLDERID_LocalAppDataLow - where a Unity player
//! writes `Player.log`, its settings and Application.persistentDataPath
//! (`<company>\<product>` below it) - is `C:\AppData\LocalLow`.
//!
//! Why not `C:\Users\muninn` like a real profile: drive C: is the union
//! of Muninn's own volumes and, when the machine has one, its Windows
//! partition, mounted read-only and searched last. A change to a path the
//! Windows partition has - or to a new name inside a directory only it
//! has - is refused there rather than sent elsewhere. Windows has a
//! `\Users`, so nothing could ever be made under it here; it has no
//! `\AppData`, so a profile at the root lands on a volume that can be
//! written. The machine-wide folders (`ProgramData`, `Program Files`,
//! the Windows directory) are where Windows puts them; on a machine with
//! a Windows partition those exist and are read-only, which is the truth
//! about them. The Windows directory is the laptop's own `C:\Windows`
//! when its partition is there, so FOLDERID_Fonts is its real fonts
//! folder; the system directory (FOLDERID_System) is the root, where
//! Muninn's own libraries are (kernel32's `windows_dir` says why).
//!
//! A path is only handed back if the folder is there, unless the caller
//! says not to check (KF_FLAG_DONT_VERIFY, CSIDL_FLAG_DONT_VERIFY) or
//! asks for it to be made (KF_FLAG_CREATE, CSIDL_FLAG_CREATE), in which
//! case it is made, parents and all. The folders of the profile itself
//! are the exception - the three `AppData` folders, and Documents,
//! Desktop, Downloads, Music, Pictures, Videos and Saved Games: Windows
//! makes them with the profile, before any program runs, so a program
//! never sees one missing - and here they are made the first time any
//! program asks, which is the same promise kept later. Only the
//! `AppData` ones were, and a browser that asked where downloads go was
//! told a folder that was not there: what it fetched was kept nowhere. A folder that is still not there afterwards is refused:
//! HRESULT_FROM_WIN32 of why it could not be made, or of
//! ERROR_FILE_NOT_FOUND when nothing tried. A folder ID not in the table
//! is E_INVALIDARG, which is what Windows says for a known folder "not
//! present on the system".

use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn SetLastError(code: u32);
    fn GetLastError() -> u32;
    fn GetEnvironmentVariableW(name: *const u16, into: *mut u16, room: u32) -> u32;
    fn GetWindowsDirectoryA(into: *mut u8, room: u32) -> u32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn CreateDirectoryW(name: *const u16, security: *mut c_void) -> i32;
    fn WideCharToMultiByte(page: u32, flags: u32, from: *const u16, n: i32, into: *mut u8, room: i32,
                           default: *const u8, used: *mut i32) -> i32;
}

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoTaskMemAlloc(bytes: usize) -> *mut c_void;
}

const MAX_PATH: usize = 260;

const S_OK: i32 = 0;
const E_FAIL: i32 = 0x8000_4005u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_HANDLE: u32 = 6;

fn from_win32(code: u32) -> i32 {
    if code == 0 { E_FAIL } else { (0x8007_0000 | (code & 0xFFFF)) as i32 }
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const fn guid(data1: u32, data2: u16, data3: u16, d: u16, e: u64) -> Guid {
    let e = e.to_be_bytes();
    Guid {
        data1,
        data2,
        data3,
        data4: [(d >> 8) as u8, d as u8, e[2], e[3], e[4], e[5], e[6], e[7]],
    }
}

/// What a folder is relative to.
#[derive(Clone, Copy, PartialEq)]
enum Base {
    /// The user's profile.
    Profile,
    /// The root of the system drive.
    System,
    /// The Windows directory itself.
    Windows,
}

struct Folder {
    id: Guid,
    /// The CSIDLs that name it, or -1.
    csidl: [i32; 2],
    base: Base,
    /// Under the base, with `\` between parts; empty for the base.
    under: &'static str,
    /// Made with the profile on Windows, so made on first ask here.
    with_profile: bool,
}

const FOLDERS: [Folder; 16] = [
    Folder { id: guid(0x5E6C858F, 0x0E22, 0x4760, 0x9AFE, 0xEA3317B67173), csidl: [0x28, -1],
             base: Base::Profile, under: "", with_profile: true },
    Folder { id: guid(0xF1B32785, 0x6FBA, 0x4FCF, 0x9D55, 0x7B8E7F157091), csidl: [0x1C, -1],
             base: Base::Profile, under: "AppData\\Local", with_profile: true },
    Folder { id: guid(0xA520A1A4, 0x1780, 0x4FF6, 0xBD18, 0x167343C5AF16), csidl: [-1, -1],
             base: Base::Profile, under: "AppData\\LocalLow", with_profile: true },
    Folder { id: guid(0x3EB685DB, 0x65F9, 0x4CF6, 0xA03A, 0xE3EF65729F3D), csidl: [0x1A, -1],
             base: Base::Profile, under: "AppData\\Roaming", with_profile: true },
    Folder { id: guid(0xFDD39AD0, 0x238F, 0x46AF, 0xADB4, 0x6C85480369C7), csidl: [0x05, -1],
             base: Base::Profile, under: "Documents", with_profile: true },
    // CSIDL_DESKTOP is the shell's virtual desktop; as a path it is the
    // same directory as CSIDL_DESKTOPDIRECTORY.
    Folder { id: guid(0xB4BFCC3A, 0xDB2C, 0x424C, 0xB029, 0x7FE99A87C641), csidl: [0x00, 0x10],
             base: Base::Profile, under: "Desktop", with_profile: true },
    Folder { id: guid(0x374DE290, 0x123F, 0x4565, 0x9164, 0x39C4925E467B), csidl: [-1, -1],
             base: Base::Profile, under: "Downloads", with_profile: true },
    Folder { id: guid(0x4BD8D571, 0x6D19, 0x48D3, 0xBE97, 0x422220080E43), csidl: [0x0D, -1],
             base: Base::Profile, under: "Music", with_profile: true },
    Folder { id: guid(0x33E28130, 0x4E1E, 0x4676, 0x835A, 0x98395C3BC3BB), csidl: [0x27, -1],
             base: Base::Profile, under: "Pictures", with_profile: true },
    Folder { id: guid(0x18989B1D, 0x99B5, 0x455B, 0x841C, 0xAB7C74E4DDFC), csidl: [0x0E, -1],
             base: Base::Profile, under: "Videos", with_profile: true },
    Folder { id: guid(0x4C5C32FF, 0xBB9D, 0x43B0, 0xB5B4, 0x2D72E54EAAA4), csidl: [-1, -1],
             base: Base::Profile, under: "Saved Games", with_profile: true },
    Folder { id: guid(0x62AB5D82, 0xFDC1, 0x4DC3, 0xA9DD, 0x070D1D495D97), csidl: [0x23, -1],
             base: Base::System, under: "ProgramData", with_profile: false },
    Folder { id: guid(0x905E63B6, 0xC1BF, 0x494E, 0xB29C, 0x65B732D3D21A), csidl: [0x26, -1],
             base: Base::System, under: "Program Files", with_profile: false },
    Folder { id: guid(0xF38BF404, 0x1D43, 0x42F2, 0x9305, 0x67DE0B28FC23), csidl: [0x24, -1],
             base: Base::Windows, under: "", with_profile: false },
    // FOLDERID_Fonts, CSIDL_FONTS: Windows' own fonts, in the Windows
    // directory - the laptop's real ones, read-only, when its Windows
    // partition is there (kernel32's `windows_dir`), and not there
    // otherwise, which is what the check below says.
    Folder { id: guid(0xFD228CB7, 0xAE11, 0x4AE3, 0x864C, 0x16F3910AB8FE), csidl: [0x14, -1],
             base: Base::Windows, under: "Fonts", with_profile: false },
    // FOLDERID_System, CSIDL_SYSTEM: the system directory, which is
    // where Muninn's own system libraries are - the root, as
    // GetSystemDirectory says - and not Windows' System32.
    Folder { id: guid(0x1AC14E77, 0x02E7, 0x4E5D, 0xB744, 0x2EB1AE5198B7), csidl: [0x25, -1],
             base: Base::System, under: "", with_profile: false },
];

/// A path being built, NUL-terminated as it goes.
struct Path {
    units: [u16; MAX_PATH],
    n: usize,
}

impl Path {
    fn push(&mut self, c: u16) -> bool {
        if self.n + 1 >= MAX_PATH {
            return false;
        }
        self.units[self.n] = c;
        self.n += 1;
        self.units[self.n] = 0;
        true
    }

    fn push_str(&mut self, s: &str) -> bool {
        s.bytes().all(|b| self.push(b as u16))
    }

    fn ends_with_separator(&self) -> bool {
        self.n > 0 && self.units[self.n - 1] == b'\\' as u16
    }
}

fn w(s: &str, into: &mut [u16; 16]) -> *const u16 {
    for (i, b) in s.bytes().enumerate() {
        into[i] = b as u16;
    }
    into[s.len()] = 0;
    into.as_ptr()
}

/// The drive a rooted path without one is on: HOMEDRIVE, or C:.
fn drive(into: &mut Path) -> bool {
    let mut name = [0u16; 16];
    let mut value = [0u16; 8];
    let n = unsafe { GetEnvironmentVariableW(w("HOMEDRIVE", &mut name), value.as_mut_ptr(), 8) };
    if n == 2 && value[1] == b':' as u16 {
        into.push(value[0]) && into.push(b':' as u16)
    } else {
        into.push_str("C:")
    }
}

/// Appends a directory spelled with or without a drive, giving it one
/// if it has none.
fn rooted(into: &mut Path, given: &[u16]) -> bool {
    let has_drive = given.len() >= 2 && given[1] == b':' as u16;
    if !has_drive && given.first() == Some(&(b'\\' as u16)) && !drive(into) {
        return false;
    }
    given.iter().all(|&c| into.push(c))
}

/// The base of a folder, as a full path.
fn base(of: Base, into: &mut Path) -> bool {
    match of {
        Base::Profile => {
            let mut name = [0u16; 16];
            let mut value = [0u16; MAX_PATH];
            let n = unsafe {
                GetEnvironmentVariableW(w("USERPROFILE", &mut name), value.as_mut_ptr(), MAX_PATH as u32)
            } as usize;
            if n == 0 || n >= MAX_PATH {
                return false;
            }
            rooted(into, &value[..n])
        }
        Base::System => drive(into) && into.push(b'\\' as u16),
        Base::Windows => {
            let mut narrow = [0u8; MAX_PATH];
            let n = unsafe { GetWindowsDirectoryA(narrow.as_mut_ptr(), MAX_PATH as u32) } as usize;
            if n == 0 || n >= MAX_PATH {
                return false;
            }
            let mut wide = [0u16; MAX_PATH];
            for i in 0..n {
                wide[i] = narrow[i] as u16;
            }
            rooted(into, &wide[..n])
        }
    }
}

fn path_of(folder: &Folder) -> Option<Path> {
    let mut path = Path { units: [0; MAX_PATH], n: 0 };
    if !base(folder.base, &mut path) {
        return None;
    }
    if !folder.under.is_empty() {
        if !path.ends_with_separator() && !path.push(b'\\' as u16) {
            return None;
        }
        if !path.push_str(folder.under) {
            return None;
        }
    }
    // No trailing separator, except on a drive's root, where `C:` alone
    // would mean the current directory on C: rather than the root.
    if path.n > 3 && path.ends_with_separator() {
        path.n -= 1;
        path.units[path.n] = 0;
    }
    Some(path)
}

fn is_directory(path: &Path) -> bool {
    const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;
    // A drive's root is there whatever the volume says about it.
    if path.n == 3 && path.units[1] == b':' as u16 {
        return true;
    }
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    let a = unsafe { GetFileAttributesW(path.units.as_ptr()) };
    a != INVALID_FILE_ATTRIBUTES && a & FILE_ATTRIBUTE_DIRECTORY != 0
}

/// Makes a directory and every parent it needs, from just after the
/// drive's root down. Failures on the way are not fatal - a parent that
/// already exists refuses too - and the caller checks the end result.
/// Returns why the last one, the folder itself, was refused, or 0.
fn make(path: &mut Path) -> u32 {
    let start = if path.n >= 3 && path.units[1] == b':' as u16 { 3 } else { 1 };
    let mut why = 0;
    for i in start..=path.n {
        if i == path.n || path.units[i] == b'\\' as u16 {
            let held = path.units[i];
            path.units[i] = 0;
            why = if unsafe { CreateDirectoryW(path.units.as_ptr(), core::ptr::null_mut()) } != 0 {
                0
            } else {
                unsafe { GetLastError() }
            };
            path.units[i] = held;
        }
    }
    why
}

/// Checks, makes, or neither, as asked; `missing` is the refusal for a
/// folder that is not there and that nothing tried to make.
fn settle(path: &mut Path, folder: &Folder, verify: bool, create: bool, missing: i32) -> i32 {
    if !verify && !create {
        return S_OK;
    }
    if is_directory(path) {
        return S_OK;
    }
    if !create && !folder.with_profile {
        return missing;
    }
    let why = make(path);
    if is_directory(path) {
        return S_OK;
    }
    from_win32(if why == 0 { ERROR_FILE_NOT_FOUND } else { why })
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHGetKnownFolderPath(
    id: *const Guid, flags: u32, token: *mut c_void, out: *mut *mut u16,
) -> i32 {
    const KF_FLAG_DONT_VERIFY: u32 = 0x0000_4000;
    const KF_FLAG_CREATE: u32 = 0x0000_8000;
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = core::ptr::null_mut() };
    if id.is_null() {
        return E_INVALIDARG;
    }
    // There is one user and no tokens: OpenProcessToken refuses, so no
    // program holds one to pass, and -1 (the Default User) has no
    // profile here.
    if !token.is_null() {
        return from_win32(ERROR_INVALID_HANDLE);
    }
    let wanted = unsafe { id.read_unaligned() };
    let Some(folder) = FOLDERS.iter().find(|f| f.id == wanted) else {
        return E_INVALIDARG;
    };
    let Some(mut path) = path_of(folder) else {
        return E_FAIL;
    };
    let verdict = settle(&mut path, folder, flags & KF_FLAG_DONT_VERIFY == 0,
                         flags & KF_FLAG_CREATE != 0, from_win32(ERROR_FILE_NOT_FOUND));
    if verdict != S_OK {
        return verdict;
    }
    let bytes = (path.n + 1) * 2;
    let copy = unsafe { CoTaskMemAlloc(bytes) } as *mut u16;
    if copy.is_null() {
        return E_OUTOFMEMORY;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(path.units.as_ptr(), copy, path.n + 1);
        *out = copy;
    }
    S_OK
}

/// The same folders by their older numbers, into a MAX_PATH buffer.
/// SHGFP_TYPE_CURRENT and SHGFP_TYPE_DEFAULT give the same answer,
/// since nothing here can move a folder from where it starts. A folder
/// that is not there is E_FAIL, which is what the documentation gives
/// the wide version for that case.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHGetFolderPathW(
    _window: *mut c_void, csidl: i32, token: *mut c_void, _kind: u32, into: *mut u16,
) -> i32 {
    const CSIDL_FLAG_DONT_VERIFY: i32 = 0x4000;
    const CSIDL_FLAG_CREATE: i32 = 0x8000;
    if into.is_null() {
        return E_INVALIDARG;
    }
    unsafe { into.write_unaligned(0) };
    if !token.is_null() {
        return from_win32(ERROR_INVALID_HANDLE);
    }
    let number = csidl & 0xFF;
    let Some(folder) = FOLDERS.iter().find(|f| f.csidl.contains(&number)) else {
        return E_INVALIDARG;
    };
    let Some(mut path) = path_of(folder) else {
        return E_FAIL;
    };
    let verdict = settle(&mut path, folder, csidl & CSIDL_FLAG_DONT_VERIFY == 0,
                         csidl & CSIDL_FLAG_CREATE != 0, E_FAIL);
    if verdict != S_OK {
        return verdict;
    }
    unsafe { core::ptr::copy_nonoverlapping(path.units.as_ptr(), into, path.n + 1) };
    S_OK
}

/// `SHGetFolderPathW` with the path in the system's code page: the same
/// numbers, the same answers, and a buffer of MAX_PATH bytes - which is
/// written only when there is a path to write: refused, Windows leaves
/// it as it was.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHGetFolderPathA(
    window: *mut c_void, csidl: i32, token: *mut c_void, kind: u32, into: *mut u8,
) -> i32 {
    if into.is_null() {
        return E_INVALIDARG;
    }
    let mut wide = [0u16; MAX_PATH];
    let verdict = unsafe { SHGetFolderPathW(window, csidl, token, kind, wide.as_mut_ptr()) };
    if verdict != S_OK {
        return verdict;
    }
    let made = unsafe {
        WideCharToMultiByte(0, 0, wide.as_ptr(), -1, into, MAX_PATH as i32, core::ptr::null(), core::ptr::null_mut())
    };
    if made == 0 {
        unsafe { into.write(0) };
        return E_FAIL;
    }
    S_OK
}

/// The oldest of the three: the same numbers and the same buffer, with
/// whether to make the folder as an argument, and yes or no for an
/// answer. The last error is not part of it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn SHGetSpecialFolderPathW(
    window: *mut c_void, into: *mut u16, csidl: i32, create: i32,
) -> i32 {
    const CSIDL_FLAG_CREATE: i32 = 0x8000;
    // Only the number: the flags belong to the later call.
    let csidl = csidl & 0xFF | if create != 0 { CSIDL_FLAG_CREATE } else { 0 };
    let mut path = [0u16; MAX_PATH];
    if into.is_null() || unsafe { SHGetFolderPathW(window, csidl, core::ptr::null_mut(), 0, path.as_mut_ptr()) } != S_OK {
        return 0;
    }
    let n = path.iter().position(|&c| c == 0).unwrap_or(0);
    unsafe { core::ptr::copy_nonoverlapping(path.as_ptr(), into, n + 1) };
    1
}

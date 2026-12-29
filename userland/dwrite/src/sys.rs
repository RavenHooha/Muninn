//! What this library stands on: kernel32, a heap, a lock and files.

use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetProcessHeap() -> Handle;
    fn HeapAlloc(heap: Handle, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: Handle, flags: u32, at: *mut c_void) -> i32;
    fn AcquireSRWLockExclusive(lock: *mut usize);
    fn ReleaseSRWLockExclusive(lock: *mut usize);
    fn CreateFileW(
        name: *const u16, access: u32, share: u32, security: *mut c_void, disposition: u32, flags: u32,
        template: Handle,
    ) -> Handle;
    fn ReadFile(file: Handle, buffer: *mut u8, to_read: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
    fn SetFilePointerEx(file: Handle, distance: i64, new: *mut i64, method: u32) -> i32;
    fn GetFileSizeEx(file: Handle, size: *mut i64) -> i32;
    fn GetFileAttributesExW(name: *const u16, level: u32, into: *mut [u32; 9]) -> i32;
    fn CreateFileMappingW(
        file: Handle, security: *mut c_void, protect: u32, high: u32, low: u32, name: *const u16,
    ) -> Handle;
    fn MapViewOfFile(mapping: Handle, access: u32, high: u32, low: u32, bytes: usize) -> *mut c_void;
    fn UnmapViewOfFile(at: *const c_void) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetWindowsDirectoryW(into: *mut u16, room: u32) -> u32;
    fn FindFirstFileW(pattern: *const u16, into: *mut Found) -> Handle;
    fn FindNextFileW(find: Handle, into: *mut Found) -> i32;
    fn FindClose(find: Handle) -> i32;
    fn GetLastError() -> u32;
}

const INVALID: Handle = -1isize as Handle;

// ---- the heap ---------------------------------------------------------------

pub struct Heap;

unsafe impl core::alloc::GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        // The process heap hands out 16-byte aligned blocks. Anything
        // wanting more gets a larger block, the pointer moved up to the
        // boundary, and the original kept in the word before it.
        if layout.align() <= 16 {
            return unsafe { HeapAlloc(GetProcessHeap(), 0, layout.size().max(1)) as *mut u8 };
        }
        let total = layout.size() + layout.align() + 8;
        let raw = unsafe { HeapAlloc(GetProcessHeap(), 0, total) as *mut u8 };
        if raw.is_null() {
            return raw;
        }
        let aligned = ((raw as usize + 8 + layout.align() - 1) & !(layout.align() - 1)) as *mut u8;
        unsafe { (aligned as *mut usize).sub(1).write(raw as usize) };
        aligned
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: core::alloc::Layout) {
        let raw =
            if layout.align() <= 16 { at } else { unsafe { (at as *mut usize).sub(1).read() as *mut u8 } };
        unsafe { HeapFree(GetProcessHeap(), 0, raw as *mut c_void) };
    }
}

// ---- a lock -----------------------------------------------------------------

/// Data one thread at a time may use. The lock is Windows' own slim one,
/// so a thread that waits long - the system collection takes a moment to
/// build - sleeps.
pub struct Lock<T> {
    lock: core::cell::UnsafeCell<usize>,
    value: core::cell::UnsafeCell<T>,
}

// What is kept behind these includes COM pointers, which Rust will not
// send between threads by itself. DirectWrite's objects may be used from
// any thread, and so may the loaders a program registers with it.
unsafe impl<T> Sync for Lock<T> {}
unsafe impl<T> Send for Lock<T> {}

pub struct Guard<'a, T>(&'a Lock<T>);

impl<T> Lock<T> {
    pub const fn new(value: T) -> Lock<T> {
        Lock { lock: core::cell::UnsafeCell::new(0), value: core::cell::UnsafeCell::new(value) }
    }

    pub fn lock(&self) -> Guard<'_, T> {
        unsafe { AcquireSRWLockExclusive(self.lock.get()) };
        Guard(self)
    }
}

impl<T> core::ops::Deref for Guard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.0.value.get() }
    }
}

impl<T> core::ops::DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.0.value.get() }
    }
}

impl<T> Drop for Guard<'_, T> {
    fn drop(&mut self) {
        unsafe { ReleaseSRWLockExclusive(self.0.lock.get()) };
    }
}

// ---- files ------------------------------------------------------------------

/// A file open for reading.
pub struct File(Handle);

/// Why a file would not open.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refused {
    Missing,
    Denied,
}

/// When a file was last written, 0 where the volume does not say. `path`
/// ends with a zero.
pub fn written(path: &[u16]) -> u64 {
    // WIN32_FILE_ATTRIBUTE_DATA: the attributes, then three times, of
    // which this is the last, low half first.
    let mut about = [0u32; 9];
    if path.last() == Some(&0) {
        unsafe { GetFileAttributesExW(path.as_ptr(), 0, &mut about) };
    }
    (about[6] as u64) << 32 | about[5] as u64
}

impl File {
    /// `path` ends with a zero.
    pub fn open(path: &[u16]) -> Result<File, Refused> {
        if path.last() != Some(&0) {
            return Err(Refused::Missing);
        }
        // Read access, sharing with everyone, an existing file.
        let h = unsafe {
            CreateFileW(path.as_ptr(), 0x8000_0000, 7, core::ptr::null_mut(), 3, 0x80, core::ptr::null_mut())
        };
        if h != INVALID && !h.is_null() {
            return Ok(File(h));
        }
        // Not found, no such folder, a bad name, a drive that is not
        // there: missing. The rest is a file that will not be read.
        match unsafe { GetLastError() } {
            2 | 3 | 15 | 53 | 67 | 123 | 161 => Err(Refused::Missing),
            _ => Err(Refused::Denied),
        }
    }

    pub fn size(&self) -> usize {
        let mut size = 0;
        if unsafe { GetFileSizeEx(self.0, &mut size) } == 0 { 0 } else { size as usize }
    }

    pub fn read(&self, at: usize, len: usize) -> Option<Vec<u8>> {
        // What is asked for comes from the file, so it is held to the
        // file's size before any of it is set aside.
        if at.checked_add(len)? > self.size() {
            return None;
        }
        let mut out = alloc::vec![0u8; len];
        if unsafe { SetFilePointerEx(self.0, at as i64, core::ptr::null_mut(), 0) } == 0 {
            return None;
        }
        let mut done = 0;
        while done < len {
            let mut got = 0;
            let want = (len - done).min(1 << 30) as u32;
            let ok = unsafe { ReadFile(self.0, out[done..].as_mut_ptr(), want, &mut got, core::ptr::null_mut()) };
            if ok == 0 || got == 0 {
                return None;
            }
            done += got as usize;
        }
        Some(out)
    }

    /// The whole file in memory, shared with every other program that
    /// maps it.
    pub fn map(&self) -> Option<View> {
        let len = self.size();
        if len == 0 {
            return None;
        }
        unsafe {
            let mapping = CreateFileMappingW(self.0, core::ptr::null_mut(), 2, 0, 0, core::ptr::null());
            if mapping.is_null() {
                return None;
            }
            let at = MapViewOfFile(mapping, 4, 0, 0, 0);
            CloseHandle(mapping);
            if at.is_null() { None } else { Some(View { at: at as *const u8, len }) }
        }
    }
}

impl Drop for File {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

pub struct View {
    pub at: *const u8,
    pub len: usize,
}

impl Drop for View {
    fn drop(&mut self) {
        unsafe { UnmapViewOfFile(self.at as *const c_void) };
    }
}

/// WIN32_FIND_DATAW.
#[repr(C)]
struct Found {
    attributes: u32,
    times: [[u32; 2]; 3],
    size: [u32; 2],
    reserved: [u32; 2],
    name: [u16; 260],
    short: [u16; 14],
}

/// A font file in the fonts folder.
#[derive(Clone, PartialEq)]
pub struct Listed {
    /// In full, ending with a zero.
    pub path: Vec<u16>,
    pub written: u64,
    pub size: u64,
}

/// The font files of Windows' own fonts folder, by name. Empty when there
/// is no such folder.
pub fn system_fonts() -> Vec<Listed> {
    let mut out = Vec::new();
    let mut folder = [0u16; 260];
    let n = unsafe { GetWindowsDirectoryW(folder.as_mut_ptr(), folder.len() as u32) } as usize;
    if n == 0 || n >= folder.len() {
        return out;
    }
    let mut folder = folder[..n].to_vec();
    folder.extend("\\Fonts\\".encode_utf16());
    let mut pattern = folder.clone();
    pattern.extend([b'*' as u16, 0]);
    let mut found: Found = unsafe { core::mem::zeroed() };
    let find = unsafe { FindFirstFileW(pattern.as_ptr(), &mut found) };
    if find == INVALID || find.is_null() {
        return out;
    }
    loop {
        let end = found.name.iter().position(|&c| c == 0).unwrap_or(0);
        let name = &found.name[..end];
        if found.attributes & 0x10 == 0 && is_font(name) {
            let mut path = folder.clone();
            path.extend_from_slice(name);
            path.push(0);
            let [low, high] = found.times[2];
            out.push(Listed {
                path,
                written: (high as u64) << 32 | low as u64,
                size: (found.size[0] as u64) << 32 | found.size[1] as u64,
            });
        }
        if unsafe { FindNextFileW(find, &mut found) } == 0 {
            break;
        }
    }
    unsafe { FindClose(find) };
    // A folder's order is its file system's business; a collection's
    // should not change with it.
    out.sort_by_cached_key(|l| String::from_utf16_lossy(&l.path).to_lowercase());
    out
}

fn is_font(name: &[u16]) -> bool {
    let Some(dot) = name.iter().rposition(|&c| c == b'.' as u16) else { return false };
    let kind = String::from_utf16_lossy(&name[dot + 1..]).to_lowercase();
    matches!(kind.as_str(), "ttf" | "ttc" | "otf" | "otc")
}

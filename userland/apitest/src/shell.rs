//! shlwapi's path calls, its stream on memory and `QISearch`, as Windows
//! 11 answers them. The stream calls here are shared with `com.rs`,
//! which asks the same of ole32's.

use core::ffi::c_void;
use core::mem::transmute;

use crate::common::{Guid, IID_IUNKNOWN, add_ref, guid, ole, query, release, slot};
use crate::{check, check_val, section, w, wide_eq};

pub type Pointer = *mut c_void;

#[link(name = "shlwapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn PathFindExtensionW(path: *const u16) -> *const u16;
    fn PathFindFileNameW(path: *const u16) -> *const u16;
    fn PathRemoveExtensionW(path: *mut u16);
    fn PathMatchSpecW(name: *const u16, spec: *const u16) -> i32;
    #[link_ordinal(12)]
    fn SHCreateMemStream(bytes: *const u8, count: u32) -> Pointer;
    #[link_ordinal(219)]
    fn QISearch(object: Pointer, table: *const Entry, iid: *const Guid, out: *mut Pointer) -> i32;
    /// By its number, as Chromium imports it.
    #[link_ordinal(437)]
    fn IsOS(kind: u32) -> i32;
}

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    /// What COM hands over is freed with this.
    #[link_name = "CoTaskMemFree"]
    pub fn free(at: Pointer);
    fn CoInitializeEx(reserved: Pointer, how: u32) -> i32;
    fn CoUninitialize();
}

/// Runs a group's checks in an apartment, which some of the libraries
/// need on Windows.
pub fn in_apartment(checks: impl FnOnce()) {
    const COINIT_APARTMENTTHREADED: u32 = 2;
    unsafe {
        let r = CoInitializeEx(core::ptr::null_mut(), COINIT_APARTMENTTHREADED);
        checks();
        if r >= 0 {
            CoUninitialize();
        }
    }
}

/// One of `QISearch`'s interfaces, and where in the object it is.
#[repr(C)]
struct Entry {
    iid: *const Guid,
    offset: u32,
}

pub const IID_ISTREAM: Guid = ole(0xC);
pub const IID_ISEQUENTIALSTREAM: Guid =
    guid(0x0C73_3A30, 0x2A1C, 0x11CE, [0xAD, 0xE5, 0, 0xAA, 0, 0x44, 0x77, 0x3D]);
const IID_IPERSISTSTREAM: Guid = ole(0x109);

/// An `IStream`'s calls: the result, and what it reported.
#[derive(Clone, Copy)]
pub struct Stream(pub Pointer);

impl Stream {
    pub fn read(self, into: &mut [u8]) -> (u32, u32) {
        let mut done = 77u32;
        unsafe {
            let read: unsafe extern "system" fn(Pointer, *mut u8, u32, *mut u32) -> u32 = transmute(slot(self.0, 3));
            (read(self.0, into.as_mut_ptr(), into.len() as u32, &mut done), done)
        }
    }

    pub fn write(self, bytes: &[u8]) -> (u32, u32) {
        let mut done = 77u32;
        unsafe {
            let write: unsafe extern "system" fn(Pointer, *const u8, u32, *mut u32) -> u32 =
                transmute(slot(self.0, 4));
            (write(self.0, bytes.as_ptr(), bytes.len() as u32, &mut done), done)
        }
    }

    pub fn seek(self, by: i64, from: u32) -> (u32, u64) {
        let mut place = 777u64;
        unsafe {
            let seek: unsafe extern "system" fn(Pointer, i64, u32, *mut u64) -> u32 = transmute(slot(self.0, 5));
            (seek(self.0, by, from, &mut place), place)
        }
    }

    pub fn set_size(self, size: u64) -> u32 {
        unsafe {
            let set: unsafe extern "system" fn(Pointer, u64) -> u32 = transmute(slot(self.0, 6));
            set(self.0, size)
        }
    }

    pub fn copy_to(self, to: Stream, count: u64) -> (u32, u64, u64) {
        let (mut read, mut written) = (77u64, 77u64);
        unsafe {
            let copy: unsafe extern "system" fn(Pointer, Pointer, u64, *mut u64, *mut u64) -> u32 =
                transmute(slot(self.0, 7));
            (copy(self.0, to.0, count, &mut read, &mut written), read, written)
        }
    }

    /// The kind, the size and the mode of `Stat`.
    pub fn stat(self) -> (u32, u32, u64, u32) {
        // STATSTG: the name, the kind at 8, the size at 16, three times,
        // the mode at 48; 80 bytes.
        let mut stat = [0u64; 10];
        unsafe {
            let call: unsafe extern "system" fn(Pointer, *mut u64, u32) -> u32 = transmute(slot(self.0, 12));
            (call(self.0, stat.as_mut_ptr(), 1), stat[1] as u32, stat[2], stat[6] as u32)
        }
    }

    pub fn clone_of(self) -> (u32, Stream) {
        let mut new = core::ptr::null_mut();
        unsafe {
            let call: unsafe extern "system" fn(Pointer, *mut Pointer) -> u32 = transmute(slot(self.0, 13));
            (call(self.0, &mut new), Stream(new))
        }
    }

    pub fn is(self, iid: &Guid) -> bool {
        let mut other = core::ptr::null_mut();
        unsafe {
            let ok = query(self.0, iid, &mut other) == 0 && !other.is_null();
            if ok {
                release(other);
            }
            ok
        }
    }

    pub fn release(self) -> u32 {
        unsafe { release(self.0) }
    }
}

/// What the two streams have in common.
pub fn stream(s: Stream, at_end: u32) {
    let mut into = [0xCCu8; 16];
    check(s.is(&IID_IUNKNOWN) && s.is(&IID_ISEQUENTIALSTREAM) && s.is(&IID_ISTREAM), b"a stream is an IUnknown, ISequentialStream and IStream");
    check(!s.is(&IID_IPERSISTSTREAM), b"and not an IPersistStream");
    let read = s.read(&mut into[..4]);
    check(read == (0, 4) && &into[..5] == b"abcd\xCC", b"Read gives the bytes and moves on");
    let read = s.read(&mut into);
    check(read == (0, 2) && &into[..2] == b"ef", b"Read past the end gives what there is");
    let read = s.read(&mut into);
    check_val(read == (at_end, 0), b"and then nothing", read.0 as u64);
    check(s.seek(-2, 2) == (0, 4) && s.seek(-1, 1) == (0, 3) && s.seek(1, 0) == (0, 1), b"Seek from the end, from here and from the start");
    let bad = s.seek(-5, 1);
    check(bad.0 & 0x8000_0000 != 0 && s.seek(0, 1) == (0, 1), b"Seek to before the start is refused and does not move");
    check(s.seek(8, 0) == (0, 8) && s.write(b"XY") == (0, 2), b"Write past the end");
    s.seek(0, 0);
    let read = s.read(&mut into[..10]);
    check(read == (0, 10) && &into[..6] == b"abcdef" && &into[8..10] == b"XY", b"makes the stream longer");
    check(s.set_size(3) == 0 && s.seek(0, 2) == (0, 3), b"SetSize makes it shorter");
    check(s.set_size(6) == 0 && s.seek(0, 2) == (0, 6), b"and longer");
    let stat = s.stat();
    check(stat.0 == 0 && stat.1 == 2 && stat.2 == 6, b"Stat says it is a stream of 6 bytes");
    let (made, other) = s.clone_of();
    if check(made == 0, b"Clone") {
        s.seek(0, 0);
        s.write(b"0123456789");
        other.seek(2, 0);
        let read = other.read(&mut into[..3]);
        check(read == (0, 3) && &into[..3] == b"234", b"a clone has the same bytes");
        check(s.seek(0, 1) == (0, 10), b"and its own place");
        s.seek(5, 0);
        other.seek(0, 0);
        check(s.copy_to(other, 100) == (0, 5, 5), b"CopyTo stops at the end");
        other.seek(0, 0);
        let read = other.read(&mut into[..10]);
        check(read == (0, 10) && &into[..10] == b"5678956789", b"and copies the bytes");
        check(other.release() == 0, b"the clone goes");
    }
}

/// How far into `text` the answer of a path call is.
fn into(f: unsafe extern "system" fn(*const u16) -> *const u16, text: &[u16]) -> usize {
    unsafe { (f(text.as_ptr()) as usize).wrapping_sub(text.as_ptr() as usize) / 2 }
}

fn paths() {
    check(into(PathFindExtensionW, w!("C:\\a.b\\file.tar.gz")) == 15, b"PathFindExtension finds the last dot");
    check(into(PathFindExtensionW, w!("C:\\a.b\\file")) == 11, b"of the last part, or the end");
    check(into(PathFindExtensionW, w!("a.b c")) == 5, b"a space in it makes it no extension");
    check(into(PathFindFileNameW, w!("C:\\dir\\file.txt")) == 7, b"PathFindFileName finds the last part");
    check(into(PathFindFileNameW, w!("C:/dir/file.txt")) == 7, b"after either slash");
    check(into(PathFindFileNameW, w!("C:\\dir\\")) == 3, b"a folder's backslash belongs to its name");
    check(into(PathFindFileNameW, w!("file.txt")) == 0, b"a name alone is all name");
    let mut path = *w!("C:\\a.b\\file.txt");
    unsafe { PathRemoveExtensionW(path.as_mut_ptr()) };
    check(wide_eq(path.as_ptr(), "C:\\a.b\\file"), b"PathRemoveExtension cuts it off");
    let mut path = *w!("C:\\a.b\\file");
    unsafe { PathRemoveExtensionW(path.as_mut_ptr()) };
    check(wide_eq(path.as_ptr(), "C:\\a.b\\file"), b"and nothing else");

    let matches = |name: &[u16], spec: &[u16]| unsafe { PathMatchSpecW(name.as_ptr(), spec.as_ptr()) != 0 };
    check(matches(w!("Photo.JPG"), w!("*.jpg")), b"PathMatchSpec: *.jpg, whatever the case");
    check(matches(w!("a.png"), w!("*.jpg; *.png")), b"one of a list");
    check(!matches(w!("a.gif"), w!("*.jpg;*.png")), b"none of a list");
    check(matches(w!("abc"), w!("a?c")) && !matches(w!("ac"), w!("a?c")), b"? is exactly one character");
    check(matches(w!("name"), w!("*.*")), b"*.* is everything");
    check(matches(w!("aXbXc"), w!("a*b*c")) && !matches(w!("aXbXd"), w!("a*b*c")), b"* more than once");
}

pub fn run() {
    section(b"shlwapi: paths");
    paths();

    section(b"shlwapi: a stream on memory, and QISearch");
    unsafe {
        // What holds on every Windows since XP, whatever its edition.
        let is = [1, 3, 7, 18].map(|kind| IsOS(kind));
        let is_not = [0, 2, 5, 6, 16, 17, 63, 0xFFFF].map(|kind| IsOS(kind));
        check_val(is == [1; 4] && is_not == [0; 8], b"IsOS, by number 437: of the NT line, XP or later, and not Windows 98",
                  is.iter().sum::<i32>() as u64);
    }
    let s = Stream(unsafe { SHCreateMemStream(b"abcdef".as_ptr(), 6) });
    if !check(!s.0.is_null(), b"SHCreateMemStream") {
        return;
    }
    let first = Entry { iid: &IID_ISTREAM, offset: 0 };
    let table = [first, Entry { iid: &IID_ISEQUENTIALSTREAM, offset: 0 }, Entry { iid: core::ptr::null(), offset: 0 }];
    let search = |iid: &Guid| unsafe {
        let mut out = 5 as Pointer;
        (QISearch(s.0, table.as_ptr(), iid, &mut out) as u32, out)
    };
    check(search(&IID_ISEQUENTIALSTREAM) == (0, s.0), b"QISearch finds an interface in the table");
    check(search(&IID_IUNKNOWN) == (0, s.0), b"and IUnknown, which is the first");
    check(search(&IID_IPERSISTSTREAM) == (0x8000_4002, core::ptr::null_mut()), b"E_NOINTERFACE for one not there");
    let count = unsafe {
        add_ref(s.0);
        release(s.0)
    };
    check_val(count == 3, b"each found one is a reference", count as u64);
    s.release();
    s.release();
    stream(s, 1);
    check(s.stat().3 == 2, b"it is for reading and writing");
    check(s.release() == 0, b"and it goes with the last reference");
}

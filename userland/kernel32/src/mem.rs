//! Memory, as a Windows program asks for it: pages (`VirtualAlloc` and
//! its family), the heap (`HeapAlloc` and its family, over `heap.rs`),
//! file mappings, and what the machine says about its memory.
//!
//! The pages are the kernel's (`kernel/src/vm.rs`), reached through one
//! system call with an operation number. Everything here is turning
//! Windows' arguments into that call and its answer back into Windows'
//! conventions - which error, which structure, which field.

use super::*;
use crate::heap;
use core::sync::atomic::AtomicU32;

const SYS_VM: u64 = 70;
const OP_ALLOC: u64 = 0;
const OP_FREE: u64 = 1;
const OP_PROTECT: u64 = 2;
const OP_QUERY: u64 = 3;
const OP_VIEW: u64 = 4;
const OP_UNVIEW: u64 = 5;
const OP_STATS: u64 = 6;
const OP_WATCH: u64 = 7;
const FAILED: u64 = 0xFFFF_FFFF_0000_0000;

const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_RELEASE: u32 = 0x8000;
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_READONLY: u32 = 0x02;
const PAGE_READWRITE: u32 = 0x04;
const PAGE_WRITECOPY: u32 = 0x08;
const PAGE_EXECUTE: u32 = 0x10;
const PAGE_EXECUTE_READ: u32 = 0x20;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const PAGE_EXECUTE_WRITECOPY: u32 = 0x80;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_DISK_FULL: u32 = 112;
const ERROR_BAD_LENGTH: u32 = 24;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const ERROR_FILE_INVALID: u32 = 1006;
const ERROR_MAPPED_ALIGNMENT: u32 = 1132;
const ERROR_INVALID_ADDRESS: u32 = 487;

const STATUS_NO_MEMORY: u32 = 0xC000_0017;

/// The call, and its answer split into a value or a Win32 error.
fn vm(op: u64, a: u64, b: u64, c: u64, d: u64) -> Result<u64, u32> {
    let r = unsafe { call_five(SYS_VM, op, a, b, c, d) };
    if r >= FAILED { Err((r & 0xFFFF_FFFF) as u32) } else { Ok(r) }
}

/// What the kernel says about memory, word by word (`vm::stats`).
struct Stats([u64; 16]);
impl Stats {
    fn get() -> Stats {
        let mut s = [0u64; 16];
        let _ = vm(OP_STATS, s.as_mut_ptr() as u64, 0, 0, 0);
        Stats(s)
    }
    fn page(&self) -> u64 { self.0[0] }
    fn granule(&self) -> u64 { self.0[1] }
    fn lowest(&self) -> u64 { self.0[2] }
    fn highest(&self) -> u64 { self.0[3] }
    fn total_phys(&self) -> u64 { self.0[4] }
    fn avail_phys(&self) -> u64 { self.0[5] }
    fn commit_limit(&self) -> u64 { self.0[6] }
    fn commit_avail(&self) -> u64 { self.0[7] }
    fn committed(&self) -> u64 { self.0[8] }
    fn untouched(&self) -> u64 { self.0[9] }
    fn va_total(&self) -> u64 { self.0[10] }
    fn va_free(&self) -> u64 { self.0[11] }
    fn processors(&self) -> u64 { self.0[14].max(1) }
}

/// How many processors a program's threads may run on, as `GetSystemInfo`
/// reports it - for the calls that describe them another way.
pub fn processor_count() -> u64 {
    Stats::get().processors()
}

// ---- what the heap asks of the system ---------------------------------

pub mod heap_os {
    use super::*;

    pub fn reserve(bytes: usize) -> usize {
        vm(OP_ALLOC, 0, bytes as u64, MEM_RESERVE as u64, PAGE_READWRITE as u64).unwrap_or(0) as usize
    }

    pub fn commit(at: usize, bytes: usize) -> bool {
        vm(OP_ALLOC, at as u64, bytes as u64, MEM_COMMIT as u64, PAGE_READWRITE as u64).is_ok()
    }

    pub fn release(at: usize) -> bool {
        vm(OP_FREE, at as u64, 0, MEM_RELEASE as u64, 0).is_ok()
    }

    /// Whether a byte can be read: committed, and not no-access.
    pub fn readable(at: usize) -> bool {
        let mut m = [0u64; 6];
        match vm(OP_QUERY, at as u64, m.as_mut_ptr() as u64, 0, 0) {
            Ok(_) => {
                let state = m[4] as u32;
                let protect = (m[4] >> 32) as u32;
                state == MEM_COMMIT && protect & 0xFF != PAGE_NOACCESS && protect & 0x100 == 0
            }
            Err(_) => false,
        }
    }

    pub unsafe fn zero(at: *mut u8, bytes: usize) {
        unsafe { core::ptr::write_bytes(at, 0, bytes) };
    }

    pub fn lock(word: &AtomicU32) {
        crate::sync::mutex_lock(word, None);
    }

    pub fn unlock(word: &AtomicU32) {
        crate::sync::mutex_unlock(word);
    }

    /// This thread's id, out of its own thread block (ClientId at 0x48),
    /// because the heap asks on every call and a system call each time
    /// would cost more than the allocation.
    pub fn thread_id() -> u32 {
        let id: u64;
        unsafe { core::arch::asm!("mov {}, gs:[0x48]", out(reg) id, options(nostack, readonly)) };
        if id != 0 { id as u32 } else { unsafe { call(SYS_SELF, 0, 0, 0) as u32 } }
    }
}

// ---- pages -------------------------------------------------------------

fn fail<T>(code: u32, value: T) -> T {
    set_error(code);
    value
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn VirtualAlloc(
    at: *mut c_void, bytes: usize, kind: u32, protect: u32,
) -> *mut c_void {
    match vm(OP_ALLOC, at as u64, bytes as u64, kind as u64, protect as u64) {
        Ok(a) => a as *mut c_void,
        Err(e) => fail(e, core::ptr::null_mut()),
    }
}

/// Another process's memory is not something one process can reach
/// here; the current process's is, by any handle that names it.
fn is_this_process(process: Handle) -> bool {
    !process.is_null()
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn VirtualAllocEx(
    process: Handle, at: *mut c_void, bytes: usize, kind: u32, protect: u32,
) -> *mut c_void {
    if !is_this_process(process) {
        return fail(ERROR_ACCESS_DENIED, core::ptr::null_mut());
    }
    unsafe { VirtualAlloc(at, bytes, kind, protect) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn VirtualFree(at: *mut c_void, bytes: usize, kind: u32) -> i32 {
    match vm(OP_FREE, at as u64, bytes as u64, kind as u64, 0) {
        Ok(_) => 1,
        Err(e) => fail(e, 0),
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn VirtualFreeEx(process: Handle, at: *mut c_void, bytes: usize, kind: u32) -> i32 {
    if !is_this_process(process) {
        return fail(ERROR_ACCESS_DENIED, 0);
    }
    VirtualFree(at, bytes, kind)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn VirtualProtect(
    at: *mut c_void, bytes: usize, protect: u32, old: *mut u32,
) -> i32 {
    match vm(OP_PROTECT, at as u64, bytes as u64, protect as u64, 0) {
        Ok(was) => {
            if !old.is_null() {
                unsafe { *old = was as u32 };
            }
            1
        }
        Err(e) => fail(e, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn VirtualProtectEx(
    process: Handle, at: *mut c_void, bytes: usize, protect: u32, old: *mut u32,
) -> i32 {
    if !is_this_process(process) {
        return fail(ERROR_ACCESS_DENIED, 0);
    }
    unsafe { VirtualProtect(at, bytes, protect, old) }
}

/// MEMORY_BASIC_INFORMATION, all 48 bytes of it, from the kernel.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn VirtualQuery(at: *const c_void, into: *mut c_void, size: usize) -> usize {
    if size < 48 {
        return fail(ERROR_BAD_LENGTH, 0);
    }
    match vm(OP_QUERY, at as u64, into as u64, 0, 0) {
        Ok(_) => 48,
        Err(e) => fail(e, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn VirtualQueryEx(
    process: Handle, at: *const c_void, into: *mut c_void, size: usize,
) -> usize {
    if !is_this_process(process) {
        return fail(ERROR_ACCESS_DENIED, 0);
    }
    unsafe { VirtualQuery(at, into, size) }
}

/// Nothing is ever paged out, so every page is as locked as it gets.
#[unsafe(no_mangle)]
pub extern "win64" fn VirtualLock(_at: *mut c_void, _bytes: usize) -> i32 { 1 }

#[unsafe(no_mangle)]
pub extern "win64" fn VirtualUnlock(_at: *mut c_void, _bytes: usize) -> i32 { 1 }

/// No large pages are offered; zero is how Windows says so.
#[unsafe(no_mangle)]
pub extern "win64" fn GetLargePageMinimum() -> usize { 0 }

/// The pages of a MEM_WRITE_WATCH region written since the last reset.
/// Zero is success here, as on Windows.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetWriteWatch(
    flags: u32, base: *mut c_void, bytes: usize, addresses: *mut *mut c_void,
    count: *mut usize, granularity: *mut u32,
) -> u32 {
    unsafe {
        if addresses.is_null() || count.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return u32::MAX;
        }
        let room = (*count).min(0xFFFF_FFFF) as u64;
        let reset = (flags & 1) as u64;
        match vm(OP_WATCH, base as u64, bytes as u64, addresses as u64, room | reset << 63) {
            Ok(n) => {
                *count = n as usize;
                if !granularity.is_null() {
                    *granularity = 0x1000;
                }
                0
            }
            Err(e) => fail(e, u32::MAX),
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn ResetWriteWatch(base: *mut c_void, bytes: usize) -> u32 {
    match vm(OP_WATCH, base as u64, bytes as u64, 0, 0) {
        Ok(_) => 0,
        Err(e) => fail(e, u32::MAX),
    }
}

// ---- the heap ------------------------------------------------------------

/// Null when the heap was made with, or the call passes,
/// HEAP_GENERATE_EXCEPTIONS: then failing is an exception, as asked.
fn heap_failed(h: *mut heap::Heap, flags: u32) -> *mut c_void {
    set_error(ERROR_NOT_ENOUGH_MEMORY);
    let generate = flags & heap::HEAP_GENERATE_EXCEPTIONS != 0 || heap_generates(h);
    if generate {
        unsafe { RaiseException(STATUS_NO_MEMORY, 0, 0, core::ptr::null()) };
    }
    core::ptr::null_mut()
}

fn heap_generates(h: *mut heap::Heap) -> bool {
    heap::generates(h)
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetProcessHeap() -> Handle {
    heap::process_heap() as Handle
}

#[unsafe(no_mangle)]
pub extern "win64" fn HeapAlloc(heap: Handle, flags: u32, bytes: usize) -> *mut c_void {
    let h = heap::heap_of(heap as usize);
    let p = heap::alloc(h, flags, bytes);
    if p.is_null() { heap_failed(h, flags) } else { p as *mut c_void }
}

#[unsafe(no_mangle)]
pub extern "win64" fn HeapReAlloc(heap: Handle, flags: u32, mem: *mut c_void, bytes: usize) -> *mut c_void {
    let h = heap::heap_of(heap as usize);
    if mem.is_null() {
        // Windows refuses; the C runtime's realloc never asks. A program
        // that does gets what it most plausibly meant.
        return HeapAlloc(heap, flags, bytes);
    }
    let p = heap::realloc(h, flags, mem as *mut u8, bytes);
    if p.is_null() { heap_failed(h, flags) } else { p as *mut c_void }
}

#[unsafe(no_mangle)]
pub extern "win64" fn HeapFree(_heap: Handle, _flags: u32, mem: *mut c_void) -> i32 {
    if heap::free(mem as *mut u8) {
        1
    } else {
        fail(ERROR_INVALID_PARAMETER, 0)
    }
}

/// The C runtime's `free`, which kernel32 has exported since the shim
/// was the whole runtime.
#[unsafe(no_mangle)]
pub extern "win64" fn free(mem: *mut c_void) {
    heap::free(mem as *mut u8);
}

#[unsafe(no_mangle)]
pub extern "win64" fn HeapSize(_heap: Handle, _flags: u32, mem: *const c_void) -> usize {
    match heap::size(mem as *const u8) {
        Some(n) => n,
        None => fail(ERROR_INVALID_PARAMETER, usize::MAX),
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn HeapCreate(options: u32, _initial: usize, maximum: usize) -> Handle {
    let h = heap::create(options, maximum);
    if h.is_null() { fail(ERROR_NOT_ENOUGH_MEMORY, core::ptr::null_mut()) } else { h as Handle }
}

#[unsafe(no_mangle)]
pub extern "win64" fn HeapDestroy(heap: Handle) -> i32 {
    if heap::destroy(heap as *mut heap::Heap) { 1 } else { fail(ERROR_INVALID_HANDLE, 0) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn HeapValidate(heap: Handle, _flags: u32, mem: *const c_void) -> i32 {
    heap::validate(heap::heap_of(heap as usize), mem as *const u8) as i32
}

/// Every block is in one of the heap's arenas already; there is nothing
/// to move. The answer is the largest block that can be had without
/// growing, which for size classes is the largest class.
#[unsafe(no_mangle)]
pub extern "win64" fn HeapCompact(_heap: Handle, _flags: u32) -> usize {
    heap::MOST_SMALL
}

#[unsafe(no_mangle)]
pub extern "win64" fn HeapLock(heap: Handle) -> i32 {
    heap::lock(heap::heap_of(heap as usize));
    1
}

#[unsafe(no_mangle)]
pub extern "win64" fn HeapUnlock(heap: Handle) -> i32 {
    if heap::unlock(heap::heap_of(heap as usize)) { 1 } else { fail(ERROR_INVALID_PARAMETER, 0) }
}

/// Accepted: the low-fragmentation heap is asked for, and size classes
/// are what it is.
#[unsafe(no_mangle)]
pub extern "win64" fn HeapSetInformation(_heap: Handle, _class: u32, _info: *mut c_void, _len: usize) -> i32 {
    1
}

/// HeapCompatibilityInformation is 2: the low-fragmentation heap, which
/// is what a heap of size classes is.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn HeapQueryInformation(
    _heap: Handle, class: u32, info: *mut c_void, len: usize, returned: *mut usize,
) -> i32 {
    unsafe {
        if class != 0 {
            return fail(ERROR_INVALID_PARAMETER, 0);
        }
        if !returned.is_null() {
            *returned = 4;
        }
        if info.is_null() || len < 4 {
            return fail(ERROR_INSUFFICIENT_BUFFER, 0);
        }
        (info as *mut u32).write_unaligned(2);
        1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetProcessHeaps(count: u32, into: *mut Handle) -> u32 {
    let mut all = [0usize; 128];
    let n = heap::all_heaps(&mut all);
    if !into.is_null() {
        for i in 0..n.min(count as usize).min(all.len()) {
            unsafe { *into.add(i) = all[i] as Handle };
        }
    }
    n as u32
}

/// PROCESS_HEAP_ENTRY: a block at a time, busy or free. The region
/// entries Windows also reports are not.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn HeapWalk(heap: Handle, entry: *mut u8) -> i32 {
    unsafe {
        if entry.is_null() {
            return fail(ERROR_INVALID_PARAMETER, 0);
        }
        let after = (entry as *const usize).read_unaligned();
        match heap::walk(heap::heap_of(heap as usize), after) {
            Some(e) => {
                core::ptr::write_bytes(entry, 0, 40);
                (entry as *mut usize).write_unaligned(e.data);
                (entry.add(8) as *mut u32).write_unaligned(e.size as u32);
                entry.add(12).write(e.overhead.min(255) as u8);
                (entry.add(14) as *mut u16).write_unaligned(if e.busy { 0x4 } else { 0 });
                1
            }
            None => fail(ERROR_NO_MORE_ITEMS, 0),
        }
    }
}

// ntdll's names for the same heap. Unity's native code and the C++
// runtime reach for these when they bypass kernel32.

#[unsafe(no_mangle)]
pub extern "win64" fn RtlAllocateHeap(heap: Handle, flags: u32, bytes: usize) -> *mut c_void {
    HeapAlloc(heap, flags, bytes)
}

#[unsafe(no_mangle)]
pub extern "win64" fn RtlFreeHeap(_heap: Handle, _flags: u32, mem: *mut c_void) -> u8 {
    heap::free(mem as *mut u8) as u8
}

#[unsafe(no_mangle)]
pub extern "win64" fn RtlReAllocateHeap(heap: Handle, flags: u32, mem: *mut c_void, bytes: usize) -> *mut c_void {
    HeapReAlloc(heap, flags, mem, bytes)
}

#[unsafe(no_mangle)]
pub extern "win64" fn RtlSizeHeap(heap: Handle, flags: u32, mem: *const c_void) -> usize {
    HeapSize(heap, flags, mem)
}

/// The process heap, for kernel32's own use: a buffer for one call.
pub fn heap_alloc(bytes: usize) -> *mut u8 {
    heap::alloc(heap::process_heap(), 0, bytes)
}

pub fn heap_free(mem: *mut u8) -> bool {
    heap::free(mem)
}

// ---- file mappings ---------------------------------------------------------
//
// Every mapping is a region of frames the kernel holds (`kernel/src/shm.rs`):
// named, so two processes can share it, and every view of it is those
// frames. One backed by the paging file - `INVALID_HANDLE_VALUE` for the
// file - starts as zeroes. One backed by a file is filled from the file
// when the mapping is made, through the caller's handle, which is then
// not needed again: closing the file afterwards, which Windows allows and
// IL2CPP does, cannot leave a view reading zeroes or some other file that
// was given the same number.
//
// A writable view of a file's mapping writes back to the file: when it is
// flushed (`FlushViewOfFile`), when it is unmapped, and when the process
// exits with it still mapped. Through a handle of the mapping's own - the
// kernel's `SYS_FCTL` reopen, a private open of the same file that reads
// and writes at offsets without moving anybody's position - and the
// kernel's positional write, `SYS_WRITE_AT`. Only the 64 KiB pieces that
// differ from the file are written. A mapping made larger than its file
// with PAGE_READWRITE makes the file that large, as on Windows.
//
// Still not here: filling a mapping lazily, a page at a time as it is
// first touched, rather than whole at creation. The mapping's own handle
// is what that would read through.

/// A mapping's handle: the kernel's number for it in this process under a
/// mark, so `CloseHandle` can tell it from a file's.
pub const MAPPING_MARK: usize = 0x1200_0000;

#[derive(Clone, Copy)]
struct Mapping {
    /// The protection it was made with, which bounds what a view may be.
    protect: u32,
    /// Filled from a file.
    file: bool,
    /// For a file's mapping that can be written: the kernel handle it
    /// writes back through (zero if none), and how much of the file it
    /// covers.
    handle: u64,
    size: u64,
}

const NO_MAPPING: Mapping = Mapping { protect: 0, file: false, handle: 0, size: 0 };

/// By the kernel's number (this process's own; small, and reused).
const MAX_MAPPINGS: usize = 1024;

static mut MAPPINGS: [Mapping; MAX_MAPPINGS] = [NO_MAPPING; MAX_MAPPINGS];
static MAPPINGS_LOCK: AtomicU32 = AtomicU32::new(0);

fn with_mappings<T>(f: impl FnOnce(&mut [Mapping; MAX_MAPPINGS]) -> T) -> T {
    crate::sync::mutex_lock(&MAPPINGS_LOCK, None);
    let r = f(unsafe { &mut *(&raw mut MAPPINGS) });
    crate::sync::mutex_unlock(&MAPPINGS_LOCK);
    r
}

/// Numbers the names given to mappings a program did not name.
static ANONYMOUS: AtomicUsize = AtomicUsize::new(1);

const ERROR_ALREADY_EXISTS: u32 = 183;

/// Makes (or with `create` zero, opens) a region by name, and records it.
/// Returns the kernel's number for it and the region's real size, which
/// for one that existed is the size it was made with.
unsafe fn share(name: *const u8, bytes: u64, create: u64, protect: u32, file: bool) -> Option<(usize, u64)> {
    unsafe {
        if name.is_null() {
            return fail(ERROR_INVALID_PARAMETER, None);
        }
        let answer = call_four(SYS_SHARE, name as u64, name_len(name) as u64, bytes, create);
        if answer == REFUSED {
            return fail(if create != 0 { ERROR_NOT_ENOUGH_MEMORY } else { ERROR_FILE_NOT_FOUND }, None);
        }
        let handle = (answer & 0x7FFF_FFFF) as usize;
        let existed = answer & 1 << 31 != 0;
        let size = answer >> 32;
        if handle == 0 || handle >= MAX_MAPPINGS {
            call(SYS_UNSHARE, handle as u64, 0, 0);
            return fail(ERROR_NOT_ENOUGH_MEMORY, None);
        }
        with_mappings(|t| t[handle] = Mapping { protect, file, handle: 0, size });
        set_error(if existed && create != 0 { ERROR_ALREADY_EXISTS } else { ERROR_SUCCESS });
        Some((handle, size))
    }
}

/// A name for a mapping the program did not name: a handle is a number in
/// this process's own table, so a child that inherits it finds the region
/// by the number, and the name only has to be one nobody else asks for.
fn anonymous() -> [u8; 16] {
    let serial = ANONYMOUS.fetch_add(1, Ordering::Relaxed);
    let mut made = *b"anon:0000000000\0";
    let mut v = serial;
    let mut at = 14;
    while at >= 5 {
        made[at] = b'0' + (v % 10) as u8;
        v /= 10;
        at -= 1;
    }
    made
}

const SEC_IMAGE: u32 = 0x100_0000;
const SEC_LARGE_PAGES: u32 = 0x8000_0000;

fn mapping_protect_ok(p: u32) -> bool {
    matches!(p & 0xFF, PAGE_READONLY | PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READ
             | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY)
}

/// A file's whole length - all sixty-four bits.
fn file_length(file: Handle) -> Option<u64> {
    let n = unsafe { call(SYS_SIZE, file as u64, 0, 0) };
    if n == REFUSED { None } else { Some(n) }
}

unsafe fn create_mapping(file: Handle, protect: u32, high: u32, low: u32, name: Option<&[u8]>) -> Handle {
    unsafe {
        if !mapping_protect_ok(protect) {
            return fail(ERROR_INVALID_PARAMETER, core::ptr::null_mut());
        }
        if protect & (SEC_IMAGE | SEC_LARGE_PAGES) != 0 {
            return fail(ERROR_NOT_SUPPORTED, core::ptr::null_mut());
        }
        let base_protect = protect & 0xFF;
        let size = (high as u64) << 32 | low as u64;
        let mut z = [0u8; 256];
        let name_at = match name {
            Some(n) => {
                let k = n.len().min(255);
                z[..k].copy_from_slice(&n[..k]);
                z.as_ptr()
            }
            None => {
                let a = anonymous();
                z[..16].copy_from_slice(&a);
                z.as_ptr()
            }
        };
        let paging = file.is_null() || file as isize == -1;
        if paging {
            if size == 0 {
                return fail(ERROR_INVALID_PARAMETER, core::ptr::null_mut());
            }
            return match share(name_at, size, 1, base_protect, false) {
                Some((h, _)) => (MAPPING_MARK | h) as Handle,
                None => core::ptr::null_mut(),
            };
        }

        // A file: its length, unless a length was given.
        let Some(length) = file_length(file) else {
            return fail(ERROR_INVALID_HANDLE, core::ptr::null_mut());
        };
        let size = if size == 0 { length } else { size };
        if size == 0 {
            return fail(ERROR_FILE_INVALID, core::ptr::null_mut());
        }
        let writable = matches!(base_protect, PAGE_READWRITE | PAGE_EXECUTE_READWRITE);
        if size > length && !writable {
            return fail(ERROR_ACCESS_DENIED, core::ptr::null_mut());
        }
        // A mapping that can write needs a handle that can: Windows
        // refuses PAGE_READWRITE on a file opened only for reading.
        if writable && !crate::files::file_access(file).is_some_and(|(access, _)| access & 2 != 0) {
            return fail(ERROR_ACCESS_DENIED, core::ptr::null_mut());
        }
        // The mapping's own open of the file, which no close of the
        // program's handle ends and no read here moves.
        let own = call(crate::files::SYS_FCTL, file as u64, 1, 0);
        if crate::files::refusal(own).is_some() {
            return fail(ERROR_INVALID_HANDLE, core::ptr::null_mut());
        }
        // Larger than the file: the file is made that large, zeroes on
        // the end, as Windows does for a mapping that can write.
        if size > length && crate::files::refusal(call(crate::files::SYS_SET_LEN, own, size, 0)).is_some() {
            call(SYS_CLOSE, own, 0, 0);
            return fail(ERROR_DISK_FULL, core::ptr::null_mut());
        }
        let Some((h, real)) = share(name_at, size, 1, base_protect, true) else {
            call(SYS_CLOSE, own, 0, 0);
            return core::ptr::null_mut();
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Somebody made it already, from this file or another: it is
            // theirs as it is, as on Windows.
            call(SYS_CLOSE, own, 0, 0);
            return (MAPPING_MARK | h) as Handle;
        }
        // Filled now, through a view of its own that goes when it is done.
        let args = ViewArgs { at: 0, size: real, protect: PAGE_READWRITE, pad: 0, section: h as u64, offset: 0 };
        let filled = match vm(OP_VIEW, &args as *const ViewArgs as u64, 0, 0, 0) {
            Ok(base) => {
                let ok = read_into(own, 0, base as *mut u8, length.min(size));
                let _ = vm(OP_UNVIEW, base, 0, 0, 0);
                ok
            }
            Err(_) => false,
        };
        if !filled {
            call(SYS_CLOSE, own, 0, 0);
            close_mapping((MAPPING_MARK | h) as Handle);
            return fail(ERROR_ACCESS_DENIED, core::ptr::null_mut());
        }
        if writable && h < MAX_MAPPINGS {
            with_mappings(|t| {
                t[h].handle = own;
                t[h].size = size;
            });
        } else {
            call(SYS_CLOSE, own, 0, 0);
        }
        set_error(ERROR_SUCCESS);
        (MAPPING_MARK | h) as Handle
    }
}

/// A wide name as the kernel's narrow one. Region names are matched as
/// bytes; a character past ASCII keeps its low byte, which is enough for
/// two processes asking for the same string to find each other.
fn narrow_name(name: *const u16, into: &mut [u8; 256]) -> Option<usize> {
    if name.is_null() {
        return None;
    }
    let mut n = 0;
    while n < into.len() - 1 {
        let c = unsafe { *name.add(n) };
        if c == 0 {
            break;
        }
        into[n] = c as u8;
        n += 1;
    }
    Some(n)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateFileMappingW(
    file: Handle, _security: *mut c_void, protect: u32, high: u32, low: u32, name: *const u16,
) -> Handle {
    let mut buf = [0u8; 256];
    let n = narrow_name(name, &mut buf);
    unsafe { create_mapping(file, protect, high, low, n.map(|n| &buf[..n])) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateFileMappingA(
    file: Handle, _security: *mut c_void, protect: u32, high: u32, low: u32, name: *const u8,
) -> Handle {
    unsafe {
        let n = if name.is_null() { None } else { Some(core::slice::from_raw_parts(name, name_len(name))) };
        create_mapping(file, protect, high, low, n)
    }
}

unsafe fn open_mapping(name: *const u8) -> Handle {
    // What it was made with is not known here; the views it allows are
    // the ones any mapping allows.
    match unsafe { share(name, 0, 0, PAGE_EXECUTE_READWRITE, false) } {
        Some((h, _)) => (MAPPING_MARK | h) as Handle,
        None => core::ptr::null_mut(),
    }
}

/// Opens one that exists, and never makes one.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OpenFileMappingA(_access: u32, _inherit: i32, name: *const u8) -> Handle {
    unsafe { open_mapping(name) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OpenFileMappingW(_access: u32, _inherit: i32, name: *const u16) -> Handle {
    let mut buf = [0u8; 256];
    match narrow_name(name, &mut buf) {
        Some(_) => unsafe { open_mapping(buf.as_ptr()) },
        None => fail(ERROR_INVALID_PARAMETER, core::ptr::null_mut()),
    }
}

/// `CloseHandle` on a mapping. Views stay: a view holds what it shows. A
/// handle closed already is refused by the kernel, not closed twice.
pub fn close_mapping(handle: Handle) -> Option<i32> {
    let h = handle as usize;
    if h & 0xFF00_0000 != MAPPING_MARK {
        return None;
    }
    let index = h & 0x00FF_FFFF;
    if unsafe { call(SYS_UNSHARE, index as u64, 0, 0) } == REFUSED {
        return Some(fail(ERROR_INVALID_HANDLE, 0));
    }
    if index < MAX_MAPPINGS {
        let own = with_mappings(|t| core::mem::replace(&mut t[index], NO_MAPPING)).handle;
        if own != 0 {
            unsafe { call(SYS_CLOSE, own, 0, 0) };
        }
    }
    Some(1)
}

const SYS_CLONE: u64 = 34;

/// Whether a mapping's handle is open in this process - made here, or
/// inherited from the parent, which only the kernel's table knows.
pub fn mapping_open(handle: Handle) -> bool {
    let h = handle as usize;
    h & 0xFF00_0000 == MAPPING_MARK && unsafe { call(SYS_CLONE, (h & 0x00FF_FFFF) as u64, 2, 0) } == 0
}

/// `DuplicateHandle` for a mapping: a second handle in the kernel's table
/// on the same region, with what this library knows of the first - and
/// a writable file mapping's way back to its file of its own, so closing
/// either handle leaves the other able to write back.
pub fn duplicate_mapping(handle: Handle) -> Result<Handle, u32> {
    let index = (handle as usize) & 0x00FF_FFFF;
    let made = unsafe { call(SYS_CLONE, index as u64, 1, 0) };
    if made == REFUSED {
        return Err(ERROR_INVALID_HANDLE);
    }
    let made = made as usize;
    if made == 0 || made >= MAX_MAPPINGS {
        unsafe { call(SYS_UNSHARE, made as u64, 0, 0) };
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let mut m = if index < MAX_MAPPINGS { with_mappings(|t| t[index]) } else { NO_MAPPING };
    if m.handle != 0 {
        let own = unsafe { call(crate::files::SYS_FCTL, m.handle, 3, 0) };
        if crate::files::refusal(own).is_some() {
            unsafe { call(SYS_UNSHARE, made as u64, 0, 0) };
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        m.handle = own;
    }
    with_mappings(|t| t[made] = m);
    Ok((MAPPING_MARK | made) as Handle)
}

const FILE_MAP_COPY: u32 = 0x01;
const FILE_MAP_WRITE: u32 = 0x02;
const FILE_MAP_READ: u32 = 0x04;
const FILE_MAP_EXECUTE: u32 = 0x20;

/// What a view's pages are, from what was asked for and what the mapping
/// allows. None where the mapping does not allow it.
fn view_protect(access: u32, mapping: u32) -> Option<u32> {
    let writable = matches!(mapping, PAGE_READWRITE | PAGE_EXECUTE_READWRITE);
    let executable = matches!(mapping, PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY);
    let exec = access & FILE_MAP_EXECUTE != 0;
    if exec && !executable {
        return None;
    }
    // FILE_MAP_COPY is the value 1 alone (with execute, at most): it is
    // also SECTION_QUERY, so FILE_MAP_ALL_ACCESS has that bit set too and
    // means read-write, not copy.
    let p = if access & !FILE_MAP_EXECUTE == FILE_MAP_COPY {
        if exec { PAGE_EXECUTE_WRITECOPY } else { PAGE_WRITECOPY }
    } else if access & FILE_MAP_WRITE != 0 {
        if !writable {
            return None;
        }
        if exec { PAGE_EXECUTE_READWRITE } else { PAGE_READWRITE }
    } else if access & FILE_MAP_READ != 0 || exec {
        if exec { PAGE_EXECUTE_READ } else { PAGE_READONLY }
    } else {
        return None;
    };
    Some(p)
}

#[repr(C)]
struct ViewArgs {
    at: u64,
    size: u64,
    protect: u32,
    pad: u32,
    section: u64,
    offset: u64,
}

/// The file's bytes from `offset`, into memory, as far as the file goes,
/// through a handle of the mapping's own: positional reads, so nobody's
/// position moves.
unsafe fn read_into(handle: u64, offset: u64, at: *mut u8, bytes: u64) -> bool {
    let mut done = 0u64;
    while done < bytes {
        let want = (bytes - done).min(4 << 20);
        let got = unsafe { call_four(crate::files::SYS_READ_AT, handle, offset + done, at as u64 + done, want) };
        if crate::files::refusal(got).is_some() {
            return false;
        }
        if got == 0 {
            break;
        }
        done += got;
    }
    true
}

// ---- views that write back ---------------------------------------------

/// A writable view of a file's mapping: where it is, which part of the
/// file it shows, and a handle of its own to write back through - its
/// own, so closing the mapping first, which Windows allows, leaves the
/// view able to write.
#[derive(Clone, Copy)]
struct View {
    base: u64,
    size: u64,
    handle: u64,
    offset: u64,
    /// How far the file goes, as far as the mapping is concerned.
    limit: u64,
}

const MAX_VIEWS: usize = 256;
const NO_VIEW: View = View { base: 0, size: 0, handle: 0, offset: 0, limit: 0 };
static mut VIEWS: [View; MAX_VIEWS] = [NO_VIEW; MAX_VIEWS];
static VIEWS_LOCK: AtomicU32 = AtomicU32::new(0);

fn with_views<T>(f: impl FnOnce(&mut [View; MAX_VIEWS]) -> T) -> T {
    crate::sync::mutex_lock(&VIEWS_LOCK, None);
    let r = f(unsafe { &mut *(&raw mut VIEWS) });
    crate::sync::mutex_unlock(&VIEWS_LOCK);
    r
}

/// Writes bytes `from..from + len` of a view back to its file, a 64 KiB
/// piece at a time, and only the pieces that differ from what the file
/// holds: a view of a large file flushed after one change writes one
/// piece. False if a write was refused.
fn write_back(v: &View, from: u64, len: u64) -> bool {
    const PIECE: u64 = 64 * 1024;
    let end = (from + len).min(v.size).min(v.limit.saturating_sub(v.offset));
    if from >= end {
        return true;
    }
    let scratch = heap_alloc(PIECE as usize);
    if scratch.is_null() {
        return false;
    }
    let mut ok = true;
    let mut at = from;
    while at < end {
        let n = (end - at).min(PIECE);
        let mem = (v.base + at) as *const u8;
        let got = unsafe { call_four(crate::files::SYS_READ_AT, v.handle, v.offset + at, scratch as u64, n) };
        let same = crate::files::refusal(got).is_none() && got == n
            && unsafe { core::slice::from_raw_parts(mem, n as usize) == core::slice::from_raw_parts(scratch, n as usize) };
        if !same {
            let put = unsafe { call_four(crate::files::SYS_WRITE_AT, v.handle, v.offset + at, mem as u64, n) };
            if crate::files::refusal(put).is_some() {
                ok = false;
                break;
            }
        }
        at += n;
    }
    heap_free(scratch);
    ok
}

/// Every view still mapped, written back: the process is ending, and on
/// Windows what a program wrote into a view of a file reaches the file
/// whether or not it unmapped first.
pub fn write_back_all() {
    let views = with_views(|t| *t);
    for v in views.iter().filter(|v| v.base != 0) {
        write_back(v, 0, v.size);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MapViewOfFileEx(
    mapping: Handle, access: u32, high: u32, low: u32, bytes: usize, at: *mut c_void,
) -> *mut c_void {
    unsafe {
        let h = mapping as usize;
        let offset = (high as u64) << 32 | low as u64;
        if offset % 0x1_0000 != 0 {
            return fail(ERROR_MAPPED_ALIGNMENT, core::ptr::null_mut());
        }
        if h & 0xFF00_0000 != MAPPING_MARK {
            return fail(ERROR_INVALID_HANDLE, core::ptr::null_mut());
        }
        let index = h & 0x00FF_FFFF;
        let Some(mut m) = (index < MAX_MAPPINGS).then(|| with_mappings(|t| t[index])) else {
            return fail(ERROR_INVALID_HANDLE, core::ptr::null_mut());
        };
        if m.protect == 0 {
            // Not made in this process: inherited from the parent, whose
            // handle means the same region here. What it was made with is
            // the parent's to know; the kernel refuses a handle that names
            // nothing.
            m = Mapping { protect: PAGE_EXECUTE_READWRITE, ..NO_MAPPING };
        }
        let Some(protect) = view_protect(access, m.protect) else {
            return fail(ERROR_ACCESS_DENIED, core::ptr::null_mut());
        };
        let writes_file = m.file && matches!(protect, PAGE_READWRITE | PAGE_EXECUTE_READWRITE);
        if writes_file && m.handle == 0 {
            // A file's mapping with nothing to write back through: its
            // changes could never reach the file.
            return fail(ERROR_NOT_SUPPORTED, core::ptr::null_mut());
        }
        // Zero is the rest of the region from the offset, which the
        // kernel works out from the region itself.
        let args = ViewArgs { at: at as u64, size: bytes as u64, protect, pad: 0, section: index as u64, offset };
        let base = match vm(OP_VIEW, &args as *const ViewArgs as u64, 0, 0, 0) {
            Ok(a) => a,
            Err(e) => return fail(e, core::ptr::null_mut()),
        };
        if writes_file {
            let size = if bytes == 0 { m.size.saturating_sub(offset) } else { bytes as u64 };
            let own = call(crate::files::SYS_FCTL, m.handle, 3, 0);
            let placed = crate::files::refusal(own).is_none() && with_views(|t| {
                match t.iter_mut().find(|v| v.base == 0) {
                    Some(v) => {
                        *v = View { base, size, handle: own, offset, limit: m.size };
                        true
                    }
                    None => false,
                }
            });
            if !placed {
                if crate::files::refusal(own).is_none() {
                    call(SYS_CLOSE, own, 0, 0);
                }
                let _ = vm(OP_UNVIEW, base, 0, 0, 0);
                return fail(ERROR_NOT_ENOUGH_MEMORY, core::ptr::null_mut());
            }
        }
        base as *mut c_void
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MapViewOfFile(
    mapping: Handle, access: u32, high: u32, low: u32, bytes: usize,
) -> *mut c_void {
    unsafe { MapViewOfFileEx(mapping, access, high, low, bytes, core::ptr::null_mut()) }
}

/// A writable view of a file is written back before it goes.
#[unsafe(no_mangle)]
pub extern "win64" fn UnmapViewOfFile(at: *mut c_void) -> i32 {
    let view = with_views(|t| t.iter_mut().find(|v| v.base != 0 && v.base == at as u64)
        .map(|v| core::mem::replace(v, NO_VIEW)));
    if let Some(v) = view {
        write_back(&v, 0, v.size);
        unsafe { call(SYS_CLOSE, v.handle, 0, 0) };
    }
    match vm(OP_UNVIEW, at as u64, 0, 0, 0) {
        Ok(_) => 1,
        Err(e) => fail(e, 0),
    }
}

/// What a writable view of a file holds from `at`, `bytes` long (zero:
/// to the end of the view), written to the file. A view of the paging
/// file's mapping, or a read-only one, has nothing to write. An address
/// in no view is an error.
#[unsafe(no_mangle)]
pub extern "win64" fn FlushViewOfFile(at: *const c_void, bytes: usize) -> i32 {
    let a = at as u64;
    let view = with_views(|t| t.iter().find(|v| v.base != 0 && a >= v.base && a < v.base + v.size).copied());
    if let Some(v) = view {
        let from = a - v.base;
        let len = if bytes == 0 { v.size - from } else { bytes as u64 };
        return if write_back(&v, from, len) { 1 } else { fail(ERROR_ACCESS_DENIED, 0) };
    }
    let mut info = [0u64; 6];
    match vm(OP_QUERY, at as u64, info.as_mut_ptr() as u64, 0, 0) {
        Ok(_) if (info[5] & 0xFFFF_FFFF) as u32 == 0x4_0000 => 1,
        _ => fail(ERROR_INVALID_ADDRESS, 0),
    }
}

// ---- what the machine says -------------------------------------------------

#[repr(C)]
pub struct SystemInfo {
    pub architecture: u16,
    pub reserved: u16,
    pub page_size: u32,
    pub min_address: *mut c_void,
    pub max_address: *mut c_void,
    pub active_mask: usize,
    pub processors: u32,
    pub processor_type: u32,
    pub allocation_granularity: u32,
    pub level: u16,
    pub revision: u16,
}

/// The address range a program can be given, the page and granularity
/// sizes, and the processors its threads run on - one, today, because a
/// process's threads stay on the core it was placed on. Saying more
/// would have a program start worker threads that only queue.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetSystemInfo(into: *mut SystemInfo) {
    unsafe {
        if into.is_null() {
            return;
        }
        let s = Stats::get();
        let n = s.processors();
        (*into).architecture = 9; // PROCESSOR_ARCHITECTURE_AMD64
        (*into).reserved = 0;
        (*into).page_size = s.page() as u32;
        (*into).min_address = s.lowest() as *mut c_void;
        (*into).max_address = s.highest() as *mut c_void;
        (*into).active_mask = if n >= 64 { usize::MAX } else { (1usize << n) - 1 };
        (*into).processors = n as u32;
        (*into).processor_type = 8664; // PROCESSOR_AMD_X86_64
        (*into).allocation_granularity = s.granule() as u32;
        (*into).level = 6;
        (*into).revision = 0;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetNativeSystemInfo(into: *mut SystemInfo) {
    unsafe { GetSystemInfo(into) }
}

fn load(s: &Stats) -> u32 {
    let total = s.total_phys().max(1);
    ((total - s.avail_phys().min(total)) * 100 / total) as u32
}

/// MEMORYSTATUS. There is no paging file, so the "page file" figures are
/// the commit limit - the memory there is - and what is left of it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GlobalMemoryStatus(status: *mut u8) {
    unsafe {
        if status.is_null() {
            return;
        }
        let s = Stats::get();
        (status as *mut u32).write_unaligned(56);
        (status.add(4) as *mut u32).write_unaligned(load(&s));
        for (n, v) in [s.total_phys(), s.avail_phys(), s.commit_limit(), s.commit_avail(),
                       s.va_total(), s.va_free()].iter().enumerate() {
            (status.add(8 + 8 * n) as *mut u64).write_unaligned(*v);
        }
    }
}

/// MEMORYSTATUSEX, the one with a length the caller sets first.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GlobalMemoryStatusEx(status: *mut u8) -> i32 {
    unsafe {
        if status.is_null() || (status as *const u32).read_unaligned() != 64 {
            return fail(ERROR_INVALID_PARAMETER, 0);
        }
        let s = Stats::get();
        (status.add(4) as *mut u32).write_unaligned(load(&s));
        for (n, v) in [s.total_phys(), s.avail_phys(), s.commit_limit(), s.commit_avail(),
                       s.va_total(), s.va_free(), 0].iter().enumerate() {
            (status.add(8 + 8 * n) as *mut u64).write_unaligned(*v);
        }
        1
    }
}

/// In kilobytes, as Windows reports it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetPhysicallyInstalledSystemMemory(kilobytes: *mut u64) -> i32 {
    unsafe {
        if kilobytes.is_null() {
            return fail(ERROR_INVALID_PARAMETER, 0);
        }
        *kilobytes = Stats::get().total_phys() / 1024;
        1
    }
}

/// PROCESS_MEMORY_COUNTERS(_EX). The working set is the pages of
/// committed memory that have frames; the commit is all of it.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn K32GetProcessMemoryInfo(_process: Handle, into: *mut u8, size: u32) -> i32 {
    unsafe {
        if into.is_null() || size < 72 {
            return fail(ERROR_INSUFFICIENT_BUFFER, 0);
        }
        let s = Stats::get();
        let working = s.committed().saturating_sub(s.untouched());
        core::ptr::write_bytes(into, 0, size.min(80) as usize);
        (into as *mut u32).write_unaligned(size.min(80));
        for (off, v) in [(8, working), (16, working), (56, s.committed()), (64, s.committed())] {
            (into.add(off) as *mut u64).write_unaligned(v);
        }
        if size >= 80 {
            (into.add(72) as *mut u64).write_unaligned(s.committed());
        }
        1
    }
}

const _: () = {
    let _ = PAGE_EXECUTE;
};

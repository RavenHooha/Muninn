//! Memory, as a Windows program asks for it: pages (`VirtualAlloc` and
//! its family), the heap (`HeapAlloc` and its family, over `heap.rs`),
//! file mappings, and what the machine says about its memory.
//!
//! The pages are the kernel's (`kernel/src/vm.rs`), reached through one
//! system call with an operation number. Everything here is turning
//! Windows' arguments into that call and its answer back into Windows'
//! conventions - which error, which structure, which field.

use super::*;
use tasks::is_this_process;
use section::Opened;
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
pub const PAGE_READWRITE: u32 = 0x04;
const PAGE_WRITECOPY: u32 = 0x08;
const PAGE_EXECUTE: u32 = 0x10;
pub const PAGE_EXECUTE_READ: u32 = 0x20;
pub const PAGE_EXECUTE_READWRITE: u32 = 0x40;
pub const PAGE_EXECUTE_WRITECOPY: u32 = 0x80;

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
        crate::sync::mutex_lock(word, u64::MAX);
    }

    pub fn unlock(word: &AtomicU32) {
        crate::sync::mutex_unlock(word);
    }

    pub fn thread_id() -> u32 {
        crate::GetCurrentThreadId()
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

// The same for a process by its handle, which may be another one.

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn VirtualAllocEx(
    process: Handle, at: *mut c_void, bytes: usize, kind: u32, protect: u32,
) -> *mut c_void {
    if is_this_process(process) {
        return unsafe { VirtualAlloc(at, bytes, kind, protect) };
    }
    match tasks::vm(process, OP_ALLOC, at as u64, bytes as u64, kind as u64, protect as u64) {
        Ok(a) => a as *mut c_void,
        Err(e) => fail(e, core::ptr::null_mut()),
    }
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
    if is_this_process(process) {
        return VirtualFree(at, bytes, kind);
    }
    match tasks::vm(process, OP_FREE, at as u64, bytes as u64, kind as u64, 0) {
        Ok(_) => 1,
        Err(e) => fail(e, 0),
    }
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
    if is_this_process(process) {
        return unsafe { VirtualProtect(at, bytes, protect, old) };
    }
    match tasks::vm(process, OP_PROTECT, at as u64, bytes as u64, protect as u64, 0) {
        Ok(was) => {
            if !old.is_null() {
                unsafe { old.write_unaligned(was as u32) };
            }
            1
        }
        Err(e) => fail(e, 0),
    }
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
    if is_this_process(process) {
        return unsafe { VirtualQuery(at, into, size) };
    }
    if size < 48 {
        return fail(ERROR_BAD_LENGTH, 0);
    }
    match tasks::vm(process, OP_QUERY, at as u64, into as u64, 0, 0) {
        Ok(_) => 48,
        Err(e) => fail(e, 0),
    }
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
    /// Filled from a file.
    file: bool,
    /// For a file's mapping that can be written: the kernel handle it
    /// writes back through (zero if none), and how much of the file it
    /// covers.
    handle: u64,
    size: u64,
}

const NO_MAPPING: Mapping = Mapping { file: false, handle: 0, size: 0 };

/// By the kernel's number (this process's own; small, and reused).
const MAX_MAPPINGS: usize = 1024;

static mut MAPPINGS: [Mapping; MAX_MAPPINGS] = [NO_MAPPING; MAX_MAPPINGS];
static MAPPINGS_LOCK: AtomicU32 = AtomicU32::new(0);

fn with_mappings<T>(f: impl FnOnce(&mut [Mapping; MAX_MAPPINGS]) -> T) -> T {
    crate::sync::mutex_lock(&MAPPINGS_LOCK, u64::MAX);
    let r = f(unsafe { &mut *(&raw mut MAPPINGS) });
    crate::sync::mutex_unlock(&MAPPINGS_LOCK);
    r
}

const ERROR_ALREADY_EXISTS: u32 = 183;

/// Notes one that was made or opened, and sets the thread's error as the
/// calls that do so leave it.
fn record(made: Result<Opened, u32>, file: bool) -> Option<Opened> {
    let opened = match made {
        Ok(o) => o,
        Err(e) => return fail(e, None),
    };
    if opened.handle >= MAX_MAPPINGS {
        crate::handles::close_kernels((MAPPING_MARK | opened.handle) as Handle);
        return fail(ERROR_NOT_ENOUGH_MEMORY, None);
    }
    with_mappings(|t| t[opened.handle] = Mapping { file, handle: 0, size: opened.size });
    set_error(if opened.existed { ERROR_ALREADY_EXISTS } else { ERROR_SUCCESS });
    Some(opened)
}

/// A mapping's name, as the UTF-8 the kernel compares. `Local\` is where
/// a name is anyway; the case of the rest matters, as on Windows.
struct Name {
    text: [u8; Name::ROOM],
    /// None when it was longer than Windows takes.
    len: Option<usize>,
}

impl Name {
    /// MAX_PATH units, of three bytes at the most.
    const ROOM: usize = 260 * 3;

    fn wide(name: *const u16) -> Name {
        let mut made = Name { text: [0; Name::ROOM], len: Some(0) };
        let n = wcslen(name);
        if n >= 260 {
            made.len = None;
        } else if n != 0 {
            let wrote = WideCharToMultiByte(codepage::UTF8, 0, name, n as i32, made.text.as_mut_ptr(),
                                            Name::ROOM as i32, core::ptr::null(), core::ptr::null_mut());
            made.len = Some(wrote as usize);
        }
        made
    }

    unsafe fn ansi(name: *const u8) -> Name {
        let mut wide = [0u16; 261];
        if !name.is_null() {
            for (i, to) in wide[..260].iter_mut().enumerate() {
                match unsafe { name.add(i).read() } {
                    0 => break,
                    b => *to = codepage::wide_from_ansi(b),
                }
            }
        }
        Name::wide(wide.as_ptr())
    }

    fn get(&self) -> Option<&[u8]> {
        let text = &self.text[..self.len?];
        Some(text.strip_prefix(b"Local\\").unwrap_or(text))
    }
}

const SEC_FILE: u32 = 0x80_0000;
const SEC_IMAGE: u32 = 0x100_0000;
const SEC_RESERVE: u32 = 0x400_0000;
const SEC_COMMIT: u32 = 0x800_0000;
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

unsafe fn create_mapping(
    file: Handle, security: *mut c_void, protect: u32, high: u32, low: u32, name: Name,
) -> Handle {
    unsafe {
        let Some(name) = name.get() else { return fail(ERROR_INVALID_NAME, core::ptr::null_mut()) };
        let grant = section::granted(security);
        let given = |index: usize| {
            let h = (MAPPING_MARK | index) as Handle;
            crate::handles::apply_security(h, security);
            h
        };
        if !mapping_protect_ok(protect) {
            return fail(ERROR_INVALID_PARAMETER, core::ptr::null_mut());
        }
        if protect & (SEC_IMAGE | SEC_LARGE_PAGES) != 0 {
            return fail(ERROR_NOT_SUPPORTED, core::ptr::null_mut());
        }
        let base_protect = protect & 0xFF;
        let size = (high as u64) << 32 | low as u64;
        let paging = file.is_null() || file as isize == -1;
        if paging {
            if size == 0 {
                return fail(ERROR_INVALID_PARAMETER, core::ptr::null_mut());
            }
            let kind = if protect & SEC_RESERVE != 0 { SEC_RESERVE } else { SEC_COMMIT };
            let made = section::create(name, size.next_multiple_of(0x1000), base_protect | kind, grant);
            return record(made, false).map_or(core::ptr::null_mut(), |o| given(o.handle));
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
        // Made so that it can be filled, and then what was asked for.
        let runs = matches!(base_protect, PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY);
        let filling = if runs { PAGE_EXECUTE_READWRITE } else { PAGE_READWRITE } | SEC_FILE;
        let Some(Opened { handle: h, size: real, existed }) =
            record(section::create(name, size, filling, grant), true) else {
            call(SYS_CLOSE, own, 0, 0);
            return core::ptr::null_mut();
        };
        if existed {
            // Somebody made it already, from this file or another: it is
            // theirs as it is, as on Windows.
            call(SYS_CLOSE, own, 0, 0);
            return given(h);
        }
        // Filled now, through a view of its own that goes when it is done.
        let args = ViewArgs { at: 0, size: real, protect: PAGE_READWRITE, pad: 0, section: h as u64, offset: 0 };
        let filled = match vm(OP_VIEW, &args as *const ViewArgs as u64, 0, 0, 0) {
            Ok(base) => {
                let ok = read_into(own, 0, base as *mut u8, length.min(size));
                let _ = vm(OP_UNVIEW, base, 0, 0, 0);
                ok && section::settle(h, base_protect | SEC_FILE).is_ok()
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
        given(h)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateFileMappingW(
    file: Handle, security: *mut c_void, protect: u32, high: u32, low: u32, name: *const u16,
) -> Handle {
    unsafe { create_mapping(file, security, protect, high, low, Name::wide(name)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateFileMappingA(
    file: Handle, security: *mut c_void, protect: u32, high: u32, low: u32, name: *const u8,
) -> Handle {
    unsafe { create_mapping(file, security, protect, high, low, Name::ansi(name)) }
}

fn open_mapping(access: u32, inherit: i32, name: Name) -> Handle {
    let name = match name.get() {
        Some(n) if !n.is_empty() => n,
        Some(_) => return fail(ERROR_INVALID_PARAMETER, core::ptr::null_mut()),
        None => return fail(ERROR_INVALID_NAME, core::ptr::null_mut()),
    };
    match record(section::open(name, section::specific(access)), false) {
        Some(o) => {
            let h = (MAPPING_MARK | o.handle) as Handle;
            if inherit != 0 {
                crate::handles::set_flags(h, crate::handles::HANDLE_FLAG_INHERIT);
            }
            set_error(ERROR_SUCCESS);
            h
        }
        None => core::ptr::null_mut(),
    }
}

/// Opens one that exists, and never makes one.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OpenFileMappingA(access: u32, inherit: i32, name: *const u8) -> Handle {
    open_mapping(access, inherit, unsafe { Name::ansi(name) })
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> Handle {
    open_mapping(access, inherit, Name::wide(name))
}

/// `CloseHandle` on a mapping. Views stay: a view holds what it shows. A
/// handle closed already is refused by the kernel, not closed twice.
pub fn close_mapping(handle: Handle) -> Option<i32> {
    let h = handle as usize;
    if h & 0xFF00_0000 != MAPPING_MARK {
        return None;
    }
    let index = h & 0x00FF_FFFF;
    if !crate::handles::close_kernels(handle) {
        return Some(0);
    }
    if index < MAX_MAPPINGS {
        let own = with_mappings(|t| core::mem::replace(&mut t[index], NO_MAPPING)).handle;
        if own != 0 {
            unsafe { call(SYS_CLOSE, own, 0, 0) };
        }
    }
    Some(1)
}

/// A second handle on a mapping has been made: it is given what this
/// library knows of the first - and a writable file mapping's way back to
/// its file of its own, so closing either handle leaves the other able to
/// write back.
pub fn duplicated(from: Handle, made: Handle) -> Result<(), u32> {
    let (index, made) = ((from as usize) & 0x00FF_FFFF, (made as usize) & 0x00FF_FFFF);
    if made >= MAX_MAPPINGS {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let mut m = if index < MAX_MAPPINGS { with_mappings(|t| t[index]) } else { NO_MAPPING };
    if m.handle != 0 {
        m.handle = crate::handles::second(m.handle).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    }
    with_mappings(|t| t[made] = m);
    Ok(())
}

const FILE_MAP_COPY: u32 = 0x01;
const FILE_MAP_WRITE: u32 = 0x02;
const FILE_MAP_READ: u32 = 0x04;
const FILE_MAP_EXECUTE: u32 = 0x20;

/// What a view's pages are to be, from what was asked for. Whether they
/// may be is for the kernel, which knows what the handle allows.
fn view_protect(access: u32) -> Option<u32> {
    let exec = access & FILE_MAP_EXECUTE != 0;
    // FILE_MAP_COPY is the value 1 alone (with execute, at most): it is
    // also SECTION_QUERY, so FILE_MAP_ALL_ACCESS has that bit set too and
    // means read-write, not copy.
    let p = if access & !FILE_MAP_EXECUTE == FILE_MAP_COPY {
        if exec { PAGE_EXECUTE_WRITECOPY } else { PAGE_WRITECOPY }
    } else if access & FILE_MAP_WRITE != 0 {
        if exec { PAGE_EXECUTE_READWRITE } else { PAGE_READWRITE }
    } else if access & FILE_MAP_READ != 0 {
        if exec { PAGE_EXECUTE_READ } else { PAGE_READONLY }
    } else if exec {
        // To run and nothing more is to read, on any mapping.
        PAGE_READONLY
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
    crate::sync::mutex_lock(&VIEWS_LOCK, u64::MAX);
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

/// Maps a view of the kernel's mapping `index`: where it went, or a Win32
/// error. What a view may be is the kernel's to say.
unsafe fn map_view(index: usize, protect: u32, offset: u64, bytes: u64, at: u64) -> Result<u64, u32> {
    // One inherited from the parent has nothing noted here, and is the
    // same region.
    let m = if index < MAX_MAPPINGS { with_mappings(|t| t[index]) } else { NO_MAPPING };
    let writes_file = m.file && matches!(protect, PAGE_READWRITE | PAGE_EXECUTE_READWRITE);
    // A file's mapping with nothing to write back through: its changes
    // could never reach the file. One that may not be written at all
    // is left for the kernel to refuse, which it does with the reason.
    if writes_file && m.handle == 0 && section::writable(index) {
        return Err(ERROR_NOT_SUPPORTED);
    }
    // Zero is the rest of the region from the offset, which the
    // kernel works out from the region itself.
    let args = ViewArgs { at, size: bytes, protect, pad: 0, section: index as u64, offset };
    let base = vm(OP_VIEW, &args as *const ViewArgs as u64, 0, 0, 0)?;
    if writes_file {
        let size = if bytes == 0 { m.size.saturating_sub(offset) } else { bytes };
        let own = crate::handles::second(m.handle);
        let placed = own.is_some_and(|own| with_views(|t| {
            match t.iter_mut().find(|v| v.base == 0) {
                Some(v) => {
                    *v = View { base, size, handle: own, offset, limit: m.size };
                    true
                }
                None => false,
            }
        }));
        if !placed {
            if let Some(own) = own {
                unsafe { call(SYS_CLOSE, own, 0, 0) };
            }
            let _ = vm(OP_UNVIEW, base, 0, 0, 0);
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
    }
    Ok(base)
}

/// Unmaps the view that holds `at`, wherever in it that is. A writable
/// view of a file is written back before it goes.
fn unmap_view(at: u64) -> Result<(), u32> {
    let view = with_views(|t| t.iter_mut().find(|v| v.base != 0 && (v.base..v.base + v.size).contains(&at))
        .map(|v| core::mem::replace(v, NO_VIEW)));
    if let Some(v) = view {
        write_back(&v, 0, v.size);
        unsafe { call(SYS_CLOSE, v.handle, 0, 0) };
    }
    vm(OP_UNVIEW, at, 0, 0, 0).map(|_| ())
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MapViewOfFileEx(
    mapping: Handle, access: u32, high: u32, low: u32, bytes: usize, at: *mut c_void,
) -> *mut c_void {
    let offset = (high as u64) << 32 | low as u64;
    if offset % 0x1_0000 != 0 {
        return fail(ERROR_MAPPED_ALIGNMENT, core::ptr::null_mut());
    }
    let Some(index) = section::index_of(mapping) else {
        return fail(ERROR_INVALID_HANDLE, core::ptr::null_mut());
    };
    let Some(protect) = view_protect(access) else {
        return fail(ERROR_ACCESS_DENIED, core::ptr::null_mut());
    };
    match unsafe { map_view(index, protect, offset, bytes as u64, at as u64) } {
        Ok(base) => base as *mut c_void,
        Err(e) => fail(e, core::ptr::null_mut()),
    }
}

/// The call under `MapViewOfFile`, by the page protection itself and with
/// a status for an answer. What came of it goes back through the pointers:
/// where, from where in the section, and how much, in whole pages.
///
/// Chromium looks this one up in ntdll to put its own in front of it, and
/// stops the program if it is not there at all. It does that only to a
/// function whose first bytes are Windows' own way into its kernel, which
/// these are not; it sees that, leaves it be, and goes on.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn NtMapViewOfSection(
    handle: Handle, process: Handle, base: *mut *mut c_void, _zero_bits: usize, _commit: usize,
    offset: *mut i64, size: *mut usize, inherit: u32, _kind: u32, protect: u32,
) -> i32 {
    const STATUS_NOT_SUPPORTED: u32 = 0xC000_00BB;
    let status = |s: u32| s as i32;
    unsafe {
        if base.is_null() || size.is_null() {
            return status(0xC000_0005);
        }
        // ViewShare or ViewUnmap.
        if !matches!(inherit, 1 | 2) {
            return status(0xC000_000D);
        }
        if !matches!(protect & 0xFF, 1 | PAGE_READONLY | PAGE_READWRITE | PAGE_WRITECOPY | 0x10 | PAGE_EXECUTE_READ
                     | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY) {
            return status(0xC000_0045);
        }
        let from = if offset.is_null() { 0 } else { offset.read_unaligned() } as u64;
        if from % 0x1_0000 != 0 {
            return status(0xC000_0220);
        }
        if !tasks::is_this_process(process) {
            return status(if handles::kind_of(process).is_some() { STATUS_NOT_SUPPORTED } else { 0xC000_0008 });
        }
        let Some(index) = section::index_of(handle) else {
            return status(if handles::kind_of(handle).is_some() { 0xC000_0024 } else { 0xC000_0008 });
        };
        let Some(is) = section::is(index) else { return status(0xC000_0008) };
        let bytes = size.read_unaligned() as u64;
        let whole = is.size.next_multiple_of(0x1000);
        if from >= whole || bytes > whole - from {
            return status(0xC000_001F);
        }
        match map_view(index, protect, from, bytes, base.read_unaligned() as u64) {
            Ok(at) => {
                base.write_unaligned(at as *mut c_void);
                size.write_unaligned(if bytes == 0 { whole - from } else { bytes.next_multiple_of(0x1000) } as usize);
                0
            }
            Err(ERROR_ACCESS_DENIED) => status(0xC000_0022),
            // STATUS_SECTION_PROTECTION: it was not made for that.
            Err(ERROR_INVALID_PARAMETER) => status(0xC000_004E),
            // STATUS_CONFLICTING_ADDRESSES
            Err(ERROR_INVALID_ADDRESS) => status(0xC000_0018),
            Err(ERROR_NOT_SUPPORTED) => status(STATUS_NOT_SUPPORTED),
            Err(_) => status(0xC000_0017),
        }
    }
}

#[unsafe(no_mangle)]
pub extern "win64" fn NtUnmapViewOfSection(process: Handle, at: *mut c_void) -> i32 {
    if !tasks::is_this_process(process) {
        return if handles::kind_of(process).is_some() { 0xC000_00BBu32 } else { 0xC000_0008 } as i32;
    }
    // STATUS_NOT_MAPPED_VIEW
    unmap_view(at as u64).map_or(0xC000_0019u32 as i32, |_| 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn MapViewOfFile(
    mapping: Handle, access: u32, high: u32, low: u32, bytes: usize,
) -> *mut c_void {
    unsafe { MapViewOfFileEx(mapping, access, high, low, bytes, core::ptr::null_mut()) }
}

#[unsafe(no_mangle)]
pub extern "win64" fn UnmapViewOfFile(at: *mut c_void) -> i32 {
    match unmap_view(at as u64) {
        Ok(()) => 1,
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

//! The address space, the heap and file mappings, through the real
//! Win32 calls, the way a Unity player leans on them.
//!
//! In order:
//!
//! 1. `GetSystemInfo`, `GlobalMemoryStatusEx`: the address range, 4 KiB
//!    pages, 64 KiB granularity, the processor count, the memory there is.
//! 2. Four gigabytes reserved in one call - what Unity's EntityIdStore
//!    does at start - costing no frames; sixteen megabytes committed in
//!    scattered pieces, still costing none until touched; touched, costing
//!    them; decommitted and released, giving them back. Measured from the
//!    kernel's own count of free frames.
//! 3. `VirtualQuery` walked over the reservation, matching the pieces
//!    exactly, and over the whole address space from the lowest address
//!    to the highest; the image and the stack described truthfully.
//! 4. `VirtualProtect` to no-access and to read-only, and a touch of each
//!    caught by a vectored exception handler; a guard page firing once.
//! 5. The heap: a million allocations and frees of mixed sizes on one
//!    thread and then on four, timed; a buffer grown by `HeapReAlloc`
//!    from sixteen bytes to sixty-four megabytes; more held at once than
//!    the old heap's 64 MiB; a private heap walked and destroyed.
//! 6. File mappings: a multi-megabyte file written, mapped read-only, its
//!    mapping handle closed, and the view hashed against what was
//!    written; an offset view; a copy-on-write view; a view of the
//!    pagefile mapped twice and seen through both; DXVK's d3d11.dll
//!    mapped and hashed against reading it, when it is on the disk.
//! 7. Write watching, top-down allocation, and the commit limit.
//!
//! Every check prints what it expected and what it got. The program ends
//! with 0 when every one passed, or 100 plus the number of the first that
//! did not.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::sync::atomic::{AtomicU64, Ordering};

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> Handle;
    fn WriteFile(handle: Handle, buffer: *const u8, to_write: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
    fn ReadFile(handle: Handle, buffer: *mut u8, to_read: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
    fn CreateFileA(name: *const u8, access: u32, share: u32, security: *mut c_void,
                   disposition: u32, flags: u32, template: Handle) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
    fn DeleteFileA(name: *const u8) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn GetLastError() -> u32;
    fn GetModuleHandleA(name: *const u8) -> Handle;
    fn GetSystemInfo(into: *mut SystemInfo);
    fn GetNativeSystemInfo(into: *mut SystemInfo);
    fn GlobalMemoryStatusEx(into: *mut MemoryStatusEx) -> i32;
    fn VirtualAlloc(at: *mut c_void, bytes: usize, kind: u32, protect: u32) -> *mut c_void;
    fn VirtualFree(at: *mut c_void, bytes: usize, kind: u32) -> i32;
    fn VirtualProtect(at: *mut c_void, bytes: usize, protect: u32, old: *mut u32) -> i32;
    fn VirtualQuery(at: *const c_void, into: *mut Mbi, size: usize) -> usize;
    fn GetWriteWatch(flags: u32, base: *mut c_void, bytes: usize, addresses: *mut *mut c_void,
                     count: *mut usize, granularity: *mut u32) -> u32;
    fn AddVectoredExceptionHandler(first: u32, handler: *mut c_void) -> *mut c_void;
    fn RemoveVectoredExceptionHandler(handle: *mut c_void) -> u32;
    fn GetProcessHeap() -> Handle;
    fn HeapAlloc(heap: Handle, flags: u32, bytes: usize) -> *mut c_void;
    fn HeapReAlloc(heap: Handle, flags: u32, mem: *mut c_void, bytes: usize) -> *mut c_void;
    fn HeapFree(heap: Handle, flags: u32, mem: *mut c_void) -> i32;
    fn HeapSize(heap: Handle, flags: u32, mem: *const c_void) -> usize;
    fn HeapCreate(options: u32, initial: usize, maximum: usize) -> Handle;
    fn HeapDestroy(heap: Handle) -> i32;
    fn HeapWalk(heap: Handle, entry: *mut HeapEntry) -> i32;
    fn HeapValidate(heap: Handle, flags: u32, mem: *const c_void) -> i32;
    fn CreateFileMappingA(file: Handle, security: *mut c_void, protect: u32, high: u32, low: u32,
                          name: *const u8) -> Handle;
    fn MapViewOfFile(mapping: Handle, access: u32, high: u32, low: u32, bytes: usize) -> *mut c_void;
    fn UnmapViewOfFile(at: *const c_void) -> i32;
    fn CreateThread(security: *mut c_void, stack: usize, start: *mut c_void, arg: *mut c_void,
                    flags: u32, id: *mut u32) -> Handle;
    fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
    fn QueryPerformanceCounter(into: *mut i64) -> i32;
    fn QueryPerformanceFrequency(into: *mut i64) -> i32;
    fn GetCommandLineA() -> *const u8;
    fn CreatePipe(read: *mut Handle, write: *mut Handle, security: *mut c_void, size: u32) -> i32;
    fn Sleep(ms: u32);
    fn CreateFileMappingW(file: Handle, security: *mut c_void, protect: u32, high: u32, low: u32,
                          name: *const u16) -> Handle;
}

#[repr(C)]
struct SystemInfo {
    architecture: u16,
    reserved: u16,
    page_size: u32,
    min_address: u64,
    max_address: u64,
    active_mask: u64,
    processors: u32,
    processor_type: u32,
    granularity: u32,
    level: u16,
    revision: u16,
}

#[repr(C)]
struct MemoryStatusEx {
    length: u32,
    load: u32,
    total_phys: u64,
    avail_phys: u64,
    total_page_file: u64,
    avail_page_file: u64,
    total_virtual: u64,
    avail_virtual: u64,
    avail_extended: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Mbi {
    base: u64,
    alloc_base: u64,
    alloc_protect: u32,
    partition: u32,
    size: u64,
    state: u32,
    protect: u32,
    kind: u32,
    pad: u32,
}

#[repr(C)]
struct HeapEntry {
    data: u64,
    size: u32,
    overhead: u8,
    region: u8,
    flags: u16,
    rest: [u64; 3],
}

const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_DECOMMIT: u32 = 0x4000;
const MEM_RELEASE: u32 = 0x8000;
const MEM_FREE: u32 = 0x1_0000;
const MEM_PRIVATE: u32 = 0x2_0000;
const MEM_MAPPED: u32 = 0x4_0000;
const MEM_IMAGE: u32 = 0x100_0000;
const MEM_TOP_DOWN: u32 = 0x10_0000;
const MEM_WRITE_WATCH: u32 = 0x20_0000;
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_READONLY: u32 = 0x02;
const PAGE_READWRITE: u32 = 0x04;
const PAGE_WRITECOPY: u32 = 0x08;
const PAGE_GUARD: u32 = 0x100;
const FILE_MAP_COPY: u32 = 0x01;
const FILE_MAP_WRITE: u32 = 0x02;
const FILE_MAP_READ: u32 = 0x04;
const HEAP_ZERO_MEMORY: u32 = 0x08;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const CREATE_ALWAYS: u32 = 2;
const OPEN_EXISTING: u32 = 3;

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;
const GIB: u64 = 1024 * MIB;
const PAGE: u64 = 4096;

// ---- what no_std needs ---------------------------------------------------

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dst: *mut c_void, value: i32, n: usize) -> *mut c_void {
    let d = dst as *mut u8;
    let mut i = 0;
    while i < n {
        unsafe { d.add(i).write_volatile(value as u8) };
        i += 1;
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dst: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    let (d, s) = (dst as *mut u8, src as *const u8);
    let mut i = 0;
    while i < n {
        unsafe { d.add(i).write_volatile(s.add(i).read_volatile()) };
        i += 1;
    }
    dst
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    let (a, b) = (a as *const u8, b as *const u8);
    let mut i = 0;
    while i < n {
        let (x, y) = unsafe { (a.add(i).read_volatile(), b.add(i).read_volatile()) };
        if x != y {
            return x as i32 - y as i32;
        }
        i += 1;
    }
    0
}

#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __chkstk() {
    core::arch::naked_asm!(
        "push rcx",
        "push rax",
        "lea rcx, [rsp + 24]",
        "2:",
        "cmp rax, 0x1000",
        "jb 3f",
        "sub rcx, 0x1000",
        "test [rcx], rcx",
        "sub rax, 0x1000",
        "jmp 2b",
        "3:",
        "sub rcx, rax",
        "test [rcx], rcx",
        "pop rax",
        "pop rcx",
        "ret",
    );
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    say(b"memtest: panicked\n");
    unsafe { ExitProcess(99) }
}

// ---- saying things -------------------------------------------------------

fn say(text: &[u8]) {
    let mut written = 0u32;
    unsafe {
        WriteFile(GetStdHandle(-11i32 as u32), text.as_ptr(), text.len() as u32, &mut written,
                  core::ptr::null_mut());
    }
}

/// One line, built up and said at once so threads do not interleave.
struct Line {
    buf: [u8; 512],
    n: usize,
}

impl Line {
    fn new() -> Line {
        let mut l = Line { buf: [0; 512], n: 0 };
        l.s("memtest: ");
        l
    }
    fn s(&mut self, t: &str) -> &mut Self {
        for &b in t.as_bytes() {
            if self.n < self.buf.len() - 1 {
                self.buf[self.n] = b;
                self.n += 1;
            }
        }
        self
    }
    fn d(&mut self, mut v: u64) -> &mut Self {
        let mut d = [0u8; 20];
        let mut k = d.len();
        loop {
            k -= 1;
            d[k] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        for &b in &d[k..] {
            if self.n < self.buf.len() - 1 {
                self.buf[self.n] = b;
                self.n += 1;
            }
        }
        self
    }
    fn x(&mut self, v: u64) -> &mut Self {
        self.s("0x");
        let mut started = false;
        for i in (0..16).rev() {
            let nib = (v >> (i * 4)) & 0xF;
            if nib != 0 || started || i == 0 {
                started = true;
                let c = b"0123456789abcdef"[nib as usize];
                if self.n < self.buf.len() - 1 {
                    self.buf[self.n] = c;
                    self.n += 1;
                }
            }
        }
        self
    }
    fn say(&mut self) {
        self.s("\n");
        say(&self.buf[..self.n]);
    }
}

struct Checks {
    count: u32,
    first_bad: u32,
}

impl Checks {
    /// A check of a number against the number it should be.
    fn eq(&mut self, what: &str, expected: u64, got: u64) -> bool {
        self.count += 1;
        let ok = expected == got;
        Line::new().s(what).s(": expected ").x(expected).s(", got ").x(got)
            .s(if ok { " - ok" } else { " - WRONG" }).say();
        if !ok && self.first_bad == 0 {
            self.first_bad = self.count;
        }
        ok
    }
    /// A check that is true or not, with what was seen.
    fn that(&mut self, what: &str, ok: bool, seen: &mut Line) -> bool {
        self.count += 1;
        let mut l = Line::new();
        l.s(what).s(": ");
        let n = seen.n.min(l.buf.len() - l.n - 16);
        let from = 9; // past "memtest: "
        for i in from..n.max(from) {
            if l.n < l.buf.len() - 1 {
                l.buf[l.n] = seen.buf[i];
                l.n += 1;
            }
        }
        l.s(if ok { " - ok" } else { " - WRONG" }).say();
        if !ok && self.first_bad == 0 {
            self.first_bad = self.count;
        }
        ok
    }
}

fn seen() -> Line {
    Line::new()
}

// ---- the kernel's own count ------------------------------------------------

/// The kernel's memory figures (`vm.rs`, OP_STATS): free frames at word
/// 12, pages committed and not yet touched (machine-wide) at word 13, and
/// this process's commit at word 8 - asked directly, because no Win32
/// call reports the raw free-frame count and that is what proves a page
/// went back.
fn stats() -> [u64; 16] {
    let mut s = [0u64; 16];
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") 70u64 => _,
            in("rdi") 6u64,
            in("rsi") s.as_mut_ptr(),
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    s
}

fn free_frames() -> u64 {
    stats()[12] / PAGE
}

fn now() -> i64 {
    let mut t = 0i64;
    unsafe { QueryPerformanceCounter(&mut t) };
    t
}

fn micros(from: i64, to: i64) -> u64 {
    let mut f = 0i64;
    unsafe { QueryPerformanceFrequency(&mut f) };
    ((to - from) as u128 * 1_000_000 / f.max(1) as u128) as u64
}

fn query(at: u64) -> Option<Mbi> {
    let mut m = Mbi { base: 0, alloc_base: 0, alloc_protect: 0, partition: 0, size: 0, state: 0,
                      protect: 0, kind: 0, pad: 0 };
    let n = unsafe { VirtualQuery(at as *const c_void, &mut m, core::mem::size_of::<Mbi>()) };
    if n == 48 { Some(m) } else { None }
}

// ---- the exception handler ---------------------------------------------------

static AV_COUNT: AtomicU64 = AtomicU64::new(0);
static AV_ADDRESS: AtomicU64 = AtomicU64::new(0);
static AV_WRITE: AtomicU64 = AtomicU64::new(0);
static GUARD_COUNT: AtomicU64 = AtomicU64::new(0);
static GUARD_ADDRESS: AtomicU64 = AtomicU64::new(0);

/// An access violation: noted, the page made read-write, and the
/// instruction run again. A guard page: noted, and run again - it is an
/// ordinary page now.
extern "system" fn handler(pointers: *mut [*mut u8; 2]) -> i32 {
    unsafe {
        let record = (*pointers)[0];
        let code = (record as *const u32).read_unaligned();
        let info0 = (record.add(32) as *const u64).read_unaligned();
        let info1 = (record.add(40) as *const u64).read_unaligned();
        match code {
            0xC000_0005 => {
                // Not one of the pages this program set up to fault - or
                // the same fault over and over - goes on to end it, rather
                // than looping here.
                if AV_COUNT.fetch_add(1, Ordering::SeqCst) > 8 {
                    return 0;
                }
                AV_ADDRESS.store(info1, Ordering::SeqCst);
                AV_WRITE.store(info0, Ordering::SeqCst);
                let mut old = 0u32;
                if VirtualProtect((info1 & !0xFFF) as *mut c_void, 4096, PAGE_READWRITE, &mut old) == 0 {
                    return 0;
                }
                -1
            }
            0x8000_0001 => {
                GUARD_COUNT.fetch_add(1, Ordering::SeqCst);
                GUARD_ADDRESS.store(info1, Ordering::SeqCst);
                -1
            }
            _ => 0,
        }
    }
}

// ---- hashing ---------------------------------------------------------------

fn fnv(h: &mut u64, bytes: *const u8, n: usize) {
    for i in 0..n {
        *h ^= unsafe { *bytes.add(i) } as u64;
        *h = h.wrapping_mul(0x100_0000_01b3);
    }
}

const FNV: u64 = 0xcbf2_9ce4_8422_2325;

/// The byte at `i` of the test file: something that is not all one value
/// and not a page pattern either.
fn file_byte(i: u64) -> u8 {
    let x = i.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (i >> 7);
    (x >> 56) as u8
}

// ---- the heap on threads ---------------------------------------------------

extern "system" fn churn(arg: *mut c_void) -> u32 {
    let t = arg as usize;
    let heap = unsafe { GetProcessHeap() };
    let mut ring = [core::ptr::null_mut::<c_void>(); 256];
    let mut bad = 0u32;
    for i in 0..250_000usize {
        let k = (i * 7 + t) % ring.len();
        unsafe {
            if !ring[k].is_null() {
                if *(ring[k] as *const u8) != (k as u8 ^ t as u8) {
                    bad += 1;
                }
                HeapFree(heap, 0, ring[k]);
            }
            let n = 8 + (i * 31 + t * 7) % 3000;
            let p = HeapAlloc(heap, 0, n);
            if p.is_null() {
                return 1000;
            }
            *(p as *mut u8) = k as u8 ^ t as u8;
            ring[k] = p;
        }
    }
    for p in ring {
        if !p.is_null() {
            unsafe { HeapFree(heap, 0, p) };
        }
    }
    bad
}

// ---- the checks ------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "win64" fn start() -> ! {
    let mut c = Checks { count: 0, first_bad: 0 };
    unsafe {
        system(&mut c);
        reserve_and_commit(&mut c);
        walks(&mut c);
        protection(&mut c);
        heap(&mut c);
        mappings(&mut c);
        handles(&mut c);
        racing_a_sleeping_call(&mut c);
        the_promise(&mut c);
        odds(&mut c);
    }
    if c.first_bad == 0 {
        Line::new().s("all ").d(c.count as u64).s(" checks passed").say();
        unsafe { ExitProcess(0) }
    }
    Line::new().s("check ").d(c.first_bad as u64).s(" of ").d(c.count as u64).s(" was wrong").say();
    unsafe { ExitProcess(100 + c.first_bad) }
}

unsafe fn system(c: &mut Checks) {
    unsafe {
        let mut si: SystemInfo = core::mem::zeroed();
        GetSystemInfo(&mut si);
        c.eq("GetSystemInfo page size", 4096, si.page_size as u64);
        c.eq("GetSystemInfo allocation granularity", 0x1_0000, si.granularity as u64);
        c.eq("GetSystemInfo lowest address (the process's slot)", 0x800_0000_0000, si.min_address);
        c.eq("GetSystemInfo highest address (512 GiB on, less 64 KiB)", 0x87F_FFFE_FFFF, si.max_address);
        c.eq("GetSystemInfo processors (the one core a process runs on)", 1, si.processors as u64);
        c.eq("GetSystemInfo active processor mask", 1, si.active_mask);
        let mut native: SystemInfo = core::mem::zeroed();
        GetNativeSystemInfo(&mut native);
        c.eq("GetNativeSystemInfo agrees on the highest address", si.max_address, native.max_address);

        let mut ms: MemoryStatusEx = core::mem::zeroed();
        ms.length = 64;
        let ok = GlobalMemoryStatusEx(&mut ms) != 0;
        c.that("GlobalMemoryStatusEx", ok && ms.total_phys > 256 * MIB && ms.avail_phys <= ms.total_phys
                    && ms.load <= 100,
               seen().s("total ").d(ms.total_phys / MIB).s(" MiB, available ").d(ms.avail_phys / MIB)
                   .s(" MiB, load ").d(ms.load as u64).s("%"));
        c.that("GlobalMemoryStatusEx virtual", ms.total_virtual > 500 * GIB && ms.avail_virtual > 400 * GIB
                    && ms.avail_virtual <= ms.total_virtual,
               seen().s("total ").d(ms.total_virtual / GIB).s(" GiB, available ").d(ms.avail_virtual / GIB)
                   .s(" GiB"));
        let mut bad: MemoryStatusEx = core::mem::zeroed();
        bad.length = 12;
        c.eq("GlobalMemoryStatusEx refuses a wrong length", 0, GlobalMemoryStatusEx(&mut bad) as u64);
    }
}

/// Room for slack in the frame counts: page tables, and whatever the
/// kernel does meanwhile.
const SLACK: u64 = 96;

unsafe fn reserve_and_commit(c: &mut Checks) {
    unsafe {
        let before = free_frames();
        let base = VirtualAlloc(core::ptr::null_mut(), (4 * GIB) as usize, MEM_RESERVE, PAGE_READWRITE) as u64;
        c.that("4 GiB reserved in one call", base != 0 && base % 0x1_0000 == 0,
               seen().s("at ").x(base));
        if base == 0 {
            return;
        }
        let reserved = free_frames();
        c.that("reserving 4 GiB took no frames", before.abs_diff(reserved) < SLACK,
               seen().d(before).s(" free before, ").d(reserved).s(" after"));

        // Sixteen 1 MiB pieces, a quarter of a gigabyte apart.
        let untouched_before = stats()[13] / PAGE;
        let mut all = true;
        for i in 0..16u64 {
            let at = base + i * 256 * MIB;
            all &= VirtualAlloc(at as *mut c_void, MIB as usize, MEM_COMMIT, PAGE_READWRITE) as u64 == at;
        }
        let committed = free_frames();
        let untouched = stats()[13] / PAGE;
        c.that("16 MiB committed in sixteen pieces", all, seen().s("each at its own address"));
        c.that("committing took no frames until touched", reserved.abs_diff(committed) < SLACK,
               seen().d(reserved).s(" free before, ").d(committed).s(" after"));
        c.eq("committed pages promised and not yet backed", 4096, untouched - untouched_before);

        // Touched: every page written, which is what costs frames.
        for i in 0..16u64 {
            let at = base + i * 256 * MIB;
            let mut p = 0;
            while p < MIB {
                ((at + p) as *mut u64).write_volatile(at + p);
                p += PAGE;
            }
        }
        let touched = free_frames();
        c.that("touching 4096 pages took 4096 frames", committed - touched >= 4096
                   && committed - touched < 4096 + SLACK,
               seen().d(committed - touched).s(" frames taken"));
        c.eq("and they are backed now", untouched_before, stats()[13] / PAGE);

        // Every value where it was written.
        let mut right = true;
        for i in 0..16u64 {
            let at = base + i * 256 * MIB;
            let mut p = 0;
            while p < MIB {
                right &= ((at + p) as *const u64).read_volatile() == at + p;
                p += PAGE;
            }
        }
        c.that("every page holds what was written", right, seen().s("4096 pages read back"));

        // Half decommitted.
        let mut ok = true;
        for i in (0..16u64).step_by(2) {
            ok &= VirtualFree((base + i * 256 * MIB) as *mut c_void, MIB as usize, MEM_DECOMMIT) != 0;
        }
        let decommitted = free_frames();
        c.that("decommitting half gave 2048 frames back", ok && decommitted - touched >= 2048 - SLACK,
               seen().d(decommitted.saturating_sub(touched)).s(" frames back"));
        // Recommitted, and zero again.
        let again = VirtualAlloc(base as *mut c_void, PAGE as usize, MEM_COMMIT, PAGE_READWRITE) as u64;
        c.eq("a recommitted page reads zero", 0, if again == base { (base as *const u64).read_volatile() } else { 1 });

        // A release that is not Windows' shape is refused.
        c.eq("MEM_RELEASE with a size is refused", 0, VirtualFree(base as *mut c_void, 4096, MEM_RELEASE) as u64);
        c.eq("... with ERROR_INVALID_PARAMETER", 87, GetLastError() as u64);
        c.eq("MEM_RELEASE inside the region is refused", 0,
             VirtualFree((base + 0x1_0000) as *mut c_void, 0, MEM_RELEASE) as u64);
        c.eq("committing outside any reservation is refused", 0,
             VirtualAlloc((base + 5 * GIB) as *mut c_void, 4096, MEM_COMMIT, PAGE_READWRITE) as u64);
        c.eq("... with ERROR_INVALID_ADDRESS", 487, GetLastError() as u64);

        // Released whole.
        let released = VirtualFree(base as *mut c_void, 0, MEM_RELEASE) != 0;
        let after = free_frames();
        // Page tables included: the ones under a released range go back
        // too, so the count comes back to where it was, give or take the
        // kernel's own doings.
        c.that("releasing the reservation gave every frame back, page tables too",
               released && before.abs_diff(after) <= 4,
               seen().d(before).s(" free at the start, ").d(after).s(" at the end"));
        let q = query(base);
        c.eq("the released range is free", MEM_FREE as u64, q.map_or(0, |m| m.state) as u64);
    }
}

unsafe fn walks(c: &mut Checks) {
    unsafe {
        // A reservation with a known shape, walked.
        let base = VirtualAlloc(core::ptr::null_mut(), (64 * MIB) as usize, MEM_RESERVE, PAGE_READWRITE) as u64;
        if base == 0 {
            c.eq("a 64 MiB reservation to walk", 1, 0);
            return;
        }
        VirtualAlloc((base + 0x1_0000) as *mut c_void, 0x3000, MEM_COMMIT, PAGE_READWRITE);
        VirtualAlloc((base + 0x1_3000) as *mut c_void, 0x1000, MEM_COMMIT, PAGE_READONLY);
        VirtualAlloc((base + 32 * MIB) as *mut c_void, (MIB) as usize, MEM_COMMIT, PAGE_READWRITE);
        let want: [(u64, u64, u32, u32); 6] = [
            (0, 0x1_0000, MEM_RESERVE, 0),
            (0x1_0000, 0x3000, MEM_COMMIT, PAGE_READWRITE),
            (0x1_3000, 0x1000, MEM_COMMIT, PAGE_READONLY),
            (0x1_4000, 32 * MIB - 0x1_4000, MEM_RESERVE, 0),
            (32 * MIB, MIB, MEM_COMMIT, PAGE_READWRITE),
            (33 * MIB, 31 * MIB, MEM_RESERVE, 0),
        ];
        let mut at = base;
        let mut matched = 0;
        let mut l = seen();
        for &(off, size, state, protect) in want.iter() {
            let Some(m) = query(at) else { break };
            if m.base == base + off && m.size == size && m.state == state && m.protect == protect
                && m.alloc_base == base && m.alloc_protect == PAGE_READWRITE && m.kind == MEM_PRIVATE
            {
                matched += 1;
            } else {
                l.s("at +").x(off).s(" got base ").x(m.base).s(" size ").x(m.size).s(" state ")
                    .x(m.state as u64).s(" protect ").x(m.protect as u64).s("; ");
            }
            at = m.base + m.size;
        }
        l.d(matched).s(" of 6 regions as expected");
        c.that("VirtualQuery walks the reservation exactly", matched == 6, &mut l);
        let after = query(base + 64 * MIB);
        c.eq("after it, free", MEM_FREE as u64, after.map_or(0, |m| m.state) as u64);
        VirtualFree(base as *mut c_void, 0, MEM_RELEASE);

        // The image, and the stack.
        let image = GetModuleHandleA(core::ptr::null()) as u64;
        let code = query(start as *const () as u64);
        c.that("this program's code is MEM_IMAGE, allocated at its base",
               code.is_some_and(|m| m.kind == MEM_IMAGE && m.alloc_base == image && m.state == MEM_COMMIT),
               seen().s("type ").x(code.map_or(0, |m| m.kind) as u64).s(", allocation ")
                   .x(code.map_or(0, |m| m.alloc_base)).s(", image ").x(image));
        let local = 0u64;
        let here = &local as *const u64 as u64;
        let stack = query(here);
        c.that("the stack is committed, read-write, private, and holds this frame",
               stack.is_some_and(|m| m.state == MEM_COMMIT && m.protect == PAGE_READWRITE
                   && m.kind == MEM_PRIVATE && m.base <= here && m.base + m.size > here
                   && m.alloc_base <= m.base),
               seen().s("protect ").x(stack.map_or(0, |m| m.protect) as u64).s(", region ")
                   .x(stack.map_or(0, |m| m.base)).s(" + ").x(stack.map_or(0, |m| m.size)));

        // The whole address space, lowest to highest, the way a garbage
        // collector looking for roots walks it.
        let mut si: SystemInfo = core::mem::zeroed();
        GetSystemInfo(&mut si);
        let mut at = si.min_address;
        let mut regions = 0u64;
        let mut committed = 0u64;
        let mut images = 0u64;
        let mut ok = true;
        let began = now();
        while at < si.max_address {
            match query(at) {
                Some(m) if m.size > 0 && m.base == at => {
                    regions += 1;
                    if m.state == MEM_COMMIT {
                        committed += m.size;
                    }
                    if m.kind == MEM_IMAGE && m.alloc_base == m.base {
                        images += 1;
                    }
                    at = m.base + m.size;
                }
                _ => {
                    ok = false;
                    break;
                }
            }
            if regions > 200_000 {
                ok = false;
                break;
            }
        }
        let took = micros(began, now());
        c.that("VirtualQuery walks the whole address space", ok && at >= si.max_address && images >= 2,
               seen().d(regions).s(" regions, ").d(committed / KIB).s(" KiB committed, ").d(images)
                   .s(" images, in ").d(took).s(" us"));
    }
}

unsafe fn protection(c: &mut Checks) {
    unsafe {
        let h = AddVectoredExceptionHandler(1, handler as *mut c_void);
        c.that("a vectored handler is installed", !h.is_null(), seen().x(h as u64));
        let p = VirtualAlloc(core::ptr::null_mut(), 0x3000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) as u64;
        (p as *mut u64).write_volatile(42);
        let mut old = 0u32;
        let ok = VirtualProtect(p as *mut c_void, 4096, PAGE_NOACCESS, &mut old) != 0;
        c.eq("VirtualProtect to no-access gives the old protection", PAGE_READWRITE as u64,
             if ok { old as u64 } else { 0 });
        c.eq("VirtualQuery says no-access", PAGE_NOACCESS as u64, query(p).map_or(0, |m| m.protect) as u64);
        AV_COUNT.store(0, Ordering::SeqCst);
        let v = (p as *const u64).read_volatile();
        c.eq("reading a no-access page faults once", 1, AV_COUNT.load(Ordering::SeqCst));
        c.eq("... at the address read", p, AV_ADDRESS.load(Ordering::SeqCst));
        c.eq("... as a read", 0, AV_WRITE.load(Ordering::SeqCst));
        c.eq("... and the value is there once the handler allows it", 42, v);

        VirtualProtect((p + 4096) as *mut c_void, 4096, PAGE_READONLY, &mut old);
        AV_COUNT.store(0, Ordering::SeqCst);
        let r = ((p + 4096) as *const u64).read_volatile();
        c.eq("a read-only page reads, as zero, without faulting", 0, r + AV_COUNT.load(Ordering::SeqCst));
        ((p + 4096) as *mut u64).write_volatile(7);
        c.eq("writing a read-only page faults once", 1, AV_COUNT.load(Ordering::SeqCst));
        c.eq("... as a write", 1, AV_WRITE.load(Ordering::SeqCst));
        c.eq("... and the write lands once allowed", 7, ((p + 4096) as *const u64).read_volatile());

        // A guard page: once, then an ordinary page.
        let g = p + 8192;
        (g as *mut u64).write_volatile(99);
        VirtualProtect(g as *mut c_void, 4096, PAGE_READWRITE | PAGE_GUARD, &mut old);
        c.eq("VirtualQuery shows the guard", (PAGE_READWRITE | PAGE_GUARD) as u64,
             query(g).map_or(0, |m| m.protect) as u64);
        GUARD_COUNT.store(0, Ordering::SeqCst);
        let a = (g as *const u64).read_volatile();
        let b = (g as *const u64).read_volatile();
        c.eq("a guard page fires once", 1, GUARD_COUNT.load(Ordering::SeqCst));
        c.eq("... at the address touched", g, GUARD_ADDRESS.load(Ordering::SeqCst));
        c.eq("... and then reads as itself", 99 * 2, a + b);
        c.eq("... with the guard gone", PAGE_READWRITE as u64, query(g).map_or(0, |m| m.protect) as u64);
        // On a page committed and never touched, too.
        let fresh = VirtualAlloc(core::ptr::null_mut(), 4096, MEM_RESERVE | MEM_COMMIT,
                                 PAGE_READWRITE | PAGE_GUARD) as u64;
        GUARD_COUNT.store(0, Ordering::SeqCst);
        (fresh as *mut u64).write_volatile(5);
        c.eq("a guard page never touched fires once on a write", 1, GUARD_COUNT.load(Ordering::SeqCst));
        c.eq("... and the write lands", 5, (fresh as *const u64).read_volatile());
        VirtualFree(fresh as *mut c_void, 0, MEM_RELEASE);
        VirtualFree(p as *mut c_void, 0, MEM_RELEASE);
        c.eq("the handler is removed", 1, RemoveVectoredExceptionHandler(h) as u64);
    }
}

unsafe fn heap(c: &mut Checks) {
    unsafe {
        let heap = GetProcessHeap();

        // A million on one thread, sizes from 8 bytes to 64 KiB.
        let began = now();
        let mut ring = [core::ptr::null_mut::<c_void>(); 1024];
        let mut nulls = 0u64;
        for i in 0..1_000_000usize {
            let k = (i * 13) % ring.len();
            if !ring[k].is_null() {
                HeapFree(heap, 0, ring[k]);
            }
            let n = match i % 64 {
                0 => 4096 + (i * 7) % 61440,
                1..=8 => 256 + (i * 11) % 3840,
                _ => 8 + (i * 31) % 248,
            };
            ring[k] = HeapAlloc(heap, 0, n);
            if ring[k].is_null() {
                nulls += 1;
            } else {
                *(ring[k] as *mut u8) = 1;
            }
        }
        for p in ring.iter() {
            if !p.is_null() {
                HeapFree(heap, 0, *p);
            }
        }
        let took = micros(began, now());
        c.that("a million allocations and frees on one thread", nulls == 0,
               seen().d(took / 1000).s(" ms, ").d(took * 1000 / 1_000_000).s(" ns per pair"));

        // And on four.
        let began = now();
        let mut threads = [core::ptr::null_mut::<c_void>(); 4];
        for (t, h) in threads.iter_mut().enumerate() {
            *h = CreateThread(core::ptr::null_mut(), 0, churn as *mut c_void, t as *mut c_void, 0,
                              core::ptr::null_mut());
        }
        let mut started = 0;
        for h in threads.iter() {
            if !h.is_null() {
                WaitForSingleObject(*h, 0xFFFF_FFFF);
                started += 1;
            }
        }
        let took = micros(began, now());
        c.that("a million more on four threads, every block intact", started == 4,
               seen().d(took / 1000).s(" ms, ").d(took * 1000 / 1_000_000).s(" ns per pair"));

        // Grown from sixteen bytes to sixty-four megabytes.
        let mut p = HeapAlloc(heap, 0, 16) as *mut u8;
        let mut n = 16usize;
        for i in 0..16 {
            *p.add(i) = i as u8;
        }
        let mut kept = true;
        while n < (64 * MIB) as usize && !p.is_null() {
            let m = n * 2;
            p = HeapReAlloc(heap, 0, p as *mut c_void, m) as *mut u8;
            if p.is_null() {
                break;
            }
            kept &= (0..16).all(|i| *p.add(i) == i as u8) && HeapSize(heap, 0, p as *const c_void) == m;
            *p.add(m - 1) = 0xAB;
            n = m;
        }
        c.that("HeapReAlloc grows a block to 64 MiB, keeping it", !p.is_null() && kept
                   && n == (64 * MIB) as usize,
               seen().d(n as u64 / KIB).s(" KiB"));
        HeapFree(heap, 0, p as *mut c_void);

        // More held at once than the old heap could hold at all.
        const COUNT: usize = 60_000;
        let blocks = VirtualAlloc(core::ptr::null_mut(), COUNT * 8, MEM_RESERVE | MEM_COMMIT,
                                  PAGE_READWRITE) as *mut *mut u8;
        let mut held = 0u64;
        for i in 0..COUNT {
            let size = 2000 + (i % 97);
            let b = HeapAlloc(heap, if i % 5 == 0 { HEAP_ZERO_MEMORY } else { 0 }, size) as *mut u8;
            *blocks.add(i) = b;
            if !b.is_null() {
                core::ptr::write_bytes(b, i as u8, size);
                held += size as u64;
            }
        }
        let mut right = true;
        for i in 0..COUNT {
            let b = *blocks.add(i);
            right &= !b.is_null() && *b == i as u8 && HeapSize(heap, 0, b as *const c_void) == 2000 + (i % 97);
            HeapFree(heap, 0, b as *mut c_void);
        }
        c.that("120 MB held at once in 60,000 blocks", right && held > 64 * MIB,
               seen().d(held / MIB).s(" MiB"));
        VirtualFree(blocks as *mut c_void, 0, MEM_RELEASE);

        // A private heap, walked and destroyed.
        let mine = HeapCreate(0, 0, 0);
        let mut sizes = [0usize; 8];
        let mut ptrs = [0u64; 8];
        for (i, s) in [1usize, 24, 300, 4000, 50_000, 600_000, 2_000_000, 77].iter().enumerate() {
            sizes[i] = *s;
            ptrs[i] = HeapAlloc(mine, HEAP_ZERO_MEMORY, *s) as u64;
        }
        let mut entry: HeapEntry = core::mem::zeroed();
        let mut busy = 0;
        let mut found = 0;
        let mut steps = 0;
        while HeapWalk(mine, &mut entry) != 0 && steps < 100_000 {
            steps += 1;
            if entry.flags & 4 != 0 {
                busy += 1;
                if let Some(i) = ptrs.iter().position(|&p| p == entry.data) {
                    if sizes[i] as u32 == entry.size {
                        found += 1;
                    }
                }
            }
        }
        c.that("HeapWalk finds every block of a private heap", busy == 8 && found == 8,
               seen().d(found).s(" of 8 found, ").d(busy).s(" busy, ").d(steps).s(" entries"));
        c.eq("HeapValidate", 1, HeapValidate(mine, 0, core::ptr::null()) as u64);
        c.eq("HeapFree of a block freed already is refused", 0, {
            HeapFree(mine, 0, ptrs[0] as *mut c_void);
            HeapFree(mine, 0, ptrs[0] as *mut c_void) as u64
        });
        c.eq("HeapDestroy", 1, HeapDestroy(mine) as u64);
        let p = HeapAlloc(heap, 0, 0);
        c.that("HeapAlloc of nothing is a block", !p.is_null(), seen().x(p as u64));
        HeapFree(heap, 0, p);
    }
}

const TEST_FILE: &[u8] = b"MEMTEST.DAT\0";
const TEST_SIZE: u64 = 3 * MIB + 123;

/// Whether the command line says not to write to the disk - the kernel
/// says so when the disk is the stick the machine booted from.
fn no_writing() -> bool {
    let line = unsafe { GetCommandLineA() };
    let flag = b"--no-write";
    let mut i = 0;
    unsafe {
        while !line.is_null() && *line.add(i) != 0 {
            if (0..flag.len()).all(|k| *line.add(i + k) == flag[k]) {
                return true;
            }
            i += 1;
        }
    }
    false
}

unsafe fn mappings(c: &mut Checks) {
    unsafe {
        if !no_writing() {
            written_file(c);
        } else {
            Line::new().s("not writing to this disk; the written file's mappings are not checked").say();
        }
        pagefile_and_dll(c);
    }
}

unsafe fn written_file(c: &mut Checks) {
    unsafe {
        // A file of known bytes.
        let f = CreateFileA(TEST_FILE.as_ptr(), GENERIC_WRITE, 0, core::ptr::null_mut(), CREATE_ALWAYS, 0,
                            core::ptr::null_mut());
        // A megabyte a call, the most one append takes - each append
        // rewrites the file's tail, so fewer is much faster.
        let chunk = HeapAlloc(GetProcessHeap(), 0, MIB as usize) as *mut u8;
        let mut want = FNV;
        let mut at = 0u64;
        let mut wrote = f as isize != -1;
        while wrote && at < TEST_SIZE {
            let n = (TEST_SIZE - at).min(MIB);
            for i in 0..n {
                *chunk.add(i as usize) = file_byte(at + i);
            }
            fnv(&mut want, chunk, n as usize);
            let mut put = 0u32;
            wrote = WriteFile(f, chunk, n as u32, &mut put, core::ptr::null_mut()) != 0 && put as u64 == n;
            at += n;
        }
        if f as isize != -1 {
            CloseHandle(f);
        }
        c.that("a 3 MiB file to map", wrote, seen().d(TEST_SIZE).s(" bytes written"));

        // A mapping that could write, of a file opened only to read:
        // Windows refuses it with ERROR_ACCESS_DENIED.
        let f = CreateFileA(TEST_FILE.as_ptr(), GENERIC_READ, 1, core::ptr::null_mut(), OPEN_EXISTING, 0,
                            core::ptr::null_mut());
        let refused_rw = CreateFileMappingA(f, core::ptr::null_mut(), PAGE_READWRITE, 0, 0, core::ptr::null());
        let refused = GetLastError();
        CloseHandle(f);
        c.that("a writable mapping of a file opened to read is refused", refused_rw.is_null() && refused == 5,
               seen().x(refused_rw as u64).s(", error ").d(refused as u64));
        // Read-write, then the file closed before anything is mapped -
        // which Windows allows: the mapping holds what it shows, and a
        // writable view of it writes back (FILETEST checks the bytes).
        let f = CreateFileA(TEST_FILE.as_ptr(), GENERIC_READ | GENERIC_WRITE, 1, core::ptr::null_mut(),
                            OPEN_EXISTING, 0, core::ptr::null_mut());
        let rw = CreateFileMappingA(f, core::ptr::null_mut(), PAGE_READWRITE, 0, 0, core::ptr::null());
        CloseHandle(f);
        let writing = MapViewOfFile(rw, FILE_MAP_WRITE, 0, 0, 0);
        c.that("a writable view of a file whose handle was closed", !writing.is_null(),
               seen().x(writing as u64).s(", error ").d(GetLastError() as u64));
        if !writing.is_null() {
            UnmapViewOfFile(writing as *const c_void);
        }
        let after_close = MapViewOfFile(rw, FILE_MAP_READ, 0, 0, 0) as *const u8;
        let mut h = FNV;
        if !after_close.is_null() {
            fnv(&mut h, after_close, TEST_SIZE as usize);
            UnmapViewOfFile(after_close as *const c_void);
        }
        c.eq("a mapping made, its file closed, then viewed, holds the file", want, h);
        CloseHandle(rw);

        let f = CreateFileA(TEST_FILE.as_ptr(), GENERIC_READ, 1, core::ptr::null_mut(), OPEN_EXISTING, 0,
                            core::ptr::null_mut());
        let m = CreateFileMappingA(f, core::ptr::null_mut(), PAGE_READONLY, 0, 0, core::ptr::null());
        let made = GetLastError();
        let w = MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, 0);
        c.that("FILE_MAP_WRITE on a read-only mapping is refused", w.is_null() && GetLastError() == 5,
               seen().x(w as u64));
        let view = MapViewOfFile(m, FILE_MAP_READ, 0, 0, 0) as *const u8;
        let mapped = GetLastError();
        c.that("CreateFileMapping and MapViewOfFile of the file", f as isize != -1 && !m.is_null() && !view.is_null(),
               seen().s("file ").x(f as u64).s(", mapping ").x(m as u64).s(" (error ").d(made as u64)
                   .s("), view ").x(view as u64).s(" (error ").d(mapped as u64).s(")"));
        // The mapping handle closed before the view is read, as IL2CPP
        // does with its metadata: the view keeps what it shows.
        CloseHandle(m);
        let mut got = FNV;
        if !view.is_null() {
            fnv(&mut got, view, TEST_SIZE as usize);
        }
        c.eq("the whole file mapped and hashed", want, got);
        let q = query(view as u64);
        c.that("the view is MEM_MAPPED, read-only",
               q.is_some_and(|q| q.kind == MEM_MAPPED && q.protect == PAGE_READONLY && q.state == MEM_COMMIT),
               seen().s("type ").x(q.map_or(0, |q| q.kind) as u64).s(", protect ")
                   .x(q.map_or(0, |q| q.protect) as u64));
        if view.is_null() {
            CloseHandle(f);
            HeapFree(GetProcessHeap(), 0, chunk as *mut c_void);
            return;
        }
        // A write to it is refused, through the handler.
        let h = AddVectoredExceptionHandler(1, handler as *mut c_void);
        AV_COUNT.store(0, Ordering::SeqCst);
        let first = *view;
        (view as *mut u8).write_volatile(first ^ 0xFF);
        c.eq("writing a read-only view faults", 1, AV_COUNT.load(Ordering::SeqCst));
        RemoveVectoredExceptionHandler(h);
        c.eq("UnmapViewOfFile", 1, UnmapViewOfFile(view as *const c_void) as u64);
        c.eq("the unmapped view's range is free", MEM_FREE as u64, query(view as u64).map_or(0, |m| m.state) as u64);

        // An offset view, and a copy-on-write one.
        let m = CreateFileMappingA(f, core::ptr::null_mut(), PAGE_READONLY, 0, 0, core::ptr::null());
        let part = MapViewOfFile(m, FILE_MAP_READ, 0, 0x2_0000, MIB as usize) as *const u8;
        if part.is_null() {
            c.eq("a view at an offset", 1, 0);
            CloseHandle(m);
            CloseHandle(f);
            HeapFree(GetProcessHeap(), 0, chunk as *mut c_void);
            return;
        }
        let mut right = true;
        let mut i = 0u64;
        while right && i < MIB {
            right &= *part.add(i as usize) == file_byte(0x2_0000 + i);
            i += 4093;
        }
        c.that("a view at an offset shows the file from there", right, seen().s("1 MiB at 128 KiB"));
        c.eq("an offset off the granularity is refused", 0,
             MapViewOfFile(m, FILE_MAP_READ, 0, 0x1000, 4096) as u64);
        c.eq("... with ERROR_MAPPED_ALIGNMENT", 1132, GetLastError() as u64);
        let copy = MapViewOfFile(m, FILE_MAP_COPY, 0, 0, 0) as *mut u8;
        let other = MapViewOfFile(m, FILE_MAP_READ, 0, 0, 0) as *const u8;
        let ok = !copy.is_null() && !other.is_null();
        let protect = query(copy as u64).map_or(0, |m| m.protect);
        if ok {
            copy.write_volatile(!file_byte(0));
        }
        c.that("a copy-on-write view can be written, and another view is not changed",
               ok && protect == PAGE_WRITECOPY && copy.read_volatile() == !file_byte(0)
                   && other.read_volatile() == file_byte(0),
               seen().s("protect ").x(protect as u64));
        UnmapViewOfFile(part as *const c_void);
        UnmapViewOfFile(copy as *const c_void);
        UnmapViewOfFile(other as *const c_void);
        CloseHandle(m);
        CloseHandle(f);
        DeleteFileA(TEST_FILE.as_ptr());
        HeapFree(GetProcessHeap(), 0, chunk as *mut c_void);
    }
}

unsafe fn pagefile_and_dll(c: &mut Checks) {
    unsafe {
        let chunk = HeapAlloc(GetProcessHeap(), 0, 65536) as *mut u8;
        // The paging file's kind, mapped twice: one memory, two views.
        let m = CreateFileMappingA(-1isize as Handle, core::ptr::null_mut(), PAGE_READWRITE, 0,
                                   (8 * MIB) as u32, core::ptr::null());
        let a = MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, 0) as *mut u64;
        let b = MapViewOfFile(m, FILE_MAP_READ, 0, 0, 0) as *const u64;
        CloseHandle(m);
        let mut same = !a.is_null() && !b.is_null() && a as u64 != b as u64;
        if same {
            let mut i = 0usize;
            while i < (8 * MIB / 8) as usize {
                a.add(i).write_volatile(i as u64 ^ 0x5555);
                i += 512;
            }
            let mut i = 0usize;
            while i < (8 * MIB / 8) as usize {
                same &= b.add(i).read_volatile() == i as u64 ^ 0x5555;
                i += 512;
            }
        }
        c.that("an 8 MiB pagefile mapping seen through two views", same,
               seen().x(a as u64).s(" and ").x(b as u64));
        UnmapViewOfFile(a as *const c_void);
        UnmapViewOfFile(b as *const c_void);

        // DXVK's d3d11.dll, if it is on this disk: mapped, and read.
        let d = CreateFileA(b"D3D11.DLL\0".as_ptr(), GENERIC_READ, 1, core::ptr::null_mut(), OPEN_EXISTING, 0,
                            core::ptr::null_mut());
        if d as isize != -1 {
            let m = CreateFileMappingA(d, core::ptr::null_mut(), PAGE_READONLY, 0, 0, core::ptr::null());
            let v = MapViewOfFile(m, FILE_MAP_READ, 0, 0, 0) as *const u8;
            let mut by_view = FNV;
            let mut by_read = FNV;
            let mut size = 0u64;
            loop {
                let mut got = 0u32;
                if ReadFile(d, chunk, 65536, &mut got, core::ptr::null_mut()) == 0 || got == 0 {
                    break;
                }
                fnv(&mut by_read, chunk, got as usize);
                size += got as u64;
            }
            if !v.is_null() {
                fnv(&mut by_view, v, size as usize);
            }
            c.that("d3d11.dll mapped and read hash the same", !v.is_null() && size > MIB && by_view == by_read
                       && *v == b'M' && *v.add(1) == b'Z',
                   seen().d(size).s(" bytes, ").x(by_view).s(" against ").x(by_read));
            UnmapViewOfFile(v as *const c_void);
            CloseHandle(m);
            CloseHandle(d);
        } else {
            Line::new().s("d3d11.dll is not on this disk; that mapping is not checked").say();
        }
        HeapFree(GetProcessHeap(), 0, chunk as *mut c_void);
    }
}

/// Mapping handles are the process's own and close once.
unsafe fn handles(c: &mut Checks) {
    unsafe {
        let m = CreateFileMappingA(-1isize as Handle, core::ptr::null_mut(), PAGE_READWRITE, 0,
                                   (MIB) as u32, core::ptr::null());
        let v = MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, 0) as *mut u64;
        if v.is_null() {
            c.eq("a pagefile mapping to close twice", 1, 0);
            return;
        }
        let mut i = 0;
        while i < (MIB / 8) as usize {
            v.add(i).write_volatile(0xC0FFEE ^ i as u64);
            i += 512;
        }
        let first = CloseHandle(m);
        let second = CloseHandle(m);
        c.that("a mapping handle closes once, and the second close is refused", first == 1 && second == 0,
               seen().d(first as u64).s(" then ").d(second as u64));
        // Another region the same size, written all over: if the second
        // close had let the first go, its frames would be these.
        let other = CreateFileMappingA(-1isize as Handle, core::ptr::null_mut(), PAGE_READWRITE, 0,
                                       (MIB) as u32, core::ptr::null());
        let o = MapViewOfFile(other, FILE_MAP_WRITE, 0, 0, 0) as *mut u64;
        if !o.is_null() {
            let mut i = 0;
            while i < (MIB / 8) as usize {
                o.add(i).write_volatile(0xDEAD);
                i += 1;
            }
        }
        let mut kept = true;
        let mut i = 0;
        while i < (MIB / 8) as usize {
            kept &= v.add(i).read_volatile() == 0xC0FFEE ^ i as u64;
            i += 512;
        }
        c.that("the view still holds its own memory after both closes", kept, seen().s("1 MiB checked"));
        UnmapViewOfFile(v as *const c_void);
        UnmapViewOfFile(o as *const c_void);
        CloseHandle(other);

        // A number this process was never given names nothing, here or
        // in anybody else's table.
        let stranger = MapViewOfFile((0x1200_0000usize | 777) as Handle, FILE_MAP_READ, 0, 0, 0);
        c.that("a mapping handle this process was never given maps nothing", stranger.is_null(),
               seen().x(stranger as u64).s(", error ").d(GetLastError() as u64));

        // A read-only pagefile mapping takes no write views.
        let ro = CreateFileMappingA(-1isize as Handle, core::ptr::null_mut(), PAGE_READONLY, 0, 65536,
                                    core::ptr::null());
        let w = MapViewOfFile(ro, FILE_MAP_WRITE, 0, 0, 0);
        c.that("FILE_MAP_WRITE on a read-only pagefile mapping is refused", w.is_null() && GetLastError() == 5,
               seen().x(w as u64));
        CloseHandle(ro);

        // A name made twice is the same region, and says so.
        let name: [u16; 12] = [b'M' as u16, b'E' as u16, b'M' as u16, b'T' as u16, b'E' as u16, b'S' as u16,
                               b'T' as u16, b'-' as u16, b'O' as u16, b'N' as u16, b'E' as u16, 0];
        let a = CreateFileMappingW(-1isize as Handle, core::ptr::null_mut(), PAGE_READWRITE, 0, 8192, name.as_ptr());
        let first = GetLastError();
        let b = CreateFileMappingW(-1isize as Handle, core::ptr::null_mut(), PAGE_READWRITE, 0, 1 << 20, name.as_ptr());
        let second = GetLastError();
        let va = MapViewOfFile(a, FILE_MAP_WRITE, 0, 0, 0) as *mut u64;
        let vb = MapViewOfFile(b, FILE_MAP_READ, 0, 0, 0) as *const u64;
        let q = query(vb as u64);
        let same = !va.is_null() && !vb.is_null() && {
            va.write_volatile(0x1234_5678);
            vb.read_volatile() == 0x1234_5678
        };
        c.that("CreateFileMapping of a name that exists is that mapping, with ERROR_ALREADY_EXISTS",
               first == 0 && second == 183 && same && q.is_some_and(|q| q.size == 8192),
               seen().s("errors ").d(first as u64).s(" and ").d(second as u64).s(", view of the second ")
                   .x(q.map_or(0, |q| q.size)).s(" bytes"));
        UnmapViewOfFile(va as *const c_void);
        UnmapViewOfFile(vb as *const c_void);
        CloseHandle(a);
        CloseHandle(b);
    }
}

static PIPE_READ: AtomicU64 = AtomicU64::new(0);
static PIPE_BUFFER: AtomicU64 = AtomicU64::new(0);
static PIPE_RESULT: AtomicU64 = AtomicU64::new(0);

extern "system" fn sleeping_reader(_: *mut c_void) -> u32 {
    unsafe {
        let mut got = 0u32;
        let ok = ReadFile(PIPE_READ.load(Ordering::SeqCst) as Handle, PIPE_BUFFER.load(Ordering::SeqCst) as *mut u8,
                          4096, &mut got, core::ptr::null_mut());
        PIPE_RESULT.store(1 | (ok as u64) << 1 | (got as u64) << 8, Ordering::SeqCst);
    }
    0
}

/// A thread asleep in a pipe read, its buffer freed - or made read-only -
/// by a sibling before the data arrives. The read fails; the program and
/// the machine go on. This used to write into the freed page in ring 0,
/// and a ring 0 fault halted the machine.
unsafe fn racing_a_sleeping_call(c: &mut Checks) {
    unsafe {
        for (what, free) in [("freed", true), ("made read-only", false)] {
            let mut r = core::ptr::null_mut();
            let mut w = core::ptr::null_mut();
            if CreatePipe(&mut r, &mut w, core::ptr::null_mut(), 0) == 0 {
                c.eq("a pipe to race", 1, 0);
                return;
            }
            let buffer = VirtualAlloc(core::ptr::null_mut(), 4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            PIPE_READ.store(r as u64, Ordering::SeqCst);
            PIPE_BUFFER.store(buffer as u64, Ordering::SeqCst);
            PIPE_RESULT.store(0, Ordering::SeqCst);
            let t = CreateThread(core::ptr::null_mut(), 0, sleeping_reader as *mut c_void, core::ptr::null_mut(), 0,
                                 core::ptr::null_mut());
            // Long enough for the reader to be asleep in the call.
            Sleep(200);
            let mut old = 0u32;
            if free {
                VirtualFree(buffer, 0, MEM_RELEASE);
            } else {
                VirtualProtect(buffer, 4096, PAGE_READONLY, &mut old);
            }
            let mut put = 0u32;
            WriteFile(w, b"now".as_ptr(), 3, &mut put, core::ptr::null_mut());
            WaitForSingleObject(t, 10_000);
            let result = PIPE_RESULT.load(Ordering::SeqCst);
            let mut l = seen();
            l.s("the read returned ").d((result >> 1) & 1).s(" with ").d(result >> 8).s(" bytes");
            let name = if free {
                "a pipe read whose buffer is freed while it sleeps fails, and the program goes on"
            } else {
                "a pipe read whose buffer is made read-only while it sleeps fails, and the program goes on"
            };
            let _ = what;
            c.that(name, result & 1 == 1 && (result >> 1) & 1 == 0, &mut l);
            if !free {
                VirtualFree(buffer, 0, MEM_RELEASE);
            }
            CloseHandle(r);
            CloseHandle(w);
        }
    }
}

/// What was committed is promised: other uses of memory cannot spend it.
unsafe fn the_promise(c: &mut Checks) {
    unsafe {
        let mut ms: MemoryStatusEx = core::mem::zeroed();
        ms.length = 64;
        GlobalMemoryStatusEx(&mut ms);
        // Commit nearly all of what may be committed, and touch none of it.
        let keep = 384 * MIB;
        let want = ms.avail_page_file.saturating_sub(keep) & !0xFFFF;
        let big = VirtualAlloc(core::ptr::null_mut(), want as usize, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        if big.is_null() {
            c.eq("nearly all of the commit limit committed", 1, 0);
            return;
        }
        // A 512 MiB pagefile mapping would have to take frames those
        // pages were promised.
        let m = CreateFileMappingA(-1isize as Handle, core::ptr::null_mut(), PAGE_READWRITE, 0,
                                   (512 * MIB) as u32, core::ptr::null());
        let e = GetLastError();
        c.that("a pagefile mapping cannot spend frames committed memory was promised", m.is_null(),
               seen().d(want / MIB).s(" MiB committed; the mapping ").x(m as u64).s(", error ").d(e as u64));
        if !m.is_null() {
            CloseHandle(m);
        }
        VirtualFree(big, 0, MEM_RELEASE);
        let m = CreateFileMappingA(-1isize as Handle, core::ptr::null_mut(), PAGE_READWRITE, 0,
                                   (512 * MIB) as u32, core::ptr::null());
        c.that("... and can once the commitment is released", !m.is_null(), seen().x(m as u64));
        if !m.is_null() {
            CloseHandle(m);
        }
    }
}

unsafe fn odds(c: &mut Checks) {
    unsafe {
        // Write watching.
        let w = VirtualAlloc(core::ptr::null_mut(), (16 * PAGE) as usize,
                             MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE) as u64;
        let _ = (w as *const u64).read_volatile();
        ((w + 3 * PAGE) as *mut u64).write_volatile(1);
        ((w + 7 * PAGE + 8) as *mut u64).write_volatile(1);
        let mut found = [core::ptr::null_mut::<c_void>(); 16];
        let mut count = 16usize;
        let mut gran = 0u32;
        let r = GetWriteWatch(1, w as *mut c_void, (16 * PAGE) as usize, found.as_mut_ptr(), &mut count, &mut gran);
        c.that("GetWriteWatch reports the two pages written", r == 0 && count == 2
                   && found[0] as u64 == w + 3 * PAGE && found[1] as u64 == w + 7 * PAGE && gran == 4096,
               seen().d(count as u64).s(" pages"));
        count = 16;
        GetWriteWatch(1, w as *mut c_void, (16 * PAGE) as usize, found.as_mut_ptr(), &mut count, &mut gran);
        c.eq("... and none once reset", 0, count as u64);
        ((w + 5 * PAGE) as *mut u64).write_volatile(1);
        count = 16;
        GetWriteWatch(0, w as *mut c_void, (16 * PAGE) as usize, found.as_mut_ptr(), &mut count, &mut gran);
        c.that("... and the next one written", count == 1 && found[0] as u64 == w + 5 * PAGE,
               seen().d(count as u64).s(" pages"));
        VirtualFree(w as *mut c_void, 0, MEM_RELEASE);

        // Top-down.
        let low = VirtualAlloc(core::ptr::null_mut(), 0x1_0000, MEM_RESERVE, PAGE_READWRITE) as u64;
        let high = VirtualAlloc(core::ptr::null_mut(), 0x1_0000, MEM_RESERVE | MEM_TOP_DOWN, PAGE_READWRITE) as u64;
        c.that("MEM_TOP_DOWN comes from the top", high > low + 400 * GIB, seen().x(low).s(" and ").x(high));
        VirtualFree(low as *mut c_void, 0, MEM_RELEASE);
        VirtualFree(high as *mut c_void, 0, MEM_RELEASE);

        // The commit limit: 64 GiB can be reserved and not committed.
        let r = VirtualAlloc(core::ptr::null_mut(), (64 * GIB) as usize, MEM_RESERVE, PAGE_READWRITE) as u64;
        c.that("64 GiB reserved", r != 0, seen().x(r));
        VirtualFree(r as *mut c_void, 0, MEM_RELEASE);
        let r = VirtualAlloc(core::ptr::null_mut(), (64 * GIB) as usize, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        let e = GetLastError();
        c.that("64 GiB committed is refused at the commit limit", r.is_null() && e == 1455,
               seen().x(r as u64).s(", error ").d(e as u64));
        let _ = PAGE_WRITECOPY;
    }
}

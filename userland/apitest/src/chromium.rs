//! What Chromium's libraries import from kernel32 and ntdll
//! (wanted_by_chromium.rs and ntkeys.rs there). Every expectation here
//! holds on Windows too, where this program was run to check it; the few
//! that are about this system alone say so.

use crate::{check, check_val, last_error, section, set_last_error, w, wide_eq, Handle};
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicU32, Ordering};

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
struct Time {
    year: u16, month: u16, weekday: u16, day: u16, hour: u16, minute: u16, second: u16, millis: u16,
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn RtlAddGrowableFunctionTable(
        out: *mut *mut c_void, table: *const c_void, count: u32, most: u32, base: u64, end: u64,
    ) -> i32;
    fn RtlGrowFunctionTable(table: *mut c_void, count: u32);
    fn RtlDeleteGrowableFunctionTable(table: *mut c_void);
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
    fn GetModuleHandleA(name: *const u8) -> Handle;
    fn GetCurrentProcess() -> Handle;
    fn GetCurrentThread() -> Handle;
    fn GetCurrentThreadId() -> u32;
    fn Sleep(ms: u32);
    fn CloseHandle(h: Handle) -> i32;
    fn GetTickCount64() -> u64;
    fn VirtualAlloc(at: *mut c_void, bytes: usize, kind: u32, protect: u32) -> *mut c_void;
    fn VirtualFree(at: *mut c_void, bytes: usize, kind: u32) -> i32;
    fn VirtualProtect(at: *mut c_void, bytes: usize, protect: u32, was: *mut u32) -> i32;
    fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
    fn GlobalFree(p: *mut c_void) -> *mut c_void;
    fn CreateFileW(name: *const u16, access: u32, share: u32, security: *mut c_void, how: u32, flags: u32, template: Handle) -> Handle;
    fn WriteFile(h: Handle, buf: *const u8, n: u32, wrote: *mut u32, ov: *mut usize) -> i32;
    fn GetFullPathNameW(name: *const u16, room: u32, into: *mut u16, part: *mut *mut u16) -> u32;
    fn DeleteFileW(name: *const u16) -> i32;
    fn CreateEventW(security: *mut c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn SetEvent(h: Handle) -> i32;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn CreateThread(security: *mut c_void, stack: usize, start: usize, param: *mut c_void, flags: u32, id: *mut u32) -> Handle;
    fn GetThreadTimes(thread: Handle, a: *mut u64, b: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    fn GetProcessTimes(process: Handle, a: *mut u64, b: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;

    fn QueryThreadCycleTime(thread: Handle, cycles: *mut u64) -> i32;
    fn QueryProcessCycleTime(process: Handle, cycles: *mut u64) -> i32;
    fn GetCurrentThreadStackLimits(low: *mut u64, high: *mut u64);
    fn GetThreadId(thread: Handle) -> u32;
    fn GetActiveProcessorCount(group: u16) -> u32;
    fn GetMaximumProcessorGroupCount() -> u16;
    fn GetCurrentProcessorNumber() -> u32;
    fn GetCurrentProcessorNumberEx(number: *mut u8);
    fn GetSystemDefaultLCID() -> u32;
    fn GetUserDefaultLCID() -> u32;
    fn lstrlenA(s: *const u8) -> i32;
    fn timeGetTime() -> u32;
    fn timeBeginPeriod(period: u32) -> u32;
    fn timeEndPeriod(period: u32) -> u32;
    fn GetLogicalProcessorInformation(into: *mut u8, length: *mut u32) -> i32;
    fn GetPriorityClass(process: Handle) -> u32;
    fn SetPriorityClass(process: Handle, class: u32) -> i32;
    fn GetProcessMitigationPolicy(process: Handle, policy: u32, into: *mut u8, size: usize) -> i32;
    fn WriteProcessMemory(process: Handle, at: *mut c_void, from: *const c_void, size: usize, written: *mut usize) -> i32;
    fn ReadProcessMemory(process: Handle, at: *const c_void, into: *mut c_void, size: usize, read: *mut usize) -> i32;
    fn DiscardVirtualMemory(at: *mut c_void, bytes: usize) -> u32;
    fn GlobalSize(p: *mut c_void) -> usize;
    fn K32GetPerformanceInfo(into: *mut u8, size: u32) -> i32;
    fn GetFileTime(file: Handle, c: *mut u64, a: *mut u64, w: *mut u64) -> i32;
    fn GetFinalPathNameByHandleW(file: Handle, into: *mut u16, room: u32, flags: u32) -> u32;
    fn GetShortPathNameW(long: *const u16, into: *mut u16, room: u32) -> u32;
    fn GetVolumePathNameW(path: *const u16, into: *mut u16, room: u32) -> i32;
    fn GetPrivateProfileStringW(s: *const u16, k: *const u16, d: *const u16, into: *mut u16, room: u32, file: *const u16) -> u32;
    fn TzSpecificLocalTimeToSystemTime(zone: *const u8, local: *const Time, utc: *mut Time) -> i32;
    fn SystemTimeToTzSpecificLocalTime(zone: *const u8, utc: *const Time, local: *mut Time) -> i32;
    fn CompareStringOrdinal(a: *const u16, an: i32, b: *const u16, bn: i32, ignore: i32) -> i32;
    fn lstrcmpW(a: *const u16, b: *const u16) -> i32;
    fn lstrcmpiW(a: *const u16, b: *const u16) -> i32;
    fn lstrcmpiA(a: *const u8, b: *const u8) -> i32;
    fn FoldStringW(flags: u32, src: *const u16, n: i32, into: *mut u16, room: i32) -> i32;
    fn GetNumberFormatEx(locale: *const u16, flags: u32, value: *const u16, format: *const u8, into: *mut u16, room: i32) -> i32;
    fn GetCurrencyFormatEx(locale: *const u16, flags: u32, value: *const u16, format: *const u8, into: *mut u16, room: i32) -> i32;
    fn GetUserPreferredUILanguages(flags: u32, count: *mut u32, into: *mut u16, room: *mut u32) -> i32;
    fn RegisterWaitForSingleObject(out: *mut Handle, object: Handle, callback: usize, context: *mut c_void, ms: u32, flags: u32) -> i32;
    fn UnregisterWaitEx(registration: Handle, tell: Handle) -> i32;
    fn PowerCreateRequest(context: *const c_void) -> Handle;
    fn PowerSetRequest(request: Handle, kind: u32) -> i32;
    fn PowerClearRequest(request: Handle, kind: u32) -> i32;
    fn SetThreadExecutionState(flags: u32) -> u32;
    fn RtlLookupFunctionEntry(pc: u64, base: *mut u64, history: *mut c_void) -> *mut c_void;
    fn RtlVirtualUnwind(kind: u32, base: u64, pc: u64, entry: *mut c_void, context: *mut u8,
                        data: *mut *mut c_void, frame: *mut u64, pointers: *mut c_void) -> *mut c_void;
    fn RtlAddFunctionTable(table: *const c_void, count: u32, base: u64) -> u8;
    fn RtlDeleteFunctionTable(table: *const c_void) -> u8;
}

fn ours() -> bool {
    let k = unsafe { GetModuleHandleA(c"kernel32.dll".as_ptr() as *const u8) };
    !unsafe { GetProcAddress(k, c"muninn_module".as_ptr() as *const u8) }.is_null()
}

pub fn run() {
    unsafe {
        times();
        threads();
        processors();
        process();
        memory();
        made_code();
        growing_code();
        files();
        zones();
        text();
        numbers();
        waits();
        keys();
    }
}

fn spin(ms: u64) {
    let until = unsafe { GetTickCount64() } + ms;
    while unsafe { GetTickCount64() } < until {
        core::hint::spin_loop();
    }
}

extern "system" fn spins(_: *mut c_void) -> u32 {
    spin(120);
    0
}

unsafe fn times() {
    section(b"how long a thread and a program have run");
    unsafe {
        let (mut a, mut b, mut c) = (0u64, 0u64, 0u64);
        QueryThreadCycleTime(GetCurrentThread(), &mut a);
        spin(100);
        QueryThreadCycleTime(GetCurrentThread(), &mut b);
        Sleep(200);
        QueryThreadCycleTime(GetCurrentThread(), &mut c);
        check_val(b > a + 20_000_000, b"QueryThreadCycleTime: 100 ms of work is many cycles", b - a);
        check_val(c - b < (b - a) / 2, b"and 200 ms asleep is few", c - b);

        let thread_of = |h: Handle| {
            let (mut x, mut y, mut k, mut u) = (0, 0, 0, 0);
            let ok = GetThreadTimes(h, &mut x, &mut y, &mut k, &mut u);
            (ok != 0, k + u)
        };
        let (ok, before) = thread_of(GetCurrentThread());
        spin(200);
        let ran = thread_of(GetCurrentThread()).1 - before;
        check_val(ok && ran > 500_000 && ran < 4_000_000, b"GetThreadTimes: 200 ms of work reads as about that", ran);

        let whole = || {
            let (mut x, mut y, mut k, mut u) = (0, 0, 0, 0);
            GetProcessTimes(GetCurrentProcess(), &mut x, &mut y, &mut k, &mut u);
            k + u
        };
        let before = whole();
        let h = CreateThread(null_mut(), 0, spins as usize, null_mut(), 0, null_mut());
        WaitForSingleObject(h, 5000);
        CloseHandle(h);
        let ran = whole() - before;
        check_val(ran > 400_000, b"GetProcessTimes counts a thread that has ended", ran);
        let mut p = 0;
        check(QueryProcessCycleTime(GetCurrentProcess(), &mut p) != 0 && p >= c, b"QueryProcessCycleTime is at least this thread's");
    }
}

unsafe fn threads() {
    section(b"threads, and a hint or two");
    unsafe {
        let here = 0u8;
        let at = &raw const here as u64;
        let (mut low, mut high) = (0, 0);
        GetCurrentThreadStackLimits(&mut low, &mut high);
        check_val(low < at && at < high && high - low >= 0x1_0000, b"GetCurrentThreadStackLimits is around this variable", high - low);
        check(GetThreadId(GetCurrentThread()) == GetCurrentThreadId(), b"GetThreadId of this thread");
        set_last_error(0);
        check(GetThreadId(0x7777_7770 as Handle) == 0 && last_error() == 6, b"GetThreadId of no thread: ERROR_INVALID_HANDLE");
        let request = {
            // REASON_CONTEXT, version 0, a simple string.
            let mut context = [0u64; 5];
            context[0] = 1u64 << 32;
            context[1] = w!("testing").as_ptr() as u64;
            PowerCreateRequest(context.as_ptr() as *const c_void)
        };
        check(request as isize != -1 && PowerSetRequest(request, 1) != 0 && PowerClearRequest(request, 1) != 0
              && CloseHandle(request) != 0, b"a power request is made, set, cleared and closed");
        let was = SetThreadExecutionState(0x8000_0002);
        let now = SetThreadExecutionState(0x8000_0000);
        check_val(was & 0x8000_0000 != 0 && now == 0x8000_0002, b"SetThreadExecutionState gives back the last state", now as u64);
    }
}

unsafe fn processors() {
    section(b"processors");
    unsafe {
        let n = GetActiveProcessorCount(0xFFFF);
        check_val(n >= 1 && n <= 256 && GetMaximumProcessorGroupCount() >= 1 && GetCurrentProcessorNumber() < n,
                  b"this thread's processor is one of those there are", n as u64);
        // A thread may be moved between the two questions: ask until they agree.
        let mut number = [0xAAu8; 8];
        let mut same = false;
        for _ in 0..100 {
            let before = GetCurrentProcessorNumber();
            GetCurrentProcessorNumberEx(number.as_mut_ptr());
            if before == GetCurrentProcessorNumber() {
                same = number[2] as u32 == before;
                break;
            }
        }
        check_val(same && number[0] == 0 && number[1] == 0 && number[3] == 0 && number[4..] == [0xAA; 4],
                  b"GetCurrentProcessorNumberEx: group 0, the same processor, four bytes written", number[2] as u64);
        check_val(GetSystemDefaultLCID() == GetUserDefaultLCID(), b"the system's locale is the user's",
                  GetSystemDefaultLCID() as u64);
        check_val(lstrlenA(b"raven\0".as_ptr()) == 5 && lstrlenA(b"\0".as_ptr()) == 0 && lstrlenA(null()) == 0,
                  b"lstrlenA counts bytes, and no string is 0 long", lstrlenA(b"raven\0".as_ptr()) as u64);
        // kernel32's own timer, which the API set api-ms-win-mm-time names.
        let apart = (GetTickCount64() as u32).wrapping_sub(timeGetTime());
        check_val(apart <= 2 || apart >= u32::MAX - 2, b"kernel32's timeGetTime is GetTickCount64's clock", apart as u64);
        let r = [timeBeginPeriod(0), timeEndPeriod(2), timeBeginPeriod(2), timeEndPeriod(2), timeEndPeriod(2), timeEndPeriod(16)];
        check_val(r == [97, 97, 0, 0, 97, 0], b"timer periods: 0 refused, 1 to 15 counted, longer ones taken", r[1] as u64);
        let mut size = 0;
        set_last_error(0);
        let refused = GetLogicalProcessorInformation(null_mut(), &mut size) == 0 && last_error() == 122;
        let mut buffer = [0u64; 384];
        let ok = refused && size % 32 == 0 && size as usize <= 3072
            && GetLogicalProcessorInformation(buffer.as_mut_ptr() as *mut u8, &mut size) != 0;
        // A virtual machine's processor may describe no caches at all.
        let (mut cores, mut line, mut caches) = (0u64, 0, 0);
        for r in buffer[..size as usize / 8].chunks_exact(4) {
            match r[1] as u32 {
                0 => cores |= r[0],
                2 => {
                    caches += 1;
                    if r[2] as u8 == 1 {
                        line = (r[2] >> 16) as u16;
                    }
                }
                _ => {}
            }
        }
        check_val(ok && cores.count_ones() == n.min(64), b"GetLogicalProcessorInformation: the cores cover every processor", cores);
        check_val(line == 64 || caches == 0, b"and a level 1 cache, where any is described, has lines of 64 bytes", line as u64);
    }
}

unsafe fn process() {
    section(b"this process");
    unsafe {
        // Chromium asks whether its thread holds the loader lock by reading
        // the process block's LoaderLock (0x110) and that section's
        // OwningThread (0x10), with no check that either is there.
        let peb: u64;
        core::arch::asm!("mov {}, gs:[0x60]", out(reg) peb, options(nostack, readonly, preserves_flags));
        let lock = ((peb + 0x110) as *const u64).read_volatile();
        let owner = if lock == 0 { u64::MAX } else { ((lock + 0x10) as *const u64).read_volatile() };
        check_val(lock != 0 && owner != GetCurrentThreadId() as u64,
                  b"the process block names the loader lock, which this thread does not hold", owner);
    }
    unsafe {
        let me = GetCurrentProcess();
        let was = GetPriorityClass(me);
        check(SetPriorityClass(me, 0x4000) != 0 && GetPriorityClass(me) == 0x4000, b"SetPriorityClass is read back");
        SetPriorityClass(me, was);
        set_last_error(0);
        check(SetPriorityClass(me, 3) == 0 && last_error() == 87, b"a class that is none: ERROR_INVALID_PARAMETER");
        let mut dep = [0u8; 8];
        check(GetProcessMitigationPolicy(me, 0, dep.as_mut_ptr(), 8) != 0 && dep[0] & 1 == 1 && dep[4] == 1,
              b"data is never executed, for good");
    }
}

const RW: u32 = 4;
const RX: u32 = 0x20;

unsafe fn memory() {
    section(b"memory");
    unsafe {
        #[link(name = "kernel32", kind = "raw-dylib")]
        unsafe extern "system" {
            fn VirtualQuery(at: *const c_void, info: *mut [u64; 6], size: usize) -> usize;
            fn LoadLibraryA(name: *const u8) -> Handle;
        }
        // A library's pages are what its sections say: code that cannot
        // be written, headers only to read - whether it came with the
        // program or was asked for later.
        let about = |at: *const c_void| {
            let mut info = [0u64; 6];
            let n = VirtualQuery(at, &mut info, 48);
            // The protection is the fifth word's upper half, the kind the sixth's.
            (n, info[0], info[1], (info[4] >> 32) as u32, info[5] as u32)
        };
        for (name, function, what) in [
            (b"user32.dll\0".as_ptr(), b"IsWindow\0".as_ptr(), &b"a library that came with the program: its code is to read and run"[..]),
            (b"winmm.dll\0".as_ptr(), b"waveOutGetNumDevs\0".as_ptr(), &b"one asked for later, the same"[..]),
        ] {
            let library = LoadLibraryA(name);
            let code = GetProcAddress(library, function);
            let (n, _, base, protect, kind) = about(code);
            check_val(n == 48 && base == library as u64 && protect == 0x20 && kind == 0x100_0000, what, protect as u64);
            let (_, _, _, protect, kind) = about(library as *const c_void);
            check_val(protect == 0x02 && kind == 0x100_0000, b"  and its headers only to read", protect as u64);
        }
        let me = GetCurrentProcess();
        let page = VirtualAlloc(null_mut(), 0x3000, 0x2000, 1) as *mut u8;
        VirtualAlloc(page as *mut c_void, 0x2000, 0x1000, RW);
        let mut was = 0;
        VirtualProtect(page.add(0x1000) as *mut c_void, 0x1000, RX, &mut was);
        let bytes = [0xC3u8; 32];
        let mut n = 0;
        let ok = WriteProcessMemory(me, page.add(0x1000) as *mut c_void, bytes.as_ptr() as *const c_void, 32, &mut n);
        check_val(ok != 0 && n == 32 && *page.add(0x1000) == 0xC3 && *page.add(0x101F) == 0xC3,
                  b"WriteProcessMemory writes over code", n as u64);
        set_last_error(0);
        let ok = WriteProcessMemory(me, page.add(0xFF0) as *mut c_void, bytes.as_ptr() as *const c_void, 32, &mut n);
        check_val(ok == 0 && n == 16 && last_error() == 299, b"but not out of data into code: ERROR_PARTIAL_COPY", last_error() as u64);
        VirtualProtect(page.add(0x1000) as *mut c_void, 0x1000, RX, &mut was);
        check_val(was == RX, b"and leaves the code as it was protected", was as u64);
        let mut back = [0u8; 64];
        set_last_error(0);
        let ok = ReadProcessMemory(me, page.add(0x1FF0) as *const c_void, back.as_mut_ptr() as *mut c_void, 32, &mut n);
        check_val(ok == 0 && last_error() == 299, b"ReadProcessMemory into nothing: ERROR_PARTIAL_COPY", last_error() as u64);
        let ok = ReadProcessMemory(me, page.add(0xFF0) as *const c_void, back.as_mut_ptr() as *mut c_void, 32, &mut n);
        check(ok != 0 && n == 32 && back[..32] == bytes, b"ReadProcessMemory gives back what was written");
        check(DiscardVirtualMemory(page as *mut c_void, 0x1000) == 0, b"DiscardVirtualMemory of a page");
        check(DiscardVirtualMemory(page.add(1) as *mut c_void, 0x1000) == 87, b"and of part of two: ERROR_INVALID_PARAMETER");
        *page = 7;
        check(*page == 7, b"the page is there to be used again");
        VirtualFree(page as *mut c_void, 0, 0x8000);

        let g = GlobalAlloc(0, 100);
        check_val(GlobalSize(g) == 100, b"GlobalSize", GlobalSize(g) as u64);
        GlobalFree(g);
        let mut info = [0u64; 13];
        check(K32GetPerformanceInfo(info.as_mut_ptr() as *mut u8, 104) != 0 && info[4] > info[5] && info[5] > 0 && info[10] == 4096,
              b"K32GetPerformanceInfo: less memory free than there is, in pages of 4096");
    }
}

/// A function written into fresh memory at run time, with an unwind
/// description, as a JavaScript engine makes them: a walk can cross it
/// once the table is given and not after it is taken away.
unsafe fn made_code() {
    section(b"a function table for code made at run time");
    unsafe {
        let base = VirtualAlloc(null_mut(), 0x2000, 0x3000, RW) as *mut u8;
        // push rbx / sub rsp, 32 / nop / add rsp, 32 / pop rbx / ret
        let code = [0x53u8, 0x48, 0x83, 0xEC, 0x20, 0x90, 0x48, 0x83, 0xC4, 0x20, 0x5B, 0xC3];
        core::ptr::copy_nonoverlapping(code.as_ptr(), base.add(0x1000), code.len());
        // begin, end, description; and the description: version 1, a
        // prologue of 5 bytes, 2 codes: at 5 a small allocation of 32,
        // at 1 a push of rbx (3).
        let table = base as *mut u32;
        table.write(0x1000);
        table.add(1).write(0x1000 + code.len() as u32);
        table.add(2).write(0x40);
        core::ptr::copy_nonoverlapping([1u8, 5, 2, 0, 5, 0x32, 1, 0x30].as_ptr(), base.add(0x40), 8);
        let mut was = 0;
        VirtualProtect(base.add(0x1000) as *mut c_void, 0x1000, RX, &mut was);

        let pc = base as u64 + 0x1005;
        let mut found = 0;
        check(RtlLookupFunctionEntry(pc, &mut found, null_mut()).is_null(), b"unknown before it is described");
        check(RtlAddFunctionTable(base as *const c_void, 1, base as u64) == 1, b"RtlAddFunctionTable");
        let entry = RtlLookupFunctionEntry(pc, &mut found, null_mut());
        check(entry == base as *mut c_void && found == base as u64, b"RtlLookupFunctionEntry finds it, and its base");
        check(RtlLookupFunctionEntry(base as u64 + 0x1000 + code.len() as u64, &mut found, null_mut()).is_null(),
              b"and nothing just past its end");

        // Its frame: 32 bytes, the saved rbx, the return address.
        let stack: [u64; 8] = [0, 0, 0, 0, 0x1234_5678, 0x4242_4242, 0, 0];
        #[repr(align(16))]
        struct Context([u8; 1232]);
        let mut context = Context([0; 1232]);
        let c = context.0.as_mut_ptr();
        (c.add(0x98) as *mut u64).write(stack.as_ptr() as u64);
        (c.add(0xF8) as *mut u64).write(pc);
        if !entry.is_null() {
            let (mut data, mut frame) = (null_mut(), 0);
            RtlVirtualUnwind(0, base as u64, pc, entry, c, &mut data, &mut frame, null_mut());
        }
        let at = |o: usize| (c.add(o) as *const u64).read();
        check_val(at(0xF8) == 0x4242_4242 && at(0x90) == 0x1234_5678 && at(0x98) == stack.as_ptr() as u64 + 48,
                  b"RtlVirtualUnwind takes its frame off", at(0xF8));
        check(RtlDeleteFunctionTable(base as *const c_void) == 1
              && RtlLookupFunctionEntry(pc, &mut found, null_mut()).is_null(), b"RtlDeleteFunctionTable forgets it");
        VirtualFree(base as *mut c_void, 0, 0x8000);
    }
}

/// The table that is filled in as the code is made.
unsafe fn growing_code() {
    section(b"a function table that grows");
    unsafe {
        let base = VirtualAlloc(null_mut(), 0x10000, 0x3000, RW) as *mut u8;
        let table = base.add(0x40) as *mut u32;
        for (i, (from, to)) in [(0x1000, 0x1010), (0x1010, 0x1040), (0x1100, 0x1200)].into_iter().enumerate() {
            table.add(3 * i).write(from);
            table.add(3 * i + 1).write(to);
            table.add(3 * i + 2).write(0x100);
        }
        base.add(0x100).write(1);
        // Which entry an address has: 0 for none, or its number from 1.
        let entry = |at: u64| {
            let mut found = 0;
            let e = RtlLookupFunctionEntry(base as u64 + at, &mut found, null_mut()) as u64;
            if e == 0 { 0 } else { (e - table as u64) / 12 + 1 }
        };
        let all = |a: u64, b: u64, c: u64, d: u64| [entry(a), entry(b), entry(c), entry(d)];
        let (b, end) = (base as u64, base as u64 + 0x10000);
        let (mut it, mut other) = (null_mut(), null_mut());
        check(RtlAddGrowableFunctionTable(&mut it, table as *const c_void, 1, 3, b, end) == 0 && !it.is_null(),
              b"RtlAddGrowableFunctionTable: one entry of three");
        check(all(0x1000, 0x100F, 0x1010, 0x1100) == [1, 1, 0, 0], b"and only that one is found");
        check(RtlAddGrowableFunctionTable(&mut other, table as *const c_void, 3, 3, b, end) as u32 == 0xC000_0018,
              b"another for the same code: STATUS_CONFLICTING_ADDRESSES");
        RtlGrowFunctionTable(it, 2);
        check(all(0x1000, 0x1010, 0x103F, 0x1100) == [1, 2, 2, 0], b"RtlGrowFunctionTable: the second as well");
        RtlGrowFunctionTable(it, 3);
        check(all(0x1010, 0x1040, 0x11FF, 0x1200) == [2, 0, 3, 0], b"all three, and nothing between or after them");
        RtlDeleteGrowableFunctionTable(it);
        check(all(0x1000, 0x1010, 0x103F, 0x1100) == [0; 4], b"RtlDeleteGrowableFunctionTable forgets them");
        check(RtlAddGrowableFunctionTable(&mut it, table as *const c_void, 0, 3, b, b + 0x1020) == 0
              && entry(0x1000) == 0, b"one with nothing in it yet");
        RtlGrowFunctionTable(it, 3);
        check(all(0x1000, 0x101F, 0x1020, 0x1100) == [1, 2, 0, 0], b"and its range ends where it was said to");
        // Full tables may be for the same code as well. Which is found then
        // is not settled on Windows, only that one is.
        let second = base.add(0x80) as *mut u32;
        for i in 0..3 {
            second.add(i).write_volatile(table.add(i).read_volatile());
        }
        check(RtlAddFunctionTable(table as *const c_void, 1, b) == 1 && RtlAddFunctionTable(second as *const c_void, 1, b) == 1
              && entry(0x1000) != 0, b"full tables for code that has one are taken");
        check(RtlDeleteFunctionTable(second as *const c_void) == 1 && entry(0x1000) != 0
              && RtlDeleteFunctionTable(table as *const c_void) == 1 && entry(0x1000) != 0
              && RtlDeleteFunctionTable(second as *const c_void) == 0, b"and taken away one by one");
        RtlDeleteGrowableFunctionTable(it);
        check(entry(0x1000) == 0, b"until none is left");
        VirtualFree(base as *mut c_void, 0, 0x8000);
    }
}

unsafe fn files() {
    section(b"files");
    unsafe {
        let mut path = [0u16; 280];
        let long = GetFullPathNameW(w!("CHROMTST.INI").as_ptr(), 280, path.as_mut_ptr(), null_mut());
        let path = &path[..];
        let mut n = 0;
        let h = CreateFileW(path.as_ptr(), 0xC000_0000, 7, null_mut(), 2, 0, null_mut());
        if !check(h as isize != -1, b"a file to ask about") {
            return;
        }
        let ini = b"; notes\r\n[Other]\r\nname=wrong\r\n[ First ]\r\n Name = \"a value\" \r\nempty=\r\n[Last]\r\nname=9\r\n";
        WriteFile(h, ini.as_ptr(), ini.len() as u32, &mut n, null_mut());
        let mut name = [0u16; 300];
        let got = GetFinalPathNameByHandleW(h, name.as_mut_ptr(), 300, 0);
        check_val(got == long + 4 && name[4..got as usize] == path[..long as usize] && wide_eq_start(&name, "\\\\?\\"),
                  b"GetFinalPathNameByHandleW: \\\\?\\ and a drive", got as u64);
        let got = GetFinalPathNameByHandleW(h, name.as_mut_ptr(), 5, 0);
        check_val(got == long + 5, b"and with too little room, how much it takes", got as u64);
        let (mut a, mut b, mut c) = (1, 1, 1);
        check(GetFileTime(h, &mut a, &mut b, &mut c) != 0, b"GetFileTime of an open file");
        CloseHandle(h);
        set_last_error(0);
        check(GetFileTime(0x7777_7770 as Handle, &mut a, &mut b, &mut c) == 0 && last_error() == 6,
              b"and of none: ERROR_INVALID_HANDLE");

        let mut text = [0u16; 32];
        let mut ask = |section: &[u16], key: &[u16], room: u32| {
            let n = GetPrivateProfileStringW(section.as_ptr(), key.as_ptr(), w!("none").as_ptr(), text.as_mut_ptr(), room, path.as_ptr());
            (n, text)
        };
        let (n, t) = ask(w!("first"), w!("NAME"), 32);
        check_val(n == 7 && wide_eq(t.as_ptr(), "a value"), b"an INI value, by section and key, without its quotes", n as u64);
        let (n, t) = ask(w!("first"), w!("name"), 4);
        check_val(n == 3 && wide_eq(t.as_ptr(), "a v"), b"as much of it as fits", n as u64);
        let (n, _) = ask(w!("first"), w!("empty"), 32);
        check_val(n == 0, b"one with nothing after the =", n as u64);
        let (n, t) = ask(w!("last"), w!("other"), 32);
        check_val(n == 4 && wide_eq(t.as_ptr(), "none"), b"and the default for one that is not there", n as u64);

        let got = GetShortPathNameW(path.as_ptr(), name.as_mut_ptr(), 300);
        // The directories above it may be long ones, so only the file's own
        // part is certain to come back as it was.
        let got = got as usize;
        check_val(got > 12 && got < 300 && name[got] == 0 && name[got - 12..got] == path[long as usize - 12..long as usize],
                  b"GetShortPathNameW of a name short already", got as u64);
        DeleteFileW(path.as_ptr());
        set_last_error(0);
        check(GetShortPathNameW(path.as_ptr(), name.as_mut_ptr(), 300) == 0 && last_error() == 2,
              b"and of nothing: ERROR_FILE_NOT_FOUND");
        check(GetVolumePathNameW(w!("C:\\Windows\\win.ini").as_ptr(), name.as_mut_ptr(), 300) != 0
              && wide_eq(name.as_ptr(), "C:\\"), b"GetVolumePathNameW is the root");
    }
}

fn wide_eq_start(text: &[u16], start: &str) -> bool {
    start.bytes().zip(text).all(|(a, &b)| a as u16 == b)
}

/// New York's: five hours behind, an hour less from the second Sunday of
/// March to the first of November, both at two in the morning.
fn new_york() -> [u8; 172] {
    let mut z = [0u8; 172];
    let mut put = |at: usize, words: &[u16]| {
        for (i, w) in words.iter().enumerate() {
            z[at + 2 * i..at + 2 * i + 2].copy_from_slice(&w.to_le_bytes());
        }
    };
    put(0, &[300, 0]);
    put(68, &[0, 11, 0, 1, 2, 0, 0, 0]);
    put(152, &[0, 3, 0, 2, 2, 0, 0, 0]);
    z[168..172].copy_from_slice(&(-60i32).to_le_bytes());
    z
}

unsafe fn zones() {
    section(b"local time to universal");
    unsafe {
        let zone = new_york();
        let at = |month, day, hour| Time { year: 2026, month, weekday: 0, day, hour, minute: 30, second: 0, millis: 0 };
        let mut utc = at(1, 1, 0);
        let mut hour_of = |t: Time| {
            TzSpecificLocalTimeToSystemTime(zone.as_ptr(), &t, &mut utc);
            utc.hour as u64
        };
        check_val(hour_of(at(1, 15, 12)) == 17, b"noon in January is 17:30", hour_of(at(1, 15, 12)));
        check_val(hour_of(at(7, 15, 12)) == 16, b"and in July 16:30", hour_of(at(7, 15, 12)));
        check_val(hour_of(at(3, 8, 1)) == 6, b"half an hour before the change in March", hour_of(at(3, 8, 1)));
        check_val(hour_of(at(3, 8, 3)) == 7, b"and half an hour after", hour_of(at(3, 8, 3)));
        check_val(hour_of(at(11, 1, 0)) == 4, b"before the change in November", hour_of(at(11, 1, 0)));
        check_val(hour_of(at(11, 1, 2)) == 7, b"and after", hour_of(at(11, 1, 2)));
        let (start, mut there, mut back) = (at(9, 9, 9), at(1, 1, 0), at(1, 1, 0));
        SystemTimeToTzSpecificLocalTime(zone.as_ptr(), &start, &mut there);
        TzSpecificLocalTimeToSystemTime(zone.as_ptr(), &there, &mut back);
        check(back.hour == 9 && back.day == 9 && there.hour == 5, b"there and back again");
    }
}

unsafe fn text() {
    section(b"text compared and folded");
    unsafe {
        let ordinal = |a: &[u16], b: &[u16], fold| CompareStringOrdinal(a.as_ptr(), -1, b.as_ptr(), -1, fold);
        check(ordinal(w!("abc"), w!("abd"), 0) == 1 && ordinal(w!("b"), w!("abc"), 0) == 3
              && ordinal(w!("a"), w!("B"), 0) == 3 && ordinal(w!("a"), w!("B"), 1) == 1
              && ordinal(w!("ReadMe"), w!("README"), 1) == 2 && ordinal(w!("ab"), w!("abc"), 1) == 1,
              b"CompareStringOrdinal");
        check(CompareStringOrdinal([0xE9u16, 0].as_ptr(), -1, [0xC9u16, 0].as_ptr(), -1, 1) == 2, b"past ASCII too");
        check(lstrcmpW(w!("same").as_ptr(), w!("same").as_ptr()) == 0
              && lstrcmpiW(w!("SAME").as_ptr(), w!("same").as_ptr()) == 0
              && lstrcmpiW(w!("apple").as_ptr(), w!("Banana").as_ptr()) == -1
              && lstrcmpiA(c"Banana".as_ptr() as *const u8, c"apple".as_ptr() as *const u8) == 1
              && lstrcmpW(null(), w!("a").as_ptr()) == -1, b"lstrcmpW, lstrcmpiW and lstrcmpiA");
        let digits = [0x0661u16, 0xFF19, b'x' as u16, 0];
        let mut out = [0u16; 8];
        let n = FoldStringW(0x80, digits.as_ptr(), -1, out.as_mut_ptr(), 8);
        check_val(n == 4 && wide_eq(out.as_ptr(), "19x"), b"FoldStringW: Arabic and full-width digits", n as u64);
        let (mut count, mut room, mut names) = (0, 0, [0u16; 200]);
        let sized = GetUserPreferredUILanguages(8, &mut count, null_mut(), &mut room);
        let ok = sized != 0 && room <= 200
            && GetUserPreferredUILanguages(8, &mut count, names.as_mut_ptr(), &mut room) != 0;
        check_val(ok && count >= 1 && names[2] == b'-' as u16 && names[room as usize - 1] == 0 && names[room as usize - 2] == 0,
                  b"GetUserPreferredUILanguages: a list ended by two NULs", room as u64);
    }
}

unsafe fn numbers() {
    section(b"numbers and money as text");
    unsafe {
        let mut out = [0u16; 64];
        let us = w!("en-US");
        let mut n = |value: &[u16], format: *const u8, want: &str| {
            let n = GetNumberFormatEx(us.as_ptr(), 0, value.as_ptr(), format, out.as_mut_ptr(), 64);
            n as usize == want.len() + 1 && wide_eq(out.as_ptr(), want)
        };
        check(n(w!("1234567.891"), null(), "1,234,567.89"), b"1,234,567.89");
        check(n(w!("-999.995"), null(), "-1,000.00"), b"rounding carries: -1,000.00");
        check(n(w!("-0.001"), null(), "0.00"), b"what rounds to nothing has no sign");
        check(n(w!(".5"), null(), "0.50"), b"a leading zero");
        // NUMBERFMT: digits, leading zero, grouping, the point, the comma, (n).
        let india = format(0, 0, 32, 0, 0);
        check(n(w!("123456789.5"), india.as_ptr() as *const u8, "12_34_56_790"), b"grouped as India does, no decimals");
        check(n(w!("-0.25"), format(1, 0, 3, 0, 0).as_ptr() as *const u8, "(;3)"), b"no leading zero, in brackets");
        let mut m = |value: &[u16], format: *const u8, want: &str| {
            let n = GetCurrencyFormatEx(us.as_ptr(), 0, value.as_ptr(), format, out.as_mut_ptr(), 64);
            n as usize == want.len() + 1 && wide_eq(out.as_ptr(), want)
        };
        check(m(w!("1234.5"), null(), "$1,234.50"), b"$1,234.50");
        check(m(w!("-1234.5"), format(2, 1, 3, 8, 3).as_ptr() as *const u8, "-1_234;50 USD"), b"-1_234;50 USD, as asked");
        set_last_error(0);
        check(GetNumberFormatEx(us.as_ptr(), 0, w!("12x").as_ptr(), null(), out.as_mut_ptr(), 64) == 0 && last_error() == 87,
              b"12x is not a number");
        check(GetNumberFormatEx(us.as_ptr(), 0, w!("1234").as_ptr(), null(), null_mut(), 0) == 9, b"how much room 1,234.00 takes");
    }
}

fn format(decimals: u32, zero: u32, grouping: u32, below: u32, above: u32) -> [u64; 6] {
    [
        decimals as u64 | (zero as u64) << 32, grouping as u64,
        w!(";").as_ptr() as u64, w!("_").as_ptr() as u64,
        below as u64 | (above as u64) << 32, w!("USD").as_ptr() as u64,
    ]
}

static CALLED: AtomicU32 = AtomicU32::new(0);
static TIMED_OUT: AtomicU32 = AtomicU32::new(0);

extern "system" fn count_call(_context: *mut c_void, timed_out: u8) {
    if timed_out != 0 { &TIMED_OUT } else { &CALLED }.fetch_add(1, Ordering::SeqCst);
}

fn until(what: &AtomicU32, n: u32) -> bool {
    for _ in 0..200 {
        if what.load(Ordering::SeqCst) >= n {
            return true;
        }
        unsafe { Sleep(10) };
    }
    false
}

unsafe fn waits() {
    section(b"waits that call back");
    unsafe {
        let event = CreateEventW(null_mut(), 0, 0, null());
        let mut wait = null_mut();
        check(RegisterWaitForSingleObject(&mut wait, event, count_call as usize, null_mut(), u32::MAX, 0) != 0,
              b"RegisterWaitForSingleObject");
        SetEvent(event);
        let once = until(&CALLED, 1);
        SetEvent(event);
        check(once && until(&CALLED, 2), b"called for each signal");
        check(UnregisterWaitEx(wait, -1isize as Handle) != 0, b"UnregisterWaitEx, waiting");
        SetEvent(event);
        Sleep(60);
        check_val(CALLED.load(Ordering::SeqCst) == 2, b"and not called after", CALLED.load(Ordering::SeqCst) as u64);

        let quiet = CreateEventW(null_mut(), 0, 0, null());
        RegisterWaitForSingleObject(&mut wait, quiet, count_call as usize, null_mut(), 30, 8);
        let timed = until(&TIMED_OUT, 1);
        Sleep(120);
        check_val(timed && TIMED_OUT.load(Ordering::SeqCst) == 1, b"once, for the time running out", TIMED_OUT.load(Ordering::SeqCst) as u64);
        let over = CreateEventW(null_mut(), 0, 0, null());
        UnregisterWaitEx(wait, over);
        check(WaitForSingleObject(over, 2000) == 0, b"and an event says when it is over");
        for h in [event, quiet, over] {
            CloseHandle(h);
        }
    }
}

#[repr(C)]
struct Counted {
    length: u16,
    room: u16,
    text: *const u16,
}

#[repr(C)]
struct Attributes {
    length: u32,
    root: Handle,
    name: *const Counted,
    attributes: u32,
    security: usize,
    quality: usize,
}

fn attributes(root: Handle, name: &Counted) -> Attributes {
    // OBJ_CASE_INSENSITIVE.
    Attributes { length: 48, root, name, attributes: 0x40, security: 0, quality: 0 }
}

fn counted(text: &[u16]) -> Counted {
    let n = (text.len() - 1) as u16 * 2;
    Counted { length: n, room: n + 2, text: text.as_ptr() }
}

/// ntdll by address, as `chrome_elf.dll` has it: there is no import
/// library for these.
unsafe fn keys() {
    section(b"the registry by ntdll's names");
    type FormatPath = unsafe extern "system" fn(*mut Counted) -> i32;
    type Create = unsafe extern "system" fn(*mut Handle, u32, *const Attributes, u32, *const Counted, u32, *mut u32) -> i32;
    type Open = unsafe extern "system" fn(*mut Handle, u32, *const Attributes, u32) -> i32;
    type Set = unsafe extern "system" fn(Handle, *const Counted, u32, u32, *const u8, u32) -> i32;
    type Query = unsafe extern "system" fn(Handle, *const Counted, u32, *mut u8, u32, *mut u32) -> i32;
    type One = unsafe extern "system" fn(Handle) -> i32;
    unsafe {
        let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr() as *const u8);
        let at = |name: &core::ffi::CStr| GetProcAddress(ntdll, name.as_ptr() as *const u8);
        let all = [at(c"RtlFormatCurrentUserKeyPath"), at(c"NtCreateKey"), at(c"NtOpenKeyEx"), at(c"NtSetValueKey"),
                   at(c"NtQueryValueKey"), at(c"NtDeleteKey"), at(c"NtClose")];
        if !check(all.iter().all(|p| !p.is_null()), b"all seven are there") {
            return;
        }
        let format: FormatPath = core::mem::transmute(all[0]);
        let create: Create = core::mem::transmute(all[1]);
        let open: Open = core::mem::transmute(all[2]);
        let set: Set = core::mem::transmute(all[3]);
        let query: Query = core::mem::transmute(all[4]);
        let delete: One = core::mem::transmute(all[5]);
        let close: One = core::mem::transmute(all[6]);

        const ALL_ACCESS: u32 = 0xF003F;
        let mut user = Counted { length: 0, room: 0, text: null() };
        check(format(&mut user) == 0 && user.length > 40, b"RtlFormatCurrentUserKeyPath");
        let mut home = null_mut();
        let status = open(&mut home, ALL_ACCESS, &attributes(null_mut(), &user), 0);
        if !check_val(status == 0, b"NtOpenKeyEx of this user's key", status as u32 as u64) {
            return;
        }
        let (mut key, mut how) = (null_mut(), 0);
        let name = counted(w!("Software\\MuninnApiTest"));
        let status = create(&mut key, ALL_ACCESS, &attributes(home, &name), 0, null(), 0, &mut how);
        check_val(status == 0 && how == 1, b"NtCreateKey under it: made", status as u32 as u64);
        let (mut again, mut how) = (null_mut(), 0);
        create(&mut again, ALL_ACCESS, &attributes(home, &name), 0, null(), 0, &mut how);
        check(how == 2 && close(again) == 0, b"a second time: opened");
        let value = counted(w!("Number"));
        check(set(key, &value, 0, 4, 77u32.to_le_bytes().as_ptr(), 4) == 0, b"NtSetValueKey");
        let mut out = [0u32; 16];
        let mut need = 0;
        let into = out.as_mut_ptr() as *mut u8;
        let status = query(key, &value, 2, into, 64, &mut need);
        check_val(status == 0 && need == 16 && out[1] == 4 && out[2] == 4 && out[3] == 77,
                  b"NtQueryValueKey, the partial form", status as u32 as u64);
        let status = query(key, &value, 1, into, 64, &mut need);
        check_val(status == 0 && out[1] == 4 && out[3] == 4 && out[4] == 12 && out[out[2] as usize / 4] == 77,
                  b"and the full one", need as u64);
        let status = query(key, &value, 2, into, 12, &mut need);
        check_val(status == 0x8000_0005u32 as i32 && need == 16, b"too little room: STATUS_BUFFER_OVERFLOW", status as u32 as u64);
        let status = query(key, &counted(w!("Absent")), 2, into, 64, &mut need);
        check_val(status == 0xC000_0034u32 as i32, b"no such value: STATUS_OBJECT_NAME_NOT_FOUND", status as u32 as u64);
        check(delete(key) == 0 && close(key) == 0, b"NtDeleteKey, NtClose");
        let status = open(&mut key, ALL_ACCESS, &attributes(home, &name), 0);
        check_val(status == 0xC000_0034u32 as i32, b"and it is gone", status as u32 as u64);
        let event = CreateEventW(null_mut(), 0, 0, null());
        check(close(event) == 0 && close(home) == 0, b"NtClose of an event, and of the user's key");
        if ours() {
            check(close(home) == 0xC000_0008u32 as i32, b"closed twice: STATUS_INVALID_HANDLE");
        }
    }
}

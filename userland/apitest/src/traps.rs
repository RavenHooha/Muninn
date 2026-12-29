//! Instructions that stop a program: what each arrives as. Every answer
//! expected here is the one Windows 11 gave when this was run there.

use crate::{check, check_val, section, Handle};
use core::arch::asm;
use core::ffi::c_void;
use core::ptr::{null, null_mut};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn AddVectoredExceptionHandler(first: u32, f: unsafe extern "system" fn(*const Pointers) -> i32) -> Handle;
    fn RemoveVectoredExceptionHandler(h: Handle) -> u32;
    fn DebugBreak();
    fn GetCommandLineW() -> *const u16;
    fn GetModuleFileNameW(module: Handle, into: *mut u16, room: u32) -> u32;
    fn CreateProcessW(app: *const u16, line: *mut u16, pa: *const c_void, ta: *const c_void, inherit: i32,
                      flags: u32, env: *const c_void, dir: *const u16, si: *mut u32, pi: *mut Handle) -> i32;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn GetExitCodeProcess(h: Handle, code: *mut u32) -> i32;
    fn CloseHandle(h: Handle) -> i32;
}

#[repr(C)]
struct Pointers {
    record: *const Record,
    context: *mut u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Record {
    code: u32,
    flags: u32,
    inner: usize,
    address: usize,
    parameters: u32,
    information: [usize; 15],
}

const NOTHING: Record = Record { code: 0, flags: 0, inner: 0, address: 0, parameters: 0, information: [0; 15] };

static mut SEEN: Record = NOTHING;
static mut RIP: usize = 0;
/// How long the instruction is, to go on past it.
static mut LENGTH: usize = 0;

unsafe extern "system" fn note(p: *const Pointers) -> i32 {
    unsafe {
        let rip = (*p).context.add(0xF8) as *mut usize;
        SEEN = *(*p).record;
        RIP = rip.read();
        rip.write(rip.read() + LENGTH);
    }
    -1 // EXCEPTION_CONTINUE_EXECUTION
}

/// Runs those bytes with `rcx` as given and says what came of it, and
/// whether the exception and the context both name the instruction.
macro_rules! trapped {
    ($length:literal, $rcx:expr, $($byte:literal),+) => {{
        let at: usize;
        SEEN = NOTHING;
        LENGTH = $length;
        asm!("lea {at}, [rip + 2f]", "2:", concat!(".byte ", $($byte, ","),+, "0x90"),
             at = out(reg) at, in("rcx") $rcx, out("rax") _, out("rdx") _, out("xmm0") _);
        let seen = SEEN;
        (seen, seen.address == at && RIP == at)
    }};
}

/// The copy of this program that ends itself with `__fastfail`.
pub fn child() {
    unsafe {
        let line = GetCommandLineW();
        let mut n = 0;
        // Volatile, or the compiler makes a call to `wcslen` of it.
        while line.add(n).read_volatile() != 0 {
            n += 1;
        }
        let word = crate::w!("/fastfail");
        if n > 9 && (0..9).all(|i| line.add(n - 9 + i).read_unaligned() == word[i]) {
            AddVectoredExceptionHandler(1, note);
            LENGTH = 2;
            asm!("int 0x29", in("ecx") 7);
            crate::ExitProcess(3)
        }
    }
}

pub fn run() {
    section(b"traps: what an instruction that stops a program arrives as");
    unsafe {
        let h = AddVectoredExceptionHandler(1, note);

        let (r, there) = trapped!(1, 0usize, "0xCC");
        check_val(r.code == 0x8000_0003, b"int3 is EXCEPTION_BREAKPOINT", r.code as u64);
        check(there, b"  at the int3 itself, in the record and in Rip");
        check(r.parameters == 1 && r.information[0] == 0, b"  with one parameter, zero");
        SEEN = NOTHING;
        LENGTH = 1;
        DebugBreak();
        let code = SEEN.code;
        check_val(code == 0x8000_0003, b"DebugBreak is the same", code as u64);

        let (r, there) = trapped!(1, 0usize, "0xF4");
        check_val(r.code == 0xC000_0096 && there && r.parameters == 0, b"hlt is EXCEPTION_PRIV_INSTRUCTION", r.code as u64);
        let (r, there) = trapped!(2, 0usize, "0x0F", "0x32");
        check_val(r.code == 0xC000_0096 && there, b"  and rdmsr", r.code as u64);
        let (r, there) = trapped!(1, 0usize, "0xEC");
        check_val(r.code == 0xC000_0096 && there, b"  and in al, dx", r.code as u64);
        let (r, there) = trapped!(3, 0usize, "0x0F", "0x20", "0xC0");
        check_val(r.code == 0xC000_0096 && there, b"  and mov rax, cr0", r.code as u64);

        let far = 1usize << 63;
        let (r, there) = trapped!(3, far, "0x48", "0x8B", "0x01");
        check_val(r.code == 0xC000_0005 && there, b"reading an address no page can have: EXCEPTION_ACCESS_VIOLATION", r.code as u64);
        check_val(r.parameters == 2 && r.information[0] == 0 && r.information[1] == usize::MAX,
                  b"  a read, at -1", r.information[1] as u64);
        let (r, _) = trapped!(3, far, "0x48", "0x89", "0x01");
        check_val(r.code == 0xC000_0005 && r.information[0] == 0 && r.information[1] == usize::MAX,
                  b"  and writing it says the same", r.information[0] as u64);
        let buffer = [0u128; 2];
        let (r, there) = trapped!(3, buffer.as_ptr() as usize + 1, "0x0F", "0x28", "0x01");
        check_val(r.code == 0xC000_0005 && there && r.information[1] == usize::MAX,
                  b"movaps from an odd address: the same", r.code as u64);
        RemoveVectoredExceptionHandler(h);

        let mut line = [0u16; 300];
        line[0] = b'"' as u16;
        let n = GetModuleFileNameW(null_mut(), line.as_mut_ptr().add(1), 260) as usize;
        for (i, &c) in b"\" /fastfail".iter().enumerate() {
            line[n + 1 + i] = c as u16;
        }
        let mut si = [0u32; 26];
        si[0] = 104;
        let mut pi = [null_mut(); 3];
        let ok = CreateProcessW(null(), line.as_mut_ptr(), null(), null(), 0, 0, null(), null(), si.as_mut_ptr(), pi.as_mut_ptr());
        if check(ok != 0, b"a copy of this program that ends itself with __fastfail") {
            let mut code = 0u32;
            WaitForSingleObject(pi[0], 30_000);
            GetExitCodeProcess(pi[0], &mut code);
            check_val(code == 0xC000_0409, b"  ends with STATUS_STACK_BUFFER_OVERRUN, its handler never asked", code as u64);
            CloseHandle(pi[0]);
            CloseHandle(pi[1]);
        }
    }
}

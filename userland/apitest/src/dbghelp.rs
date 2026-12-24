//! dbghelp's stack walk and symbol names, and psapi's module list.
//!
//! What IL2CPP and the Unity player call to write a stack trace: walk
//! the stack with `StackWalk64`, name each address with `SymFromAddr`,
//! and turn decorated C++ names back into C++. The walk is checked on
//! this program's own stack, which has a known shape - this function,
//! its callers, and an end. The names are checked on a library whose
//! exports are known: psapi.dll, a real PE image (kernel32 is Muninn's
//! shim, which has no export table to name anything from). The module
//! list is checked against what the program already knows about itself.

use core::ffi::c_void;

use crate::{check, check_val, last_error, section, Handle};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RtlCaptureContext(context: *mut u8);
    fn GetCurrentProcess() -> Handle;
    fn GetCurrentThread() -> Handle;
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn LoadLibraryA(name: *const u8) -> Handle;
    fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
}

type FunctionTableAccess = unsafe extern "system" fn(Handle, u64) -> *mut c_void;
type GetModuleBase = unsafe extern "system" fn(Handle, u64) -> u64;

#[link(name = "dbghelp", kind = "raw-dylib")]
unsafe extern "system" {
    fn SymInitialize(process: Handle, search: *const u8, invade: i32) -> i32;
    fn SymCleanup(process: Handle) -> i32;
    fn SymGetOptions() -> u32;
    fn SymSetOptions(options: u32) -> u32;
    fn SymFromAddr(process: Handle, at: u64, displacement: *mut u64, info: *mut u8) -> i32;
    fn SymGetModuleBase64(process: Handle, at: u64) -> u64;
    fn SymFunctionTableAccess64(process: Handle, at: u64) -> *mut c_void;
    fn SymGetModuleInfo64(process: Handle, at: u64, info: *mut u8) -> i32;
    fn SymGetLineFromAddr64(process: Handle, at: u64, displacement: *mut u32, line: *mut u8) -> i32;
    fn StackWalk64(
        machine: u32, process: Handle, thread: Handle, frame: *mut u8, context: *mut u8,
        read: *const c_void, table: Option<FunctionTableAccess>, module: Option<GetModuleBase>,
        translate: *const c_void,
    ) -> i32;
    fn UnDecorateSymbolName(name: *const u8, out: *mut u8, room: u32, flags: u32) -> u32;
}

#[link(name = "psapi", kind = "raw-dylib")]
unsafe extern "system" {
    fn EnumProcessModules(process: Handle, modules: *mut Handle, bytes: u32, needed: *mut u32) -> i32;
    fn GetModuleBaseNameW(process: Handle, module: Handle, into: *mut u16, room: u32) -> u32;
    fn GetModuleInformation(process: Handle, module: Handle, info: *mut ModuleInfo, bytes: u32) -> i32;
}

#[repr(C)]
struct ModuleInfo {
    base: *mut c_void,
    size: u32,
    entry: *mut c_void,
}

#[repr(C, align(16))]
struct Context([u8; 0x4D0]);

const IMAGE_FILE_MACHINE_AMD64: u32 = 0x8664;
const UNDNAME_COMPLETE: u32 = 0;
const UNDNAME_NAME_ONLY: u32 = 0x1000;
const ERROR_INVALID_ADDRESS: u32 = 487;
const SYM_EXPORT: u32 = 4;

pub fn run() {
    section(b"dbghelp and psapi");
    let process = unsafe { GetCurrentProcess() };
    check(unsafe { SymInitialize(process, core::ptr::null(), 1) } != 0,
          b"SymInitialize(GetCurrentProcess(), NULL, TRUE) succeeds");
    let options = unsafe { SymGetOptions() };
    check(unsafe { SymSetOptions(options | 0x10) } == options | 0x10 && unsafe { SymGetOptions() } == options | 0x10,
          b"SymSetOptions stores the options word and SymGetOptions returns it");
    unsafe { SymSetOptions(options) };
    walk(process);
    names(process);
    undecorate();
    modules(process);
    check(unsafe { SymCleanup(process) } != 0, b"SymCleanup succeeds");
}

/// Walks this program's own stack from here. Not inlined, so that there
/// is a frame of its own below its caller's.
#[inline(never)]
fn walk(process: Handle) {
    let mut context = Context([0; 0x4D0]);
    let mut frame = [0u64; 33];
    unsafe { RtlCaptureContext(context.0.as_mut_ptr()) };
    let rip = u64::from_le_bytes(context.0[0xF8..0x100].try_into().unwrap());
    let rsp = u64::from_le_bytes(context.0[0x98..0xA0].try_into().unwrap());
    let rbp = u64::from_le_bytes(context.0[0xA0..0xA8].try_into().unwrap());
    // AddrPC, AddrFrame and AddrStack, each flat (mode 3 in the third
    // 32-bit word of an ADDRESS64).
    frame[0] = rip;
    frame[1] = 3 << 32;
    frame[4] = rbp;
    frame[5] = 3 << 32;
    frame[6] = rsp;
    frame[7] = 3 << 32;
    let program = unsafe { GetModuleHandleW(core::ptr::null()) } as u64;
    let mut count = 0u32;
    let mut ended = false;
    let mut first_pc = 0u64;
    let mut first_return = 0u64;
    let mut second_pc = 0u64;
    let mut rising = true;
    let mut last_stack = 0u64;
    while count < 64 {
        let ok = unsafe {
            StackWalk64(IMAGE_FILE_MACHINE_AMD64, process, GetCurrentThread(),
                        frame.as_mut_ptr() as *mut u8, context.0.as_mut_ptr(), core::ptr::null(),
                        Some(SymFunctionTableAccess64), Some(SymGetModuleBase64), core::ptr::null())
        };
        if ok == 0 {
            ended = true;
            break;
        }
        let (pc, back, stack) = (frame[0], frame[2], frame[6]);
        if count == 0 {
            first_pc = pc;
            first_return = back;
        } else {
            if count == 1 {
                second_pc = pc;
            }
            rising &= stack > last_stack;
        }
        last_stack = stack;
        count += 1;
    }
    check_val(count >= 2, b"StackWalk64 walks at least two frames of this program's stack", count as u64);
    check(ended, b"StackWalk64 returns FALSE at the end of the stack instead of going on");
    check_val(first_pc == rip, b"the first frame is where RtlCaptureContext was called from", first_pc);
    check_val(unsafe { SymGetModuleBase64(process, first_pc) } == program,
              b"SymGetModuleBase64 places that frame in the program", first_pc);
    check_val(first_return != 0 && first_return == second_pc,
              b"each frame's return address is the next frame's instruction pointer", first_return);
    check(rising, b"every frame is higher on the stack than the one before");
}

fn symbol_info() -> [u64; 48] {
    // SYMBOL_INFO with room for a 256-character name: SizeOfStruct 88
    // (the structure without the name) and MaxNameLen at 80.
    let mut info = [0u64; 48];
    info[0] = 88;
    info[10] = 256;
    info
}

fn name_of(info: &[u64; 48]) -> &[u8] {
    let bytes = unsafe { core::slice::from_raw_parts(info.as_ptr() as *const u8, 48 * 8) };
    let len = u32::from_le_bytes(bytes[76..80].try_into().unwrap()) as usize;
    &bytes[84..84 + len.min(256)]
}

fn names(process: Handle) {
    let psapi = unsafe { LoadLibraryA(b"psapi.dll\0".as_ptr()) };
    let enumerate = unsafe { GetProcAddress(psapi, b"EnumProcessModules\0".as_ptr()) } as u64;
    let enumerate_ex = unsafe { GetProcAddress(psapi, b"EnumProcessModulesEx\0".as_ptr()) } as u64;
    check(!psapi.is_null() && enumerate != 0 && enumerate_ex != 0,
          b"psapi.dll loads and exports EnumProcessModules and EnumProcessModulesEx");
    if enumerate == 0 || enumerate_ex == 0 {
        return;
    }

    let mut info = symbol_info();
    let mut displacement = u64::MAX;
    let ok = unsafe { SymFromAddr(process, enumerate, &mut displacement, info.as_mut_ptr() as *mut u8) };
    check(ok != 0 && name_of(&info) == b"EnumProcessModules" && displacement == 0,
          b"SymFromAddr names psapi!EnumProcessModules, displacement 0");
    check_val(info[7] == enumerate, b"... and its SYMBOL_INFO Address is the function's", info[7]);

    // EnumProcessModulesEx checks its filter before calling on, so it is
    // longer than five bytes and +5 is inside it.
    let mut info = symbol_info();
    let mut displacement = 0u64;
    let ok = unsafe { SymFromAddr(process, enumerate_ex + 5, &mut displacement, info.as_mut_ptr() as *mut u8) };
    check(ok != 0 && name_of(&info) == b"EnumProcessModulesEx" && displacement == 5,
          b"SymFromAddr on EnumProcessModulesEx + 5 names it, displacement 5");

    check_val(unsafe { SymGetModuleBase64(process, enumerate) } == psapi as u64,
              b"SymGetModuleBase64 of an export is its module's handle", psapi as u64);

    // IMAGEHLP_MODULE64, the current size.
    let mut module = [0u64; 1680 / 8];
    module[0] = 1680;
    let ok = unsafe { SymGetModuleInfo64(process, enumerate, module.as_mut_ptr() as *mut u8) };
    let bytes = unsafe { core::slice::from_raw_parts(module.as_ptr() as *const u8, 1680) };
    let sym_type = u32::from_le_bytes(bytes[32..36].try_into().unwrap());
    check(ok != 0 && module[1] == psapi as u64 && sym_type == SYM_EXPORT
              && bytes[36..41].eq_ignore_ascii_case(b"psapi") && bytes[41] == 0,
          b"SymGetModuleInfo64: psapi's base, module name \"psapi\", symbols from its exports");

    let mut info = symbol_info();
    let ok = unsafe { SymFromAddr(process, 0x10, core::ptr::null_mut(), info.as_mut_ptr() as *mut u8) };
    check(ok == 0 && last_error() == 126, b"SymFromAddr of an address in no module fails with ERROR_MOD_NOT_FOUND");

    let mut line = [0u64; 5];
    let mut line_displacement = 0u32;
    let ok = unsafe {
        SymGetLineFromAddr64(process, enumerate, &mut line_displacement, line.as_mut_ptr() as *mut u8)
    };
    check(ok == 0 && last_error() == ERROR_INVALID_ADDRESS,
          b"SymGetLineFromAddr64 refuses with ERROR_INVALID_ADDRESS: there is no line information");
}

fn undecorated(name: &[u8], flags: u32, want: &[u8]) -> bool {
    let mut out = [0u8; 128];
    let n = unsafe { UnDecorateSymbolName(name.as_ptr(), out.as_mut_ptr(), out.len() as u32, flags) } as usize;
    n == want.len() && &out[..n] == want && out[n] == 0
}

fn undecorate() {
    check(undecorated(b"?foo@bar@@QEAAHH@Z\0", UNDNAME_NAME_ONLY, b"bar::foo"),
          b"UnDecorateSymbolName(?foo@bar@@QEAAHH@Z, NAME_ONLY) is bar::foo");
    check(undecorated(b"?foo@bar@@QEAAHH@Z\0", UNDNAME_COMPLETE, b"public: int __cdecl bar::foo(int) __ptr64"),
          b"... and in full, public: int __cdecl bar::foo(int) __ptr64");
    check(undecorated(b"?f@@YAXPEBDAEAVfoo@@@Z\0", UNDNAME_COMPLETE,
                      b"void __cdecl f(char const * __ptr64,class foo & __ptr64)"),
          b"UnDecorateSymbolName of a global function taking a pointer and a reference");
    check(undecorated(b"??1?$vector@H@std@@QEAA@XZ\0", UNDNAME_NAME_ONLY, b"std::vector<int>::~vector<int>"),
          b"UnDecorateSymbolName of a template class's destructor");
    check(undecorated(b"il2cpp_init\0", UNDNAME_COMPLETE, b"il2cpp_init"),
          b"UnDecorateSymbolName hands back an undecorated name unchanged");
}

fn modules(process: Handle) {
    let mut list = [core::ptr::null_mut::<c_void>(); 64];
    let mut needed = 0u32;
    let ok = unsafe { EnumProcessModules(process, list.as_mut_ptr(), (64 * 8) as u32, &mut needed) };
    let program = unsafe { GetModuleHandleW(core::ptr::null()) };
    check(ok != 0 && needed >= 8 && list[0] == program,
          b"psapi EnumProcessModules lists the program first, at GetModuleHandleW(NULL)");
    if ok == 0 {
        return;
    }
    let mut name = [0u16; 260];
    let n = unsafe { GetModuleBaseNameW(process, program, name.as_mut_ptr(), 260) } as usize;
    let tail: [u16; 4] = [b'.' as u16, b'e' as u16, b'x' as u16, b'e' as u16];
    let ends_exe = n > 4 && name[n - 4..n].iter().zip(tail).all(|(&c, t)| c | 0x20 == t | 0x20);
    check(ends_exe, b"GetModuleBaseNameW of the program ends in .exe");
    let mut info = ModuleInfo { base: core::ptr::null_mut(), size: 0, entry: core::ptr::null_mut() };
    let ok = unsafe {
        GetModuleInformation(process, program, &mut info, core::mem::size_of::<ModuleInfo>() as u32)
    };
    check_val(ok != 0 && info.base == program && info.size != 0,
              b"GetModuleInformation of the program: its base and a size", info.size as u64);
}

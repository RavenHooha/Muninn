//! The application model: an unpackaged program asking for its package
//! identity and app policy, through the API set names a runtime imports
//! them by. The expected codes and lengths are what Windows 11 gives an
//! unpackaged process for the same calls.

use crate::{check, section, w, wide_eq, Handle};
use core::ffi::c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetModuleHandleA(name: *const u8) -> Handle;
    fn LoadLibraryA(name: *const u8) -> Handle;
    fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
    fn GetCurrentProcess() -> Handle;
}

#[link(name = "api-ms-win-appmodel-runtime-l1-1-0", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCurrentPackageFullName(length: *mut u32, name: *mut u16) -> u32;
    fn GetCurrentPackageFamilyName(length: *mut u32, name: *mut u16) -> u32;
    fn GetCurrentPackagePath(length: *mut u32, path: *mut u16) -> u32;
    fn GetCurrentPackageId(length: *mut u32, buffer: *mut u8) -> u32;
    fn GetCurrentPackageInfo(flags: u32, length: *mut u32, buffer: *mut u8, count: *mut u32) -> u32;
    fn GetCurrentApplicationUserModelId(length: *mut u32, id: *mut u16) -> u32;
    fn GetPackageFullName(process: Handle, length: *mut u32, name: *mut u16) -> u32;
    fn GetApplicationUserModelId(process: Handle, length: *mut u32, id: *mut u16) -> u32;
    fn PackageFamilyNameFromFullName(full: *const u16, length: *mut u32, family: *mut u16) -> u32;
    fn PackageNameAndPublisherIdFromFamilyName(family: *const u16, nl: *mut u32, name: *mut u16,
                                               pl: *mut u32, publisher: *mut u16) -> u32;
    fn GetPackagesByPackageFamily(family: *const u16, count: *mut u32, names: *mut *mut u16,
                                  length: *mut u32, buffer: *mut u16) -> u32;
    fn OpenPackageInfoByFullName(full: *const u16, reserved: u32, reference: *mut *mut c_void) -> u32;
}

#[link(name = "api-ms-win-appmodel-runtime-l1-1-1", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetPackageFullNameFromToken(token: Handle, length: *mut u32, name: *mut u16) -> u32;
    fn GetPackagePathByFullName(full: *const u16, length: *mut u32, path: *mut u16) -> u32;
    fn VerifyPackageFullName(name: *const u16) -> u32;
    fn VerifyPackageFamilyName(name: *const u16) -> u32;
    fn VerifyApplicationUserModelId(id: *const u16) -> u32;
    fn FormatApplicationUserModelId(family: *const u16, app: *const u16, length: *mut u32, id: *mut u16) -> u32;
    fn ParseApplicationUserModelId(id: *const u16, fl: *mut u32, family: *mut u16, al: *mut u32, app: *mut u16) -> u32;
}

#[link(name = "api-ms-win-appmodel-runtime-l1-1-2", kind = "raw-dylib")]
unsafe extern "system" {
    fn AppPolicyGetProcessTerminationMethod(token: Handle, into: *mut i32) -> u32;
    fn AppPolicyGetThreadInitializationType(token: Handle, into: *mut i32) -> u32;
    fn AppPolicyGetWindowingModel(token: Handle, into: *mut i32) -> u32;
    fn AppPolicyGetClrCompat(token: Handle, into: *mut i32) -> u32;
    fn AppPolicyGetShowDeveloperDiagnostic(token: Handle, into: *mut i32) -> u32;
    fn AppPolicyGetLifecycleManagement(token: Handle, into: *mut i32) -> u32;
    fn AppPolicyGetMediaFoundationCodecLoading(token: Handle, into: *mut i32) -> u32;
    fn AppPolicyGetCreateFileAccess(token: Handle, into: *mut i32) -> u32;
}

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_NO_TOKEN: u32 = 1008;
const ERROR_NOT_FOUND: u32 = 1168;
const APPMODEL_ERROR_NO_PACKAGE: u32 = 15700;
const APPMODEL_ERROR_NO_APPLICATION: u32 = 15703;

fn token(v: isize) -> Handle {
    v as Handle
}

pub fn run() {
    section(b"appmodel: an unpackaged program's identity");
    unsafe {
        let mut buf = [0u16; 64];
        let mut length = 0u32;
        check(GetCurrentPackageFullName(&mut length, core::ptr::null_mut()) == APPMODEL_ERROR_NO_PACKAGE && length == 0,
              b"GetCurrentPackageFullName: APPMODEL_ERROR_NO_PACKAGE, the length left at 0");
        length = 64;
        check(GetCurrentPackageFullName(&mut length, buf.as_mut_ptr()) == APPMODEL_ERROR_NO_PACKAGE && length == 64,
              b"  with a buffer: the same, the length left as it was");
        length = 123;
        check(GetCurrentPackageFullName(&mut length, core::ptr::null_mut()) == ERROR_INVALID_PARAMETER,
              b"  a length with no buffer: ERROR_INVALID_PARAMETER");
        check(GetCurrentPackageFullName(core::ptr::null_mut(), core::ptr::null_mut()) == ERROR_INVALID_PARAMETER,
              b"  no length at all: ERROR_INVALID_PARAMETER");
        length = 0;
        check(GetCurrentPackageFamilyName(&mut length, core::ptr::null_mut()) == APPMODEL_ERROR_NO_PACKAGE
              && GetCurrentPackagePath(&mut length, core::ptr::null_mut()) == APPMODEL_ERROR_NO_PACKAGE
              && GetCurrentPackageId(&mut length, core::ptr::null_mut()) == APPMODEL_ERROR_NO_PACKAGE,
              b"GetCurrentPackageFamilyName, Path, Id: APPMODEL_ERROR_NO_PACKAGE");
        check(GetCurrentPackageInfo(0x10, &mut length, core::ptr::null_mut(), core::ptr::null_mut())
              == APPMODEL_ERROR_NO_PACKAGE,
              b"GetCurrentPackageInfo: APPMODEL_ERROR_NO_PACKAGE");
        check(GetCurrentApplicationUserModelId(&mut length, core::ptr::null_mut()) == APPMODEL_ERROR_NO_APPLICATION,
              b"GetCurrentApplicationUserModelId: APPMODEL_ERROR_NO_APPLICATION");
        check(GetPackageFullName(GetCurrentProcess(), &mut length, core::ptr::null_mut()) == APPMODEL_ERROR_NO_PACKAGE,
              b"GetPackageFullName(this process): APPMODEL_ERROR_NO_PACKAGE");
        check(GetApplicationUserModelId(core::ptr::null_mut(), &mut length, core::ptr::null_mut())
              == ERROR_INVALID_PARAMETER,
              b"GetApplicationUserModelId(no process): ERROR_INVALID_PARAMETER");
        check(GetPackageFullNameFromToken(token(-6), &mut length, core::ptr::null_mut()) == APPMODEL_ERROR_NO_PACKAGE,
              b"GetPackageFullNameFromToken(the effective token): APPMODEL_ERROR_NO_PACKAGE");
        check(GetPackageFullNameFromToken(token(-5), &mut length, core::ptr::null_mut()) == ERROR_NO_TOKEN,
              b"  the thread's own token, which nothing impersonates into: ERROR_NO_TOKEN");
        check(GetPackageFullNameFromToken(token(1234), &mut length, core::ptr::null_mut()) == ERROR_INVALID_HANDLE,
              b"  a handle that is no token: ERROR_INVALID_HANDLE");

        section(b"appmodel: app policy, as a desktop program");
        let mut v = -99i32;
        check(AppPolicyGetProcessTerminationMethod(token(-6), &mut v) == 0 && v == 0,
              b"AppPolicyGetProcessTerminationMethod: ExitProcess (0)");
        v = -99;
        check(AppPolicyGetThreadInitializationType(token(-6), &mut v) == 0 && v == 0,
              b"AppPolicyGetThreadInitializationType: None (0)");
        v = -99;
        check(AppPolicyGetWindowingModel(token(-4), &mut v) == 0 && v == 2,
              b"AppPolicyGetWindowingModel: ClassicDesktop (2)");
        v = -99;
        check(AppPolicyGetClrCompat(token(-6), &mut v) == 0 && v == 1, b"AppPolicyGetClrCompat: ClassicDesktop (1)");
        v = -99;
        check(AppPolicyGetShowDeveloperDiagnostic(token(-6), &mut v) == 0 && v == 1,
              b"AppPolicyGetShowDeveloperDiagnostic: ShowUI (1)");
        let mut a = -99;
        let mut b = -99;
        let mut c = -99;
        check(AppPolicyGetLifecycleManagement(token(-6), &mut a) == 0 && a == 0
              && AppPolicyGetMediaFoundationCodecLoading(token(-6), &mut b) == 0 && b == 0
              && AppPolicyGetCreateFileAccess(token(-6), &mut c) == 0 && c == 0,
              b"AppPolicyGetLifecycleManagement, MediaFoundationCodecLoading, CreateFileAccess: 0 each");
        v = -99;
        check(AppPolicyGetProcessTerminationMethod(token(-5), &mut v) == 0xD000_007C && v == 0,
              b"  the thread's own token: STATUS_NO_TOKEN as an HRESULT, the answer zeroed");
        check(AppPolicyGetProcessTerminationMethod(token(-6), core::ptr::null_mut()) == ERROR_INVALID_PARAMETER,
              b"  nowhere to answer: ERROR_INVALID_PARAMETER");

        // The C runtime's way in: load the set by name, look it up.
        let set = LoadLibraryA(b"api-ms-win-appmodel-runtime-l1-1-2.dll\0".as_ptr());
        let k32 = GetModuleHandleA(b"kernel32.dll\0".as_ptr());
        let name = b"AppPolicyGetProcessTerminationMethod\0".as_ptr();
        let by_set = if set.is_null() { core::ptr::null_mut() } else { GetProcAddress(set, name) };
        check(!by_set.is_null() && by_set == GetProcAddress(k32, name),
              b"LoadLibrary(\"api-ms-win-appmodel-runtime-l1-1-2.dll\") + GetProcAddress finds kernel32's function");

        section(b"appmodel: identities taken apart and put together");
        check(VerifyPackageFullName(w!("Foo_1.0.0.0_x64__8wekyb3d8bbwe").as_ptr()) == 0
              && VerifyPackageFullName(w!("F-o.o_65535.0.0.0_X64_res_8WEKYB3D8BBWE").as_ptr()) == 0,
              b"VerifyPackageFullName: two good names");
        check(VerifyPackageFullName(w!("Foo_1.0.0_x64__8wekyb3d8bbwe").as_ptr()) == ERROR_INVALID_PARAMETER
              && VerifyPackageFullName(w!("Foo_1.0.0.0_amd64__8wekyb3d8bbwe").as_ptr()) == ERROR_INVALID_PARAMETER
              && VerifyPackageFullName(w!("Foo_1.0.0.0_x64__8wekyb3d8bbwi").as_ptr()) == ERROR_INVALID_PARAMETER
              && VerifyPackageFullName(w!("Fo_1.0.0.0_x64__8wekyb3d8bbwe").as_ptr()) == ERROR_INVALID_PARAMETER,
              b"  three version parts, amd64, an 'i' in the publisher, a two-letter name: refused");
        check(VerifyPackageFamilyName(w!("Foo_8wekyb3d8bbwe").as_ptr()) == 0
              && VerifyPackageFamilyName(w!("Foo_1.0.0.0_x64__8wekyb3d8bbwe").as_ptr()) == ERROR_INVALID_PARAMETER,
              b"VerifyPackageFamilyName");
        check(VerifyApplicationUserModelId(w!("Foo_8wekyb3d8bbwe!App.x").as_ptr()) == 0
              && VerifyApplicationUserModelId(w!("Foo_8wekyb3d8bbwe!A-b").as_ptr()) == ERROR_INVALID_PARAMETER,
              b"VerifyApplicationUserModelId");
        let mut length = 64u32;
        check(PackageFamilyNameFromFullName(w!("Foo_1.0.0.0_x64_res_8wekyb3d8bbwe").as_ptr(), &mut length, buf.as_mut_ptr())
              == 0 && length == 18 && wide_eq(buf.as_ptr(), "Foo_8wekyb3d8bbwe"),
              b"PackageFamilyNameFromFullName: \"Foo_8wekyb3d8bbwe\", 18");
        length = 5;
        check(PackageFamilyNameFromFullName(w!("Foo_1.0.0.0_x64_res_8wekyb3d8bbwe").as_ptr(), &mut length, buf.as_mut_ptr())
              == ERROR_INSUFFICIENT_BUFFER && length == 18,
              b"  too short: ERROR_INSUFFICIENT_BUFFER, the length needed");
        let mut other = [0u16; 32];
        let (mut nl, mut pl) = (64u32, 32u32);
        check(PackageNameAndPublisherIdFromFamilyName(w!("Foo_8wekyb3d8bbwe").as_ptr(), &mut nl, buf.as_mut_ptr(),
                                                      &mut pl, other.as_mut_ptr()) == 0
              && nl == 4 && pl == 14 && wide_eq(buf.as_ptr(), "Foo") && wide_eq(other.as_ptr(), "8wekyb3d8bbwe"),
              b"PackageNameAndPublisherIdFromFamilyName: \"Foo\" and \"8wekyb3d8bbwe\"");
        length = 64;
        check(FormatApplicationUserModelId(w!("Foo_8wekyb3d8bbwe").as_ptr(), w!("App").as_ptr(), &mut length,
                                           buf.as_mut_ptr()) == 0
              && length == 22 && wide_eq(buf.as_ptr(), "Foo_8wekyb3d8bbwe!App"),
              b"FormatApplicationUserModelId: \"Foo_8wekyb3d8bbwe!App\"");
        let (mut fl, mut al) = (64u32, 32u32);
        check(ParseApplicationUserModelId(w!("Foo_8wekyb3d8bbwe!App").as_ptr(), &mut fl, buf.as_mut_ptr(),
                                          &mut al, other.as_mut_ptr()) == 0
              && fl == 18 && al == 4 && wide_eq(buf.as_ptr(), "Foo_8wekyb3d8bbwe") && wide_eq(other.as_ptr(), "App"),
              b"ParseApplicationUserModelId");

        section(b"appmodel: packages by name (none installed)");
        length = 0;
        check(GetPackagePathByFullName(w!("Foo_1.0.0.0_x64__8wekyb3d8bbwe").as_ptr(), &mut length, core::ptr::null_mut())
              == ERROR_NOT_FOUND,
              b"GetPackagePathByFullName(a well-formed name): ERROR_NOT_FOUND");
        check(GetPackagePathByFullName(w!("x").as_ptr(), &mut length, core::ptr::null_mut()) == ERROR_INVALID_PARAMETER,
              b"  a malformed one: ERROR_INVALID_PARAMETER");
        let mut reference: *mut c_void = core::ptr::null_mut();
        check(OpenPackageInfoByFullName(w!("Foo_1.0.0.0_x64__8wekyb3d8bbwe").as_ptr(), 0, &mut reference)
              == ERROR_NOT_FOUND,
              b"OpenPackageInfoByFullName: ERROR_NOT_FOUND");
        let (mut count, mut size) = (0u32, 0u32);
        check(GetPackagesByPackageFamily(w!("Foo_8wekyb3d8bbwe").as_ptr(), &mut count, core::ptr::null_mut(),
                                         &mut size, core::ptr::null_mut()) == 0 && count == 0 && size == 0,
              b"GetPackagesByPackageFamily: none, success");
    }
}

//! Pins oleaut32's exports to the ordinals Windows gives them.
//!
//! Programs import oleaut32 by number, not by name: Microsoft's
//! `oleaut32.lib` binds every function to its ordinal, and Unity's
//! GameAssembly.dll imports `#2` for `SysAllocString`, `#6` for
//! `SysFreeString` and so on (design/MNM-GAPS.md §2.3). Left to itself
//! the linker numbers exports alphabetically, and `#2` would be whatever
//! sorted second.
//!
//! Each number below was checked against the export table of
//! `C:\Windows\System32\oleaut32.dll` on Windows 11 (build 26300).
//! oleaut32's numbers have not moved since 16-bit OLE 2 - an import
//! library from 1995 still binds them - so these are a promise that can
//! be kept, unlike numbers read off a release that sorts its exports.

const PINNED: &[(&str, u16)] = &[
    ("SysAllocString", 2),
    ("SysReAllocString", 3),
    ("SysAllocStringLen", 4),
    ("SysReAllocStringLen", 5),
    ("SysFreeString", 6),
    ("SysStringLen", 7),
    ("VariantInit", 8),
    ("VariantClear", 9),
    ("VariantCopy", 10),
    ("VariantChangeType", 12),
    ("SafeArrayCreate", 15),
    ("SafeArrayDestroy", 16),
    ("SafeArrayGetDim", 17),
    ("SafeArrayGetElemsize", 18),
    ("SafeArrayGetUBound", 19),
    ("SafeArrayGetLBound", 20),
    ("SafeArrayLock", 21),
    ("SafeArrayUnlock", 22),
    ("SafeArrayAccessData", 23),
    ("SafeArrayUnaccessData", 24),
    ("SafeArrayGetElement", 25),
    ("SafeArrayPutElement", 26),
    ("SafeArrayCopy", 27),
    ("SafeArrayGetVartype", 77),
    ("SysStringByteLen", 149),
    ("SysAllocStringByteLen", 150),
    // A registered type library, which Chromium's accessibility asks for.
    ("LoadRegTypeLib", 162),
    // The thread's error object, which DirectStorage's runtime imports
    // by number (checked against the same export table, 2026-12-23).
    ("GetErrorInfo", 200),
    ("SetErrorInfo", 201),
    ("VarBstrCmp", 314),
    ("SafeArrayCreateVector", 411),
];

/// The two exports that are not oleaut32 functions - the entry point,
/// and the symbol the linker wants from anything using floating point -
/// numbered past the 500 Windows' oleaut32 uses. Left unpinned, the
/// linker gives them the lowest free numbers, and `#11` (Windows'
/// `VariantCopyInd`) became `DllMain`: an import of it would have bound
/// to the wrong function instead of to the loader's trap.
const OUT_OF_THE_WAY: &[(&str, u16)] = &[("DllMain", 1000), ("_fltused", 1001)];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    for (name, ordinal) in PINNED.iter().chain(OUT_OF_THE_WAY) {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name},@{ordinal}");
    }
}

//! API set names: which library answers for `api-ms-win-*.dll`.
//!
//! Windows programs import from names no file carries -
//! `api-ms-win-core-registry-l1-1-0.dll`, `api-ms-win-core-com-l1-1-0.dll`
//! - and Windows' loader substitutes the library its API set schema
//! names (the "host"). `apiset_table.rs` is that schema, read off a
//! Windows 11 machine by tools/apiset.py: every set Windows knows and
//! the host it loads.
//!
//! Windows' host is not always where the functions are here, because
//! Muninn's libraries are split the way the classic ones were rather
//! than the way Windows 8 re-split them. So the answer is the host,
//! translated:
//!
//! - kernel32, kernelbase, ntdll and kernel.appcore are the shim, which
//!   is all four (the application model's runtime set is kernel.appcore's
//!   on Windows and the shim's appmodel.rs here).
//! - Three families Windows moved into kernelbase are still where they
//!   started here, and go there: the registry (advapi32's), version
//!   resources (version.dll's) and event tracing's provider half
//!   (advapi32's - on Windows ntdll has it and advapi32 forwards).
//! - sechost's sets are advapi32's here (services, SIDs, the event-trace
//!   consumer - the functions advapi32 exported before sechost existed
//!   and still forwards), gdi32full's are gdi32's, winmmbase's winmm's,
//!   ucrtbase's msvcrt's, coml2's ole32's.
//! - The WinRT buffer set is wintypes.dll's on Windows; there is no
//!   wintypes here and combase answers it - it holds the rest of the
//!   Windows Runtime's core.
//! - Every other host is loaded by its own name, found or not like any
//!   library.
//!
//! A set with no host in the schema is one Windows names and does not
//! implement on that edition, and it is absent here too. A name that is
//! not in the schema at all and starts `api-ms-win-core-` goes to the
//! shim, as every such name did before this table existed - a set newer
//! than the schema is far more likely to be kernelbase's than anyone
//! else's. `ApiSetQueryApiSetPresence` reports such a name as absent,
//! because it is not one the schema knows.

use alloc::string::String;

use crate::apiset_table::SETS;

/// Where an API set's functions are here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Host {
    /// The kernel32 shim.
    Shim,
    /// A library, by file name.
    Library(&'static str),
    /// Named by the schema with no implementation behind it.
    Absent,
}

/// Whether a name is an API set name at all: Windows treats exactly the
/// `api-` and `ext-` prefixes as such.
pub fn is_set_name(lower: &str) -> bool {
    lower.starts_with("api-") || lower.starts_with("ext-")
}

/// The part of a set name Windows matches on: no directory, no `.dll`,
/// and nothing from the last hyphen on.
fn key(lower: &str) -> Option<&str> {
    let bare = lower.rsplit(['\\', '/']).next().unwrap_or(lower);
    let stem = bare.strip_suffix(".dll").unwrap_or(bare);
    let cut = stem.rfind('-')?;
    Some(&stem[..cut])
}

/// The schema's own answer: the host Windows loads, if the set is in it.
pub fn windows_host(lower: &str) -> Option<&'static str> {
    if !is_set_name(lower) {
        return None;
    }
    let k = key(lower)?;
    SETS.binary_search_by(|(name, _)| (*name).cmp(k)).ok().map(|i| SETS[i].1)
}

/// The families that live in a different library here than Windows'
/// schema says, by the start of their key.
const HERE_INSTEAD: &[(&str, Host)] = &[
    ("api-ms-win-core-registry-l1-", Host::Library("advapi32.dll")),
    ("api-ms-win-core-version-l1-", Host::Library("version.dll")),
    ("api-ms-win-core-versionansi-l1-", Host::Library("version.dll")),
    ("api-ms-win-eventing-provider-l1-", Host::Library("advapi32.dll")),
    ("api-ms-win-core-winrt-robuffer-l1-", Host::Library("combase.dll")),
];

/// A Windows host, as the library that answers for it here.
fn translate(host: &'static str) -> Host {
    match host {
        "" => Host::Absent,
        "kernel32.dll" | "kernelbase.dll" | "ntdll.dll" | "kernel.appcore.dll" => Host::Shim,
        "sechost.dll" => Host::Library("advapi32.dll"),
        "gdi32full.dll" => Host::Library("gdi32.dll"),
        "winmmbase.dll" => Host::Library("winmm.dll"),
        "ucrtbase.dll" => Host::Library("msvcrt.dll"),
        "coml2.dll" => Host::Library("ole32.dll"),
        other => Host::Library(other),
    }
}

/// Where a set's functions are here, or `None` for a name that is not
/// an API set (or is one nothing here knows and is not a core set).
pub fn host(lower: &str) -> Option<Host> {
    if !is_set_name(lower) {
        return None;
    }
    if let Some(k) = key(lower) {
        for (start, h) in HERE_INSTEAD {
            if k.starts_with(start) {
                return Some(*h);
            }
        }
    }
    match windows_host(lower) {
        Some(h) => Some(translate(h)),
        None if lower.starts_with("api-ms-win-core-") => Some(Host::Shim),
        None => None,
    }
}

/// Whether a set is present here, as `ApiSetQueryApiSetPresence` means
/// it: in the schema, with a host this system has - the shim, or a
/// library that is on the disk.
pub fn present(lower: &str) -> bool {
    if windows_host(lower).is_none() {
        return false;
    }
    match host(lower) {
        Some(Host::Shim) => true,
        Some(Host::Library(name)) => crate::dllpath::open_library(name).is_some(),
        _ => false,
    }
}

/// `SYS_LIBRARY` 8: what a name is to the loader. 0 - not a set name
/// (or an unknown one), 1 - the shim (the library Windows hosts the set
/// in, in `out`), 2 - a library (its file name in `out`), 3 - a set with
/// no host here. Bit 8 is set when the set is
/// present in the sense of `present`, bit 9 when the schema names it.
pub fn query(lower: &str, out: &mut String) -> u64 {
    let presence = if present(lower) { 0x100 } else { 0 }
        | if windows_host(lower).is_some() { 0x200 } else { 0 };
    match host(lower) {
        None => 0,
        Some(Host::Shim) => {
            // Which of the three the shim stands for Windows hosts it in:
            // the shim gives a program that library's handle.
            out.push_str(windows_host(lower).unwrap_or("kernelbase.dll"));
            1 | presence
        }
        Some(Host::Library(name)) => {
            out.push_str(name);
            2 | presence
        }
        Some(Host::Absent) => 3 | presence,
    }
}

/// Boot check: the substitutions the game's libraries depend on.
pub fn self_check() -> bool {
    let cases: &[(&str, Option<Host>)] = &[
        ("api-ms-win-core-registry-l1-1-0.dll", Some(Host::Library("advapi32.dll"))),
        ("api-ms-win-core-com-l1-1-0.dll", Some(Host::Library("combase.dll"))),
        ("api-ms-win-core-threadpool-l1-2-0.dll", Some(Host::Shim)),
        ("api-ms-win-core-io-l1-1-0.dll", Some(Host::Shim)),
        ("api-ms-win-core-version-l1-1-1.dll", Some(Host::Library("version.dll"))),
        ("api-ms-win-eventing-provider-l1-1-0.dll", Some(Host::Library("advapi32.dll"))),
        ("api-ms-win-core-winrt-robuffer-l1-1-0.dll", Some(Host::Library("combase.dll"))),
        ("api-ms-win-core-winrt-string-l1-1-0.dll", Some(Host::Library("combase.dll"))),
        ("api-ms-win-shcore-scaling-l1-1-1.dll", Some(Host::Library("shcore.dll"))),
        ("api-ms-win-appmodel-runtime-l1-1-2.dll", Some(Host::Shim)),
        ("kernel32.dll", None),
    ];
    cases.iter().all(|(name, want)| host(name) == *want)
}

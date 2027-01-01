//! Where a library is looked for, in Windows' order.
//!
//! Every library used to be looked for by bare name in the root of each
//! volume. That is where Muninn keeps its own libraries, and it was the
//! only place. A Unity game keeps `UnityPlayer.dll`, `GameAssembly.dll`
//! and `baselib.dll` beside its executable and its plug-ins under
//! `<game>_Data\Plugins\x86_64\`, and loads some of them by full path -
//! none of which a root-only search can find.
//!
//! The order, with Windows' safe search mode (the default since XP SP2):
//!
//! 1. A name with a directory in it is that file and nothing else - but
//!    `<Windows>\System32` is where programs take the system directory to
//!    be without asking, so a path in there means Muninn's own library of
//!    that name, if there is one.
//! 2. A known DLL - Windows' `KnownDLLs` list - comes from the system
//!    directory, never from beside the program. Windows does this so a
//!    program cannot carry its own `user32.dll`; here it also keeps a
//!    game's folder from shadowing a library Muninn implements.
//! 3. The program's own directory.
//! 4. The directory of a library loaded by full path, for that library's
//!    own imports (what `LOAD_WITH_ALTERED_SEARCH_PATH` asks for; given
//!    here whether or not it was asked, because a plug-in's imports
//!    beside it are the common case and nothing else would find them).
//! 5. The directory `SetDllDirectoryW` named, if any.
//! 6. The system directory: the root of each volume, as before.
//!
//! The current directory and `PATH` are not searched yet, which Windows
//! does last. Both are the program's, in its own memory.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use crate::lock::Mutex;

/// What a process searches beyond the system directory.
#[derive(Clone, Default)]
struct Dirs {
    program: String,
    set: Option<String>,
    /// The files of the program's private assemblies, each with the
    /// folder its assembly's manifest is in (`private_files`).
    private: Vec<(String, String)>,
}

/// By process id. Written when a process is laid out, read by every
/// library load it makes afterwards, removed when it is released.
static BY_PROCESS: Mutex<BTreeMap<u64, Dirs>> = Mutex::new(BTreeMap::new());

/// Searches in progress on a particular kernel thread, which is how the
/// loader is told about a search without every function between here
/// and it growing an argument: while a program is being laid out there
/// is no process to look it up by yet, and while a library is loaded by
/// full path its directory is wanted only for that load.
struct Context {
    thread: u64,
    program: Option<String>,
    /// A library asked for by full path: its bare name and where it is.
    exact: Option<(String, String)>,
    /// That library's directory, for its imports.
    beside: Option<String>,
    /// The program's private assemblies' files, while it is laid out.
    private: Vec<(String, String)>,
}

static CONTEXTS: Mutex<Vec<Context>> = Mutex::new(Vec::new());

fn me() -> u64 {
    crate::thread::current_handle().as_u64()
}

/// The directory part of a kernel path (`\Games\MnM\mnm.exe` ->
/// `\Games\MnM`), empty for a name with no directory.
pub fn directory_of(path: &str) -> &str {
    match path.rfind(['\\', '/']) {
        Some(at) => &path[..at],
        None => "",
    }
}

/// The last part of a path.
pub fn file_of(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// Removes the context it set when dropped, so a search that returns
/// early cannot leave one behind.
pub struct Scope(u64);

impl Drop for Scope {
    fn drop(&mut self) {
        let mut c = CONTEXTS.lock();
        if let Some(at) = c.iter().rposition(|x| x.thread == self.0) {
            c.remove(at);
        }
    }
}

/// For the length of the returned scope, library searches on this thread
/// are for a program at `exe` - used around laying a program out, before
/// the process exists.
pub fn laying_out(exe: &str) -> Scope {
    let thread = me();
    CONTEXTS.lock().push(Context {
        thread,
        program: Some(String::from(directory_of(exe))),
        exact: None,
        beside: None,
        private: Vec::new(),
    });
    Scope(thread)
}

/// The files of the private assemblies a program's manifest names, each
/// with the folder it is to be taken from: what Windows calls the
/// program's activation context, as far as libraries go.
///
/// For an assembly `X` with no public key, Windows looks beside the
/// program for `X.manifest` and then for `X\X.manifest` (and, before
/// both, in folders named for a language, and for `X.dll` with the
/// manifest inside it - neither looked for here). The files the first
/// one found lists are the assembly's, and are in the folder it is in.
/// `exe` is the program's path; `manifest` what its own manifest says.
pub fn private_files(exe: &str, manifest: &str) -> Vec<(String, String)> {
    let here = directory_of(exe);
    let mut out: Vec<(String, String)> = Vec::new();
    for name in crate::manifest::depends_on(manifest) {
        let places = [
            (alloc::format!("{}\\{}.manifest", here, name), String::from(here)),
            (alloc::format!("{}\\{}\\{}.manifest", here, name, name), alloc::format!("{}\\{}", here, name)),
        ];
        let Some((bytes, folder)) = places.into_iter().find_map(|(path, folder)| {
            let size = crate::vfs::stat_size(&path).filter(|(directory, _)| !*directory)?.1;
            if size as usize > crate::manifest::LONGEST {
                return None;
            }
            crate::vfs::read(&path).map(|b| (b, folder))
        }) else {
            crate::log_println!("  {} depends on its own assembly \"{}\", and no manifest of that name is \
                beside it or in a folder of that name: its files are looked for as any others are",
                file_of(exe), name);
            continue;
        };
        let files = crate::manifest::files(&crate::manifest::text(&bytes));
        crate::log_println!("  {} depends on its own assembly \"{}\": {} file(s) of it are taken from {}",
            file_of(exe), name, files.len(), folder);
        for f in files {
            if !out.iter().any(|(have, _)| have.eq_ignore_ascii_case(&f)) {
                out.push((f, folder.clone()));
            }
        }
    }
    out
}

/// Gives the program being laid out on this thread its private
/// assemblies' files, before its imports are looked for.
pub fn private(files: Vec<(String, String)>) {
    let thread = me();
    if let Some(c) = CONTEXTS.lock().iter_mut().rev().find(|x| x.thread == thread && x.program.is_some()) {
        c.private = files;
    }
}

/// For the length of the returned scope, `name` is the file at `path`,
/// and the libraries it imports are looked for beside it as well.
pub fn loading_from(path: &str) -> Scope {
    let thread = me();
    CONTEXTS.lock().push(Context {
        thread,
        program: None,
        exact: Some((String::from(file_of(path)), String::from(path))),
        beside: Some(String::from(directory_of(path))),
        private: Vec::new(),
    });
    Scope(thread)
}

/// Remembers where a process's program is, and the private assemblies'
/// files it was laid out with on this thread.
pub fn adopt(process: u64, exe: &str) {
    let thread = me();
    let private = CONTEXTS.lock().iter().rev()
        .find(|x| x.thread == thread && x.program.is_some())
        .map(|x| x.private.clone())
        .unwrap_or_default();
    BY_PROCESS.lock().insert(process, Dirs { program: String::from(directory_of(exe)), set: None, private });
}

/// Forgets a process that is gone.
pub fn forget(process: u64) {
    BY_PROCESS.lock().remove(&process);
}

/// `SetDllDirectoryW`: one extra directory for the calling process, or
/// none (`None` restores the default order).
pub fn set_directory(dir: Option<&str>) -> bool {
    let Some(p) = crate::process::current() else { return false };
    let mut by = BY_PROCESS.lock();
    let d = by.entry(p.id).or_default();
    d.set = dir.map(|s| String::from(s.trim_end_matches(['\\', '/'])));
    true
}

/// What `GetDllDirectoryW` answers.
pub fn directory() -> Option<String> {
    let p = crate::process::current()?;
    BY_PROCESS.lock().get(&p.id)?.set.clone()
}

/// Windows' `KnownDLLs` (HKLM\System\CurrentControlSet\Control\Session
/// Manager\KnownDLLs on Windows 10 and 11), lower case, without `.dll`.
/// Always from the system directory.
const KNOWN: &[&str] = &[
    "advapi32", "clbcatq", "combase", "comdlg32", "coml2", "difxapi", "gdi32", "gdiplus",
    "imagehlp", "imm32", "kernel32", "kernelbase", "msctf", "msvcrt", "normaliz", "nsi",
    "ntdll", "ole32", "oleaut32", "psapi", "rpcrt4", "sechost", "setupapi", "shcore",
    "shell32", "shlwapi", "user32", "wldap32", "wow64", "wow64win", "ws2_32",
];

pub fn is_known(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".dll").unwrap_or(&lower);
    KNOWN.contains(&stem)
}

/// The directories to look in for `name`, in order, as kernel paths;
/// an empty string is "the system directory" (volume roots).
pub fn search_order(name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if name.contains(['\\', '/']) {
        out.push(String::from(directory_of(name)));
        return out;
    }
    if !is_known(name) {
        let thread = me();
        let (program, beside) = {
            let c = CONTEXTS.lock();
            let program = c.iter().rev().find(|x| x.thread == thread && x.program.is_some())
                .and_then(|x| x.program.clone());
            let beside: Vec<String> = c.iter().rev()
                .filter(|x| x.thread == thread)
                .filter_map(|x| x.beside.clone())
                .collect();
            (program, beside)
        };
        let process = crate::process::current().and_then(|p| BY_PROCESS.lock().get(&p.id).cloned());
        // While laying a program out the current process is the parent,
        // whose directories are not the child's: the context wins.
        let program = program.or_else(|| process.as_ref().map(|d| d.program.clone()));
        if let Some(p) = program.filter(|p| !p.is_empty()) {
            out.push(p);
        }
        out.extend(beside.into_iter().filter(|b| !b.is_empty()));
        if let Some(set) = process.and_then(|d| d.set).filter(|s| !s.is_empty()) {
            out.push(set);
        }
    }
    out.push(String::new());
    let mut unique: Vec<String> = Vec::new();
    for d in out {
        if !unique.iter().any(|u| u.eq_ignore_ascii_case(&d)) {
            unique.push(d);
        }
    }
    unique
}

/// Whether a path is what `%SystemRoot%\System32\<file>` comes to, the
/// Windows directory being the root of a volume or `\Windows` on one.
/// Chromium asks for `avrt.dll` that way. Where a Windows partition is
/// there, that file is Microsoft's, which cannot run here.
pub fn in_system32(path: &str) -> bool {
    let dir = directory_of(path);
    let dir = dir.split_once(':').map_or(dir, |(_, rest)| rest);
    ["\\system32", "\\windows\\system32"].iter().any(|s| {
        dir.len() == s.len() && dir.chars().zip(s.chars()).all(|(a, b)| a.eq_ignore_ascii_case(&b) || a == '/' && b == '\\')
    })
}

/// Finds and opens a library: the open file and the path it is at. It is
/// not read here - the loader reads its headers and sections where they
/// lie (`image::Source`).
pub fn open_library(name: &str) -> Option<(crate::image::Source, String)> {
    // Asked for by full path in this load: that file, whatever else
    // shares its name.
    let thread = me();
    let exact = CONTEXTS.lock().iter().rev()
        .filter(|x| x.thread == thread)
        .find_map(|x| x.exact.clone().filter(|(n, _)| n.eq_ignore_ascii_case(name)));
    if let Some((_, path)) = exact {
        if in_system32(&path) {
            if let Some(s) = crate::image::Source::open(name) {
                return Some((s, String::from(name)));
            }
        }
        return crate::image::Source::open(&path).map(|s| (s, path));
    }
    // A file of one of the program's own assemblies: from that assembly's
    // folder, before anywhere else - which is the only place Google's
    // Chrome keeps `chrome_elf.dll`. A known library is the system's
    // whatever a manifest says.
    if !name.contains(['\\', '/']) && !is_known(name) {
        let laying = CONTEXTS.lock().iter().rev()
            .find(|x| x.thread == thread && x.program.is_some())
            .map(|x| x.private.clone());
        let private = laying.or_else(|| {
            crate::process::current().and_then(|p| BY_PROCESS.lock().get(&p.id).map(|d| d.private.clone()))
        }).unwrap_or_default();
        if let Some((_, folder)) = private.iter().find(|(file, _)| file.eq_ignore_ascii_case(name)) {
            let path = alloc::format!("{}\\{}", folder, name);
            if let Some(s) = crate::image::Source::open(&path) {
                return Some((s, path));
            }
        }
    }
    for dir in search_order(name) {
        let path = if dir.is_empty() || name.contains(['\\', '/']) {
            String::from(name)
        } else {
            alloc::format!("{}\\{}", dir, name)
        };
        if let Some(s) = crate::image::Source::open(&path) {
            return Some((s, path));
        }
    }
    None
}

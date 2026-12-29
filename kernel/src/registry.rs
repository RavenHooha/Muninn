//! The registry: a tree of keys, each holding named values.
//!
//! In the kernel rather than in `advapi32`, for two reasons that both
//! matter. It is one tree for the whole machine - two programs reading
//! the same key must see the same thing, and a per-process copy is not a
//! registry - and it outlives the programs that wrote it, so it has to
//! be written down somewhere a process going away does not take with it.
//!
//! Flat, not nested. Every key is stored under its whole path and the
//! tree is implied by those paths, so creating `A\B\C` makes one entry
//! rather than three and enumerating A's subkeys means looking for paths
//! that begin with `A\` and have one component more. That is the wrong
//! shape for a registry with a hundred thousand keys and the right one
//! for this, where the alternative is a tree of allocations to get a
//! handful of settings out of.
//!
//! Case-insensitive, because Windows is and a program that wrote
//! `Software` and reads `SOFTWARE` expects its value back.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// The kinds a value can be. Only the first few mean anything here; the
/// rest are carried through untouched, which is what a registry is for -
/// it stores what it is given.
pub const REG_NONE: u32 = 0;
pub const REG_SZ: u32 = 1;
pub const REG_EXPAND_SZ: u32 = 2;
pub const REG_BINARY: u32 = 3;
pub const REG_DWORD: u32 = 4;
pub const REG_MULTI_SZ: u32 = 7;
pub const REG_QWORD: u32 = 11;

#[derive(Clone)]
pub struct Value {
    pub name: String,
    pub kind: u32,
    pub data: Vec<u8>,
}

#[derive(Clone)]
pub struct Key {
    pub path: String,
    pub values: Vec<Value>,
}

static TREE: crate::lock::Mutex<Vec<Key>> = crate::lock::Mutex::new(Vec::new());
/// Whether anything has changed since it was last written down.
static CHANGED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

const FILE: &str = "REGISTRY.DAT";
const MAGIC: &[u8; 8] = b"MUNINNR1";

/// Paths are compared without case and with either separator, because
/// programs are inconsistent about both and a registry that treats
/// `Software/X` as a different key from `SOFTWARE\X` is a registry that
/// loses things.
fn tidy(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut last_was_separator = true;
    for c in path.chars() {
        let c = if c == '/' { '\\' } else { c };
        if c == '\\' {
            if last_was_separator {
                continue;
            }
            last_was_separator = true;
        } else {
            last_was_separator = false;
        }
        out.push(c);
    }
    while out.ends_with('\\') {
        out.pop();
    }
    out
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.eq_ignore_ascii_case(b)
}

/// Whether there is such a key.
///
/// The roots always are, and so is every key above one that was made:
/// `create` writes down only the key it was asked for, and a program that
/// makes `...\Software\Maker\Program` and then opens `...\Software\Maker`
/// finds it, as on Windows, where the parents are made on the way.
pub fn exists(path: &str) -> bool {
    const ROOTS: [&str; 5] = ["HKEY_CLASSES_ROOT", "HKEY_CURRENT_USER", "HKEY_LOCAL_MACHINE",
                              "HKEY_USERS", "HKEY_CURRENT_CONFIG"];
    let path = tidy(path);
    if path.is_empty() {
        return false;
    }
    if ROOTS.iter().any(|r| r.eq_ignore_ascii_case(&path)) {
        return true;
    }
    let tree = TREE.lock();
    tree.iter().any(|k| {
        let (a, b) = (k.path.as_bytes(), path.as_bytes());
        a.len() >= b.len() && a[..b.len()].eq_ignore_ascii_case(b) && (a.len() == b.len() || a[b.len()] == b'\\')
    })
}

/// Makes a key, and says whether it had to.
pub fn create(path: &str) -> bool {
    let path = tidy(path);
    if path.is_empty() {
        return false;
    }
    let mut tree = TREE.lock();
    if tree.iter().any(|k| same(&k.path, &path)) {
        return false;
    }
    tree.push(Key { path, values: Vec::new() });
    CHANGED.store(true, core::sync::atomic::Ordering::Relaxed);
    true
}

/// Removes a key, but not one with subkeys - which is what Windows does,
/// and is the behaviour a program that deletes its own settings relies
/// on to not delete somebody else's.
pub fn remove(path: &str) -> bool {
    let path = tidy(path);
    let prefix = alloc::format!("{}\\", path);
    let mut tree = TREE.lock();
    if tree
        .iter()
        .any(|k| k.path.len() > prefix.len() && k.path[..prefix.len()].eq_ignore_ascii_case(&prefix))
    {
        return false;
    }
    let before = tree.len();
    tree.retain(|k| !same(&k.path, &path));
    let went = tree.len() != before;
    if went {
        CHANGED.store(true, core::sync::atomic::Ordering::Relaxed);
    }
    went
}

pub fn set(path: &str, name: &str, kind: u32, data: &[u8]) -> bool {
    let path = tidy(path);
    if path.is_empty() {
        return false;
    }
    let mut tree = TREE.lock();
    let at = match tree.iter().position(|k| same(&k.path, &path)) {
        Some(at) => at,
        None => {
            // Setting a value in a key that does not exist makes it,
            // which saves every caller a create it would otherwise have
            // to do first.
            tree.push(Key { path: path.clone(), values: Vec::new() });
            tree.len() - 1
        }
    };
    let key = &mut tree[at];
    let value = Value { name: name.to_string(), kind, data: data.to_vec() };
    match key.values.iter().position(|v| same(&v.name, name)) {
        Some(found) => key.values[found] = value,
        None => key.values.push(value),
    }
    CHANGED.store(true, core::sync::atomic::Ordering::Relaxed);
    true
}

pub fn get(path: &str, name: &str) -> Option<(u32, Vec<u8>)> {
    let path = tidy(path);
    let tree = TREE.lock();
    let key = tree.iter().find(|k| same(&k.path, &path))?;
    let value = key.values.iter().find(|v| same(&v.name, name))?;
    Some((value.kind, value.data.clone()))
}

pub fn remove_value(path: &str, name: &str) -> bool {
    let path = tidy(path);
    let mut tree = TREE.lock();
    let Some(key) = tree.iter_mut().find(|k| same(&k.path, &path)) else {
        return false;
    };
    let before = key.values.len();
    key.values.retain(|v| !same(&v.name, name));
    let went = key.values.len() != before;
    if went {
        CHANGED.store(true, core::sync::atomic::Ordering::Relaxed);
    }
    went
}

/// The nth subkey of a path - its name only, not its whole path, which
/// is what `RegEnumKeyEx` hands back.
pub fn subkey(path: &str, index: usize) -> Option<String> {
    let path = tidy(path);
    let prefix = if path.is_empty() {
        String::new()
    } else {
        alloc::format!("{}\\", path)
    };
    let tree = TREE.lock();
    let mut seen: Vec<String> = Vec::new();
    for key in tree.iter() {
        if key.path.len() <= prefix.len()
            || !key.path[..prefix.len()].eq_ignore_ascii_case(&prefix)
        {
            continue;
        }
        // The next component, and only keys one level down count - but
        // a key two levels down implies the one between it and here, so
        // that counts too.
        let rest = &key.path[prefix.len()..];
        let component = match rest.find('\\') {
            Some(at) => &rest[..at],
            None => rest,
        };
        if !seen.iter().any(|s| same(s, component)) {
            seen.push(component.to_string());
        }
    }
    seen.get(index).cloned()
}

pub fn value_at(path: &str, index: usize) -> Option<(String, u32, Vec<u8>)> {
    let path = tidy(path);
    let tree = TREE.lock();
    let key = tree.iter().find(|k| same(&k.path, &path))?;
    let value = key.values.get(index)?;
    Some((value.name.clone(), value.kind, value.data.clone()))
}

/// How many subkeys and how many values, which `RegQueryInfoKey` wants.
pub fn counts(path: &str) -> Option<(usize, usize)> {
    let tidied = tidy(path);
    let values = {
        let tree = TREE.lock();
        tree.iter().find(|k| same(&k.path, &tidied))?.values.len()
    };
    let mut subkeys = 0;
    while subkey(&tidied, subkeys).is_some() {
        subkeys += 1;
    }
    Some((subkeys, values))
}

pub fn keys() -> usize {
    TREE.lock().len()
}

// ---- keeping it ------------------------------------------------------

/// Writes it down, if anything changed.
///
/// Not after every change: a program's startup can set a dozen values
/// and writing the whole file a dozen times to a FAT volume is slower
/// than everything else it does put together. So changes accumulate and
/// are written at poweroff and whenever anybody asks - which means a
/// machine that loses power loses what changed since it booted, and that
/// is a real limitation rather than an oversight.
pub fn save() -> bool {
    if !CHANGED.load(core::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    let tree = TREE.lock();
    let mut out: Vec<u8> = Vec::with_capacity(4096);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(tree.len() as u32).to_le_bytes());
    for key in tree.iter() {
        out.extend_from_slice(&(key.path.len() as u16).to_le_bytes());
        out.extend_from_slice(key.path.as_bytes());
        out.extend_from_slice(&(key.values.len() as u32).to_le_bytes());
        for value in key.values.iter() {
            out.extend_from_slice(&(value.name.len() as u16).to_le_bytes());
            out.extend_from_slice(value.name.as_bytes());
            out.extend_from_slice(&value.kind.to_le_bytes());
            out.extend_from_slice(&(value.data.len() as u32).to_le_bytes());
            out.extend_from_slice(&value.data);
        }
    }
    drop(tree);
    match crate::vfs::write(FILE, &out) {
        Some(_) => {
            CHANGED.store(false, core::sync::atomic::Ordering::Relaxed);
            true
        }
        None => false,
    }
}

/// Reads it back, and says how many keys came in.
///
/// Every length is checked against what is left rather than trusted. A
/// registry file is written by this and could be written by anything,
/// and a truncated one should give up rather than read past its end.
pub fn load() -> usize {
    let Some(data) = crate::vfs::read(FILE) else {
        return 0;
    };
    if data.len() < 12 || &data[..8] != MAGIC {
        return 0;
    }
    let count = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
    let mut at = 12usize;
    let mut tree: Vec<Key> = Vec::with_capacity(count.min(4096));
    let word = |data: &[u8], at: usize| -> Option<usize> {
        let b = data.get(at..at + 2)?;
        Some(u16::from_le_bytes([b[0], b[1]]) as usize)
    };
    let long = |data: &[u8], at: usize| -> Option<usize> {
        let b = data.get(at..at + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    for _ in 0..count.min(4096) {
        let Some(path_length) = word(&data, at) else { break };
        at += 2;
        let Some(path_bytes) = data.get(at..at + path_length) else { break };
        at += path_length;
        let Ok(path) = core::str::from_utf8(path_bytes) else { break };
        let Some(value_count) = long(&data, at) else { break };
        at += 4;
        let mut values = Vec::with_capacity(value_count.min(256));
        let mut ok = true;
        for _ in 0..value_count.min(256) {
            let Some(name_length) = word(&data, at) else { ok = false; break };
            at += 2;
            let Some(name_bytes) = data.get(at..at + name_length) else { ok = false; break };
            at += name_length;
            let Ok(name) = core::str::from_utf8(name_bytes) else { ok = false; break };
            let Some(kind) = long(&data, at) else { ok = false; break };
            at += 4;
            let Some(data_length) = long(&data, at) else { ok = false; break };
            at += 4;
            let Some(bytes) = data.get(at..at + data_length) else { ok = false; break };
            at += data_length;
            values.push(Value {
                name: name.to_string(),
                kind: kind as u32,
                data: bytes.to_vec(),
            });
        }
        tree.push(Key { path: path.to_string(), values });
        if !ok {
            break;
        }
    }
    let read = tree.len();
    *TREE.lock() = tree;
    CHANGED.store(false, core::sync::atomic::Ordering::Relaxed);
    read
}

/// What a fresh machine has in it.
///
/// Not an empty tree. A program asking which version of Windows this is
/// wants an answer, and the honest answer is one that says what this
/// actually is while being shaped the way the question expects.
pub fn seed() {
    const NT: &str =
        "HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
    if get(NT, "ProductName").is_none() {
        set(NT, "ProductName", REG_SZ, b"Muninn\0");
        set(NT, "CurrentVersion", REG_SZ, b"10.0\0");
        set(NT, "CurrentBuild", REG_SZ, b"1\0");
        set(NT, "BuildLab", REG_SZ, b"muninn\0");
    }
    // The machine's name, in the one place it is kept: the DNS host name,
    // where Windows keeps it. kernel32 makes every other form from this -
    // GetComputerName and COMPUTERNAME are it in capitals (the NetBIOS
    // name), gethostname is it as written (userland/kernel32/src/
    // machine.rs). The ComputerName key below is Windows' copy of the
    // NetBIOS name, for a program that reads the registry rather than
    // asking; it is made from the host name and nothing here reads it.
    const TCPIP: &str =
        "HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Services\\Tcpip\\Parameters";
    if get(TCPIP, "Hostname").is_none() {
        set(TCPIP, "Hostname", REG_SZ, b"muninn\0");
    }
    const NAME: &str =
        "HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Control\\ComputerName\\ComputerName";
    if get(NAME, "ComputerName").is_none() {
        if let Some((REG_SZ, host)) = get(TCPIP, "Hostname") {
            // In capitals and at most fifteen characters, as a NetBIOS
            // name is.
            let name = host.split(|&b| b == 0).next().unwrap_or(&[]);
            let mut netbios: Vec<u8> = name[..name.len().min(15)].to_ascii_uppercase();
            netbios.push(0);
            set(NAME, "ComputerName", REG_SZ, &netbios);
        }
    }
    const ENVIRONMENT: &str =
        "HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment";
    if get(ENVIRONMENT, "NUMBER_OF_PROCESSORS").is_none() {
        set(ENVIRONMENT, "NUMBER_OF_PROCESSORS", REG_SZ, b"1\0");
        set(ENVIRONMENT, "PROCESSOR_ARCHITECTURE", REG_SZ, b"AMD64\0");
    }
    // PuTTY asks "Are you sure you want to close this session?" every
    // time its window is closed. Sean asked for it gone (12/21). Set as
    // PuTTY's own default rather than by hiding dialogs, and only when
    // nothing has set it, so a choice saved from PuTTY's settings wins.
    const PUTTY: &str =
        "HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\Default%20Settings";
    if get(PUTTY, "WarnOnClose").is_none() {
        set(PUTTY, "WarnOnClose", REG_DWORD, &0u32.to_le_bytes());
    }
    // The three a program expects to be able to write to without asking.
    create("HKEY_CURRENT_USER\\SOFTWARE");
    create("HKEY_LOCAL_MACHINE\\SOFTWARE");
    create("HKEY_CLASSES_ROOT");
}

/// The name a numbered root goes by, so a path can be made out of one.
pub fn root_name(which: u64) -> Option<&'static str> {
    match which {
        0x8000_0000 => Some("HKEY_CLASSES_ROOT"),
        0x8000_0001 => Some("HKEY_CURRENT_USER"),
        0x8000_0002 => Some("HKEY_LOCAL_MACHINE"),
        0x8000_0003 => Some("HKEY_USERS"),
        0x8000_0005 => Some("HKEY_CURRENT_CONFIG"),
        _ => None,
    }
}

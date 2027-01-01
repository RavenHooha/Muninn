//! A program's manifest, as far as finding its libraries goes.
//!
//! A Windows program can say, in a piece of text carried inside its own
//! file, that it depends on an *assembly*: a named set of files. One with
//! no public key is a private assembly, and is the program's own - Windows
//! looks for it beside the program, in `<name>.manifest` or in a folder
//! `<name>` holding `<name>.manifest`, and the files that manifest lists
//! are then taken from where it was found, before anywhere else is
//! looked in.
//!
//! Google's Chrome is laid out so: `chrome.exe` says it depends on the
//! assembly `159.0.8154.113`, the folder of that name beside it has
//! `159.0.8154.113.manifest`, and that lists `chrome_elf.dll` - which is
//! nowhere else, so a loader that reads no manifests starts the program
//! with that library missing and it ends at its first call into it.
//!
//! What is here is the reading: where the manifest is in a program's
//! file, and what two kinds of manifest say. Where the folders are looked
//! for is the loader's (`dllpath`). Nothing here touches a file, so the
//! build machine can hold it to real manifests (`tools/manifestcheck`).
//!
//! Not read: an assembly with a public key (one of the system's, kept in
//! Windows' own store, which Muninn answers with its own libraries), a
//! manifest in a file beside the program (`<program>.manifest`; Windows
//! takes the one inside first where there is one), and the language
//! folders Windows tries before the plain ones.

use alloc::string::String;
use alloc::vec::Vec;

/// The kind of resource a manifest is (RT_MANIFEST).
const MANIFEST: u32 = 24;
/// No manifest is as long as this; one that says it is, is not read.
pub const LONGEST: usize = 256 << 10;

/// Where a program's manifest is in its resources: its address in the
/// loaded image and its length. `read(offset, into)` fills `into` from
/// that many bytes past the start of the resources, and says whether it
/// could; `size` is how long the resources are.
///
/// The resources are a tree three levels deep - kind, name, language -
/// each level a table of sixteen bytes and then eight a row: what the row
/// is called, and where it leads, the top bit saying that it leads to
/// another table. The first name and the first language of the manifest
/// kind are taken, which for a program is all there is.
pub fn place(size: u32, read: &dyn Fn(u32, &mut [u8]) -> bool) -> Option<(u32, u32)> {
    let word = |at: u32| -> Option<u32> {
        let mut b = [0u8; 4];
        (at.checked_add(4)? <= size && read(at, &mut b)).then(|| u32::from_le_bytes(b))
    };
    let half = |at: u32| -> Option<u32> {
        let mut b = [0u8; 2];
        (at.checked_add(2)? <= size && read(at, &mut b)).then(|| u16::from_le_bytes(b) as u32)
    };
    // The rows of a table: (what it is called, where it leads).
    let rows = |table: u32| -> Option<Vec<(u32, u32)>> {
        let count = half(table.checked_add(12)?)? + half(table.checked_add(14)?)?;
        if count > 4096 {
            return None;
        }
        (0..count).map(|i| {
            let at = table.checked_add(16 + i * 8)?;
            Some((word(at)?, word(at + 4)?))
        }).collect()
    };
    const TABLE: u32 = 1 << 31;
    let kinds = rows(0)?;
    let (_, names) = kinds.into_iter().find(|(id, to)| *id == MANIFEST && to & TABLE != 0)?;
    let (_, languages) = rows(names & !TABLE)?.into_iter().find(|(_, to)| to & TABLE != 0)?;
    let (_, data) = rows(languages & !TABLE)?.into_iter().find(|(_, to)| to & TABLE == 0)?;
    let (rva, length) = (word(data)?, word(data.checked_add(4)?)?);
    (length != 0 && (length as usize) <= LONGEST).then_some((rva, length))
}

/// A manifest's bytes as text: UTF-8, with or without its mark, or
/// UTF-16 with one.
pub fn text(bytes: &[u8]) -> String {
    match bytes {
        [0xFF, 0xFE, rest @ ..] => {
            let units: Vec<u16> = rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&units)
        }
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// What an attribute of an element is set to, in either kind of quote:
/// `name='x'` or `name="x"`, with or without space round the `=`. The
/// attribute's own name and no longer one ending in it (`name`, not
/// `typename`).
fn attribute<'a>(element: &'a str, name: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(at) = element[from..].find(name) {
        let at = from + at;
        from = at + name.len();
        let before = element[..at].chars().next_back();
        if before.is_some_and(|c| !c.is_whitespace()) {
            continue;
        }
        let rest = element[from..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else { continue };
        let rest = rest.trim_start();
        let quote = rest.chars().next().filter(|c| *c == '\'' || *c == '"')?;
        let value = &rest[1..];
        return value.find(quote).map(|end| &value[..end]);
    }
    None
}

/// Every element of one name in a manifest: what is between `<name` and
/// the `>` that closes its opening, which is where its attributes are.
/// The name whole - `<file` is not found in `<fileVersion`.
fn elements<'a>(manifest: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    let mut rest = manifest;
    core::iter::from_fn(move || {
        loop {
            let at = rest.find('<')?;
            let after = &rest[at + 1..];
            let end = after.find('>')?;
            let inside = &after[..end];
            rest = &after[end + 1..];
            // A namespace before the name is not part of it (`asmv3:file`).
            let named = inside.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
            let plain = named.rsplit(':').next().unwrap_or(named);
            if plain == name {
                return Some(&inside[named.len()..]);
            }
        }
    })
}

/// The private assemblies a program's manifest says it depends on, by
/// name: each `assemblyIdentity` inside a `dependentAssembly` that has a
/// name and no public key.
pub fn depends_on(manifest: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = manifest;
    while let Some(at) = rest.find("<dependentAssembly") {
        let inside = &rest[at..];
        let end = inside.find("</dependentAssembly").unwrap_or(inside.len());
        let (block, after) = inside.split_at(end);
        rest = after.get(1..).unwrap_or("");
        for identity in elements(block, "assemblyIdentity") {
            if attribute(identity, "publicKeyToken").is_some() {
                continue;
            }
            if let Some(name) = attribute(identity, "name").filter(|n| plain_name(n)) {
                if !out.iter().any(|o| o.eq_ignore_ascii_case(name)) {
                    out.push(String::from(name));
                }
            }
        }
    }
    out
}

/// The files an assembly's manifest lists: each `file` element's name.
pub fn files(manifest: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for file in elements(manifest, "file") {
        if let Some(name) = attribute(file, "name").filter(|n| plain_name(n)) {
            if !out.iter().any(|o| o.eq_ignore_ascii_case(name)) {
                out.push(String::from(name));
            }
        }
    }
    out
}

/// A name that is one part of a path and nothing more: what an assembly
/// or one of its files may be called. One that climbs out of the
/// program's folder, or names a drive, is not taken.
fn plain_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 255 && name != "." && name != ".."
        && !name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
        && !name.chars().any(|c| c.is_control())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Google Chrome 159's own two manifests, as they are written: the
    /// one in `chrome.exe` (what matters of it) and the one in its
    /// version folder.
    const PROGRAM: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
 <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
 <requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security></trustInfo>
 <dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls"
   version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
 </dependentAssembly></dependency>
 <dependency><dependentAssembly><assemblyIdentity type="win32" name="159.0.8154.113"
   version="159.0.8154.113" language="*"/></dependentAssembly></dependency></assembly>"#;
    const ASSEMBLY: &str = "<assembly\n  xmlns='urn:schemas-microsoft-com:asm.v1' manifestVersion='1.0'>\n  \
        <assemblyIdentity\n      name='159.0.8154.113'\n      version='159.0.8154.113'\n      type='win32'/>\n  \
        <file name='chrome_elf.dll'/>\n</assembly>\n";

    #[test]
    fn a_program_depends_on_its_own_assembly_and_not_on_the_systems() {
        assert_eq!(depends_on(PROGRAM), ["159.0.8154.113"]);
    }

    #[test]
    fn an_assembly_lists_its_files_and_its_own_name_is_not_one() {
        assert_eq!(files(ASSEMBLY), ["chrome_elf.dll"]);
        assert!(depends_on(ASSEMBLY).is_empty());
    }

    #[test]
    fn a_name_that_leaves_the_folder_is_not_taken() {
        let m = "<assembly><file name='..\\\\kernel32.dll'/><file name='c:evil.dll'/><file name=\"ok.dll\"/>\
                 <fileVersion name='not a file'/><asmv3:file name = 'spaced.dll' hash='x'/></assembly>";
        assert_eq!(files(m), ["ok.dll", "spaced.dll"]);
        let d = "<dependentAssembly><assemblyIdentity name='..'/><assemblyIdentity typename='x' name='a/b'/>\
                 <assemblyIdentity name='Mine'/><assemblyIdentity name='mine'/></dependentAssembly>";
        assert_eq!(depends_on(d), ["Mine"]);
    }

    #[test]
    fn text_with_and_without_a_mark() {
        assert_eq!(text(b"<a/>"), "<a/>");
        assert_eq!(text(b"\xEF\xBB\xBF<a/>"), "<a/>");
        assert_eq!(text(&[0xFF, 0xFE, b'<', 0, b'a', 0, b'/', 0, b'>', 0]), "<a/>");
    }

    /// A resource tree with an icon and a manifest in it, built by hand.
    #[test]
    fn the_manifest_is_found_in_a_tree_of_resources() {
        let mut r = alloc::vec![0u8; 0x200];
        let mut put = |at: usize, words: &[u32]| {
            for (i, w) in words.iter().enumerate() {
                r[at + 4 * i..at + 4 * i + 4].copy_from_slice(&w.to_le_bytes());
            }
        };
        // The kinds: no named rows, two numbered - an icon (3) and a manifest (24).
        put(0x00, &[0, 0, 0, 2 << 16, 3, 0x8000_0100, 24, 0x8000_0040]);
        // The manifest's names: one, number 1.
        put(0x40, &[0, 0, 0, 1 << 16, 1, 0x8000_0060]);
        // Its languages: one, 0x409, leading to the data.
        put(0x60, &[0, 0, 0, 1 << 16, 0x409, 0x80]);
        // The data: where, how long, code page, nothing.
        put(0x80, &[0x1234_5000, 1094, 0, 0]);
        let read = |at: u32, into: &mut [u8]| -> bool {
            let at = at as usize;
            at + into.len() <= r.len() && { into.copy_from_slice(&r[at..at + into.len()]); true }
        };
        assert_eq!(place(r.len() as u32, &read), Some((0x1234_5000, 1094)));
        // None of it read past what there is, and none found where there is none.
        assert_eq!(place(0x50, &read), None);
        let empty = [0u8; 16];
        let read = |at: u32, into: &mut [u8]| -> bool {
            let at = at as usize;
            at + into.len() <= empty.len() && { into.copy_from_slice(&empty[at..at + into.len()]); true }
        };
        assert_eq!(place(16, &read), None);
    }
}

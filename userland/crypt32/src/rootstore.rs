//! The roots this machine trusts: the ones its Windows trusts.
//!
//! The source is Windows' own certificate store, read out of the
//! SOFTWARE hive of the Windows installation (`<Windows
//! directory>\System32\config\SOFTWARE`). On the laptop that is the
//! user's Windows partition, read-only, so a program here trusts exactly
//! the authorities his Windows trusts - including any he or his software
//! added, and excluding any Microsoft has since distrusted - and nothing
//! else. In the emulator there is no Windows partition, the Windows
//! directory is C:\, and the hive there is a test one the build writes.
//!
//! Where Windows keeps them (all under HKLM\SOFTWARE):
//!
//! - `Microsoft\SystemCertificates\ROOT\Certificates` - the roots
//!   Windows ships and any added to the machine.
//! - `Microsoft\SystemCertificates\AuthRoot\Certificates` - the roots
//!   of Microsoft's root program that this machine has needed so far.
//!   Windows downloads one the first time a chain needs it and files it
//!   here; one it has never needed is not on the disk and is not
//!   trusted here (the list of all of them, `AuthRoot\AutoUpdate\
//!   EncodedCtl`, names them by hash and does not carry them).
//! - `Policies\Microsoft\SystemCertificates\Root` and
//!   `Microsoft\EnterpriseCertificates\Root` - group policy and
//!   enterprise roots, usually empty.
//! - The same paths with `CA` hold intermediate authorities, used to
//!   complete a chain a server sent incomplete, never as anchors.
//! - The same paths with `Disallowed`, and the certificate trust list in
//!   `AuthRoot\AutoUpdate\DisallowedCertEncodedCtl`, name certificates
//!   Windows refuses to trust whatever signed them.
//!
//! - The same paths with the other names programs open - `MY`, `Trust`,
//!   `TrustedPeople`, `TrustedPublisher`, `SmartCardRoot` - are read for
//!   those who ask, and decide nothing here. A certificate in `MY` may
//!   name a private key; the key is in another file, under Windows' own
//!   protection, and is not usable here.
//!
//! What each user added for themselves is in that user's own hive
//! (`NTUSER.DAT`), which is not read: a root only they trust is not
//! trusted here, and - the way round that matters - a certificate only
//! they distrust is not refused either.
//!
//! Each certificate is a key named for its SHA-1 thumbprint with one
//! value, `Blob`: a list of (property id, 1, length, bytes) records, the
//! certificate itself being property 32. Several properties restrict
//! what a root may be trusted for, and are honoured:
//!
//! - 9 (CERT_ENHKEY_USAGE_PROP_ID): the purposes the root is trusted
//!   for, as a SEQUENCE OF OID. Absent means all; empty means none.
//! - 126 (CERT_NOT_BEFORE_FILETIME_PROP_ID) with 127: certificates
//!   issued under the root on or after this date are not trusted for the
//!   purposes in 127 (for all, when 127 is absent). This is how
//!   Microsoft distrusts an authority's new certificates while leaving
//!   its old ones alone.
//! - 104 (CERT_DISALLOWED_FILETIME_PROP_ID) with 122: from this date the
//!   root is not trusted for the purposes in 122 (for all, when absent).
//!   A zero-length 104 carries no date and restricts nothing.
//!
//! Every one of these only takes trust away. Nothing read here can make
//! a certificate trusted that is not itself in a root store.
//!
//! When there is no hive, or it does not read, there are no roots and
//! nothing is trusted: a failure here fails every chain, closed, and
//! says why in the log. There is no built-in fallback list. A list
//! shipped with Muninn would be trust Muninn decided, not trust the
//! user's Windows decided, and on the laptop - the only place a game
//! runs - the Windows partition is where the game itself is.

use crate::cert::{self, Cert};
use crate::hive::{Hive, Source};
use crate::store::{self, Ctx};
use alloc::vec::Vec;
use core::ffi::c_void;

/// A purpose list: None for "any purpose", Some(list) for exactly these.
pub type Purposes = Option<Vec<Vec<u8>>>;

pub struct Anchor {
    pub ctx: *mut Ctx,
    /// Property 9: what the root may be trusted for.
    pub allowed: Purposes,
    /// Property 126 (seconds since 1970) and 127.
    pub not_before: Option<(u64, Purposes)>,
    /// Property 104 and 122.
    pub disallowed: Option<(u64, Purposes)>,
}

pub struct RootStore {
    pub anchors: Vec<Anchor>,
    pub intermediates: Vec<*mut Ctx>,
    /// Thumbprints of refused certificates.
    pub refused_thumbprints: Vec<[u8; 20]>,
    /// Refused certificates by subject and key, so a re-issue of a
    /// refused certificate with the same key is refused too.
    pub refused_keys: Vec<(Vec<u8>, Vec<u8>)>,
    /// Identifiers from Windows' list of refused certificates (see
    /// `refused` for how they are matched).
    pub refused_signature_hashes: Vec<Vec<u8>>,
    pub filed: Vec<Filed>,
    pub summary: alloc::string::String,
}

/// Which of the machine's three places a certificate was filed in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    /// `Microsoft\\SystemCertificates`.
    Machine,
    /// `Policies\\Microsoft\\SystemCertificates`.
    Policy,
    /// `Microsoft\\EnterpriseCertificates`.
    Enterprise,
}

/// A certificate as filed, for the stores a program opens by name.
pub struct Filed {
    /// The store's name in lower case.
    pub name: &'static str,
    pub place: Place,
    pub ctx: *mut Ctx,
}

/// The names there are stores by, with their registry keys. "authroot"
/// is a part of ROOT and a store of its own.
const NAMES: [(&str, &str); 9] = [
    ("root", "ROOT"),
    ("authroot", "AuthRoot"),
    ("ca", "CA"),
    ("disallowed", "Disallowed"),
    ("my", "MY"),
    ("trust", "Trust"),
    ("trustedpeople", "TrustedPeople"),
    ("trustedpublisher", "TrustedPublisher"),
    ("smartcardroot", "SmartCardRoot"),
];

unsafe impl Send for RootStore {}
unsafe impl Sync for RootStore {}

static STORE: crate::sys::Lock<Option<&'static RootStore>> = crate::sys::Lock::new(None);

/// The root store, read the first time anything needs it and kept for
/// the life of the process.
pub fn get() -> &'static RootStore {
    let mut slot = STORE.lock();
    if let Some(s) = *slot {
        return s;
    }
    let loaded: &'static RootStore = alloc::boxed::Box::leak(alloc::boxed::Box::new(load()));
    crate::sys::log(&loaded.summary);
    *slot = Some(loaded);
    loaded
}

struct File {
    handle: *mut c_void,
    size: u64,
}

impl Source for File {
    fn size(&self) -> u64 {
        self.size
    }
    fn read_at(&mut self, offset: u64, into: &mut [u8]) -> bool {
        unsafe {
            if crate::sys::SetFilePointerEx(self.handle, offset as i64, core::ptr::null_mut(), 0) == 0 {
                return false;
            }
            let mut done = 0usize;
            while done < into.len() {
                let mut got = 0u32;
                let want = (into.len() - done).min(1 << 20) as u32;
                if crate::sys::ReadFile(self.handle, into[done..].as_mut_ptr(), want, &mut got, core::ptr::null_mut()) == 0
                    || got == 0
                {
                    return false;
                }
                done += got as usize;
            }
            true
        }
    }
}

impl Drop for File {
    fn drop(&mut self) {
        unsafe { crate::sys::CloseHandle(self.handle) };
    }
}

/// `<Windows directory>\System32\config\SOFTWARE`, as UTF-16.
fn hive_path() -> Vec<u16> {
    let mut dir = [0u16; 260];
    let n = unsafe { crate::sys::GetWindowsDirectoryW(dir.as_mut_ptr(), dir.len() as u32) } as usize;
    let mut path: Vec<u16> = dir[..n.min(dir.len())].to_vec();
    if path.last() != Some(&(b'\\' as u16)) {
        path.push(b'\\' as u16);
    }
    path.extend("System32\\config\\SOFTWARE".encode_utf16());
    path
}

fn open_hive(path: &[u16]) -> Result<Hive<File>, &'static str> {
    let mut wide: Vec<u16> = path.to_vec();
    wide.push(0);
    const GENERIC_READ: u32 = 0x8000_0000;
    const SHARE_ALL: u32 = 7;
    const OPEN_EXISTING: u32 = 3;
    let handle = unsafe {
        crate::sys::CreateFileW(wide.as_ptr(), GENERIC_READ, SHARE_ALL, core::ptr::null_mut(), OPEN_EXISTING, 0,
                                core::ptr::null_mut())
    };
    if handle as isize == -1 || handle.is_null() {
        return Err("there is no SOFTWARE hive there");
    }
    let mut size = 0i64;
    if unsafe { crate::sys::GetFileSizeEx(handle, &mut size) } == 0 || size <= 0 {
        unsafe { crate::sys::CloseHandle(handle) };
        return Err("its size could not be read");
    }
    Hive::open(File { handle, size: size as u64 })
}

fn load() -> RootStore {
    let mut out = RootStore {
        anchors: Vec::new(),
        intermediates: Vec::new(),
        refused_thumbprints: Vec::new(),
        refused_keys: Vec::new(),
        refused_signature_hashes: Vec::new(),
        filed: Vec::new(),
        summary: alloc::string::String::new(),
    };
    let path = hive_path();
    let shown = alloc::string::String::from_utf16_lossy(&path);
    let mut hive = match open_hive(&path) {
        Ok(h) => h,
        Err(why) => {
            out.summary = crate::sys::Line::new("crypt32: no root store - ")
                .s(&shown)
                .s(": ")
                .s(why)
                .s(". Nothing is trusted; every chain will be refused as untrusted.")
                .text;
            return out;
        }
    };
    let mut counts = [0u64; 8];
    let mut unreadable = 0u64;

    for (name, key) in NAMES {
        for (place, base) in [
            (Place::Machine, "Microsoft\\SystemCertificates"),
            (Place::Policy, "Policies\\Microsoft\\SystemCertificates"),
            (Place::Enterprise, "Microsoft\\EnterpriseCertificates"),
        ] {
            let key_path = [base, "\\", key, "\\Certificates"].concat();
            for (cert, properties) in read_certificates(&mut hive, &key_path, &mut unreadable) {
                if name == "disallowed" {
                    out.refused_thumbprints.push(cert.thumbprint);
                    out.refused_keys.push((cert.subject_bytes().to_vec(), cert.spki_bytes().to_vec()));
                }
                let ctx = store::new_context(cert);
                store::pin(ctx);
                match (name, place) {
                    ("root", _) | ("authroot", Place::Machine) => {
                        out.anchors.push(Anchor {
                            ctx,
                            allowed: properties.purposes(9),
                            not_before: properties.date(126).map(|d| (d, properties.denied(127))),
                            disallowed: properties.date(104).map(|d| (d, properties.denied(122))),
                        });
                        counts[if name == "authroot" { 1 } else if place == Place::Machine { 0 } else { 2 }] += 1;
                    }
                    ("ca", _) => {
                        out.intermediates.push(ctx);
                        counts[3] += 1;
                    }
                    ("disallowed", _) => counts[4] += 1,
                    _ => {}
                }
                unsafe { *(*ctx).properties.lock() = properties.kept() };
                out.filed.push(Filed { name, place, ctx });
            }
        }
    }
    // Windows' own list of refused certificates.
    let mut list_note = "no list of refused certificates";
    if let Some(key) = hive.path("Microsoft\\SystemCertificates\\AuthRoot\\AutoUpdate") {
        if let Some((_, ctl)) = hive.value(key, "DisallowedCertEncodedCtl") {
            match crate::ctl::subjects(&ctl) {
                Some(entries) => {
                    for entry in entries {
                        if entry.len() == 20 {
                            let mut t = [0u8; 20];
                            t.copy_from_slice(&entry);
                            out.refused_thumbprints.push(t);
                        }
                        out.refused_signature_hashes.push(entry);
                        counts[5] += 1;
                    }
                    list_note = "Windows' list of refused certificates";
                }
                None => list_note = "a list of refused certificates that did not read",
            }
        }
    }

    out.summary = crate::sys::Line::new("crypt32: root store from ")
        .s(&shown)
        .s(": ")
        .n(counts[0] + counts[1] + counts[2])
        .s(" trusted roots (")
        .n(counts[0])
        .s(" ROOT, ")
        .n(counts[1])
        .s(" AuthRoot, ")
        .n(counts[2])
        .s(" policy and enterprise), ")
        .n(counts[3])
        .s(" intermediates, ")
        .n(counts[4])
        .s(" refused certificates and ")
        .n(counts[5])
        .s(" entries in ")
        .s(list_note)
        .s(if unreadable > 0 { "; some entries did not read: " } else { "" })
        .s(&if unreadable > 0 { crate::sys::Line::new("").n(unreadable).text } else { alloc::string::String::new() })
        .s(if hive.dirty {
            "; the hive was not cleanly written back (its transaction logs are not replayed here)"
        } else {
            "; the hive is clean"
        })
        .text;
    out
}

/// The properties stored beside a certificate.
pub struct Properties {
    list: Vec<(u32, Vec<u8>)>,
}

/// Properties about a private key: where it is, a handle on it, what it
/// is for. None is usable here, and a program shown one would go looking
/// for a key it cannot have.
const ABOUT_KEYS: [u32; 9] = [1, 2, 5, 6, 78, 79, 99, 100, 117];

/// The certificate itself, which is not one of its properties.
const CERTIFICATE: u32 = 32;

impl Properties {
    /// What a context made from this keeps.
    fn kept(self) -> store::Properties {
        self.list.into_iter().filter(|(id, _)| *id != CERTIFICATE && !ABOUT_KEYS.contains(id)).collect()
    }

    fn get(&self, id: u32) -> Option<&[u8]> {
        self.list.iter().find(|(i, _)| *i == id).map(|(_, v)| &v[..])
    }

    /// A FILETIME property as seconds since 1970. A zero-length one
    /// carries no date and restricts nothing; one that is there but too
    /// short to read is taken as the earliest date, so a restriction that
    /// cannot be read applies rather than vanishing.
    fn date(&self, id: u32) -> Option<u64> {
        let v = self.get(id)?;
        if v.is_empty() {
            return None;
        }
        if v.len() < 8 {
            return Some(0);
        }
        let ft = u64::from_le_bytes([v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7]]);
        Some(crate::sys::filetime_to_unix(ft))
    }

    /// A purposes property (an encoded SEQUENCE OF OID). Absent is any
    /// purpose. One that does not decode is no purpose at all: a
    /// restriction that cannot be read is not a reason to drop it.
    fn purposes(&self, id: u32) -> Purposes {
        let v = self.get(id)?;
        Some(decode_purposes(v).unwrap_or_default())
    }

    /// The purposes a cut-off applies to (127, 122): absent is every
    /// purpose, and so is one that does not decode - for a list of what
    /// is taken away, "all of it" is the reading that fails closed.
    fn denied(&self, id: u32) -> Purposes {
        decode_purposes(self.get(id)?)
    }
}

pub fn decode_purposes(v: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut reader = crate::asn1::Reader::new(v);
    let mut list = reader.sequence()?;
    if !reader.done() {
        return None;
    }
    let mut out = Vec::new();
    while !list.done() {
        out.push(list.expect(crate::asn1::OID)?.to_vec());
    }
    Some(out)
}

/// Parses a serialized store element: (id, 1, length, data) records.
pub fn properties(blob: &[u8]) -> Option<Properties> {
    let mut list = Vec::new();
    let mut at = 0usize;
    while at + 12 <= blob.len() {
        let word = |o: usize| u32::from_le_bytes([blob[o], blob[o + 1], blob[o + 2], blob[o + 3]]);
        let (id, length) = (word(at), word(at + 8) as usize);
        at += 12;
        if length > blob.len() - at {
            return None;
        }
        list.push((id, blob[at..at + length].to_vec()));
        at += length;
    }
    if at != blob.len() {
        return None;
    }
    Some(Properties { list })
}

fn read_certificates<S: Source>(hive: &mut Hive<S>, key_path: &str, unreadable: &mut u64) -> Vec<(Cert, Properties)> {
    let mut out = Vec::new();
    let Some(key) = hive.path(key_path) else { return out };
    for child in hive.subkeys(key) {
        let Some((_, blob)) = hive.value(child, "Blob") else {
            *unreadable += 1;
            continue;
        };
        let Some(properties) = properties(&blob) else {
            *unreadable += 1;
            continue;
        };
        let Some(der) = properties.get(CERTIFICATE) else {
            *unreadable += 1;
            continue;
        };
        match cert::parse(der) {
            Some(c) => out.push((c, properties)),
            None => *unreadable += 1,
        }
    }
    out
}

/// CERT_SYSTEM_STORE_*, the location in bits 16 to 23 of the flags.
const CURRENT_USER: u32 = 1;
const LOCAL_MACHINE: u32 = 2;
const CURRENT_SERVICE: u32 = 4;
const CURRENT_USER_POLICY: u32 = 7;
const LOCAL_MACHINE_POLICY: u32 = 8;
const LOCAL_MACHINE_ENTERPRISE: u32 = 9;

/// How a program asks for a store by name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// CERT_STORE_PROV_SYSTEM: the store as Windows presents it, made of
    /// every place that has a part in it.
    Logical,
    /// CERT_STORE_PROV_SYSTEM_REGISTRY: the one registry key.
    Registry,
}

/// What is in a store opened by name (in lower case) from a location, or
/// None if there is no such store.
///
/// The user's own registry stores are empty, for the reason given at the
/// top; their logical ones show the machine's certificates through, as
/// on Windows - except "my", which Windows does not inherit. So Chromium,
/// which opens each registry key by itself to find what the user or an
/// administrator added to Windows' own roots, is given the ROOT key
/// without AuthRoot, exactly as that key is.
pub fn view(store: &RootStore, name: &str, location: u32, view: View) -> Option<Vec<*mut Ctx>> {
    // Two that Windows has and no certificate is ever filed in here.
    let known = NAMES.iter().any(|n| n.0 == name) || name == "addressbook" || name == "request";
    if !known {
        return None;
    }
    let inherits = matches!(location, 0 | CURRENT_USER | CURRENT_SERVICE) && name != "my";
    let shown = |f: &Filed| match (location, view) {
        (LOCAL_MACHINE_POLICY, _) => f.name == name && f.place == Place::Policy,
        (LOCAL_MACHINE_ENTERPRISE, _) => f.name == name && f.place == Place::Enterprise,
        (LOCAL_MACHINE, View::Registry) => f.name == name && f.place == Place::Machine,
        (CURRENT_USER_POLICY, _) | (_, View::Registry) => false,
        _ if location == LOCAL_MACHINE || inherits => {
            f.name == name || (name == "root" && f.name == "authroot" && f.place == Place::Machine)
        }
        _ => false,
    };
    Some(store.filed.iter().filter(|f| shown(f)).map(|f| f.ctx).collect())
}

/// One physical part of a logical store, as `name\\.part`.
pub fn physical(store: &RootStore, name: &str, part: &str, location: u32) -> Option<Vec<*mut Ctx>> {
    match (part, location) {
        (".default", _) => view(store, name, location, View::Registry),
        (".authroot", LOCAL_MACHINE) if name == "root" => view(store, "authroot", LOCAL_MACHINE, View::Registry),
        (".grouppolicy", LOCAL_MACHINE) => view(store, name, LOCAL_MACHINE_POLICY, View::Registry),
        (".enterprise", LOCAL_MACHINE) => view(store, name, LOCAL_MACHINE_ENTERPRISE, View::Registry),
        (".grouppolicy", 0 | CURRENT_USER) => view(store, name, CURRENT_USER_POLICY, View::Registry),
        (".localmachine", 0 | CURRENT_USER) if name != "my" => view(store, name, LOCAL_MACHINE, View::Logical),
        _ => None,
    }
}

/// Whether a certificate is one Windows refuses: in a Disallowed store
/// (by thumbprint, or the same subject and key), or on Windows' list of
/// refused certificates (by signature hash). The list names entries by
/// CERT_SIGNATURE_HASH_PROP_ID, whose 20-, 32- and 48-byte forms are the
/// to-be-signed part hashed with the signature's hash; its 16-byte
/// entries are matched against every MD5 a certificate could be named
/// by - of the to-be-signed part, of the whole certificate, of the
/// signature - since an extra candidate can only refuse more, never
/// trust more.
pub fn refused(store: &RootStore, cert: &Cert) -> bool {
    if store.refused_thumbprints.iter().any(|t| *t == cert.thumbprint) {
        return true;
    }
    if store.refused_keys.iter().any(|(s, k)| s == cert.subject_bytes() && k == cert.spki_bytes()) {
        return true;
    }
    if store.refused_signature_hashes.is_empty() {
        return false;
    }
    let mut candidates: Vec<Vec<u8>> = Vec::new();
    if let Some(h) = crate::verify::signature_hash(cert) {
        candidates.push(h);
    }
    candidates.push(crate::digest::md5(cert.bytes(cert.tbs)).to_vec());
    candidates.push(crate::digest::md5(&cert.der).to_vec());
    candidates.push(crate::digest::md5(cert.bytes(cert.signature)).to_vec());
    candidates.push(cert.thumbprint.to_vec());
    store.refused_signature_hashes.iter().any(|e| candidates.iter().any(|c| c == e))
}

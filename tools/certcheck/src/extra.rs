//! What Chromium asks crypt32 for beyond chains: names as text, stores
//! read together, a signature on its own, secrets sealed.
//!
//! The names are held against the host's own crypt32 - every
//! certificate in its ROOT and CA stores and every test certificate, in
//! every form - because the documentation leaves the small things out.

use core::ffi::c_void;

use crate::namestr::{self, Party, Wanted};
use crate::rootstore::{self, View};
use crate::store::{self, Kind};
use crate::verify::{self, PublicKey, Signed};
use crate::{asn1, cert, crypto, seal};

#[repr(C)]
struct Context {
    encoding: u32,
    encoded: *const u8,
    size: u32,
}

#[link(name = "crypt32")]
unsafe extern "system" {
    fn CertOpenSystemStoreW(provider: usize, name: *const u16) -> *mut c_void;
    fn CertEnumCertificatesInStore(store: *mut c_void, previous: *const Context) -> *const Context;
    fn CertCloseStore(store: *mut c_void, flags: u32) -> i32;
    fn CertCreateCertificateContext(encoding: u32, encoded: *const u8, size: u32) -> *const Context;
    fn CertFreeCertificateContext(context: *const Context) -> i32;
    fn CertGetNameStringW(
        context: *const Context, kind: u32, flags: u32, parameter: *const c_void, into: *mut u16, room: u32,
    ) -> u32;
}

struct Tally {
    right: u32,
    wrong: u32,
}

impl Tally {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.right += 1;
        } else {
            self.wrong += 1;
        }
        println!("{} {what}", if ok { "ok   " } else { "WRONG" });
    }
}

fn host_certificates() -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for name in ["ROOT", "CA"] {
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        unsafe {
            let s = CertOpenSystemStoreW(0, wide.as_ptr());
            let mut c = core::ptr::null();
            loop {
                c = CertEnumCertificatesInStore(s, c);
                if c.is_null() {
                    break;
                }
                out.push(core::slice::from_raw_parts((*c).encoded, (*c).size as usize).to_vec());
            }
            CertCloseStore(s, 0);
        }
    }
    out
}

fn party(c: &cert::Cert, issuer: bool) -> Party<'_> {
    let oid: &[u8] = if issuer { &[0x55, 0x1D, 0x12] } else { cert::OID_SUBJECT_ALT_NAME };
    let alt = c.extensions.iter().find(|e| c.bytes(e.oid) == oid).and_then(|e| {
        asn1::Reader::new(c.bytes(e.value)).expect(asn1::SEQUENCE)
    });
    Party { name: if issuer { c.issuer_bytes() } else { c.subject_bytes() }, alt }
}

/// Every form of every name, ours beside the host's.
fn names(t: &mut Tally, certificates: &[Vec<u8>]) {
    let (mut same, mut different) = (0, 0);
    let common_name = b"2.5.4.3\0";
    let organization = b"2.5.4.10\0";
    let unit = b"2.5.4.11\0";
    let styles = [1u32, 2, 3, 3 | 0x4000_0000, 3 | 0x0200_0000, 1 | 0x0800_0000, 3 | 0x1000_0000, 1 | 0x2000_0000];
    for der in certificates {
        let Some(c) = cert::parse(der) else { continue };
        let theirs = unsafe { CertCreateCertificateContext(1, der.as_ptr(), der.len() as u32) };
        if theirs.is_null() {
            continue;
        }
        let mut one = |kind: u32, flags: u32, parameter: *const c_void, wanted: Wanted| {
            let p = party(&c, flags & 1 != 0);
            let ours = if flags & 2 != 0 {
                let mut all = namestr::all_dns(&p, flags).join("\0");
                if !all.is_empty() {
                    all.push('\0');
                }
                all
            } else {
                namestr::find(&p, &wanted, flags).unwrap_or_default()
            };
            let mut ours: Vec<u16> = ours.encode_utf16().collect();
            ours.push(0);
            let mut room = vec![0u16; 4096];
            let n = unsafe { CertGetNameStringW(theirs, kind, flags, parameter, room.as_mut_ptr(), 4096) };
            room.truncate(n as usize);
            if room == ours {
                same += 1;
            } else {
                different += 1;
                if different <= 12 {
                    println!("      type {kind} flags {flags:#x}: ours {:?}, Windows' {:?}",
                             String::from_utf16_lossy(&ours), String::from_utf16_lossy(&room));
                }
            }
        };
        for flags in [0, 1] {
            let none = core::ptr::null();
            one(1, flags, none, Wanted::Email);
            for style in &styles {
                one(2, flags, style as *const u32 as *const c_void, Wanted::Rdn(*style));
            }
            one(3, flags, common_name.as_ptr() as *const c_void, Wanted::Attribute(&[0x55, 4, 3]));
            one(3, flags, organization.as_ptr() as *const c_void, Wanted::Attribute(&[0x55, 4, 10]));
            one(3, flags, unit.as_ptr() as *const c_void, Wanted::Attribute(&[0x55, 4, 11]));
            one(4, flags, none, Wanted::SimpleDisplay);
            one(6, flags, none, Wanted::Dns);
            one(6, flags | 2, none, Wanted::Dns);
            one(7, flags, none, Wanted::Url);
            one(8, flags, none, Wanted::Principal);
        }
        unsafe { CertFreeCertificateContext(theirs) };
    }
    t.check(different == 0 && same > 0, &format!("{same} of {} names as Windows writes them", same + different));
}

fn stores(t: &mut Tally, read: &dyn Fn(&str) -> Vec<u8>) {
    let context = |name: &str| store::new_context(cert::parse(&read(name)).unwrap());
    let put = |s: *mut store::Store, name: &str| {
        let c = context(name);
        store::insert(unsafe { &*s }, c);
        store::release(c);
    };
    let names = |s: *mut store::Store| {
        let list = store::snapshot(unsafe { &*s });
        let out: Vec<Vec<u8>> = list.iter().map(|&c| unsafe { (*c).cert.der.clone() }).collect();
        list.iter().for_each(|&c| store::release(c));
        out
    };
    let memory = || store::new_store(Kind::Memory, 0, false);
    let (a, b, low) = (memory(), memory(), memory());
    put(a, "leaf");
    put(b, "root");
    put(low, "expired");
    let both = store::new_store(Kind::Collection, 0, false);
    let outer = store::new_store(Kind::Collection, 0, false);
    unsafe {
        store::join(&*both, &*low, false, 0);
        store::join(&*both, &*a, false, 1);
        store::join(&*both, &*b, true, 1);
        store::join(&*outer, &*both, false, 0);
        store::join(&*outer, &*a, false, 0);
        let want = [read("leaf"), read("root"), read("expired")];
        t.check(names(both) == want, "a collection reads the highest priority first, and equals in order");
        t.check(names(outer) == want, "a collection of a collection gives each store once");
        t.check(!store::join(&*both, &*outer, false, 0), "a collection is not put inside itself");
        t.check(store::writable(&*both).map(|s| s as *const _) == Some(b as *const _),
                "what is added goes to the first member that takes it");
        t.check(store::close(&*a) == store::Closed::Done && names(both) == want,
                "a member's own handle closed: still there through the collection");
        let first = store::next(&*both, None, &|_| true).unwrap();
        let second = store::next(&*both, Some(&*first), &|_| true).unwrap();
        t.check((*second).cert.der == want[1], "going on from one store's last to the next store's first");
        store::release(first);
        t.check(store::next(&*both, Some(&*second), &|c| c.cert.der == want[0]).is_none(),
                "a search goes on from where it was, and does not come round");
        store::release(second);
    }

    let deferred = store::new_store(Kind::Memory, 0, true);
    put(deferred, "leaf");
    put(deferred, "intermediate");
    unsafe {
        let leaf = store::next(&*deferred, None, &|_| true).unwrap();
        t.check(store::close(&*deferred) == store::Closed::Pending && names((*leaf).public.store).len() == 2,
                "closed with its close deferred: a certificate still leads to the others");
        store::release(leaf);
    }

    let roots = rootstore::get();
    let count = |name: &str, location: u32, view: View| rootstore::view(roots, name, location, view).map(|v| v.len());
    let machine = count("root", 2, View::Registry).unwrap();
    let auth = count("authroot", 2, View::Registry).unwrap();
    t.check(machine > 0 && auth > 0 && count("root", 2, View::Logical) == Some(machine + auth),
            "ROOT is its key and AuthRoot's; the key alone is the key alone");
    t.check(count("root", 1, View::Registry) == Some(0) && count("root", 1, View::Logical) == Some(machine + auth),
            "the user's own ROOT key is empty, and the user's ROOT shows the machine's");
    t.check(count("root", 8, View::Registry) == Some(0) && count("nonsense", 2, View::Logical).is_none(),
            "no policy roots, and no store by a name Windows has none for");
    t.check(rootstore::physical(roots, "root", ".authroot", 2).map(|v| v.len()) == Some(auth), "ROOT\\.AuthRoot");
    let kept = roots.filed.iter().any(|f| unsafe { (*f.ctx).properties.lock().iter().any(|p| p.0 == 9) });
    let leaked = roots.filed.iter().any(|f| unsafe { (*f.ctx).properties.lock().iter().any(|p| p.0 == 32 || p.0 == 2) });
    t.check(kept && !leaked, "the purposes a root was filed with stay with it, and nothing about keys");
}

fn signatures(t: &mut Tally, read: &dyn Fn(&str) -> Vec<u8>) {
    let get = |name: &str| cert::parse(&read(name)).unwrap();
    let (leaf, bad, intermediate, root) = (get("leaf"), get("bad_signature"), get("intermediate"), get("root"));
    let key = PublicKey::of(&intermediate);
    t.check(verify::signed_content(&leaf.der, key) == Some(Signed::Good), "a certificate as three parts: signed by its issuer");
    t.check(verify::signed_content(&bad.der, key) == Some(Signed::Bad), "  one with a changed signature is not");
    t.check(verify::signed_content(&leaf.der, PublicKey::of(&root)) == Some(Signed::Bad), "  nor by another's key");
    t.check(verify::signed_content(&leaf.der[..leaf.der.len() - 1], key).is_none(), "  and cut short it is nothing at all");
    t.check(verify::signed_with(&get("sha1"), key) == Signed::Forgeable, "over SHA-1: not checked, so not good");
}

fn seals(t: &mut Tally) {
    let (key, salt) = ([7u8; 32], [9u8; 32]);
    let title: Vec<u16> = "a title".encode_utf16().collect();
    let blob = seal::protect(&key, &salt, 0, b"pepper", &title, b"the secret");
    t.check(seal::unprotect(&key, b"pepper", &blob) == Ok((title.clone(), b"the secret".to_vec())), "sealed and opened");
    t.check(!blob.windows(6).any(|w| w == b"secret"), "  the blob does not have the secret in it");
    t.check(seal::unprotect(&key, b"", &blob) == Err(seal::Refused::Invalid), "  other entropy: refused");
    t.check(seal::unprotect(&[8; 32], b"pepper", &blob) == Err(seal::Refused::OtherKey), "  another machine's key: said so");
    let every = (0..blob.len()).all(|i| {
        let mut b = blob.clone();
        b[i] ^= 1;
        seal::unprotect(&key, b"pepper", &b).is_err()
    });
    t.check(every, "  any one bit changed, header and all: refused");
    t.check((0..blob.len()).all(|n| seal::unprotect(&key, b"pepper", &blob[..n]).is_err()), "  cut short anywhere: refused");
    let none = seal::protect(&key, &salt, 0, b"", &[], b"");
    t.check(seal::unprotect(&key, b"", &none) == Ok((vec![], vec![])), "  nothing at all can be sealed too");

    for n in [16usize, 32, 48, 4096] {
        let plain: Vec<u8> = (0..n).map(|i| crypto::sha256(&(i as u64).to_le_bytes())[0]).collect();
        let mut one = plain.clone();
        seal::memory(&key, &mut one, true);
        let mut two = plain.clone();
        two[n - 1] ^= 1;
        seal::memory(&key, &mut two, true);
        let differ = one.iter().zip(&two).filter(|(a, b)| a != b).count();
        let changed = one != plain;
        seal::memory(&key, &mut one, false);
        t.check(changed && one == plain && differ * 10 >= n * 8,
                &format!("{n} bytes of memory there and back; one bit in changes {differ} bytes out"));
    }
}

/// How many were wrong.
pub fn run(read: &dyn Fn(&str) -> Vec<u8>, tests: Vec<Vec<u8>>) -> u32 {
    let mut t = Tally { right: 0, wrong: 0 };
    let mut certificates = host_certificates();
    certificates.extend(tests);
    names(&mut t, &certificates);
    stores(&mut t, read);
    signatures(&mut t, read);
    seals(&mut t);
    println!("{} of {} beside the chains as expected", t.right, t.right + t.wrong);
    t.wrong
}

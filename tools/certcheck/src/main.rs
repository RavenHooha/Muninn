//! crypt32's chain engine and SSL policy, run on the host against the
//! build's test certificates and hive - the same cases HTTPSTEST runs in
//! the emulator (userland/httpstest/src/cases.rs), minutes sooner.
//!
//!     python tools/tlstest/mkpki.py
//!     cargo run --release            (in tools/certcheck)
//!
//! The engine, the policy, the hive reader and the arithmetic are the
//! real files, included by path; only `sys` is this crate's own, so the
//! root store comes from target/tlstest/SOFTWARE (MUNINN_WINDIR points
//! at a directory laid out as the emulator's disk is).

#![allow(dead_code)]
#[macro_use]
extern crate alloc;

#[path = "../../../kernel/src/asn1.rs"] mod asn1;
#[path = "../../../kernel/src/bigint.rs"] mod bigint;
#[path = "../../../kernel/src/crypto.rs"] mod crypto;
#[path = "../../../kernel/src/ecdsa.rs"] mod ecdsa;
#[path = "../../../kernel/src/ecdsa_vectors.rs"] mod ecdsa_vectors;
#[path = "../../../kernel/src/rsa.rs"] mod rsa;
#[path = "../../../kernel/src/sha512.rs"] mod sha512;
#[path = "../../../userland/crypt32/src/cert.rs"] mod cert;
#[path = "../../../userland/crypt32/src/chain.rs"] mod chain;
#[path = "../../../userland/crypt32/src/clock.rs"] mod clock;
#[path = "../../../userland/crypt32/src/ctl.rs"] mod ctl;
#[path = "../../../userland/crypt32/src/digest.rs"] mod digest;
#[path = "../../../userland/crypt32/src/hive.rs"] mod hive;
#[path = "../../../userland/crypt32/src/names.rs"] mod names;
#[path = "../../../userland/crypt32/src/namestr.rs"] mod namestr;
#[path = "../../../userland/crypt32/src/policy.rs"] mod policy;
#[path = "../../../userland/crypt32/src/rootstore.rs"] mod rootstore;
#[path = "../../../userland/crypt32/src/seal.rs"] mod seal;
#[path = "../../../userland/crypt32/src/store.rs"] mod store;
#[path = "../../../userland/crypt32/src/verify.rs"] mod verify;
#[path = "../../../userland/httpstest/src/cases.rs"] mod cases;
mod extra;
mod sys;

use std::path::PathBuf;

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/tlstest");
    // A Windows directory whose System32\config\SOFTWARE is the test hive.
    let windir = root.join("windir");
    std::fs::create_dir_all(windir.join("System32/config")).unwrap();
    std::fs::copy(root.join("SOFTWARE"), windir.join("System32/config/SOFTWARE")).unwrap();
    unsafe { std::env::set_var("MUNINN_WINDIR", windir.to_str().unwrap()) };

    println!("self checks: digest {} names {} der {}", digest::agree(), names::agree(), asn1::parsing_agrees());
    let roots = rootstore::get();
    println!("{} anchors", roots.anchors.len());

    let purposes = vec![
        cert::oid_body(b"1.3.6.1.5.5.7.3.1").unwrap(),
        cert::oid_body(b"1.3.6.1.4.1.311.10.3.3").unwrap(),
        cert::oid_body(b"2.16.840.1.113730.4.1").unwrap(),
    ];
    let mut wrong = 0;
    for case in cases::CASES {
        let contexts: Vec<*mut store::Ctx> = case
            .chain
            .iter()
            .map(|l| store::new_context(cert::parse(&std::fs::read(root.join(format!("{l}.der"))).unwrap()).expect(l)))
            .collect();
        let request = chain::Request { time: sys::now(), match_or: true, purposes: purposes.clone(), flags: 0, wants_policy: false };
        let built = chain::build(contexts[0], &contexts, &request);
        let errors: Vec<u32> = built.elements.iter().map(|e| e.error).collect();
        let leaf = unsafe { &(*built.elements[0].ctx).cert };
        let certs: Vec<&cert::Cert> = built.elements.iter().map(|e| unsafe { &(*e.ctx).cert }).collect();
        let view = policy::View { chain_error: built.error, errors: &errors, certs: &certs, leaf, usage: &built.usage };
        let ssl = policy::Ssl { auth_type: policy::AUTHTYPE_SERVER, checks: 0, server: Some(case.host.as_bytes().to_vec()) };
        let first = policy::ssl(&view, 0, &ssl).error;
        let (second, third) = if cases::unity_policy(first) == cases::U_NOT_TRUSTED {
            (Some(policy::ssl(&view, 0x10, &ssl).error), Some(policy::ssl(&view, 0x17, &ssl).error))
        } else {
            (None, None)
        };
        let unity = cases::unity(first, second, third, &errors);
        let good = first == case.error && unity == case.unity;
        if !good {
            wrong += 1;
        }
        println!("{} {:<44} {} certs, errors {:#x} {:x?}, policy {:#x}, unity {:#x}",
                 if good { "ok   " } else { "WRONG" }, case.what, built.elements.len(), built.error, errors, first, unity);
        if !good {
            println!("      wanted policy {:#x}, unity {:#x}", case.error, case.unity);
        }
    }
    println!("{} of {} cases as expected", cases::CASES.len() - wrong, cases::CASES.len());
    let read = |name: &str| std::fs::read(root.join(format!("{name}.der"))).unwrap();
    let mut tests = Vec::new();
    for entry in std::fs::read_dir(&root).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "der") {
            tests.push(std::fs::read(path).unwrap());
        }
    }
    wrong += extra::run(&read, tests) as usize;
    std::process::exit(if wrong == 0 { 0 } else { 1 });
}

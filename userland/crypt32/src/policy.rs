//! CertVerifyCertificateChainPolicy: a built chain, and a verdict.
//!
//! Two policies are implemented, the two a TLS client uses:
//!
//! - CERT_CHAIN_POLICY_BASE: the chain's problems, turned into one
//!   error in a fixed order, the first that the caller's flags do not
//!   say to ignore.
//! - CERT_CHAIN_POLICY_SSL: the base policy, then for a server - the
//!   certificate valid for server authentication, and naming the server
//!   the caller connected to. A client certificate is held to client
//!   authentication.
//!
//! Any other policy is refused with FALSE, and the status is still
//! written as a failure, so a caller that reads only the status - a
//! common mistake - sees no and not the zero it left there.
//!
//! The order, which is the order of the checks below: a bad or weak
//! signature; a refused certificate; an untrusted root; a chain that
//! does not reach a root; the purpose; the dates; basic constraints;
//! name constraints; issuance policy; a critical extension; revocation;
//! then, for SSL, the server's name. The error names the chain and
//! element it is about where there is one.

use crate::chain::*;

pub const TRUST_E_CERT_SIGNATURE: u32 = 0x8009_6004;
pub const TRUST_E_BASIC_CONSTRAINTS: u32 = 0x8009_6019;
pub const TRUST_E_EXPLICIT_DISTRUST: u32 = 0x800B_0111;
pub const TRUST_E_FAIL: u32 = 0x800B_010B;
pub const CERT_E_EXPIRED: u32 = 0x800B_0101;
pub const CERT_E_PATHLENCONST: u32 = 0x800B_0103;
pub const CERT_E_CRITICAL: u32 = 0x800B_0105;
pub const CERT_E_UNTRUSTEDROOT: u32 = 0x800B_0109;
pub const CERT_E_CHAINING: u32 = 0x800B_010A;
pub const CERT_E_CN_NO_MATCH: u32 = 0x800B_010F;
pub const CERT_E_WRONG_USAGE: u32 = 0x800B_0110;
pub const CERT_E_INVALID_POLICY: u32 = 0x800B_0113;
pub const CERT_E_INVALID_NAME: u32 = 0x800B_0114;
pub const CRYPT_E_REVOKED: u32 = 0x8009_2010;
pub const CRYPT_E_NO_REVOCATION_CHECK: u32 = 0x8009_2012;
pub const CRYPT_E_REVOCATION_OFFLINE: u32 = 0x8009_2013;

// CERT_CHAIN_POLICY_* flags.
pub const IGNORE_NOT_TIME_VALID: u32 = 0x0000_0001;
pub const IGNORE_INVALID_BASIC_CONSTRAINTS: u32 = 0x0000_0008;
pub const ALLOW_UNKNOWN_CA: u32 = 0x0000_0010;
pub const IGNORE_WRONG_USAGE: u32 = 0x0000_0020;
pub const IGNORE_INVALID_NAME: u32 = 0x0000_0040;
pub const IGNORE_INVALID_POLICY: u32 = 0x0000_0080;
pub const IGNORE_END_REV_UNKNOWN: u32 = 0x0000_0100;
pub const IGNORE_CA_REV_UNKNOWN: u32 = 0x0000_0400;
pub const IGNORE_ROOT_REV_UNKNOWN: u32 = 0x0000_0800;
pub const IGNORE_NOT_SUPPORTED_CRITICAL_EXT: u32 = 0x0000_2000;
pub const IGNORE_WEAK_SIGNATURE: u32 = 0x0800_0000;

// SSL_EXTRA_CERT_CHAIN_POLICY_PARA.fdwChecks.
pub const SECURITY_FLAG_IGNORE_REVOCATION: u32 = 0x0000_0080;
pub const SECURITY_FLAG_IGNORE_UNKNOWN_CA: u32 = 0x0000_0100;
pub const SECURITY_FLAG_IGNORE_WRONG_USAGE: u32 = 0x0000_0200;
pub const SECURITY_FLAG_IGNORE_CERT_CN_INVALID: u32 = 0x0000_1000;
pub const SECURITY_FLAG_IGNORE_CERT_DATE_INVALID: u32 = 0x0000_2000;

pub const AUTHTYPE_CLIENT: u32 = 1;
pub const AUTHTYPE_SERVER: u32 = 2;

pub const SERVER_AUTH: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
pub const CLIENT_AUTH: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x02];
/// Microsoft's and Netscape's Server Gated Crypto purposes, which the
/// SSL policy accepts in place of server authentication.
pub const MS_SGC: &[u8] = &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x0A, 0x03, 0x03];
pub const NS_SGC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x86, 0xF8, 0x42, 0x04, 0x01];

pub struct Verdict {
    pub error: u32,
    pub chain: i32,
    pub element: i32,
}

pub struct Ssl {
    pub auth_type: u32,
    pub checks: u32,
    /// The server's name, as given.
    pub server: Option<alloc::vec::Vec<u8>>,
}

/// One chain's elements' errors, leaf first, and the chain's own.
pub struct View<'a> {
    pub chain_error: u32,
    pub errors: &'a [u32],
    pub leaf: &'a crate::cert::Cert,
    /// Every certificate, leaf first.
    pub certs: &'a [&'a crate::cert::Cert],
    pub usage: &'a Usage,
}

fn first(view: &View, mask: u32) -> Option<i32> {
    view.errors.iter().position(|e| e & mask != 0).map(|i| i as i32)
}

pub fn base(view: &View, flags: u32, ssl_checks: u32, ssl: bool) -> Verdict {
    let fail = |error: u32, element: Option<i32>| Verdict { error, chain: 0, element: element.unwrap_or(-1) };
    let e = view.chain_error;

    if e & NOT_SIGNATURE_VALID != 0 {
        return fail(TRUST_E_CERT_SIGNATURE, first(view, NOT_SIGNATURE_VALID));
    }
    if e & WEAK_SIGNATURE != 0 && flags & IGNORE_WEAK_SIGNATURE == 0 {
        return fail(TRUST_E_CERT_SIGNATURE, first(view, WEAK_SIGNATURE));
    }
    if e & REVOKED != 0 {
        return fail(CRYPT_E_REVOKED, first(view, REVOKED));
    }
    if e & EXPLICIT_DISTRUST != 0 {
        return fail(TRUST_E_EXPLICIT_DISTRUST, first(view, EXPLICIT_DISTRUST));
    }
    let unknown_ca_ok = flags & ALLOW_UNKNOWN_CA != 0 || ssl_checks & SECURITY_FLAG_IGNORE_UNKNOWN_CA != 0;
    if e & UNTRUSTED_ROOT != 0 && !unknown_ca_ok {
        return fail(CERT_E_UNTRUSTEDROOT, first(view, UNTRUSTED_ROOT));
    }
    // A chain that reaches no root: CERT_E_UNTRUSTEDROOT, as Windows
    // reports it, about the last certificate found.
    if e & PARTIAL_CHAIN != 0 && !unknown_ca_ok {
        return fail(CERT_E_UNTRUSTEDROOT, Some(view.errors.len() as i32 - 1));
    }
    if e & CYCLIC != 0 {
        return fail(CERT_E_CHAINING, first(view, CYCLIC));
    }
    if e & NOT_VALID_FOR_USAGE != 0
        && flags & IGNORE_WRONG_USAGE == 0
        && ssl_checks & SECURITY_FLAG_IGNORE_WRONG_USAGE == 0
    {
        return fail(CERT_E_WRONG_USAGE, first(view, NOT_VALID_FOR_USAGE));
    }
    if e & NOT_TIME_VALID != 0
        && flags & IGNORE_NOT_TIME_VALID == 0
        && ssl_checks & SECURITY_FLAG_IGNORE_CERT_DATE_INVALID == 0
    {
        return fail(CERT_E_EXPIRED, first(view, NOT_TIME_VALID));
    }
    if e & INVALID_BASIC_CONSTRAINTS != 0 && flags & IGNORE_INVALID_BASIC_CONSTRAINTS == 0 {
        // An authority past its path length is CERT_E_PATHLENCONST; a
        // certificate that is not an authority at all,
        // TRUST_E_BASIC_CONSTRAINTS.
        let at = first(view, INVALID_BASIC_CONSTRAINTS);
        let authority = at.and_then(|i| view.certs.get(i as usize)).map(|c| c.is_ca == Some(true)).unwrap_or(false);
        return fail(if authority { CERT_E_PATHLENCONST } else { TRUST_E_BASIC_CONSTRAINTS }, at);
    }
    if e & NAME_CONSTRAINT_ERRORS != 0 && flags & IGNORE_INVALID_NAME == 0 {
        // Windows' SSL policy calls a name outside an authority's
        // constraints a name mismatch; the base policy an invalid name.
        return fail(if ssl { CERT_E_CN_NO_MATCH } else { CERT_E_INVALID_NAME }, first(view, NAME_CONSTRAINT_ERRORS));
    }
    if e & (NO_ISSUANCE_CHAIN_POLICY | INVALID_POLICY_CONSTRAINTS) != 0 && flags & IGNORE_INVALID_POLICY == 0 {
        return fail(CERT_E_INVALID_POLICY, first(view, NO_ISSUANCE_CHAIN_POLICY | INVALID_POLICY_CONSTRAINTS));
    }
    if e & NOT_SUPPORTED_CRITICAL_EXT != 0 && flags & IGNORE_NOT_SUPPORTED_CRITICAL_EXT == 0 {
        return fail(CERT_E_CRITICAL, first(view, NOT_SUPPORTED_CRITICAL_EXT));
    }
    if e & INVALID_EXTENSION != 0 {
        return fail(CERT_E_CRITICAL, first(view, INVALID_EXTENSION));
    }
    if e & REVOCATION_UNKNOWN != 0 && ssl_checks & SECURITY_FLAG_IGNORE_REVOCATION == 0 {
        let last = view.errors.len() as i32 - 1;
        for (i, &err) in view.errors.iter().enumerate() {
            if err & REVOCATION_UNKNOWN == 0 {
                continue;
            }
            let ignored = if i == 0 {
                flags & IGNORE_END_REV_UNKNOWN != 0
            } else if i as i32 == last {
                flags & IGNORE_ROOT_REV_UNKNOWN != 0
            } else {
                flags & IGNORE_CA_REV_UNKNOWN != 0
            };
            if !ignored {
                let code = if err & OFFLINE_REVOCATION != 0 { CRYPT_E_REVOCATION_OFFLINE } else { CRYPT_E_NO_REVOCATION_CHECK };
                return fail(code, Some(i as i32));
            }
        }
    }
    Verdict { error: 0, chain: -1, element: -1 }
}

pub fn ssl(view: &View, flags: u32, extra: &Ssl) -> Verdict {
    let verdict = base(view, flags, extra.checks, true);
    if verdict.error != 0 {
        return verdict;
    }
    let wrong_usage_ok = flags & IGNORE_WRONG_USAGE != 0 || extra.checks & SECURITY_FLAG_IGNORE_WRONG_USAGE != 0;
    let purposes: &[&[u8]] = if extra.auth_type == AUTHTYPE_CLIENT { &[CLIENT_AUTH] } else { &[SERVER_AUTH, MS_SGC, NS_SGC] };
    if !wrong_usage_ok && !usage_permits_any(view.usage, purposes) {
        return Verdict { error: CERT_E_WRONG_USAGE, chain: 0, element: 0 };
    }
    if extra.auth_type == AUTHTYPE_SERVER && extra.checks & SECURITY_FLAG_IGNORE_CERT_CN_INVALID == 0 {
        if let Some(name) = &extra.server {
            let leaf = view.leaf;
            let covered = match crate::names::host(name) {
                Some(host) => crate::names::alt_names_cover(leaf.alt_names.map(|s| leaf.bytes(s)), &host),
                None => false,
            };
            if !covered {
                return Verdict { error: CERT_E_CN_NO_MATCH, chain: 0, element: 0 };
            }
        }
    }
    Verdict { error: 0, chain: -1, element: -1 }
}

//! The chains HTTPSTEST puts to crypt32, and what each must get back.
//!
//! Shared by path with tools/certcheck, which runs the same table
//! against crypt32's engine on the host, so a case is written once.
//! Certificates are named by their file in target/tlstest/, made by
//! tools/tlstest/mkpki.py; the includer turns a name into bytes.
//!
//! Each case says the exact first verdict CertVerifyCertificateChainPolicy
//! must give under CERT_CHAIN_POLICY_SSL, and the flags Unity's own
//! verifier would compute from everything crypt32 says (`unity_*` below,
//! transcribed from UnityPlayer.dll's X509VerifyWindows.cpp). A verifier
//! that refuses for the wrong reason fails a case as surely as one that
//! accepts.
//!
//! The expectations were checked against Windows' own crypt32
//! (tools/tlstest/winref.py runs this table through it with the test
//! roots as its only trusted ones): every case agrees except where
//! marked "stricter" - SHA-1 signatures and 1024-bit keys, which Windows
//! still accepts under a root outside Microsoft's program and Muninn
//! refuses everywhere - and the two refused-certificate cases, which
//! need the machine's own Disallowed store and so cannot be run there.

pub struct Case {
    pub what: &'static str,
    /// Leaf first, the order a server sends them.
    pub chain: &'static [&'static str],
    pub host: &'static str,
    /// The policy error on the first call (dwFlags 0).
    pub error: u32,
    /// What Unity's verifier would return: 0 is "trusted".
    pub unity: u32,
}

pub const OK: u32 = 0;
pub const TRUST_E_CERT_SIGNATURE: u32 = 0x8009_6004;
pub const TRUST_E_BASIC_CONSTRAINTS: u32 = 0x8009_6019;
pub const TRUST_E_EXPLICIT_DISTRUST: u32 = 0x800B_0111;
pub const CERT_E_EXPIRED: u32 = 0x800B_0101;
pub const CERT_E_PATHLENCONST: u32 = 0x800B_0103;
pub const CRYPT_E_REVOKED: u32 = 0x8009_2010;
pub const CERT_E_CRITICAL: u32 = 0x800B_0105;
pub const CERT_E_UNTRUSTEDROOT: u32 = 0x800B_0109;
pub const CERT_E_CHAINING: u32 = 0x800B_010A;
pub const CERT_E_CN_NO_MATCH: u32 = 0x800B_010F;
pub const CERT_E_WRONG_USAGE: u32 = 0x800B_0110;
pub const CERT_E_INVALID_NAME: u32 = 0x800B_0114;

// Unity's flags (UNITYTLS_X509VERIFY_*).
pub const U_EXPIRED: u32 = 0x1;
pub const U_REVOKED: u32 = 0x2;
pub const U_CN_MISMATCH: u32 = 0x4;
pub const U_NOT_TRUSTED: u32 = 0x8;
pub const U_UNKNOWN: u32 = 0x0800_0000;

pub const CASES: &[Case] = &[
    Case { what: "a good RSA chain", chain: &["leaf", "intermediate"], host: "good.muninn.test", error: OK, unity: 0 },
    Case { what: "a wildcard name", chain: &["leaf", "intermediate"], host: "x.wild.muninn.test", error: OK, unity: 0 },
    Case { what: "an IP address in the names", chain: &["leaf", "intermediate"], host: "10.0.2.2", error: OK, unity: 0 },
    Case { what: "an ECDSA chain under an RSA root", chain: &["ec_leaf", "ec_intermediate"], host: "ec.muninn.test", error: OK, unity: 0 },
    Case { what: "a PSS signature", chain: &["pss", "intermediate"], host: "pss.muninn.test", error: OK, unity: 0 },
    Case { what: "an intermediate from the CA store", chain: &["under_stored"], host: "stored.muninn.test", error: OK, unity: 0 },
    Case { what: "issued before a root's cut-off date", chain: &["under_dated_old"], host: "dated.muninn.test", error: OK, unity: 0 },
    Case { what: "inside an authority's name constraint", chain: &["constrained_ok", "constrained"], host: "a.allowed.muninn.test", error: OK, unity: 0 },
    Case { what: "the server sent its root too", chain: &["leaf", "intermediate", "root"], host: "good.muninn.test", error: OK, unity: 0 },
    Case { what: "the server sent them out of order", chain: &["leaf", "root", "intermediate"], host: "good.muninn.test", error: OK, unity: 0 },
    Case { what: "the wrong name", chain: &["leaf", "intermediate"], host: "nope.muninn.test", error: CERT_E_CN_NO_MATCH, unity: U_CN_MISMATCH },
    Case { what: "a name with the real one inside it", chain: &["leaf", "intermediate"], host: "good.muninn.test.evil.example", error: CERT_E_CN_NO_MATCH, unity: U_CN_MISMATCH },
    Case { what: "a wildcard asked to cover two labels", chain: &["leaf", "intermediate"], host: "a.b.wild.muninn.test", error: CERT_E_CN_NO_MATCH, unity: U_CN_MISMATCH },
    Case { what: "the wrong address", chain: &["leaf", "intermediate"], host: "10.0.2.3", error: CERT_E_CN_NO_MATCH, unity: U_CN_MISMATCH },
    Case { what: "expired", chain: &["expired", "intermediate"], host: "expired.muninn.test", error: CERT_E_EXPIRED, unity: U_EXPIRED },
    Case { what: "not valid yet", chain: &["not_yet", "intermediate"], host: "later.muninn.test", error: CERT_E_EXPIRED, unity: U_EXPIRED },
    Case { what: "a root nothing trusts", chain: &["untrusted", "untrusted_root"], host: "untrusted.muninn.test", error: CERT_E_UNTRUSTEDROOT, unity: U_NOT_TRUSTED },
    Case { what: "no issuer anywhere", chain: &["leaf"], host: "good.muninn.test", error: CERT_E_UNTRUSTEDROOT, unity: U_NOT_TRUSTED },
    Case { what: "an issuer that is not an authority", chain: &["under_not_ca", "not_ca"], host: "good.muninn.test", error: CERT_E_WRONG_USAGE, unity: U_NOT_TRUSTED },
    Case { what: "a path longer than its constraint", chain: &["deep_leaf", "deep_intermediate", "intermediate"], host: "good.muninn.test", error: CERT_E_PATHLENCONST, unity: U_NOT_TRUSTED },
    Case { what: "for clients only", chain: &["client_only", "intermediate"], host: "client.muninn.test", error: CERT_E_WRONG_USAGE, unity: U_NOT_TRUSTED },
    Case { what: "a changed signature", chain: &["bad_signature", "intermediate"], host: "good.muninn.test", error: TRUST_E_CERT_SIGNATURE, unity: U_NOT_TRUSTED },
    Case { what: "signed over SHA-1 (stricter)", chain: &["sha1", "intermediate"], host: "sha1.muninn.test", error: TRUST_E_CERT_SIGNATURE, unity: U_NOT_TRUSTED },
    Case { what: "a 1024-bit key (stricter)", chain: &["weak_key", "intermediate"], host: "weak.muninn.test", error: TRUST_E_CERT_SIGNATURE, unity: U_NOT_TRUSTED },
    Case { what: "an unknown critical extension", chain: &["critical", "intermediate"], host: "critical.muninn.test", error: CERT_E_CRITICAL, unity: U_NOT_TRUSTED },
    Case { what: "outside an authority's name constraint", chain: &["constrained_bad", "constrained"], host: "evil.muninn.test", error: CERT_E_CN_NO_MATCH, unity: U_UNKNOWN | U_CN_MISMATCH },
    Case { what: "under a refused intermediate", chain: &["under_refused", "refused_intermediate"], host: "refused.muninn.test", error: TRUST_E_EXPLICIT_DISTRUST, unity: U_NOT_TRUSTED | U_UNKNOWN },
    Case { what: "on Windows' list of refused certificates", chain: &["listed", "intermediate"], host: "listed.muninn.test", error: TRUST_E_EXPLICIT_DISTRUST, unity: U_NOT_TRUSTED | U_UNKNOWN },
    Case { what: "a root's name and key, signed by someone else", chain: &["forged_root"], host: "victim.muninn.test", error: TRUST_E_CERT_SIGNATURE, unity: U_NOT_TRUSTED },
    Case { what: "SHA-1, and a signature that is rubbish", chain: &["sha1_forged", "intermediate"], host: "sha1.muninn.test", error: TRUST_E_CERT_SIGNATURE, unity: U_NOT_TRUSTED },
    Case { what: "under a root trusted for clients only", chain: &["under_client_root"], host: "usage.muninn.test", error: CERT_E_WRONG_USAGE, unity: U_NOT_TRUSTED },
    Case { what: "issued after a root's cut-off date", chain: &["under_dated_new"], host: "dated.muninn.test", error: CRYPT_E_REVOKED, unity: U_NOT_TRUSTED | U_REVOKED },
];

/// Unity's reading of a policy error (X509VerifyWindows.cpp, the switch
/// at UnityPlayer.dll+0xda49a0).
pub fn unity_policy(e: u32) -> u32 {
    match e {
        0 => 0,
        0x8009_2010 | 0x8009_2012 | 0x8009_2013 => U_REVOKED,
        0x8009_6004 | 0x8009_6019 | 0x800B_0102 | 0x800B_0103 | 0x800B_0105 => U_NOT_TRUSTED,
        0x800B_0101 => U_EXPIRED,
        0x800B_0106 | 0x800B_0109 | 0x800B_010A | 0x800B_010D | 0x800B_0110 | 0x800B_0113 => U_NOT_TRUSTED,
        0x800B_010F | 0x800B_0114 => U_CN_MISMATCH,
        _ => U_UNKNOWN,
    }
}

/// Unity's reading of one element's TrustStatus.dwErrorStatus (the
/// function at UnityPlayer.dll+0xda4a70).
pub fn unity_element(s: u32) -> u32 {
    if s == 0 {
        return 0;
    }
    const MAP: &[(u32, u32)] = &[
        (0x1, U_EXPIRED), (0x4, U_REVOKED), (0x8, U_NOT_TRUSTED), (0x10, U_NOT_TRUSTED), (0x20, U_NOT_TRUSTED),
        (0x40, U_REVOKED), (0x80, U_NOT_TRUSTED), (0x100, U_NOT_TRUSTED), (0x200, U_NOT_TRUSTED),
        (0x400, U_NOT_TRUSTED), (0x800, U_UNKNOWN), (0x1000, U_UNKNOWN), (0x2000, U_UNKNOWN), (0x4000, U_UNKNOWN),
        (0x0100_0000, U_REVOKED), (0x0200_0000, U_NOT_TRUSTED), (0x0400_0000, U_NOT_TRUSTED),
        (0x0800_0000, U_NOT_TRUSTED), (0x0010_0000, U_NOT_TRUSTED), (0x0001_0000, U_NOT_TRUSTED),
        (0x0002_0000, U_EXPIRED), (0x0004_0000, U_NOT_TRUSTED), (0x0008_0000, U_NOT_TRUSTED),
    ];
    let f = MAP.iter().filter(|(bit, _)| s & bit != 0).fold(0, |a, (_, u)| a | u);
    if f == 0 { U_UNKNOWN } else { f }
}

/// Unity's whole verdict from the three policy answers it asks for (the
/// second and third only when the first maps to "not trusted") and the
/// elements' statuses.
pub fn unity(first: u32, second: Option<u32>, third: Option<u32>, elements: &[u32]) -> u32 {
    let mut policy = unity_policy(first);
    if policy == U_NOT_TRUSTED {
        if let Some(e) = second {
            policy = unity_policy(e) | U_NOT_TRUSTED;
        }
        if let Some(e) = third {
            policy |= unity_policy(e);
        }
    }
    elements.iter().fold(policy, |a, &e| a | unity_element(e))
}

//! The chain engine: from a certificate to a root, and what is wrong on
//! the way.
//!
//! What CertGetCertificateChain does, as Microsoft documents it: build
//! the best chain it can from the certificate up to a trusted root,
//! using the certificates the caller supplied and the machine's own
//! stores, and report - per certificate and for the chain - every
//! problem found (CERT_TRUST_STATUS). Building a chain is not deciding
//! to trust it; that is CertVerifyCertificateChainPolicy's job, reading
//! these flags. So this never stops at the first problem and never
//! returns "no chain": it returns the best chain there is, problems and
//! all, and the problems are the answer.
//!
//! The search. From the certificate, every certificate whose subject is
//! its issuer is a candidate - trusted roots first, then intermediates
//! from the caller's store, the certificate's own store and the
//! machine's CA store. Each candidate's key must verify the signature
//! below it before the search goes through it. Several paths can exist
//! (an authority cross-signed by an older one, a server sending extra
//! certificates); each complete path is judged, and the first with no
//! problems at all ends the search. Otherwise the least bad is returned:
//! a good signature before anything else, then a complete chain, then a
//! trusted root, then the dates, then the fewest other problems. The
//! number of signatures checked is capped, so a server that sends a
//! hundred certificates with the same name gets an answer in bounded
//! time - the cap's answer being a refusal.
//!
//! What each certificate is held to, and the flag when it fails:
//!
//! - its dates, against the time asked about (the machine's clock by
//!   default): IS_NOT_TIME_VALID, the root included;
//! - its issuer's signature, by the hash and padding it names:
//!   IS_NOT_SIGNATURE_VALID, or HAS_WEAK_SIGNATURE for SHA-1, MD5 and
//!   RSA keys under 2048 bits;
//! - every authority above the leaf must say it is one
//!   (basicConstraints cA) and be within its path length:
//!   INVALID_BASIC_CONSTRAINTS. The root is exempt from the first,
//!   since old roots predate the extension and a root is trusted for
//!   being in the store, not for what it says of itself;
//! - an authority with keyUsage must allow certificate signing:
//!   IS_NOT_VALID_FOR_USAGE;
//! - an authority's nameConstraints bind every certificate below it:
//!   the HAS_*_NAME_CONSTRAINT flags, and a constraint of a kind not
//!   implemented here is HAS_NOT_SUPPORTED_NAME_CONSTRAINT - refused,
//!   not skipped;
//! - a critical extension not implemented here:
//!   HAS_NOT_SUPPORTED_CRITICAL_EXT; a known one that does not decode,
//!   or appears twice: INVALID_EXTENSION;
//! - a certificate Windows refuses: IS_EXPLICIT_DISTRUST;
//! - the purposes asked for, against the intersection of every
//!   extKeyUsage in the chain and the root's own restrictions from the
//!   store: IS_NOT_VALID_FOR_USAGE. anyExtendedKeyUsage is not read as
//!   a wildcard, which refuses some chains RFC 5280 would accept and
//!   accepts none it would refuse;
//! - the top: a trusted root ends the chain; a self-signed certificate
//!   that is not one is IS_UNTRUSTED_ROOT; a certificate with no issuer
//!   to be found is IS_PARTIAL_CHAIN.
//!
//! Revocation: nothing here fetches a revocation list or asks an OCSP
//! responder. When the caller asks for revocation checking (one of the
//! CERT_CHAIN_REVOCATION_CHECK_* flags), each certificate it asked about
//! is marked REVOCATION_STATUS_UNKNOWN and IS_OFFLINE_REVOCATION - the
//! documented answer when the status could not be found out - and the
//! policy turns that into CRYPT_E_REVOCATION_OFFLINE unless the caller
//! said to ignore it. When the caller does not ask (Unity does not), no
//! revocation flag is set, which is also what Windows does: revocation
//! is checked only on request.

use crate::cert::{self, Cert};
use crate::names;
use crate::rootstore::{self, Purposes, RootStore};
use crate::store::{self, Ctx};
use crate::verify::{self, Signed};
use alloc::vec::Vec;

pub const NOT_TIME_VALID: u32 = 0x0000_0001;
pub const REVOKED: u32 = 0x0000_0004;
pub const NOT_SIGNATURE_VALID: u32 = 0x0000_0008;
pub const NOT_VALID_FOR_USAGE: u32 = 0x0000_0010;
pub const UNTRUSTED_ROOT: u32 = 0x0000_0020;
pub const REVOCATION_UNKNOWN: u32 = 0x0000_0040;
pub const CYCLIC: u32 = 0x0000_0080;
pub const INVALID_EXTENSION: u32 = 0x0000_0100;
pub const INVALID_POLICY_CONSTRAINTS: u32 = 0x0000_0200;
pub const INVALID_BASIC_CONSTRAINTS: u32 = 0x0000_0400;
pub const NAME_CONSTRAINT_ERRORS: u32 = 0x0000_F800;
pub const PARTIAL_CHAIN: u32 = 0x0001_0000;
pub const WEAK_SIGNATURE: u32 = 0x0010_0000;
pub const OFFLINE_REVOCATION: u32 = 0x0100_0000;
pub const NO_ISSUANCE_CHAIN_POLICY: u32 = 0x0200_0000;
pub const EXPLICIT_DISTRUST: u32 = 0x0400_0000;
pub const NOT_SUPPORTED_CRITICAL_EXT: u32 = 0x0800_0000;

pub const INFO_HAS_KEY_MATCH_ISSUER: u32 = 0x0000_0002;
pub const INFO_HAS_NAME_MATCH_ISSUER: u32 = 0x0000_0004;
pub const INFO_IS_SELF_SIGNED: u32 = 0x0000_0008;
pub const INFO_HAS_PREFERRED_ISSUER: u32 = 0x0000_0100;

pub const REVOCATION_END_CERT: u32 = 0x1000_0000;
pub const REVOCATION_CHAIN: u32 = 0x2000_0000;
pub const REVOCATION_CHAIN_EXCLUDE_ROOT: u32 = 0x4000_0000;

/// What was asked.
pub struct Request {
    pub time: u64,
    /// USAGE_MATCH_TYPE_AND (0) or _OR (1), and the purposes. An empty
    /// list asks for nothing in particular.
    pub match_or: bool,
    pub purposes: Vec<Vec<u8>>,
    pub flags: u32,
    /// The caller asked for issuance policies, which are not processed
    /// here; the chain is then marked as having none.
    pub wants_policy: bool,
}

/// The purposes a chain may be used for.
#[derive(Clone)]
pub struct Usage {
    /// None: every purpose. Some: exactly these.
    allowed: Option<Vec<Vec<u8>>>,
    denied: Vec<Vec<u8>>,
}

impl Usage {
    fn any() -> Usage {
        Usage { allowed: None, denied: Vec::new() }
    }
    fn restrict(&mut self, to: &[Vec<u8>]) {
        self.allowed = Some(match self.allowed.take() {
            None => to.to_vec(),
            Some(had) => had.into_iter().filter(|p| to.contains(p)).collect(),
        });
    }
    fn deny(&mut self, purposes: &Purposes) {
        match purposes {
            // Absent: every purpose.
            None => self.allowed = Some(Vec::new()),
            Some(list) => self.denied.extend(list.iter().cloned()),
        }
    }
    pub fn permits(&self, purpose: &[u8]) -> bool {
        self.allowed.as_ref().map(|a| a.iter().any(|p| p == purpose)).unwrap_or(true)
            && !self.denied.iter().any(|p| p == purpose)
    }
}

pub struct Element {
    pub ctx: *mut Ctx,
    pub error: u32,
    pub info: u32,
}

pub struct Built {
    /// Leaf first. Each context carries a reference for the chain.
    pub elements: Vec<Element>,
    pub error: u32,
    pub info: u32,
    pub usage: Usage,
}

#[derive(Clone, Copy)]
struct Node {
    ctx: *mut Ctx,
    anchor: Option<usize>,
}

fn cert_of(node: &Node) -> &'static Cert {
    unsafe { &(*node.ctx).cert }
}

struct Search<'a> {
    roots: &'a RootStore,
    pool: Vec<*mut Ctx>,
    request: &'a Request,
    checks: Vec<(usize, usize, Signed)>,
    budget: u32,
    best: Option<(Score, Vec<Node>, Judged)>,
    found: bool,
    /// Links taken through an issuer whose signature did not verify.
    detours: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Score {
    bad_signature: u32,
    partial: u32,
    untrusted: u32,
    distrusted: u32,
    dates: u32,
    others: u32,
    length: u32,
}

#[derive(Clone)]
struct Judged {
    errors: Vec<u32>,
    infos: Vec<u32>,
    chain_error: u32,
    usage: Usage,
}

const MAX_DEPTH: usize = 10;
const SIGNATURE_BUDGET: u32 = 64;

/// Builds the chain for a certificate. `extra` is every certificate the
/// caller supplied; each comes with a reference the caller keeps.
pub fn build(leaf: *mut Ctx, extra: &[*mut Ctx], request: &Request) -> Built {
    let roots = rootstore::get();
    let mut pool: Vec<*mut Ctx> = extra.to_vec();
    pool.extend(roots.intermediates.iter().copied());
    let mut search = Search {
        roots,
        pool,
        request,
        checks: Vec::new(),
        budget: SIGNATURE_BUDGET,
        best: None,
        found: false,
        detours: 0,
    };
    let leaf_cert = unsafe { &(*leaf).cert };
    let start = Node { ctx: leaf, anchor: anchor_for(roots, leaf_cert) };
    let mut path = alloc::vec![start];
    search.walk(&mut path);

    let (_, nodes, judged) = search.best.take().unwrap_or_else(|| {
        let j = judge(roots, &path, request, &mut Vec::new(), &mut 0);
        (Score::of(&j, &path), path.clone(), j)
    });
    let mut elements = Vec::with_capacity(nodes.len());
    for (i, node) in nodes.iter().enumerate() {
        elements.push(Element { ctx: store::add_ref(node.ctx), error: judged.errors[i], info: judged.infos[i] });
    }
    let info = if nodes.last().map(|n| n.anchor.is_some()).unwrap_or(false) { INFO_HAS_PREFERRED_ISSUER } else { 0 };
    Built { elements, error: judged.chain_error, info, usage: judged.usage }
}

/// The trusted root this certificate is, if it is one: the same
/// certificate, byte for byte. Not "the same name and key": a
/// certificate claiming a root's name and key is only that root's if
/// the root's key signed it, and that is found by the search (the root
/// is a candidate issuer by name, and its key must verify the
/// signature) - matching on name and key alone would take any
/// certificate an attacker wrote with a root's name and public key as
/// the root itself, unsigned. Found by the review; MISTAKES.md.
fn anchor_for(roots: &RootStore, cert: &Cert) -> Option<usize> {
    roots.anchors.iter().position(|a| {
        let c = unsafe { &(*a.ctx).cert };
        c.thumbprint == cert.thumbprint && c.der == cert.der
    })
}

impl Score {
    fn of(j: &Judged, path: &[Node]) -> Score {
        let e = j.chain_error;
        let bit = |m: u32| (e & m != 0) as u32;
        Score {
            bad_signature: bit(NOT_SIGNATURE_VALID | WEAK_SIGNATURE),
            partial: bit(PARTIAL_CHAIN),
            untrusted: bit(UNTRUSTED_ROOT),
            distrusted: bit(EXPLICIT_DISTRUST),
            dates: bit(NOT_TIME_VALID),
            others: (e & !(NOT_SIGNATURE_VALID | WEAK_SIGNATURE | PARTIAL_CHAIN | UNTRUSTED_ROOT
                | EXPLICIT_DISTRUST | NOT_TIME_VALID)).count_ones(),
            length: path.len() as u32,
        }
    }
}

impl Search<'_> {
    fn signed(&mut self, child: *mut Ctx, issuer: *mut Ctx) -> Signed {
        let key = (child as usize, issuer as usize);
        if let Some(&(_, _, s)) = self.checks.iter().find(|(c, i, _)| (*c, *i) == key) {
            return s;
        }
        if self.budget == 0 {
            return Signed::Unsupported;
        }
        self.budget -= 1;
        let s = unsafe { verify::signed_by(&(*child).cert, &(*issuer).cert) };
        self.checks.push((key.0, key.1, s));
        s
    }

    fn offer(&mut self, path: &[Node]) {
        let mut checks = core::mem::take(&mut self.checks);
        let j = judge(self.roots, path, self.request, &mut checks, &mut self.budget);
        self.checks = checks;
        let score = Score::of(&j, path);
        if j.chain_error == 0 {
            self.found = true;
        }
        if self.best.as_ref().map(|(s, _, _)| score < *s).unwrap_or(true) {
            self.best = Some((score, path.to_vec(), j));
        }
    }

    fn walk(&mut self, path: &mut Vec<Node>) {
        let top = *path.last().unwrap();
        if top.anchor.is_some() {
            self.offer(path);
            return;
        }
        let issuer_name: Vec<u8> = cert_of(&top).issuer_bytes().to_vec();
        let aki = cert_of(&top).authority_key_id.map(|s| cert_of(&top).bytes(s).to_vec());
        let time = self.request.time;
        let rank = |c: &Cert| -> u32 {
            let key_match = match (&aki, c.subject_key_id) {
                (Some(a), Some(s)) => c.bytes(s) == &a[..],
                _ => true,
            };
            let in_date = time >= c.not_before && time <= c.not_after;
            (!key_match as u32) * 2 + (!in_date as u32)
        };
        let in_path = |path: &[Node], c: &Cert| {
            path.iter().any(|n| {
                let p = cert_of(n);
                p.thumbprint == c.thumbprint || p.same_authority(c)
            })
        };

        // Trusted roots that could have signed it.
        let mut anchors: Vec<(u32, usize)> = self
            .roots
            .anchors
            .iter()
            .enumerate()
            .filter(|(_, a)| unsafe { (*a.ctx).cert.subject_bytes() } == &issuer_name[..])
            .map(|(i, a)| (rank(unsafe { &(*a.ctx).cert }), i))
            .collect();
        anchors.sort();
        let mut went_anywhere = false;
        // The first issuer by name whose key did not verify the
        // signature, kept for when nothing does.
        let mut failed: Option<Node> = None;
        for (_, index) in anchors {
            let ctx = self.roots.anchors[index].ctx;
            // A root ends the chain, so it cannot start a cycle: only the
            // same certificate already in the path is skipped. (A
            // certificate with a root's name and key is not the root; the
            // root must still be tried as its issuer, so that a forged one
            // fails on its signature.)
            let c = unsafe { &(*ctx).cert };
            if path.iter().any(|n| cert_of(n).thumbprint == c.thumbprint) {
                continue;
            }
            let s = self.signed(top.ctx, ctx);
            if s != Signed::Good && s != Signed::Weak {
                failed.get_or_insert(Node { ctx, anchor: Some(index) });
                continue;
            }
            {
                path.push(Node { ctx, anchor: Some(index) });
                self.offer(path);
                path.pop();
                went_anywhere = true;
                if self.found {
                    return;
                }
            }
        }

        // Intermediates.
        if path.len() < MAX_DEPTH {
            let mut candidates: Vec<(u32, *mut Ctx)> = self
                .pool
                .iter()
                .filter(|&&c| unsafe { (*c).cert.subject_bytes() } == &issuer_name[..])
                .map(|&c| (rank(unsafe { &(*c).cert }), c))
                .collect();
            candidates.sort_by_key(|(r, _)| *r);
            for (_, ctx) in candidates {
                if in_path(path, unsafe { &(*ctx).cert }) {
                    continue;
                }
                let s = self.signed(top.ctx, ctx);
                if s != Signed::Good && s != Signed::Weak {
                    failed.get_or_insert(Node { ctx, anchor: anchor_for(self.roots, unsafe { &(*ctx).cert }) });
                    continue;
                }
                let anchor = anchor_for(self.roots, unsafe { &(*ctx).cert });
                let node = match anchor {
                    // An intermediate that is a trusted root's other copy
                    // ends the chain at the root itself.
                    Some(i) => Node { ctx: self.roots.anchors[i].ctx, anchor: Some(i) },
                    None => Node { ctx, anchor: None },
                };
                path.push(node);
                self.walk(path);
                path.pop();
                went_anywhere = true;
                if self.found {
                    return;
                }
            }
        }

        if went_anywhere {
            return;
        }
        match failed {
            // An issuer exists and its signature is wrong: the chain goes
            // through it, flagged IS_NOT_SIGNATURE_VALID, as Windows
            // reports it - not as a chain with no issuer. Once per chain,
            // so a forged certificate cannot multiply the search.
            Some(node) if self.detours == 0 => {
                let node = match node.anchor {
                    Some(i) => Node { ctx: self.roots.anchors[i].ctx, anchor: Some(i) },
                    None => node,
                };
                self.detours += 1;
                path.push(node);
                self.walk(path);
                path.pop();
                self.detours -= 1;
            }
            // Nowhere further to go: a self-signed top or a partial chain.
            _ => self.offer(path),
        }
    }
}

/// Judges one path: every flag on every certificate.
fn judge(
    roots: &RootStore,
    path: &[Node],
    request: &Request,
    checks: &mut Vec<(usize, usize, Signed)>,
    budget: &mut u32,
) -> Judged {
    let n = path.len();
    let mut errors = alloc::vec![0u32; n];
    let mut infos = alloc::vec![0u32; n];
    let mut chain_error = 0u32;
    let top = &path[n - 1];
    let trusted = top.anchor.is_some();
    let mut signed = |child: *mut Ctx, issuer: *mut Ctx| -> Signed {
        let key = (child as usize, issuer as usize);
        if let Some(&(_, _, s)) = checks.iter().find(|(c, i, _)| (*c, *i) == key) {
            return s;
        }
        if *budget == 0 {
            return Signed::Unsupported;
        }
        *budget -= 1;
        let s = unsafe { verify::signed_by(&(*child).cert, &(*issuer).cert) };
        checks.push((key.0, key.1, s));
        s
    };

    for i in 0..n {
        let c = cert_of(&path[i]);
        let is_anchor = i == n - 1 && trusted;
        if request.time < c.not_before || request.time > c.not_after {
            errors[i] |= NOT_TIME_VALID;
        }
        if !is_anchor {
            if c.unsupported_critical {
                // Both, as Windows sets them for an unknown critical one.
                errors[i] |= NOT_SUPPORTED_CRITICAL_EXT | INVALID_EXTENSION;
            }
            if c.bad_extension {
                errors[i] |= INVALID_EXTENSION;
            }
        }
        if verify::weak_key(c) {
            errors[i] |= WEAK_SIGNATURE;
        }
        if i + 1 < n {
            match signed(path[i].ctx, path[i + 1].ctx) {
                Signed::Good => {}
                Signed::Weak => errors[i] |= WEAK_SIGNATURE,
                Signed::Forgeable => errors[i] |= WEAK_SIGNATURE | NOT_SIGNATURE_VALID,
                Signed::Bad | Signed::Unsupported => errors[i] |= NOT_SIGNATURE_VALID,
            }
            infos[i] |= INFO_HAS_NAME_MATCH_ISSUER;
            let issuer = cert_of(&path[i + 1]);
            if let (Some(a), Some(s)) = (c.authority_key_id, issuer.subject_key_id) {
                if c.bytes(a) == issuer.bytes(s) {
                    infos[i] |= INFO_HAS_KEY_MATCH_ISSUER;
                }
            }
        } else if c.self_issued() {
            if is_anchor || matches!(signed(path[i].ctx, path[i].ctx), Signed::Good | Signed::Weak) {
                infos[i] |= INFO_IS_SELF_SIGNED;
            }
        }
        if i == n - 1 && !trusted {
            if infos[i] & INFO_IS_SELF_SIGNED != 0 {
                errors[i] |= UNTRUSTED_ROOT;
            } else {
                // Windows marks the chain, not the certificate.
                chain_error |= PARTIAL_CHAIN;
            }
        }
        // An authority, for everything below it.
        if i >= 1 {
            if !is_anchor && c.is_ca != Some(true) {
                errors[i] |= INVALID_BASIC_CONSTRAINTS;
            }
            if let Some(usage) = c.key_usage {
                if usage & cert::KU_KEY_CERT_SIGN == 0 {
                    errors[i] |= NOT_VALID_FOR_USAGE;
                }
            }
            if let Some(limit) = c.path_length {
                // Intermediates below this one, not counting the leaf or
                // self-issued ones.
                let below = (1..i).filter(|&k| !cert_of(&path[k]).self_issued()).count() as u32;
                if below > limit {
                    errors[i] |= INVALID_BASIC_CONSTRAINTS;
                }
            }
            if let Some(span) = c.name_constraints {
                let (constraints, problem) = names::constraints(c.bytes(span));
                errors[i] |= problem;
                for k in 0..i {
                    let below = cert_of(&path[k]);
                    if k > 0 && below.self_issued() {
                        continue;
                    }
                    // On the authority whose constraint it breaks, where
                    // Windows puts it.
                    errors[i] |= names::check(&constraints, below.subject_bytes(), below.alt_names.map(|s| below.bytes(s)));
                }
            }
        }
        if rootstore::refused(roots, c) {
            errors[i] |= EXPLICIT_DISTRUST;
        }
        let asked = request.flags & (REVOCATION_END_CERT | REVOCATION_CHAIN | REVOCATION_CHAIN_EXCLUDE_ROOT);
        let checked = match asked {
            0 => false,
            REVOCATION_END_CERT => i == 0,
            _ => !is_anchor,
        };
        if checked {
            errors[i] |= REVOCATION_UNKNOWN | OFFLINE_REVOCATION;
        }
    }

    // The purposes: what every certificate in the chain allows, and the
    // root's restriction from the store (property 9), taken leaf first;
    // the certificate at which the purposes asked for stop being allowed
    // is the one marked IS_NOT_VALID_FOR_USAGE.
    let asked_for = |usage: &Usage| {
        request.purposes.is_empty()
            || if request.match_or {
                request.purposes.iter().any(|p| usage.permits(p))
            } else {
                request.purposes.iter().all(|p| usage.permits(p))
            }
    };
    let mut usage = Usage::any();
    let mut usable = true;
    for (i, node) in path.iter().enumerate() {
        let c = cert_of(node);
        if let Some(list) = &c.ext_key_usage {
            let owned: Vec<Vec<u8>> = list.iter().map(|s| c.bytes(*s).to_vec()).collect();
            usage.restrict(&owned);
        }
        if let Some(index) = node.anchor {
            if let Some(allowed) = &roots.anchors[index].allowed {
                usage.restrict(allowed);
            }
        }
        if usable && !asked_for(&usage) {
            errors[i] |= NOT_VALID_FOR_USAGE;
            usable = false;
        }
    }
    // A root Microsoft has cut off - for certificates issued after a date
    // (property 126) or entirely after a date (104) - for the purposes
    // asked: Windows reports the root as distrusted, untrusted and
    // revoked, and so does this.
    if let Some(index) = top.anchor {
        let anchor = &roots.anchors[index];
        let leaf = cert_of(&path[0]);
        let mut cut = usage.clone();
        if let Some((cutoff, purposes)) = &anchor.not_before {
            if leaf.not_before >= *cutoff {
                cut.deny(purposes);
            }
        }
        if let Some((date, purposes)) = &anchor.disallowed {
            if request.time >= *date {
                cut.deny(purposes);
            }
        }
        if usable && !asked_for(&cut) {
            errors[n - 1] |= EXPLICIT_DISTRUST | UNTRUSTED_ROOT | REVOKED;
        }
        usage = cut;
    }
    if request.wants_policy {
        chain_error |= NO_ISSUANCE_CHAIN_POLICY;
    }
    for e in &errors {
        chain_error |= *e;
    }
    Judged { errors, infos, chain_error, usage }
}

/// Whether the purposes the chain allows include any of these.
pub fn usage_permits_any(usage: &Usage, purposes: &[&[u8]]) -> bool {
    purposes.iter().any(|p| usage.permits(p))
}

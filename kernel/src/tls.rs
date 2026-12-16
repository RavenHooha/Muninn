//! TLS 1.3, client side, one cipher suite.
//!
//! What this does: the handshake, the key schedule, and records both
//! ways with ChaCha20-Poly1305. Enough to fetch a page from a server
//! that will not speak anything else, which is most of them now.
//!
//! WHAT THIS DOES NOT DO, and it matters: it does not check the
//! certificate. The server sends one, this reads past it, and nothing
//! verifies that the name on it is the name asked for or that anybody
//! trustworthy signed it. So the encryption protects against somebody
//! listening and not against somebody in the middle, who can present any
//! certificate at all and be believed. That is a real difference and not
//! a technicality - it is the difference between privacy and the
//! appearance of it.
//!
//! Verifying properly means parsing X.509, which means ASN.1, plus
//! RSA-PSS and ECDSA over P-256, plus a set of roots to trust and a
//! clock to check validity against. Each of those is about the size of
//! everything here. Until they exist this says so in the only two places
//! that can be read later: here, and in what the check reports.

use alloc::vec::Vec;

const HANDSHAKE: u8 = 22;
const APPLICATION: u8 = 23;
const CHANGE_CIPHER_SPEC: u8 = 20;
const ALERT: u8 = 21;

const CLIENT_HELLO: u8 = 1;
const SERVER_HELLO: u8 = 2;
const ENCRYPTED_EXTENSIONS: u8 = 8;
const CERTIFICATE: u8 = 11;
const CERTIFICATE_VERIFY: u8 = 15;
const FINISHED: u8 = 20;

/// TLS_CHACHA20_POLY1305_SHA256, the one suite offered.
const SUITE: u16 = 0x1303;
/// x25519, the one group offered.
const GROUP: u16 = 0x001D;

pub struct Session {
    pub link: usize,
    client_key: [u8; 32],
    client_iv: [u8; 12],
    client_seq: u64,
    server_key: [u8; 32],
    server_iv: [u8; 12],
    server_seq: u64,
    /// What has arrived and been decrypted and not yet read.
    inbox: Vec<u8>,
    /// Bytes read off the connection that are not a whole record yet.
    pending: Vec<u8>,
    pub finished: bool,
}

/// The nonce for a record: the fixed part, with the record's number
/// counted into the low eight bytes. Reusing one with the same key gives
/// away both records, which is why the counter is not optional and not
/// reset except when the key changes.
fn nonce_for(iv: &[u8; 12], sequence: u64) -> [u8; 12] {
    let mut out = *iv;
    let counted = sequence.to_be_bytes();
    for i in 0..8 {
        out[4 + i] ^= counted[i];
    }
    out
}

/// Reads until there is at least this much, or the time runs out.
fn fill_to(link: usize, pending: &mut Vec<u8>, want: usize, until: u64) -> bool {
    let mut chunk = [0u8; 2048];
    while pending.len() < want {
        let n = crate::net::tcp_recv(link, &mut chunk);
        if n > 0 {
            pending.extend_from_slice(&chunk[..n]);
            continue;
        }
        if crate::net::tcp_finished(link) {
            return false;
        }
        if crate::time::cycles() > until {
            return false;
        }
        crate::time::spin_ms(1);
    }
    true
}

/// One record off the wire, header and all.
fn take_record(link: usize, pending: &mut Vec<u8>, until: u64) -> Option<(u8, Vec<u8>)> {
    if !fill_to(link, pending, 5, until) {
        return None;
    }
    let kind = pending[0];
    let length = u16::from_be_bytes([pending[3], pending[4]]) as usize;
    // A record cannot be larger than this and a length that says
    // otherwise is a reason to stop rather than to allocate.
    if length > 16640 {
        return None;
    }
    if !fill_to(link, pending, 5 + length, until) {
        return None;
    }
    let body = pending[5..5 + length].to_vec();
    pending.drain(..5 + length);
    Some((kind, body))
}

impl Session {
    /// Decrypts one record, giving back its real content type.
    ///
    /// The type of an encrypted record is a lie by design - every one
    /// says "application data" - and the true type is the last byte of
    /// the plaintext, after any padding, which is why this walks back
    /// over the zeroes.
    fn open_record(&mut self, header: &[u8], body: &mut Vec<u8>) -> Option<u8> {
        let nonce = nonce_for(&self.server_iv, self.server_seq);
        let length = crate::crypto::open(&self.server_key, &nonce, header, body)?;
        self.server_seq += 1;
        body.truncate(length);
        while body.last() == Some(&0) {
            body.pop();
        }
        let kind = body.pop()?;
        Some(kind)
    }

    /// Encrypts one and sends it.
    fn send_record(&mut self, kind: u8, payload: &[u8]) -> bool {
        let mut buffer = Vec::with_capacity(payload.len() + 17);
        buffer.extend_from_slice(payload);
        buffer.push(kind);
        let plain = buffer.len();
        buffer.resize(plain + 16, 0);
        let mut header = [APPLICATION, 0x03, 0x03, 0, 0];
        header[3..5].copy_from_slice(&((plain + 16) as u16).to_be_bytes());
        let Some(_) = crate::crypto::seal(
            &self.client_key,
            &nonce_for(&self.client_iv, self.client_seq),
            &header,
            &mut buffer,
            plain,
        ) else {
            return false;
        };
        self.client_seq += 1;
        let mut out = Vec::with_capacity(5 + buffer.len());
        out.extend_from_slice(&header);
        out.extend_from_slice(&buffer);
        crate::net::tcp_send(self.link, &out) == out.len()
    }

    /// Hands over application data, waiting if there is none yet.
    pub fn read(&mut self, into: &mut [u8], ms: u64) -> Option<usize> {
        let until = crate::time::cycles() + crate::time::ms(ms);
        while self.inbox.is_empty() {
            if self.finished {
                return Some(0);
            }
            let Some((kind, mut body)) = take_record(self.link, &mut self.pending, until) else {
                self.finished = true;
                return Some(0);
            };
            if kind == CHANGE_CIPHER_SPEC {
                continue;
            }
            let mut header = [kind, 0x03, 0x03, 0, 0];
            header[3..5].copy_from_slice(&(body.len() as u16).to_be_bytes());
            let Some(real) = self.open_record(&header, &mut body) else {
                // A record that does not verify is the end of the
                // conversation. Carrying on would mean accepting
                // something somebody else wrote.
                self.finished = true;
                return None;
            };
            match real {
                APPLICATION => self.inbox.extend_from_slice(&body),
                ALERT => {
                    // The second byte is why. Zero is "closing", which is
                    // the polite end of a connection rather than a fault.
                    self.finished = true;
                    return Some(0);
                }
                // A session ticket or a key update request. Neither is
                // acted on here; ignoring a ticket costs a slower
                // handshake next time and nothing else.
                _ => continue,
            }
        }
        let take = self.inbox.len().min(into.len());
        into[..take].copy_from_slice(&self.inbox[..take]);
        self.inbox.drain(..take);
        Some(take)
    }

    pub fn write(&mut self, data: &[u8]) -> bool {
        // One record per 16 KiB, which is the most a record may carry.
        for chunk in data.chunks(16384) {
            if !self.send_record(APPLICATION, chunk) {
                return false;
            }
        }
        true
    }

    pub fn close(&mut self) {
        // A close alert, so the other end knows this was deliberate and
        // not the connection being cut.
        self.send_record(ALERT, &[1, 0]);
        crate::net::tcp_close(self.link);
        crate::net::tcp_release(self.link);
        self.finished = true;
    }
}

/// Builds the ClientHello.
fn client_hello(host: &str, random: &[u8; 32], session_id: &[u8; 32], public: &[u8; 32]) -> Vec<u8> {
    let mut extensions: Vec<u8> = Vec::new();

    let mut add = |kind: u16, body: &[u8], into: &mut Vec<u8>| {
        into.extend_from_slice(&kind.to_be_bytes());
        into.extend_from_slice(&(body.len() as u16).to_be_bytes());
        into.extend_from_slice(body);
    };

    // The name being asked for. Most servers host several and will not
    // answer without being told which.
    let mut sni = Vec::new();
    sni.extend_from_slice(&((host.len() + 3) as u16).to_be_bytes());
    sni.push(0); // a host name
    sni.extend_from_slice(&(host.len() as u16).to_be_bytes());
    sni.extend_from_slice(host.as_bytes());
    add(0, &sni, &mut extensions);

    // Which version. In 1.3 the real version lives here, because the
    // field that used to hold it has to say 1.2 for anything in the
    // middle to pass the message along.
    add(43, &[2, 0x03, 0x04], &mut extensions);

    // Which curve, and the public point for it in the same message - so
    // one round trip is enough.
    let mut groups = Vec::new();
    groups.extend_from_slice(&2u16.to_be_bytes());
    groups.extend_from_slice(&GROUP.to_be_bytes());
    add(10, &groups, &mut extensions);

    let mut shares = Vec::new();
    // Thirty-six: the group, the length of the point, and the point.
    // This said thirty-eight, and the server answered with a fatal
    // decode error - which is the right answer to a length that does not
    // describe what follows it, and says nothing about which length.
    shares.extend_from_slice(&36u16.to_be_bytes());
    shares.extend_from_slice(&GROUP.to_be_bytes());
    shares.extend_from_slice(&32u16.to_be_bytes());
    shares.extend_from_slice(public);
    add(51, &shares, &mut extensions);

    // What signatures would be accepted. Nothing here verifies one, and
    // the extension is still required - a ClientHello without it is
    // refused outright, so leaving it out would fail for a reason
    // unrelated to the real gap.
    let mut signatures = Vec::new();
    let offered: [u16; 5] = [0x0403, 0x0804, 0x0805, 0x0806, 0x0401];
    signatures.extend_from_slice(&((offered.len() * 2) as u16).to_be_bytes());
    for s in offered {
        signatures.extend_from_slice(&s.to_be_bytes());
    }
    add(13, &signatures, &mut extensions);

    let mut body: Vec<u8> = Vec::new();
    body.extend_from_slice(&0x0303u16.to_be_bytes());
    body.extend_from_slice(random);
    body.push(32);
    body.extend_from_slice(session_id);
    body.extend_from_slice(&2u16.to_be_bytes());
    body.extend_from_slice(&SUITE.to_be_bytes());
    body.extend_from_slice(&[1, 0]);
    body.extend_from_slice(&(extensions.len() as u16).to_be_bytes());
    body.extend_from_slice(&extensions);

    let mut message = Vec::with_capacity(body.len() + 4);
    message.push(CLIENT_HELLO);
    message.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
    message.extend_from_slice(&body);
    message
}

/// Pulls the server's public point out of a ServerHello.
fn server_share(body: &[u8]) -> Option<[u8; 32]> {
    // version, random, then a session id whose length is in the way.
    if body.len() < 35 {
        return None;
    }
    let id_length = body[34] as usize;
    let mut at = 35 + id_length;
    if body.len() < at + 4 {
        return None;
    }
    let suite = u16::from_be_bytes([body[at], body[at + 1]]);
    if suite != SUITE {
        return None;
    }
    at += 3; // the suite and the compression byte
    if body.len() < at + 2 {
        return None;
    }
    let total = u16::from_be_bytes([body[at], body[at + 1]]) as usize;
    at += 2;
    let end = (at + total).min(body.len());
    while at + 4 <= end {
        let kind = u16::from_be_bytes([body[at], body[at + 1]]);
        let length = u16::from_be_bytes([body[at + 2], body[at + 3]]) as usize;
        at += 4;
        if at + length > end {
            return None;
        }
        if kind == 51 && length >= 36 {
            let group = u16::from_be_bytes([body[at], body[at + 1]]);
            if group != GROUP {
                return None;
            }
            return body[at + 4..at + 36].try_into().ok();
        }
        at += length;
    }
    None
}

/// Opens a connection and gets through the handshake.
pub fn connect(host: &str, address: [u8; 4], port: u16, ms: u64) -> Option<Session> {
    if !crate::random::trustworthy() {
        crate::serial_println!("  no hardware random generator - refusing to make a key");
        return None;
    }
    let mut secret = [0u8; 32];
    let mut random = [0u8; 32];
    let mut session_id = [0u8; 32];
    if !crate::random::fill(&mut secret)
        || !crate::random::fill(&mut random)
        || !crate::random::fill(&mut session_id)
    {
        return None;
    }
    let public = crate::x25519::public_from(&secret);

    let link = crate::net::tcp_connect(address, port, ms)?;
    let until = crate::time::cycles() + crate::time::ms(ms);

    // The transcript: every handshake message, in order, hashed as it
    // goes. Both ends compute it and the Finished messages prove they
    // agree - which is what stops anybody editing the handshake.
    let mut transcript: Vec<u8> = Vec::new();

    let hello = client_hello(host, &random, &session_id, &public);
    transcript.extend_from_slice(&hello);
    let mut record = Vec::with_capacity(hello.len() + 5);
    record.extend_from_slice(&[HANDSHAKE, 0x03, 0x01]);
    record.extend_from_slice(&(hello.len() as u16).to_be_bytes());
    record.extend_from_slice(&hello);
    if crate::net::tcp_send(link, &record) != record.len() {
        crate::net::tcp_close(link);
        crate::net::tcp_release(link);
        return None;
    }

    let mut pending: Vec<u8> = Vec::new();
    // The ServerHello, in the clear - it has to be, since it carries the
    // key everything after it is encrypted with.
    let their_public = loop {
        let (kind, body) = take_record(link, &mut pending, until)?;
        match kind {
            CHANGE_CIPHER_SPEC => continue,
            HANDSHAKE => {
                if body.len() < 4 || body[0] != SERVER_HELLO {
                    crate::serial_println!("  the server said something other than hello");
                    return None;
                }
                transcript.extend_from_slice(&body);
                break server_share(&body[4..])?;
            }
            ALERT => {
                crate::serial_println!("  the server refused: alert {:?}", body);
                return None;
            }
            _ => return None,
        }
    };

    // The key schedule. Every secret is derived from the one before it
    // and from the transcript so far, which is what ties the keys to
    // this particular conversation.
    let shared = crate::x25519::shared(&their_public, &secret);
    let early = crate::crypto::hkdf_extract(&[0u8; 32], &[0u8; 32]);
    let derived = crate::crypto::derive_secret(&early, "derived", &crate::crypto::sha256(b""));
    let handshake_secret = crate::crypto::hkdf_extract(&derived, &shared);
    let hashed = crate::crypto::sha256(&transcript);
    let client_hs = crate::crypto::derive_secret(&handshake_secret, "c hs traffic", &hashed);
    let server_hs = crate::crypto::derive_secret(&handshake_secret, "s hs traffic", &hashed);

    let mut session = Session {
        link,
        client_key: [0; 32],
        client_iv: [0; 12],
        client_seq: 0,
        server_key: [0; 32],
        server_iv: [0; 12],
        server_seq: 0,
        inbox: Vec::new(),
        pending,
        finished: false,
    };
    crate::crypto::expand_label(&client_hs, "key", &[], &mut session.client_key);
    crate::crypto::expand_label(&client_hs, "iv", &[], &mut session.client_iv);
    crate::crypto::expand_label(&server_hs, "key", &[], &mut session.server_key);
    crate::crypto::expand_label(&server_hs, "iv", &[], &mut session.server_iv);

    // Everything from here is encrypted. What is expected: extensions,
    // a certificate, a signature over the transcript, and a Finished.
    // The certificate and the signature are read past - see the note at
    // the top of this file, which is the whole of the gap.
    let mut messages: Vec<u8> = Vec::new();
    let mut their_finished: Option<Vec<u8>> = None;
    let mut saw_certificate = false;
    while their_finished.is_none() {
        let (kind, mut body) = take_record(session.link, &mut session.pending, until)?;
        if kind == CHANGE_CIPHER_SPEC {
            continue;
        }
        let mut header = [kind, 0x03, 0x03, 0, 0];
        header[3..5].copy_from_slice(&(body.len() as u16).to_be_bytes());
        let Some(real) = session.open_record(&header, &mut body) else {
            crate::serial_println!("  a handshake record did not verify");
            return None;
        };
        if real == ALERT {
            crate::serial_println!("  the server sent an alert during the handshake: {:?}", body);
            return None;
        }
        if real != HANDSHAKE {
            continue;
        }
        messages.extend_from_slice(&body);

        // One record may hold several messages and one message may span
        // records, so they are taken out of a running buffer rather than
        // assumed to line up.
        while messages.len() >= 4 {
            let length = u32::from_be_bytes([0, messages[1], messages[2], messages[3]]) as usize;
            if messages.len() < 4 + length {
                break;
            }
            let whole: Vec<u8> = messages[..4 + length].to_vec();
            messages.drain(..4 + length);
            match whole[0] {
                ENCRYPTED_EXTENSIONS => {}
                CERTIFICATE => saw_certificate = true,
                CERTIFICATE_VERIFY => {}
                FINISHED => their_finished = Some(whole[4..].to_vec()),
                _ => {}
            }
            // The Finished has to be checked against the transcript as
            // it stood *before* it, so it is added after being seen.
            if whole[0] == FINISHED {
                let mut finished_key = [0u8; 32];
                crate::crypto::expand_label(&server_hs, "finished", &[], &mut finished_key);
                let expected = crate::crypto::hmac_sha256(
                    &finished_key, &[&crate::crypto::sha256(&transcript)]);
                let theirs = their_finished.clone().unwrap_or_default();
                let mut differ = 0u8;
                if theirs.len() != 32 {
                    differ = 1;
                } else {
                    for i in 0..32 {
                        differ |= expected[i] ^ theirs[i];
                    }
                }
                if differ != 0 {
                    crate::serial_println!("  the server's Finished does not match the transcript");
                    return None;
                }
            }
            transcript.extend_from_slice(&whole);
        }
    }

    // Our own Finished, which proves we saw the same handshake.
    let mut finished_key = [0u8; 32];
    crate::crypto::expand_label(&client_hs, "finished", &[], &mut finished_key);
    let verify = crate::crypto::hmac_sha256(
        &finished_key, &[&crate::crypto::sha256(&transcript)]);
    let mut finished = Vec::with_capacity(36);
    finished.push(FINISHED);
    finished.extend_from_slice(&32u32.to_be_bytes()[1..]);
    finished.extend_from_slice(&verify);
    if !session.send_record(HANDSHAKE, &finished) {
        return None;
    }

    // And the keys everything after this uses, from the transcript up to
    // and including the server's Finished.
    let after = crate::crypto::sha256(&transcript);
    let derived = crate::crypto::derive_secret(
        &handshake_secret, "derived", &crate::crypto::sha256(b""));
    let master = crate::crypto::hkdf_extract(&derived, &[0u8; 32]);
    let client_app = crate::crypto::derive_secret(&master, "c ap traffic", &after);
    let server_app = crate::crypto::derive_secret(&master, "s ap traffic", &after);
    crate::crypto::expand_label(&client_app, "key", &[], &mut session.client_key);
    crate::crypto::expand_label(&client_app, "iv", &[], &mut session.client_iv);
    crate::crypto::expand_label(&server_app, "key", &[], &mut session.server_key);
    crate::crypto::expand_label(&server_app, "iv", &[], &mut session.server_iv);
    session.client_seq = 0;
    session.server_seq = 0;

    if !saw_certificate {
        crate::serial_println!("  the server sent no certificate, which is unusual");
    }
    Some(session)
}

//! The network, from the card up.
//!
//! Two personalities sit on top of this eventually - Winsock for Windows
//! programs and the Linux socket calls for ELF ones - so nothing here is
//! shaped like either. A socket is a socket; which API asked for it is
//! the front end's business.

/// What the stack needs of a card, and all it needs.
///
/// Polled rather than interrupt-driven. An interrupt would be better and
/// is not the hard part of a network stack; this way the driver is a
/// hundred lines and the thing being got right is the protocols.
pub trait Nic: Send {
    /// This card's hardware address.
    fn mac(&self) -> [u8; 6];
    /// Whether there is a cable in it with something at the other end.
    fn link_up(&self) -> bool;
    /// Sends one frame. False if the card would not take it.
    fn send(&mut self, frame: &[u8]) -> bool;
    /// The next frame that arrived, if one has. Length written.
    fn poll(&mut self, into: &mut [u8]) -> Option<usize>;
}

/// The card this machine has, once it is up.
pub static CARD: spin::Mutex<Option<alloc::boxed::Box<dyn Nic>>> = spin::Mutex::new(None);

pub fn attach(card: alloc::boxed::Box<dyn Nic>) {
    *CARD.lock() = Some(card);
}

pub fn present() -> bool {
    CARD.lock().is_some()
}

/// This machine's hardware address, or zeroes if there is no card.
pub fn mac() -> [u8; 6] {
    CARD.lock().as_ref().map_or([0; 6], |c| c.mac())
}

pub fn link_up() -> bool {
    CARD.lock().as_ref().is_some_and(|c| c.link_up())
}

pub fn send(frame: &[u8]) -> bool {
    CARD.lock().as_mut().is_some_and(|c| c.send(frame))
}

pub fn poll(into: &mut [u8]) -> Option<usize> {
    CARD.lock().as_mut().and_then(|c| c.poll(into))
}

// ---- Ethernet and ARP -------------------------------------------------

pub const ETHERTYPE_ARP: u16 = 0x0806;
pub const ETHERTYPE_IPV4: u16 = 0x0800;
pub const BROADCAST: [u8; 6] = [0xFF; 6];

/// The largest frame this stack will handle. Standard Ethernet, so no
/// jumbo frames - a card configured for 1500 and handed 9000 drops it
/// silently, which is the worst way to find out.
pub const MTU: usize = 1500;
pub const FRAME: usize = 14 + MTU;

/// This machine's address, once something has given it one.
pub static OURS: spin::Mutex<[u8; 4]> = spin::Mutex::new([0; 4]);
/// The way off this network, and who to ask about names.
pub static GATEWAY: spin::Mutex<[u8; 4]> = spin::Mutex::new([0; 4]);
pub static NETMASK: spin::Mutex<[u8; 4]> = spin::Mutex::new([0; 4]);
pub static RESOLVER: spin::Mutex<[u8; 4]> = spin::Mutex::new([0; 4]);

pub fn ours() -> [u8; 4] {
    *OURS.lock()
}

/// Which hardware addresses we have seen, by protocol address.
///
/// Small and fixed: this is a machine on one network talking to a
/// handful of hosts, not a router.
const ARP_ENTRIES: usize = 16;
static ARP: spin::Mutex<[([u8; 4], [u8; 6]); ARP_ENTRIES]> =
    spin::Mutex::new([([0; 4], [0; 6]); ARP_ENTRIES]);

fn arp_remember(ip: [u8; 4], mac: [u8; 6]) {
    if ip == [0; 4] {
        return;
    }
    let mut table = ARP.lock();
    for entry in table.iter_mut() {
        if entry.0 == ip {
            entry.1 = mac;
            return;
        }
    }
    for entry in table.iter_mut() {
        if entry.0 == [0; 4] {
            *entry = (ip, mac);
            return;
        }
    }
    // Full. Replace the first, which is as good a choice as any at this
    // size and better than silently not learning.
    table[0] = (ip, mac);
}

pub fn arp_known(ip: [u8; 4]) -> Option<[u8; 6]> {
    ARP.lock().iter().find(|e| e.0 == ip).map(|e| e.1)
}

/// Lays an Ethernet header over a payload. Returns the whole frame's
/// length.
pub fn frame_into(
    out: &mut [u8],
    to: [u8; 6],
    kind: u16,
    payload: &[u8],
) -> Option<usize> {
    if payload.len() > MTU || out.len() < 14 + payload.len() {
        return None;
    }
    out[0..6].copy_from_slice(&to);
    out[6..12].copy_from_slice(&mac());
    out[12..14].copy_from_slice(&kind.to_be_bytes());
    out[14..14 + payload.len()].copy_from_slice(payload);
    // Ethernet will not carry less than sixty bytes of frame. A card
    // usually pads for you; doing it here means it does not matter
    // whether this one does.
    Some((14 + payload.len()).max(60))
}

/// Builds an ARP request: who has this address?
fn arp_request(target: [u8; 4]) -> [u8; 28] {
    let mut body = [0u8; 28];
    body[0..2].copy_from_slice(&1u16.to_be_bytes()); // Ethernet
    body[2..4].copy_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
    body[4] = 6;
    body[5] = 4;
    body[6..8].copy_from_slice(&1u16.to_be_bytes()); // request
    body[8..14].copy_from_slice(&mac());
    body[14..18].copy_from_slice(&ours());
    // Target hardware address left at zero: that is the question.
    body[24..28].copy_from_slice(&target);
    body
}

/// Answers an ARP request for us, and learns from any ARP at all.
///
/// Both halves matter. Replying is how anything else can send to us; a
/// machine that asks and never answers can start a conversation and not
/// hold one. And every ARP carries the sender's pair, so listening is
/// free knowledge.
fn handle_arp(body: &[u8]) {
    if body.len() < 28 {
        return;
    }
    let operation = u16::from_be_bytes([body[6], body[7]]);
    let sender_mac: [u8; 6] = body[8..14].try_into().unwrap_or([0; 6]);
    let sender_ip: [u8; 4] = body[14..18].try_into().unwrap_or([0; 4]);
    let target_ip: [u8; 4] = body[24..28].try_into().unwrap_or([0; 4]);
    arp_remember(sender_ip, sender_mac);

    if operation != 1 || target_ip != ours() || ours() == [0; 4] {
        return;
    }
    let mut reply = [0u8; 28];
    reply.copy_from_slice(body);
    reply[6..8].copy_from_slice(&2u16.to_be_bytes()); // reply
    reply[8..14].copy_from_slice(&mac());
    reply[14..18].copy_from_slice(&ours());
    reply[18..24].copy_from_slice(&sender_mac);
    reply[24..28].copy_from_slice(&sender_ip);
    let mut out = [0u8; FRAME];
    if let Some(n) = frame_into(&mut out, sender_mac, ETHERTYPE_ARP, &reply) {
        send(&out[..n]);
    }
}

/// Takes whatever has arrived and files it.
///
/// Called from anything that is waiting: there is no interrupt, so the
/// stack only moves when somebody asks it to. Returns how many frames it
/// dealt with.
pub fn pump() -> usize {
    let mut buffer = [0u8; FRAME];
    let mut seen = 0;
    while let Some(n) = poll(&mut buffer) {
        seen += 1;
        if n < 14 {
            continue;
        }
        let kind = u16::from_be_bytes([buffer[12], buffer[13]]);
        match kind {
            ETHERTYPE_ARP => handle_arp(&buffer[14..n]),
            ETHERTYPE_IPV4 => handle_ipv4(&buffer[14..n]),
            _ => {}
        }
    }
    seen
}

/// Asks who has an address and waits for the answer.
pub fn resolve(ip: [u8; 4], ms: u64) -> Option<[u8; 6]> {
    if let Some(known) = arp_known(ip) {
        return Some(known);
    }
    let body = arp_request(ip);
    let mut out = [0u8; FRAME];
    let n = frame_into(&mut out, BROADCAST, ETHERTYPE_ARP, &body)?;
    send(&out[..n]);

    let began = crate::time::cycles();
    while crate::time::ms_since(began) < ms {
        pump();
        if let Some(known) = arp_known(ip) {
            return Some(known);
        }
        crate::time::spin_ms(1);
    }
    None
}

// ---- IPv4 -------------------------------------------------------------

/// The one's-complement sum every one of these protocols uses.
pub fn checksum(parts: &[&[u8]]) -> u16 {
    let mut sum = 0u32;
    let mut odd = None;
    for part in parts {
        let mut at = 0;
        if let Some(high) = odd.take() {
            if !part.is_empty() {
                sum += u32::from(u16::from_be_bytes([high, part[0]]));
                at = 1;
            } else {
                odd = Some(high);
            }
        }
        while at + 1 < part.len() {
            sum += u32::from(u16::from_be_bytes([part[at], part[at + 1]]));
            at += 2;
        }
        if at < part.len() {
            odd = Some(part[at]);
        }
    }
    if let Some(high) = odd {
        sum += u32::from(u16::from_be_bytes([high, 0]));
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

/// What arrived over IP, before anything has looked at it.
fn handle_ipv4(packet: &[u8]) {
    if packet.len() < 20 {
        return;
    }
    let header = ((packet[0] & 0x0F) as usize) * 4;
    if header < 20 || packet.len() < header {
        return;
    }
    let total = u16::from_be_bytes([packet[2], packet[3]]) as usize;
    let body = &packet[header..packet.len().min(total.max(header))];
    let protocol = packet[9];
    let from: [u8; 4] = packet[12..16].try_into().unwrap_or([0; 4]);
    match protocol {
        1 => handle_icmp(from, body),
        17 => handle_udp(from, body),
        _ => {}
    }
}

/// Sends one IP packet, resolving who to hand it to on the way.
///
/// A host on this network is handed the packet directly; anything else
/// goes to the gateway. That decision is what the netmask is for and is
/// the whole of routing at this size.
pub fn send_ipv4(to: [u8; 4], protocol: u8, payload: &[u8]) -> bool {
    let ours = ours();
    if payload.len() + 20 > MTU {
        return false;
    }
    // With no address of our own, the only thing worth sending is the
    // question that gets us one - and that goes to everybody.
    if ours == [0; 4] && to != [0xFF; 4] {
        return false;
    }
    let mask = *NETMASK.lock();
    let on_this_network = (0..4).all(|i| to[i] & mask[i] == ours[i] & mask[i]);
    let next = if on_this_network || to == [0xFF; 4] {
        to
    } else {
        *GATEWAY.lock()
    };
    let Some(hardware) = (if to == [0xFF; 4] {
        Some(BROADCAST)
    } else {
        resolve(next, 1_000)
    }) else {
        return false;
    };

    let total = 20 + payload.len();
    let mut header = [0u8; 20];
    header[0] = 0x45;
    header[2..4].copy_from_slice(&(total as u16).to_be_bytes());
    // An identification that changes, because a receiver may use it to
    // tell one packet from another when reassembling.
    header[4..6].copy_from_slice(&next_id().to_be_bytes());
    // Don't fragment: nothing here reassembles, so a fragmented packet
    // would be a packet lost quietly.
    header[6] = 0x40;
    header[8] = 64;
    header[9] = protocol;
    header[12..16].copy_from_slice(&ours);
    header[16..20].copy_from_slice(&to);
    let sum = checksum(&[&header]);
    header[10..12].copy_from_slice(&sum.to_be_bytes());

    let mut packet = [0u8; MTU];
    packet[..20].copy_from_slice(&header);
    packet[20..total].copy_from_slice(payload);
    let mut out = [0u8; FRAME];
    match frame_into(&mut out, hardware, ETHERTYPE_IPV4, &packet[..total]) {
        Some(n) => send(&out[..n]),
        None => false,
    }
}

static NEXT_ID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

fn next_id() -> u16 {
    NEXT_ID.fetch_add(1, core::sync::atomic::Ordering::Relaxed) as u16
}

// ---- ICMP -------------------------------------------------------------

/// The last echo reply that came back, so a ping can see it.
static ECHO: spin::Mutex<Option<(u16, u16)>> = spin::Mutex::new(None);

fn handle_icmp(from: [u8; 4], body: &[u8]) {
    if body.len() < 8 {
        return;
    }
    match body[0] {
        // An echo request, which is something else pinging us. Answering
        // is most of what makes a machine feel present on a network.
        8 => {
            let mut reply = alloc::vec::Vec::with_capacity(body.len());
            reply.extend_from_slice(body);
            reply[0] = 0; // echo reply
            reply[2] = 0;
            reply[3] = 0;
            let sum = checksum(&[&reply]);
            reply[2..4].copy_from_slice(&sum.to_be_bytes());
            send_ipv4(from, 1, &reply);
        }
        // An echo reply, which is an answer to ours.
        0 => {
            let id = u16::from_be_bytes([body[4], body[5]]);
            let seq = u16::from_be_bytes([body[6], body[7]]);
            *ECHO.lock() = Some((id, seq));
        }
        _ => {}
    }
}

/// Pings a host. Returns how many milliseconds it took to answer.
pub fn ping(to: [u8; 4], ms: u64) -> Option<u64> {
    let id = next_id();
    let seq = 1u16;
    let mut body = [0u8; 16];
    body[0] = 8;
    body[4..6].copy_from_slice(&id.to_be_bytes());
    body[6..8].copy_from_slice(&seq.to_be_bytes());
    for (i, b) in body[8..].iter_mut().enumerate() {
        *b = i as u8;
    }
    let sum = checksum(&[&body]);
    body[2..4].copy_from_slice(&sum.to_be_bytes());

    *ECHO.lock() = None;
    let began = crate::time::cycles();
    if !send_ipv4(to, 1, &body) {
        return None;
    }
    while crate::time::ms_since(began) < ms {
        pump();
        if let Some((got_id, got_seq)) = *ECHO.lock() {
            if got_id == id && got_seq == seq {
                return Some(crate::time::ms_since(began));
            }
        }
        crate::time::spin_ms(1);
    }
    None
}

// ---- UDP --------------------------------------------------------------

/// What a datagram that arrived is kept in until something reads it.
///
/// One slot per bound port, fixed. A real stack queues; this holds the
/// most recent, which is enough for a request-and-answer protocol and is
/// honest about what it is.
pub struct Mailbox {
    pub port: u16,
    pub from: [u8; 4],
    pub from_port: u16,
    pub length: usize,
    pub ready: bool,
    pub data: [u8; 1472],
}

const PORTS: usize = 8;
static MAIL: spin::Mutex<[Mailbox; PORTS]> = spin::Mutex::new(
    [const {
        Mailbox {
            port: 0,
            from: [0; 4],
            from_port: 0,
            length: 0,
            ready: false,
            data: [0; 1472],
        }
    }; PORTS],
);

/// Claims a port so datagrams for it are kept rather than dropped.
pub fn bind_udp(port: u16) -> bool {
    let mut mail = MAIL.lock();
    if mail.iter().any(|m| m.port == port) {
        return true;
    }
    for m in mail.iter_mut() {
        if m.port == 0 {
            m.port = port;
            m.ready = false;
            return true;
        }
    }
    false
}

pub fn unbind_udp(port: u16) {
    let mut mail = MAIL.lock();
    for m in mail.iter_mut() {
        if m.port == port {
            m.port = 0;
            m.ready = false;
        }
    }
}

/// Takes what arrived for a port, if anything has.
pub fn take_udp(port: u16, into: &mut [u8]) -> Option<([u8; 4], u16, usize)> {
    let mut mail = MAIL.lock();
    let m = mail.iter_mut().find(|m| m.port == port && m.ready)?;
    let n = m.length.min(into.len());
    into[..n].copy_from_slice(&m.data[..n]);
    m.ready = false;
    Some((m.from, m.from_port, n))
}

fn handle_udp(from: [u8; 4], body: &[u8]) {
    if body.len() < 8 {
        return;
    }
    let from_port = u16::from_be_bytes([body[0], body[1]]);
    let to_port = u16::from_be_bytes([body[2], body[3]]);
    let length = u16::from_be_bytes([body[4], body[5]]) as usize;
    let payload = &body[8..body.len().min(length.max(8))];

    let mut mail = MAIL.lock();
    let Some(m) = mail.iter_mut().find(|m| m.port == to_port) else {
        return;
    };
    let n = payload.len().min(m.data.len());
    m.data[..n].copy_from_slice(&payload[..n]);
    m.length = n;
    m.from = from;
    m.from_port = from_port;
    m.ready = true;
}

/// Sends a datagram.
///
/// The checksum covers a header that is not in the packet - the
/// addresses and the protocol from the IP header above it. That
/// pseudo-header is why UDP cannot be built without knowing what it is
/// being carried by, and why getting it wrong gives a packet that
/// arrives and is thrown away.
pub fn send_udp(to: [u8; 4], to_port: u16, from_port: u16, payload: &[u8]) -> bool {
    if payload.len() > 1472 {
        return false;
    }
    let ours = ours();
    let length = 8 + payload.len();
    let mut datagram = alloc::vec![0u8; length];
    datagram[0..2].copy_from_slice(&from_port.to_be_bytes());
    datagram[2..4].copy_from_slice(&to_port.to_be_bytes());
    datagram[4..6].copy_from_slice(&(length as u16).to_be_bytes());
    datagram[8..].copy_from_slice(payload);

    let pseudo = [
        ours[0], ours[1], ours[2], ours[3],
        to[0], to[1], to[2], to[3],
        0, 17,
        (length >> 8) as u8, length as u8,
    ];
    let sum = checksum(&[&pseudo, &datagram]);
    // Zero means "not computed" in UDP, so a checksum that really comes
    // out zero is sent as all ones instead.
    let sum = if sum == 0 { 0xFFFF } else { sum };
    datagram[6..8].copy_from_slice(&sum.to_be_bytes());
    send_ipv4(to, 17, &datagram)
}

// ---- DHCP -------------------------------------------------------------

/// Asks the network for an address.
///
/// Four messages by tradition and two that matter: we broadcast a
/// question with no address of our own, something answers with an offer,
/// we ask for what was offered, and it confirms. Doing only the first
/// two would usually work and would be wrong on a network with two
/// servers, where both offer and neither knows which was taken.
///
/// Everything the machine needs to be on a network comes back in the
/// options: the address, the mask that says who is local, the way out,
/// and who to ask about names.
pub fn dhcp(ms: u64) -> bool {
    const CLIENT: u16 = 68;
    const SERVER: u16 = 67;
    if !bind_udp(CLIENT) {
        return false;
    }
    let hardware = mac();
    let xid = ((hardware[4] as u32) << 8 | hardware[5] as u32) ^ 0x4D55_4E00;

    let build = |kind: u8, wanted: Option<[u8; 4]>, server: Option<[u8; 4]>| {
        let mut m = alloc::vec![0u8; 240];
        m[0] = 1; // a request from a client
        m[1] = 1; // over Ethernet
        m[2] = 6; // six bytes of it
        m[4..8].copy_from_slice(&xid.to_be_bytes());
        // Answer by broadcast: a unicast answer would be addressed to an
        // address we do not have yet.
        m[10..12].copy_from_slice(&0x8000u16.to_be_bytes());
        m[28..34].copy_from_slice(&hardware);
        m[236..240].copy_from_slice(&0x6382_5363u32.to_be_bytes());
        m.extend_from_slice(&[53, 1, kind]);
        if let Some(ip) = wanted {
            m.extend_from_slice(&[50, 4]);
            m.extend_from_slice(&ip);
        }
        if let Some(ip) = server {
            m.extend_from_slice(&[54, 4]);
            m.extend_from_slice(&ip);
        }
        // What we would like to be told, beyond the address itself.
        m.extend_from_slice(&[55, 3, 1, 3, 6]);
        m.push(255);
        m
    };

    /// Pulls one option out of a reply.
    fn option(message: &[u8], want: u8) -> Option<&[u8]> {
        if message.len() < 240 {
            return None;
        }
        let mut at = 240;
        while at + 1 < message.len() {
            let kind = message[at];
            if kind == 255 {
                return None;
            }
            if kind == 0 {
                at += 1;
                continue;
            }
            let length = message[at + 1] as usize;
            if at + 2 + length > message.len() {
                return None;
            }
            if kind == want {
                return Some(&message[at + 2..at + 2 + length]);
            }
            at += 2 + length;
        }
        None
    }

    let began = crate::time::cycles();
    let mut offered: Option<([u8; 4], [u8; 4])> = None;
    let mut reply = alloc::vec![0u8; 1472];

    // The discover, then the request, each resent while there is time:
    // a dropped datagram is a normal event and nothing here retransmits
    // for us.
    let mut asked = 0u64;
    loop {
        if crate::time::ms_since(began) >= ms {
            unbind_udp(CLIENT);
            return false;
        }
        if crate::time::ms_since(asked) > 400 || asked == 0 {
            asked = crate::time::cycles();
            let message = match offered {
                None => build(1, None, None),
                Some((ip, server)) => build(3, Some(ip), Some(server)),
            };
            send_udp([0xFF; 4], SERVER, CLIENT, &message);
        }
        pump();
        if let Some((_, _, n)) = take_udp(CLIENT, &mut reply) {
            let message = &reply[..n];
            if message.len() >= 240
                && u32::from_be_bytes([message[4], message[5], message[6], message[7]]) == xid
            {
                let kind = option(message, 53).and_then(|v| v.first().copied());
                let yours: [u8; 4] = message[16..20].try_into().unwrap_or([0; 4]);
                let server: [u8; 4] = option(message, 54)
                    .and_then(|v| v.try_into().ok())
                    .unwrap_or([0; 4]);
                match kind {
                    Some(2) if offered.is_none() => {
                        offered = Some((yours, server));
                        // Ask for it straight away rather than waiting
                        // out the resend timer.
                        asked = 0;
                    }
                    Some(5) => {
                        *OURS.lock() = yours;
                        if let Some(mask) = option(message, 1).and_then(|v| v.try_into().ok()) {
                            *NETMASK.lock() = mask;
                        }
                        if let Some(router) = option(message, 3) {
                            if router.len() >= 4 {
                                *GATEWAY.lock() = router[..4].try_into().unwrap_or([0; 4]);
                            }
                        }
                        if let Some(dns) = option(message, 6) {
                            if dns.len() >= 4 {
                                *RESOLVER.lock() = dns[..4].try_into().unwrap_or([0; 4]);
                            }
                        }
                        unbind_udp(CLIENT);
                        return true;
                    }
                    // A refusal. Start again rather than asking for
                    // something that was turned down.
                    Some(6) => offered = None,
                    _ => {}
                }
            }
        }
        crate::time::spin_ms(1);
    }
}

/// An address as it is written down, for a log line.
pub fn dotted(ip: [u8; 4]) -> alloc::string::String {
    alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
}

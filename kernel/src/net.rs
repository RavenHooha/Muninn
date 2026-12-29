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
    /// Says what the card and its rings look like from the inside.
    ///
    /// For the card that can only be asked by rebooting. A driver that
    /// configures correctly and still carries nothing has gone wrong in
    /// one of three places - the card never took the frame, the card
    /// took it and the wire did not, or frames arrive and the ring never
    /// hands them over - and those are three different pieces of work.
    /// Nothing above the driver can tell them apart.
    fn diagnose(&self, _quiet: bool) {}
}

/// The card this machine has, once it is up.
pub static CARD: crate::lock::Mutex<Option<alloc::boxed::Box<dyn Nic>>> = crate::lock::Mutex::new(None);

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

pub fn diagnose() {
    if let Some(c) = CARD.lock().as_ref() {
        c.diagnose(false);
    }
}

/// The same, to the log only - for a failure inside a program running
/// in the background, whose terminal belongs to someone else by then.
pub fn diagnose_quietly() {
    if let Some(c) = CARD.lock().as_ref() {
        c.diagnose(true);
    }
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
pub static OURS: crate::lock::Mutex<[u8; 4]> = crate::lock::Mutex::new([0; 4]);
/// The way off this network, and who to ask about names.
pub static GATEWAY: crate::lock::Mutex<[u8; 4]> = crate::lock::Mutex::new([0; 4]);
pub static NETMASK: crate::lock::Mutex<[u8; 4]> = crate::lock::Mutex::new([0; 4]);
pub static RESOLVER: crate::lock::Mutex<[u8; 4]> = crate::lock::Mutex::new([0; 4]);

pub fn ours() -> [u8; 4] {
    *OURS.lock()
}

/// What `SYS_NETINFO` answers: one fact about this machine's network as
/// one word, for a program that wants to report it - Winsock's
/// `getsockname`, the IP helper's adapter list.
///
/// 0 to 3 are the four addresses DHCP gave (ours, the gateway, the mask,
/// the resolver), most significant byte first, as they have always been.
/// 4 is the card's hardware address in the low six bytes, first byte
/// most significant. 5 is the card itself: bit 0 when there is one, bit
/// 1 when its link is up, and the MTU this stack uses in bits 16-31. A
/// question this does not know is zero - nothing - rather than one of
/// the answers it does know, which is what any number past 3 used to get.
pub fn info(which: u64) -> u64 {
    let word = |four: [u8; 4]| u32::from_be_bytes(four) as u64;
    match which {
        0 => word(ours()),
        1 => word(*GATEWAY.lock()),
        2 => word(*NETMASK.lock()),
        3 => word(*RESOLVER.lock()),
        4 => mac().iter().fold(0u64, |v, &b| v << 8 | b as u64),
        5 => {
            if !present() {
                return 0;
            }
            1 | (link_up() as u64) << 1 | (MTU as u64) << 16
        }
        _ => 0,
    }
}

/// Which hardware addresses we have seen, by protocol address.
///
/// Small and fixed: this is a machine on one network talking to a
/// handful of hosts, not a router.
const ARP_ENTRIES: usize = 16;
static ARP: crate::lock::Mutex<[([u8; 4], [u8; 6]); ARP_ENTRIES]> =
    crate::lock::Mutex::new([([0; 4], [0; 6]); ARP_ENTRIES]);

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
    // The first twenty-eight bytes, not all of them. Ethernet will not
    // carry a frame under sixty bytes, so a real network pads an ARP out
    // to that - the body arrives as forty-six bytes and
    // `copy_from_slice` wants both sides the same length, which is a
    // panic rather than a wrong answer.
    //
    // Nothing in the emulator ever asked this machine who it was, so
    // this ran for the first time on a real network, in a kernel, with
    // the whole thing stopping as the result.
    reply.copy_from_slice(&body[..28]);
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
/// About a millisecond, given away rather than spun. Every wait in this
/// file used to spin: a name lookup held its core for up to five
/// seconds and a connect for up to ten, and on the laptop the mouse
/// stuttered for as long as PuTTY was looking GitHub up. Before the
/// scheduler runs there is nothing to give the core to, so the boot's
/// own early waits still spin.
pub fn wait_a_moment() {
    if crate::thread::ready() {
        let until = crate::time::cycles() + crate::time::ms(1).max(1);
        crate::thread::arm(crate::thread::Wait::Until(until));
        crate::thread::sleep();
        crate::thread::disarm();
    } else {
        crate::time::spin_ms(1);
    }
}

/// The card, kept serviced while nobody is waiting on it. Every frame
/// used to be taken only by a program in the middle of a network call,
/// so between programs the receive ring filled with whatever the
/// network was broadcasting and nobody answered the router asking who
/// had this machine's address. Minutes after the boot's checks, PuTTY's
/// lookup of github.com came back with nothing. Five milliseconds
/// between turns is long enough to cost nothing and short enough that
/// the ring never fills.
pub extern "C" fn keeper() -> ! {
    loop {
        pump();
        tcp_tick();
        let until = crate::time::cycles() + crate::time::ms(5).max(1);
        crate::thread::arm(crate::thread::Wait::Until(until));
        crate::thread::sleep();
        crate::thread::disarm();
    }
}

/// Starts the keeper once, after the network has an address.
pub fn keep_serviced() {
    use core::sync::atomic::{AtomicBool, Ordering};
    static STARTED: AtomicBool = AtomicBool::new(false);
    if !STARTED.swap(true, Ordering::AcqRel) {
        crate::thread::spawn("net keeper", keeper);
    }
}

pub fn pump() -> usize {
    let mut buffer = [0u8; FRAME];
    let mut seen = 0;
    while let Some(n) = poll(&mut buffer) {
        seen += 1;
        deliver(&buffer[..n]);
    }
    seen
}

/// Takes one frame apart and hands it to whatever speaks its language.
///
/// Public so a check can feed it frames the emulator's network would
/// never send. Everything below this reads bytes somebody else wrote,
/// and in a kernel a length taken on trust is not a wrong answer, it is
/// the machine stopping - which is exactly how this was found out.
pub fn deliver(frame: &[u8]) {
    if frame.len() < 14 {
        return;
    }
    let kind = u16::from_be_bytes([frame[12], frame[13]]);
    match kind {
        ETHERTYPE_ARP => handle_arp(&frame[14..]),
        ETHERTYPE_IPV4 => handle_ipv4(&frame[14..]),
        _ => {}
    }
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
        wait_a_moment();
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
        6 => handle_tcp(from, body),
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
static ECHO: crate::lock::Mutex<Option<(u16, u16)>> = crate::lock::Mutex::new(None);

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
        wait_a_moment();
    }
    None
}

// ---- UDP --------------------------------------------------------------

/// A datagram that arrived, and who sent it.
struct Datagram {
    from: [u8; 4],
    from_port: u16,
    data: alloc::vec::Vec<u8>,
}

/// What datagrams that arrived are kept in until something reads them:
/// a queue per bound port, oldest first.
///
/// It was one slot, holding the most recent, which is enough for a
/// question and its answer and loses all but the last of anything sent
/// as a burst - which is how QUIC sends everything.
struct Mailbox {
    port: u16,
    queue: alloc::collections::VecDeque<Datagram>,
}

/// One for every socket there can be, and some for the kernel's own
/// lookups.
const PORTS: usize = 24;
/// How many datagrams one port keeps. When it is full the newest is
/// dropped, as every stack does: the sender is told nothing either way,
/// and a protocol over UDP expects it.
const KEPT: usize = 64;
static MAIL: crate::lock::Mutex<[Mailbox; PORTS]> = crate::lock::Mutex::new(
    [const { Mailbox { port: 0, queue: alloc::collections::VecDeque::new() } }; PORTS],
);

/// Claims a port so datagrams for it are kept rather than dropped.
///
/// A port already taken is refused rather than shared. It used to say
/// yes, on the grounds that the caller gets what it asked for - but two
/// name lookups that picked the same port then shared one mailbox, each
/// could take the other's answer, and whichever finished first unbound
/// it from under the other. The symptom is a name that does not resolve
/// for no reason, intermittently, which is the worst kind.
pub fn bind_udp(port: u16) -> bool {
    let mut mail = MAIL.lock();
    if port == 0 || mail.iter().any(|m| m.port == port) {
        return false;
    }
    for m in mail.iter_mut() {
        if m.port == 0 {
            m.port = port;
            m.queue.clear();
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
            m.queue.clear();
        }
    }
}

/// Takes the oldest datagram that arrived for a port, if any has: who
/// sent it, and how much of it `into` had room for.
pub fn take_udp(port: u16, into: &mut [u8]) -> Option<([u8; 4], u16, usize)> {
    let (from, from_port, whole) = next_udp(port, into, false)?;
    Some((from, from_port, whole.min(into.len())))
}

/// The same with the datagram's whole length, which is more than was
/// copied when `into` is too small for it, and leaving it in the queue
/// when `leave` says to.
pub fn next_udp(port: u16, into: &mut [u8], leave: bool) -> Option<([u8; 4], u16, usize)> {
    let mut mail = MAIL.lock();
    let m = mail.iter_mut().find(|m| m.port == port && port != 0)?;
    let d = m.queue.front()?;
    let n = d.data.len().min(into.len());
    into[..n].copy_from_slice(&d.data[..n]);
    let what = (d.from, d.from_port, d.data.len());
    if !leave {
        m.queue.pop_front();
    }
    Some(what)
}

/// How long the datagram waiting for a port is, without taking it - or
/// None when nothing is waiting. A program asking whether a datagram
/// socket is readable (`WSAPoll`, `FIONREAD`, a non-blocking `recv`)
/// needs this, and before it there was no way to ask: a datagram socket
/// always looked empty until something received from it.
pub fn udp_waiting(port: u16) -> Option<usize> {
    pump();
    let mail = MAIL.lock();
    mail.iter().find(|m| m.port == port)?.queue.front().map(|d| d.data.len())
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
    let Some(m) = mail.iter_mut().find(|m| m.port == to_port && to_port != 0) else {
        return;
    };
    if m.queue.len() < KEPT {
        m.queue.push_back(Datagram { from, from_port, data: alloc::vec::Vec::from(payload) });
    }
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

    // To this machine itself, it goes straight in at the other end: a
    // card does not hear what it sends, and 127.x.x.x must never reach a
    // wire. The sender is the address it was sent to be heard on.
    let to_self = to[0] == 127;
    if to_self || (to == ours && ours != [0; 4]) {
        handle_udp(if to_self { [127, 0, 0, 1] } else { ours }, &datagram);
        return true;
    }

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
    // Released first, because this runs once at boot and again whenever
    // somebody asks - and a port that is already ours is now refused
    // rather than shared, so asking twice would fail the second time.
    unbind_udp(CLIENT);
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
        wait_a_moment();
    }
}

/// An address as it is written down, for a log line.
pub fn dotted(ip: [u8; 4]) -> alloc::string::String {
    alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
}

// ---- names ------------------------------------------------------------

/// Looks a name up. One question, one answer, no cache.
///
/// The awkward part of DNS is not the query, it is reading the reply: a
/// name in an answer may be a pointer back into the message instead of
/// the name itself, because the same name usually appears twice and the
/// format was designed when that mattered. So walking past a name means
/// following compression, and a message that points at itself has to be
/// refused rather than followed.
pub fn resolve_name(name: &str, ms: u64) -> Option<[u8; 4]> {
    if let Some(known) = cached(name) {
        return Some(known);
    }
    let server = *RESOLVER.lock();
    if server == [0; 4] || name.is_empty() || name.len() > 253 {
        return None;
    }
    // A port of our own, high enough not to collide with anything that
    // listens, and different each time so a late answer to an earlier
    // question is not taken for this one's.
    // Somewhere nothing listens, and a different one each time so a late
    // answer to an earlier question is not taken for this one's. Tried
    // several times, because a port in use is now refused rather than
    // shared.
    let mut port = 0u16;
    for _ in 0..16 {
        let candidate = 40_000 + (next_id() % 20_000);
        if bind_udp(candidate) {
            port = candidate;
            break;
        }
    }
    if port == 0 {
        return None;
    }

    let id = next_id();
    let mut query = alloc::vec::Vec::with_capacity(32 + name.len());
    query.extend_from_slice(&id.to_be_bytes());
    // Recursion desired: we want the answer, not a referral we cannot
    // follow.
    query.extend_from_slice(&0x0100u16.to_be_bytes());
    query.extend_from_slice(&1u16.to_be_bytes()); // one question
    query.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    for label in name.split('.') {
        if label.is_empty() || label.len() > 63 {
            unbind_udp(port);
            return None;
        }
        query.push(label.len() as u8);
        query.extend_from_slice(label.as_bytes());
    }
    query.push(0);
    query.extend_from_slice(&1u16.to_be_bytes()); // an address
    query.extend_from_slice(&1u16.to_be_bytes()); // on the internet

    let began = crate::time::cycles();
    let mut asked = 0u64;
    let mut reply = alloc::vec![0u8; 1472];
    let found = loop {
        if crate::time::ms_since(began) >= ms {
            break None;
        }
        if asked == 0 || crate::time::ms_since(asked) > 700 {
            asked = crate::time::cycles();
            send_udp(server, 53, port, &query);
        }
        pump();
        if let Some((_, _, n)) = take_udp(port, &mut reply) {
            if let Some(address) = read_answer(&reply[..n], id) {
                break Some(address);
            }
        }
        wait_a_moment();
    };
    unbind_udp(port);
    if let Some(address) = found {
        remember(name, address);
    } else {
        // The card's registers, for the next time this happens on the
        // laptop and the question is whether the card stopped or the
        // network did.
        crate::log_println!("  no answer for {} from {}", name, dotted(server));
        diagnose_quietly();
    }
    found
}

/// What has been looked up already.
///
/// Eight names, replaced oldest-first. Not because memory is short but
/// because a resolver on a home router answers a burst of questions less
/// reliably than a few - which is how a name that resolved a minute ago
/// comes back as "did not resolve" for no reason anybody can see.
const NAMES: usize = 8;
static KNOWN: crate::lock::Mutex<[(alloc::string::String, [u8; 4]); NAMES]> = crate::lock::Mutex::new(
    [const { (alloc::string::String::new(), [0u8; 4]) }; NAMES],
);
static NEXT_NAME: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

fn cached(name: &str) -> Option<[u8; 4]> {
    let known = KNOWN.lock();
    known
        .iter()
        .find(|(held, _)| held.as_str() == name)
        .map(|(_, address)| *address)
}

fn remember(name: &str, address: [u8; 4]) {
    let mut known = KNOWN.lock();
    if known.iter().any(|(held, _)| held.as_str() == name) {
        return;
    }
    let at = NEXT_NAME.fetch_add(1, core::sync::atomic::Ordering::Relaxed) % NAMES;
    known[at] = (alloc::string::String::from(name), address);
}

/// Forgets everything, for a machine whose network has changed under it.
pub fn forget_names() {
    let mut known = KNOWN.lock();
    for entry in known.iter_mut() {
        *entry = (alloc::string::String::new(), [0; 4]);
    }
}

/// Steps past a name, following compression. Returns where the next
/// field begins.
fn past_name(message: &[u8], mut at: usize) -> Option<usize> {
    let mut steps = 0;
    loop {
        steps += 1;
        if steps > 128 || at >= message.len() {
            return None;
        }
        let length = message[at];
        if length == 0 {
            return Some(at + 1);
        }
        if length & 0xC0 == 0xC0 {
            // A pointer, which is always the end of this name - whatever
            // it points at is read separately.
            return Some(at + 2);
        }
        at += 1 + length as usize;
    }
}

fn read_answer(message: &[u8], id: u16) -> Option<[u8; 4]> {
    if message.len() < 12 || u16::from_be_bytes([message[0], message[1]]) != id {
        return None;
    }
    let flags = u16::from_be_bytes([message[2], message[3]]);
    // An answer, and one that is not reporting a failure.
    if flags & 0x8000 == 0 || flags & 0x000F != 0 {
        return None;
    }
    let questions = u16::from_be_bytes([message[4], message[5]]) as usize;
    let answers = u16::from_be_bytes([message[6], message[7]]) as usize;
    let mut at = 12;
    for _ in 0..questions {
        at = past_name(message, at)?;
        at += 4; // the type and class we asked about
    }
    for _ in 0..answers.min(64) {
        at = past_name(message, at)?;
        if at + 10 > message.len() {
            return None;
        }
        let kind = u16::from_be_bytes([message[at], message[at + 1]]);
        let length = u16::from_be_bytes([message[at + 8], message[at + 9]]) as usize;
        at += 10;
        if at + length > message.len() {
            return None;
        }
        // Type 1 is an address; anything else here is a name pointing at
        // another name, which this does not follow.
        if kind == 1 && length == 4 {
            return Some(message[at..at + 4].try_into().ok()?);
        }
        at += length;
    }
    None
}

// ---- TCP --------------------------------------------------------------
//
// What is here and what is not, stated plainly, because a TCP that
// quietly does less than TCP is worse than one that says so.
//
// Here: the handshake both ways, in-order data with acknowledgement and
// retransmission, the window the other end advertises, FIN in both
// directions, and RST. A connection that is opened, used and closed
// behaves.
//
// Not here: congestion control beyond sending no more than the window,
// selective acknowledgement, timestamps, window scaling, urgent data,
// and reassembly of segments that arrive out of order - those are
// dropped, and the other end sends them again because they go
// unacknowledged. That last one costs throughput on a lossy path and
// nothing on a clean one, and it is the difference between a few hundred
// lines and a few thousand.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Closed,
    Listen,
    SynSent,
    SynReceived,
    Established,
    FinWait1,
    FinWait2,
    CloseWait,
    LastAck,
    Closing,
    TimeWait,
}

const FIN: u8 = 0x01;
const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const PSH: u8 = 0x08;
const ACK: u8 = 0x10;

/// How long to wait before sending something again, and how many times.
/// Generous, because nothing here measures the round trip.
const RETRY_MS: u64 = 500;
const RETRIES: u32 = 8;

pub struct Connection {
    pub used: bool,
    pub state: State,
    pub local_port: u16,
    pub remote: [u8; 4],
    pub remote_port: u16,
    /// The oldest byte they have not acknowledged.
    pub snd_una: u32,
    /// The next byte to give them.
    pub snd_nxt: u32,
    /// The next byte we expect from them.
    pub rcv_nxt: u32,
    /// How much they say they can take.
    pub window: u32,
    /// Bytes written but not yet acknowledged, oldest first. What has
    /// been sent of it is `snd_nxt - snd_una` bytes from the front.
    pub out: alloc::vec::Vec<u8>,
    /// Bytes that arrived in order and have not been read.
    pub inbox: alloc::vec::Vec<u8>,
    pub sent_at: u64,
    pub tries: u32,
    /// Whether they have said they are finished sending.
    pub their_fin: bool,
    /// Whether the connection was torn down under us.
    pub reset: bool,
    /// Whether our own FIN still needs acknowledging.
    pub our_fin: bool,
}

impl Connection {
    const fn empty() -> Connection {
        Connection {
            used: false,
            state: State::Closed,
            local_port: 0,
            remote: [0; 4],
            remote_port: 0,
            snd_una: 0,
            snd_nxt: 0,
            rcv_nxt: 0,
            window: 0,
            out: alloc::vec::Vec::new(),
            inbox: alloc::vec::Vec::new(),
            sent_at: 0,
            tries: 0,
            their_fin: false,
            reset: false,
            our_fin: false,
        }
    }

    /// How many bytes of `out` have gone out but not been acknowledged.
    fn in_flight(&self) -> usize {
        self.snd_nxt.wrapping_sub(self.snd_una) as usize
    }
}

const CONNECTIONS: usize = 8;
static TCP: crate::lock::Mutex<[Connection; CONNECTIONS]> =
    crate::lock::Mutex::new([const { Connection::empty() }; CONNECTIONS]);

/// How much we are willing to be sent before reading. Advertised to the
/// other end, which is what stops it drowning us.
const RECEIVE_WINDOW: u32 = 16 * 1024;

/// Builds and sends one segment.
fn tcp_out(
    to: [u8; 4],
    from_port: u16,
    to_port: u16,
    seq: u32,
    ack: u32,
    flags: u8,
    window: u32,
    payload: &[u8],
) -> bool {
    let ours = ours();
    let length = 20 + payload.len();
    let mut segment = alloc::vec![0u8; length];
    segment[0..2].copy_from_slice(&from_port.to_be_bytes());
    segment[2..4].copy_from_slice(&to_port.to_be_bytes());
    segment[4..8].copy_from_slice(&seq.to_be_bytes());
    segment[8..12].copy_from_slice(&ack.to_be_bytes());
    // Five 32-bit words of header, no options.
    segment[12] = 5 << 4;
    segment[13] = flags;
    segment[14..16].copy_from_slice(&(window.min(0xFFFF) as u16).to_be_bytes());
    segment[20..].copy_from_slice(payload);

    let pseudo = [
        ours[0], ours[1], ours[2], ours[3],
        to[0], to[1], to[2], to[3],
        0, 6,
        (length >> 8) as u8, length as u8,
    ];
    let sum = checksum(&[&pseudo, &segment]);
    segment[16..18].copy_from_slice(&sum.to_be_bytes());
    send_ipv4(to, 6, &segment)
}

/// Sends whatever is waiting and not yet sent, up to the window.
fn tcp_push(c: &mut Connection) {
    let flight = c.in_flight();
    if c.out.len() <= flight {
        return;
    }
    let room = (c.window as usize).saturating_sub(flight).min(MTU - 40);
    if room == 0 {
        return;
    }
    let take = (c.out.len() - flight).min(room);
    let from = flight;
    // Copied out, because the segment has to be built while the table is
    // locked and `tcp_out` borrows nothing of it.
    let chunk: alloc::vec::Vec<u8> = c.out[from..from + take].to_vec();
    if tcp_out(
        c.remote,
        c.local_port,
        c.remote_port,
        c.snd_nxt,
        c.rcv_nxt,
        ACK | PSH,
        RECEIVE_WINDOW,
        &chunk,
    ) {
        if c.in_flight() == 0 {
            c.sent_at = crate::time::cycles();
            c.tries = 0;
        }
        c.snd_nxt = c.snd_nxt.wrapping_add(take as u32);
    }
}

/// Resends anything that has gone unacknowledged too long.
fn tcp_tick() {
    let mut table = TCP.lock();
    for c in table.iter_mut() {
        if !c.used || c.state == State::Closed {
            continue;
        }
        let waiting = c.in_flight() > 0
            || matches!(c.state, State::SynSent | State::FinWait1 | State::LastAck);
        if !waiting || crate::time::ms_since(c.sent_at) < RETRY_MS {
            continue;
        }
        c.tries += 1;
        if c.tries > RETRIES {
            // Given up on. Not a reset - the other end may be perfectly
            // well and unreachable, which is a different thing and reads
            // the same from here.
            c.state = State::Closed;
            c.reset = true;
            continue;
        }
        c.sent_at = crate::time::cycles();
        match c.state {
            State::SynSent => {
                tcp_out(c.remote, c.local_port, c.remote_port,
                        c.snd_una, 0, SYN, RECEIVE_WINDOW, &[]);
            }
            State::FinWait1 | State::LastAck if c.out.is_empty() => {
                tcp_out(c.remote, c.local_port, c.remote_port,
                        c.snd_nxt.wrapping_sub(1), c.rcv_nxt, FIN | ACK,
                        RECEIVE_WINDOW, &[]);
            }
            _ => {
                // Everything unacknowledged, from the beginning again.
                let take = c.in_flight().min(MTU - 40);
                let chunk: alloc::vec::Vec<u8> = c.out[..take].to_vec();
                tcp_out(c.remote, c.local_port, c.remote_port,
                        c.snd_una, c.rcv_nxt, ACK | PSH, RECEIVE_WINDOW, &chunk);
            }
        }
    }
}

fn handle_tcp(from: [u8; 4], body: &[u8]) {
    if body.len() < 20 {
        return;
    }
    let their_port = u16::from_be_bytes([body[0], body[1]]);
    let our_port = u16::from_be_bytes([body[2], body[3]]);
    let seq = u32::from_be_bytes([body[4], body[5], body[6], body[7]]);
    let ack = u32::from_be_bytes([body[8], body[9], body[10], body[11]]);
    let header = ((body[12] >> 4) as usize) * 4;
    let flags = body[13];
    let window = u16::from_be_bytes([body[14], body[15]]) as u32;
    if header < 20 || body.len() < header {
        return;
    }
    let payload = &body[header..];

    let mut table = TCP.lock();
    let Some(c) = table.iter_mut().find(|c| {
        c.used
            && c.local_port == our_port
            && (c.state == State::Listen
                || (c.remote == from && c.remote_port == their_port))
    }) else {
        return;
    };

    if flags & RST != 0 {
        c.reset = true;
        c.state = State::Closed;
        return;
    }

    match c.state {
        State::SynSent => {
            if flags & SYN != 0 && flags & ACK != 0 && ack == c.snd_una.wrapping_add(1) {
                c.snd_una = ack;
                c.snd_nxt = ack;
                c.rcv_nxt = seq.wrapping_add(1);
                c.window = window;
                c.state = State::Established;
                tcp_out(c.remote, c.local_port, c.remote_port,
                        c.snd_nxt, c.rcv_nxt, ACK, RECEIVE_WINDOW, &[]);
            }
            return;
        }
        State::Listen => {
            if flags & SYN != 0 {
                c.remote = from;
                c.remote_port = their_port;
                c.rcv_nxt = seq.wrapping_add(1);
                c.window = window;
                // A starting number that is not zero, so an old segment
                // from a previous connection on the same ports is not
                // mistaken for part of this one.
                c.snd_una = crate::time::cycles() as u32 | 1;
                c.snd_nxt = c.snd_una;
                c.state = State::SynReceived;
                c.sent_at = crate::time::cycles();
                tcp_out(c.remote, c.local_port, c.remote_port,
                        c.snd_nxt, c.rcv_nxt, SYN | ACK, RECEIVE_WINDOW, &[]);
                c.snd_nxt = c.snd_nxt.wrapping_add(1);
            }
            return;
        }
        State::SynReceived => {
            if flags & ACK != 0 && ack == c.snd_nxt {
                c.snd_una = ack;
                c.state = State::Established;
                c.window = window;
            }
        }
        _ => {}
    }

    if flags & ACK != 0 {
        let acked = ack.wrapping_sub(c.snd_una);
        // Only an acknowledgement of something actually outstanding.
        // A number from the future is either a mistake or someone else's.
        if acked > 0 && acked <= c.snd_nxt.wrapping_sub(c.snd_una) {
            let data = (acked as usize).min(c.out.len());
            c.out.drain(..data);
            c.snd_una = ack;
            c.tries = 0;
            c.sent_at = crate::time::cycles();
            if c.our_fin && c.snd_una == c.snd_nxt {
                c.our_fin = false;
                c.state = match c.state {
                    State::FinWait1 => State::FinWait2,
                    State::Closing => State::TimeWait,
                    State::LastAck => State::Closed,
                    other => other,
                };
            }
        }
        c.window = window;
    }

    // Data, but only the next data. Anything beyond the hole is dropped
    // and will be sent again, because it will not be acknowledged.
    if !payload.is_empty() {
        if seq == c.rcv_nxt {
            let room = (RECEIVE_WINDOW as usize).saturating_sub(c.inbox.len());
            let take = payload.len().min(room);
            c.inbox.extend_from_slice(&payload[..take]);
            c.rcv_nxt = c.rcv_nxt.wrapping_add(take as u32);
        }
        // Acknowledged either way: if this was the segment after a hole,
        // repeating where we are is what asks for the missing one.
        tcp_out(c.remote, c.local_port, c.remote_port,
                c.snd_nxt, c.rcv_nxt, ACK, RECEIVE_WINDOW,
                &[]);
    }

    if flags & FIN != 0 && seq.wrapping_add(payload.len() as u32) == c.rcv_nxt {
        c.their_fin = true;
        c.rcv_nxt = c.rcv_nxt.wrapping_add(1);
        tcp_out(c.remote, c.local_port, c.remote_port,
                c.snd_nxt, c.rcv_nxt, ACK, RECEIVE_WINDOW, &[]);
        c.state = match c.state {
            State::Established | State::SynReceived => State::CloseWait,
            State::FinWait1 => State::Closing,
            State::FinWait2 => State::TimeWait,
            other => other,
        };
    }

    let remote = c.remote;
    let local_port = c.local_port;
    let remote_port = c.remote_port;
    let snd_nxt = c.snd_nxt;
    let rcv_nxt = c.rcv_nxt;
    let _ = (remote, local_port, remote_port, snd_nxt, rcv_nxt);
    tcp_push(c);
}

/// Opens a connection and waits for it to be established.
pub fn tcp_connect(to: [u8; 4], port: u16, ms: u64) -> Option<usize> {
    let local = 49_152 + (next_id() % 16_000);
    let which = {
        let mut table = TCP.lock();
        let slot = table.iter().position(|c| !c.used)?;
        let c = &mut table[slot];
        *c = Connection::empty();
        c.used = true;
        c.state = State::SynSent;
        c.local_port = local;
        c.remote = to;
        c.remote_port = port;
        // Not zero, and not the same twice: an old segment addressed to
        // the same pair of ports should not look like part of this.
        c.snd_una = crate::time::cycles() as u32 | 1;
        c.snd_nxt = c.snd_una;
        c.window = 1024;
        c.sent_at = crate::time::cycles();
        tcp_out(to, local, port, c.snd_una, 0, SYN, RECEIVE_WINDOW, &[]);
        slot
    };

    let began = crate::time::cycles();
    while crate::time::ms_since(began) < ms {
        pump();
        tcp_tick();
        {
            let table = TCP.lock();
            match table[which].state {
                State::Established => return Some(which),
                State::Closed => break,
                _ => {}
            }
        }
        wait_a_moment();
    }
    tcp_close(which);
    None
}

/// Queues bytes to send. Returns how many were taken.
pub fn tcp_send(which: usize, data: &[u8]) -> usize {
    let mut table = TCP.lock();
    let Some(c) = table.get_mut(which) else { return 0 };
    if !c.used || !matches!(c.state, State::Established | State::CloseWait) {
        return 0;
    }
    // Bounded, so a program that writes faster than the network can
    // carry is told to wait rather than being allowed to grow the kernel
    // without limit.
    let room = (64 * 1024usize).saturating_sub(c.out.len());
    let take = data.len().min(room);
    c.out.extend_from_slice(&data[..take]);
    if c.in_flight() == 0 {
        c.sent_at = crate::time::cycles();
        c.tries = 0;
    }
    tcp_push(c);
    take
}

/// Takes what has arrived. Zero means nothing yet, not end of stream -
/// `tcp_finished` is how that is asked.
pub fn tcp_recv(which: usize, into: &mut [u8]) -> usize {
    pump();
    tcp_tick();
    let mut table = TCP.lock();
    let Some(c) = table.get_mut(which) else { return 0 };
    if !c.used {
        return 0;
    }
    let take = c.inbox.len().min(into.len());
    if take > 0 {
        into[..take].copy_from_slice(&c.inbox[..take]);
        c.inbox.drain(..take);
    }
    take
}

/// How much a connection has waiting, and whether it is established and
/// whether the other end has finished - without taking anything. Pumps
/// the card first, because nothing else does: a program that only ever
/// asks "is there anything" must be what moves the bytes in.
pub fn tcp_ready(which: usize) -> (usize, bool, bool) {
    pump();
    tcp_tick();
    let table = TCP.lock();
    match table.get(which) {
        Some(c) if c.used => (
            c.inbox.len(),
            c.state == State::Established,
            c.their_fin || c.reset || c.state == State::Closed,
        ),
        _ => (0, false, true),
    }
}

/// What a connection has waiting, copied out and left in place.
pub fn tcp_peek(which: usize, into: &mut [u8]) -> usize {
    pump();
    tcp_tick();
    let table = TCP.lock();
    let Some(c) = table.get(which) else { return 0 };
    if !c.used {
        return 0;
    }
    let take = c.inbox.len().min(into.len());
    for (k, b) in c.inbox.iter().take(take).enumerate() {
        into[k] = *b;
    }
    take
}

/// Whether the other end has finished sending and we have read it all.
pub fn tcp_finished(which: usize) -> bool {
    let table = TCP.lock();
    table
        .get(which)
        .is_some_and(|c| c.inbox.is_empty() && (c.their_fin || c.reset || c.state == State::Closed))
}

pub fn tcp_state(which: usize) -> State {
    TCP.lock().get(which).map_or(State::Closed, |c| c.state)
}

/// Says we are finished sending, and lets go of the slot once the other
/// end agrees.
pub fn tcp_close(which: usize) {
    let mut table = TCP.lock();
    let Some(c) = table.get_mut(which) else { return };
    if !c.used {
        return;
    }
    match c.state {
        State::Established | State::SynReceived => {
            c.state = State::FinWait1;
            c.our_fin = true;
            c.sent_at = crate::time::cycles();
            tcp_out(c.remote, c.local_port, c.remote_port,
                    c.snd_nxt, c.rcv_nxt, FIN | ACK, RECEIVE_WINDOW, &[]);
            c.snd_nxt = c.snd_nxt.wrapping_add(1);
        }
        State::CloseWait => {
            c.state = State::LastAck;
            c.our_fin = true;
            c.sent_at = crate::time::cycles();
            tcp_out(c.remote, c.local_port, c.remote_port,
                    c.snd_nxt, c.rcv_nxt, FIN | ACK, RECEIVE_WINDOW, &[]);
            c.snd_nxt = c.snd_nxt.wrapping_add(1);
        }
        _ => {
            *c = Connection::empty();
        }
    }
}

/// Gives the slot back once there is nothing left to say.
pub fn tcp_release(which: usize) {
    let mut table = TCP.lock();
    if let Some(c) = table.get_mut(which) {
        *c = Connection::empty();
    }
}

/// Listens on a port. Returns the slot, which becomes a connection when
/// somebody arrives.
pub fn tcp_listen(port: u16) -> Option<usize> {
    let mut table = TCP.lock();
    let slot = table.iter().position(|c| !c.used)?;
    let c = &mut table[slot];
    *c = Connection::empty();
    c.used = true;
    c.state = State::Listen;
    c.local_port = port;
    Some(slot)
}

/// Who is at the other end of a connection.
pub fn tcp_peer(which: usize) -> ([u8; 4], u16) {
    let table = TCP.lock();
    table.get(which).map_or(([0; 4], 0), |c| (c.remote, c.remote_port))
}

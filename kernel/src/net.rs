//! The network, from the card up.
//!
//! Two personalities sit on top of this eventually - Winsock for Windows
//! programs and the Linux socket calls for ELF ones - so nothing here is
//! shaped like either. A socket is a socket; which API asked for it is
//! the front end's business.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// What the stack needs of a card, and all it needs.
///
/// Taking frames is asking for the next one until there is none. An
/// interrupt only says when to begin: `hush` and `listen`.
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
    /// The register that keeps the card from interrupting and what to
    /// write there: all an interrupt's handler may do with a card that
    /// somebody else may be holding. None for one that cannot interrupt.
    fn hush(&self) -> Option<(u64, u32)> {
        None
    }
    /// Has the card interrupt for the next frame. Whatever came before is
    /// forgotten, so look for it once more after this.
    fn listen(&mut self) {}
}

/// The card this machine has, once it is up.
pub static CARD: crate::lock::Mutex<Option<alloc::boxed::Box<dyn Nic>>> = crate::lock::Mutex::new(None);

/// Runs with the card. Preemption is off for as long: a system call that
/// wants the card spins with interrupts off, and a kernel thread taken
/// off its core while holding it would never be given it back.
fn with_card<R>(f: impl FnOnce(&mut dyn Nic) -> R) -> Option<R> {
    let _pinned = crate::thread::NoPreempt::new();
    CARD.lock().as_mut().map(|c| f(c.as_mut()))
}

/// Where on the bus the card is, for its keeper to have it interrupt.
static AT: crate::lock::Mutex<Option<crate::pci::Address>> = crate::lock::Mutex::new(None);

pub fn attach(card: alloc::boxed::Box<dyn Nic>, at: crate::pci::Address) {
    *CARD.lock() = Some(card);
    *AT.lock() = Some(at);
}

pub fn present() -> bool {
    with_card(|_| ()).is_some()
}

/// This machine's hardware address, or zeroes if there is no card.
pub fn mac() -> [u8; 6] {
    with_card(|c| c.mac()).unwrap_or([0; 6])
}

pub fn link_up() -> bool {
    with_card(|c| c.link_up()).unwrap_or(false)
}

pub fn send(frame: &[u8]) -> bool {
    with_card(|c| c.send(frame)).unwrap_or(false)
}

pub fn poll(into: &mut [u8]) -> Option<usize> {
    with_card(|c| c.poll(into)).flatten()
}

pub fn diagnose() {
    with_card(|c| c.diagnose(false));
}

/// The same, to the log only - for a failure inside a program running
/// in the background, whose terminal belongs to someone else by then.
pub fn diagnose_quietly() {
    with_card(|c| c.diagnose(true));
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
    let _pinned = crate::thread::NoPreempt::new();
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
    let _pinned = crate::thread::NoPreempt::new();
    ARP.lock().iter().find(|e| e.0 == ip).map(|e| e.1)
}

/// Packets for a machine on this network whose hardware address is not
/// known yet: the frame, laid out but for where it goes, and when it was
/// put here.
///
/// Sending used to stop and wait for the answer, up to a second, in
/// whatever thread was sending - and with whatever it held. The packet
/// waits instead.
struct Parked {
    next: [u8; 4],
    since: u64,
    frame: alloc::vec::Vec<u8>,
}

static PARKED: crate::lock::Mutex<alloc::vec::Vec<Parked>> = crate::lock::Mutex::new(alloc::vec::Vec::new());
/// How many, and for how long: a machine that has not answered in three
/// seconds is not there, and what was for it is lost like any packet.
const PARKED_MOST: usize = 256;
const PARKED_FOR: u64 = 3_000;

fn park(next: [u8; 4], frame: alloc::vec::Vec<u8>) -> bool {
    let ask = {
        let _pinned = crate::thread::NoPreempt::new();
        let mut parked = PARKED.lock();
        if parked.len() >= PARKED_MOST {
            return false;
        }
        let ask = !parked.iter().any(|p| p.next == next);
        parked.push(Parked { next, since: crate::time::cycles(), frame });
        ask
    };
    if ask {
        arp_ask(next);
    }
    // The answer may have come between looking and parking.
    unpark();
    true
}

/// Sends what waited for an address that is known now.
fn unpark() {
    loop {
        let ready = {
            let _pinned = crate::thread::NoPreempt::new();
            let mut parked = PARKED.lock();
            let known = parked.iter().enumerate().find_map(|(at, p)| arp_known(p.next).map(|mac| (at, mac)));
            known.map(|(at, mac)| (parked.remove(at).frame, mac))
        };
        let Some((mut frame, mac)) = ready else { return };
        frame[0..6].copy_from_slice(&mac);
        send(&frame);
    }
}

/// Asks again for the addresses packets still wait for, once a second,
/// and drops those that have waited too long.
fn parked_tick() {
    use core::sync::atomic::{AtomicU64, Ordering};
    static ASKED: AtomicU64 = AtomicU64::new(0);
    if crate::time::ms_since(ASKED.load(Ordering::Relaxed)) < 1000 {
        return;
    }
    ASKED.store(crate::time::cycles(), Ordering::Relaxed);
    let mut wanted: alloc::vec::Vec<[u8; 4]> = {
        let _pinned = crate::thread::NoPreempt::new();
        let mut parked = PARKED.lock();
        parked.retain(|p| crate::time::ms_since(p.since) < PARKED_FOR);
        parked.iter().map(|p| p.next).collect()
    };
    wanted.sort();
    wanted.dedup();
    for ip in wanted {
        arp_ask(ip);
    }
}

fn arp_ask(ip: [u8; 4]) {
    let mut out = [0u8; FRAME];
    if let Some(n) = frame_into(&mut out, BROADCAST, ETHERTYPE_ARP, &arp_request(ip)) {
        send(&out[..n]);
    }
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
fn read_arp(body: &[u8], ours: [u8; 4]) -> News<'static> {
    if body.len() < 28 {
        return News::Nothing;
    }
    let operation = u16::from_be_bytes([body[6], body[7]]);
    let target: [u8; 4] = body[24..28].try_into().unwrap_or([0; 4]);
    News::Arp {
        ip: body[14..18].try_into().unwrap_or([0; 4]),
        mac: body[8..14].try_into().unwrap_or([0; 6]),
        // The first twenty-eight bytes, not all of them. Ethernet will not
        // carry a frame under sixty bytes, so a real network pads an ARP out
        // to that, and `copy_from_slice` wants both sides the same length,
        // which is a panic rather than a wrong answer. Nothing in the
        // emulator ever asked this machine who it was, so this ran for the
        // first time on a real network, with the whole machine stopping as
        // the result.
        asked: (operation == 1 && target == ours && ours != [0; 4])
            .then(|| body[..28].try_into().unwrap_or([0; 28])),
    }
}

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

/// What `Nic::hush` said, for the handler.
static HUSH: (AtomicU64, AtomicU32) = (AtomicU64::new(0), AtomicU32::new(0));
/// How often the card has interrupted, and how often its keeper found
/// frames it had not been told of.
static HEARD: AtomicU64 = AtomicU64::new(0);
static UNHEARD: AtomicU64 = AtomicU64::new(0);
static LISTENING: AtomicBool = AtomicBool::new(false);

/// The card interrupted: no more of that until its keeper has looked.
fn frame_arrived() {
    let (at, value) = (HUSH.0.load(Ordering::Relaxed), HUSH.1.load(Ordering::Relaxed));
    if at != 0 {
        // Safety: a register of the card's, mapped for as long as there
        // is one, that does nothing but this.
        unsafe { (at as *mut u32).write_volatile(value) };
    }
    HEARD.fetch_add(1, Ordering::Relaxed);
    crate::thread::wake(crate::thread::Wait::Card);
    // Not at the next tick: now, if whoever runs here can be stopped.
    crate::apic::arm_in(1);
}

/// Has the card interrupt this core, where its keeper is. False if it
/// cannot.
fn arrange_interrupts() -> bool {
    let Some(at) = *AT.lock() else { return false };
    let Some((register, value)) = with_card(|c| c.hush()).flatten() else { return false };
    let Some(mut msi) = crate::msi::Msi::open(at) else { return false };
    HUSH.1.store(value, Ordering::Relaxed);
    HUSH.0.store(register, Ordering::Release);
    let Some(vector) = crate::interrupts::claim_vector(frame_arrived) else { return false };
    if msi.aim(crate::apic::id(), vector, 1) == 0 {
        crate::interrupts::release_vector(vector);
        return false;
    }
    msi.enable();
    crate::serial_println!("  the network card interrupts apic {} at vector {:#04x}", crate::apic::id(), vector);
    true
}

/// How often the card has interrupted, and how often its keeper found
/// frames without. None when it is asked instead.
pub fn heard() -> Option<(u64, u64)> {
    LISTENING.load(Ordering::Relaxed)
        .then(|| (HEARD.load(Ordering::Relaxed), UNHEARD.load(Ordering::Relaxed)))
}

/// The card, kept serviced while nobody is waiting on it. Every frame
/// used to be taken only by a program in the middle of a network call,
/// so between programs the receive ring filled with whatever the
/// network was broadcasting and nobody answered the router asking who
/// had this machine's address. Minutes after the boot's checks, PuTTY's
/// lookup of github.com came back with nothing.
///
/// The card says when there is something, and is not asked otherwise:
/// it used to be, every millisecond while there were sockets, and that
/// millisecond was the shortest any answer could take. While frames keep
/// coming the keeper goes on looking and the card says nothing. Beside
/// that there are clocks to keep: every few milliseconds while there are
/// connections.
pub extern "C" fn keeper() -> ! {
    use crate::thread::Wait;
    /// This many times in a row that a frame was there and nobody said:
    /// the card's interrupts do not reach this machine.
    const DEAF: u32 = 8;
    let mut listening = arrange_interrupts();
    LISTENING.store(listening, Ordering::Relaxed);
    // Ahead of whoever has the core, but for no more than its share: a
    // flood of frames must leave some of it.
    crate::thread::set_urgent(crate::thread::current_handle(), crate::thread::DEVICE, true);
    let (mut missed, mut missed_at) = (0, 0);
    let mut slept_out = false;
    let mut heard_before = 0;
    loop {
        let came = pump();
        if came > 0 && slept_out && listening {
            // One that came just as the time was up counts too, so they
            // only add up while not one interrupt comes between them.
            let heard = HEARD.load(Ordering::Relaxed);
            if heard == heard_before {
                missed = if heard == missed_at { missed + 1 } else { 1 };
                missed_at = heard;
                UNHEARD.fetch_add(1, Ordering::Relaxed);
            }
            if missed == DEAF {
                crate::log_println!("  the network card's interrupts do not arrive: asking it every millisecond");
                listening = false;
                LISTENING.store(false, Ordering::Relaxed);
            }
        }
        slept_out = false;
        crate::socket::tick();
        parked_tick();
        if came > 0 {
            crate::thread::yield_now();
            continue;
        }
        let busy = crate::socket::busy();
        if !listening {
            let until = crate::time::cycles() + crate::time::ms(if busy { 1 } else { 5 }).max(1);
            crate::thread::arm(Wait::Until(until));
            crate::thread::sleep();
            crate::thread::disarm();
            continue;
        }
        crate::thread::arm(Wait::Card);
        heard_before = HEARD.load(Ordering::Relaxed);
        with_card(|c| c.listen());
        if pump() == 0 {
            crate::thread::sleep_at_most(if busy { 5 } else { 100 });
            slept_out = true;
        }
        crate::thread::disarm();
    }
}

/// Starts the keeper once: when there are threads to be one of, on a
/// machine with a card, or when a program makes a socket, which it may on
/// one without - there is always 127.0.0.1.
///
/// It used to be started when the network got its address, which is
/// before this core has any threads: nothing was started, and it was
/// written down as started, so no boot ever had one.
pub fn keep_serviced() {
    use core::sync::atomic::{AtomicBool, Ordering};
    static STARTED: AtomicBool = AtomicBool::new(false);
    if crate::thread::ready() && !STARTED.swap(true, Ordering::AcqRel) {
        crate::thread::spawn("net keeper", keeper);
    }
    // It sleeps long while there is no socket, and there is about to be.
    crate::thread::wake(crate::thread::Wait::Card);
}

/// Takes what has arrived. Returns how many frames.
///
/// One thread at a time: two taking frames in turn would deliver them
/// out of order. Whoever finds another at it leaves it to them.
pub fn pump() -> usize {
    use core::sync::atomic::{AtomicBool, Ordering};
    static PUMPING: AtomicBool = AtomicBool::new(false);
    let _pinned = crate::thread::NoPreempt::new();
    if PUMPING.swap(true, Ordering::AcqRel) {
        return 0;
    }
    let mut buffer = [0u8; FRAME];
    let mut seen = 0;
    // Not for ever: this has the core to itself for as long as it runs.
    crate::socket::more_to_come();
    while seen < 256 {
        let Some(n) = poll(&mut buffer) else { break };
        seen += 1;
        deliver(&buffer[..n]);
    }
    crate::socket::settle();
    PUMPING.store(false, Ordering::Release);
    seen
}

/// Takes one frame apart and hands it to whatever speaks its language.
///
/// Public so a check can feed it frames the emulator's network would
/// never send. Everything below this reads bytes somebody else wrote,
/// and in a kernel a length taken on trust is not a wrong answer, it is
/// the machine stopping - which is exactly how this was found out.
///
/// In two halves. What reads the bytes keeps nothing and takes no lock, and
/// runs behind a fence (`fence.rs`): a mistake in it loses the frame, which
/// networks do as well. What then does something about it has no bytes to
/// misread.
pub fn deliver(frame: &[u8]) {
    let ours = ours();
    let mask = *NETMASK.lock();
    match crate::fence::run(|| understand(frame, ours, mask)) {
        Some(news) => act(news, ours),
        None => crate::log_println!("  network: a frame of {} bytes was thrown away", frame.len()),
    }
}

/// What a frame turned out to be.
enum News<'a> {
    Nothing,
    /// Somebody said who they are, and may have asked who we are: the first
    /// twenty-eight bytes, whatever the frame was padded to.
    Arp { ip: [u8; 4], mac: [u8; 6], asked: Option<[u8; 28]> },
    Ping { from: [u8; 4], body: &'a [u8] },
    Pong(u16, u16),
    /// Nobody has the port that a datagram from the one went to at the
    /// other.
    Nobody(crate::tcp::End, crate::tcp::End),
    Segment(crate::tcp::Segment),
    /// And the start of its packet, for the sender if nobody wants it.
    Datagram { from: crate::tcp::End, to: crate::tcp::End, data: &'a [u8], start: &'a [u8], to_all: bool },
}

/// The next frame is misread on purpose (`crash frame`).
pub static MISREAD: AtomicBool = AtomicBool::new(false);

fn understand(frame: &[u8], ours: [u8; 4], mask: [u8; 4]) -> News<'_> {
    if MISREAD.load(Ordering::Relaxed) && MISREAD.swap(false, Ordering::Relaxed) {
        panic!("asked for, in the middle of a frame");
    }
    if frame.len() < 14 {
        return News::Nothing;
    }
    match u16::from_be_bytes([frame[12], frame[13]]) {
        ETHERTYPE_ARP => read_arp(&frame[14..], ours),
        ETHERTYPE_IPV4 => read_ipv4(&frame[14..], ours, mask),
        _ => News::Nothing,
    }
}

fn act(news: News, ours: [u8; 4]) {
    match news {
        News::Nothing => {}
        News::Arp { ip, mac: theirs, asked } => {
            arp_remember(ip, theirs);
            unpark();
            let Some(mut reply) = asked else { return };
            reply[6..8].copy_from_slice(&2u16.to_be_bytes()); // reply
            reply[8..14].copy_from_slice(&mac());
            reply[14..18].copy_from_slice(&ours);
            reply[18..24].copy_from_slice(&theirs);
            reply[24..28].copy_from_slice(&ip);
            let mut out = [0u8; FRAME];
            if let Some(n) = frame_into(&mut out, theirs, ETHERTYPE_ARP, &reply) {
                send(&out[..n]);
            }
        }
        // Answering is most of what makes a machine feel present on a
        // network.
        News::Ping { from, body } => {
            let mut reply = alloc::vec::Vec::from(body);
            reply[0] = 0; // echo reply
            reply[2..4].fill(0);
            let sum = checksum(&[&reply]);
            reply[2..4].copy_from_slice(&sum.to_be_bytes());
            send_ipv4(ours, from, 1, 64, &reply);
        }
        News::Pong(id, seq) => *ECHO.lock() = Some((id, seq)),
        News::Nobody(from, to) => crate::socket::unreachable(from, to),
        News::Segment(s) => crate::socket::segment(s),
        News::Datagram { from, to, data, start, to_all } => {
            let heard = crate::socket::datagram(from, to, data, to_all);
            // Whatever address this brought is ours by now.
            let ours = self::ours();
            if !heard && !to_all && ours != [0; 4] {
                // Nobody has that port, which the sender is told - with the
                // start of what it sent, for it to know which.
                let mut answer = alloc::vec![3u8, 3, 0, 0, 0, 0, 0, 0];
                answer.extend_from_slice(start);
                let sum = checksum(&[&answer]);
                answer[2..4].copy_from_slice(&sum.to_be_bytes());
                send_ipv4(ours, from.0, 1, 64, &answer);
            }
        }
    }
}

/// Asks who has an address and waits for the answer.
pub fn resolve(ip: [u8; 4], ms: u64) -> Option<[u8; 6]> {
    if let Some(known) = arp_known(ip) {
        return Some(known);
    }
    arp_ask(ip);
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
    // Eight bytes at a time, in this machine's byte order: a sum of
    // sixteen-bit pieces that carries round comes out the same whichever
    // order the bytes are in, only itself swapped (RFC 1071).
    let mut sum = 0u64;
    let mut add = |v: u64| {
        let (s, carried) = sum.overflowing_add(v);
        sum = s + u64::from(carried);
    };
    // A part that begins at an odd byte has every byte in the other half.
    let mut odd = false;
    for part in parts {
        let mut part = *part;
        if odd && !part.is_empty() {
            add(u64::from(part[0]) << 8);
            part = &part[1..];
            odd = false;
        }
        let mut words = part.chunks_exact(8);
        for w in &mut words {
            add(u64::from_le_bytes(w.try_into().unwrap()));
        }
        let rest = words.remainder();
        if !rest.is_empty() {
            let mut last = [0u8; 8];
            last[..rest.len()].copy_from_slice(rest);
            add(u64::from_le_bytes(last));
        }
        odd ^= part.len() % 2 == 1;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16).swap_bytes()
}

/// What arrived over IP, before anything has looked at it.
fn read_ipv4(packet: &[u8], ours: [u8; 4], mask: [u8; 4]) -> News<'_> {
    if packet.len() < 20 {
        return News::Nothing;
    }
    let header = ((packet[0] & 0x0F) as usize) * 4;
    if header < 20 || packet.len() < header {
        return News::Nothing;
    }
    if checksum(&[&packet[..header]]) != 0 {
        return News::Nothing;
    }
    let total = u16::from_be_bytes([packet[2], packet[3]]) as usize;
    let body = &packet[header..packet.len().min(total.max(header))];
    let protocol = packet[9];
    let from: [u8; 4] = packet[12..16].try_into().unwrap_or([0; 4]);
    let to: [u8; 4] = packet[16..20].try_into().unwrap_or([0; 4]);
    // Addressed to this machine, or to everybody. 127.x.x.x is nobody
    // on a wire: a packet that says so was made up to look as if it came
    // from in here. Without an address yet, whatever comes may be the
    // one that brings it.
    let to_all = everybody_on(to, ours, mask);
    if to[0] == 127 || from[0] == 127 || !(to == ours || to_all || ours == [0; 4]) {
        return News::Nothing;
    }
    // A piece of a packet. Nothing here puts them together.
    if packet[6] & 0x3F != 0 || packet[7] != 0 {
        return News::Nothing;
    }
    match protocol {
        1 => read_icmp(from, body),
        6 if !to_all && sum_over(from, to, 6, body) == 0 => {
            crate::tcp::Segment::read(from, to, body).map_or(News::Nothing, News::Segment)
        }
        17 => read_udp(from, to, to_all, packet, body),
        _ => News::Nothing,
    }
}

/// Whether an address is everybody on this network at once.
pub fn everybody(ip: [u8; 4]) -> bool {
    everybody_on(ip, ours(), *NETMASK.lock())
}

fn everybody_on(ip: [u8; 4], ours: [u8; 4], mask: [u8; 4]) -> bool {
    ip == [0xFF; 4]
        || ours != [0; 4] && mask != [0; 4] && mask != [0xFF; 4] && (0..4).all(|i| ip[i] == ours[i] | !mask[i])
}

/// The checksum of a TCP segment or a UDP datagram, which covers the
/// addresses it goes between as well: those are in the IP header above
/// it, and a packet that arrives at the wrong machine is caught by it.
/// Zero over one whose own checksum is in place and right.
pub fn sum_over(from: [u8; 4], to: [u8; 4], protocol: u8, body: &[u8]) -> u16 {
    let n = body.len();
    checksum(&[&from, &to, &[0, protocol, (n >> 8) as u8, n as u8], body])
}

/// Sends one IP packet, finding who to hand it to on the way. False if
/// it could not go; true if it did, or will when the machine it is
/// handed to has said where it is.
///
/// A host on this network is handed the packet directly; anything else
/// goes to the gateway. That decision is what the netmask is for and is
/// the whole of routing at this size.
pub fn send_ipv4(from: [u8; 4], to: [u8; 4], protocol: u8, ttl: u8, payload: &[u8]) -> bool {
    let ours = ours();
    if payload.len() + 20 > MTU {
        return false;
    }
    // With no address of our own, the only thing worth sending is the
    // question that gets us one - and that goes to everybody.
    let to_all = everybody(to);
    if ours == [0; 4] && !to_all {
        return false;
    }
    let mask = *NETMASK.lock();
    let on_this_network = (0..4).all(|i| to[i] & mask[i] == ours[i] & mask[i]);
    let next = if on_this_network { to } else { *GATEWAY.lock() };
    let hardware = if to_all {
        Some(BROADCAST)
    } else if to[0] >> 4 == 14 {
        // A group, whose hardware address is made of its own.
        Some([0x01, 0x00, 0x5E, to[1] & 0x7F, to[2], to[3]])
    } else if next == [0; 4] {
        // Off this network, and no way off it.
        return false;
    } else {
        arp_known(next)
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
    header[8] = ttl;
    header[9] = protocol;
    header[12..16].copy_from_slice(&from);
    header[16..20].copy_from_slice(&to);
    let sum = checksum(&[&header]);
    header[10..12].copy_from_slice(&sum.to_be_bytes());

    let mut packet = [0u8; MTU];
    packet[..20].copy_from_slice(&header);
    packet[20..total].copy_from_slice(payload);
    let mut out = [0u8; FRAME];
    let Some(n) = frame_into(&mut out, hardware.unwrap_or([0; 6]), ETHERTYPE_IPV4, &packet[..total]) else {
        return false;
    };
    match hardware {
        Some(_) => send(&out[..n]),
        None => park(next, alloc::vec::Vec::from(&out[..n])),
    }
}

static NEXT_ID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

fn next_id() -> u16 {
    NEXT_ID.fetch_add(1, core::sync::atomic::Ordering::Relaxed) as u16
}

// ---- ICMP -------------------------------------------------------------

/// The last echo reply that came back, so a ping can see it.
static ECHO: crate::lock::Mutex<Option<(u16, u16)>> = crate::lock::Mutex::new(None);

fn read_icmp(from: [u8; 4], body: &[u8]) -> News<'_> {
    if body.len() < 8 {
        return News::Nothing;
    }
    match body[0] {
        // An echo request, which is something else pinging us.
        8 => News::Ping { from, body },
        // An echo reply, which is an answer to ours.
        0 => News::Pong(u16::from_be_bytes([body[4], body[5]]), u16::from_be_bytes([body[6], body[7]])),
        // Nobody has that port, says the machine a datagram went to. The
        // start of the datagram is in it, and says whose it was.
        3 if body[1] == 3 && body.len() >= 8 + 20 + 8 => {
            let packet = &body[8..];
            let header = ((packet[0] & 0x0F) as usize) * 4;
            if packet[9] != 17 || header < 20 || packet.len() < header + 4 {
                return News::Nothing;
            }
            let end = |ip: usize, port: usize| {
                ([packet[ip], packet[ip + 1], packet[ip + 2], packet[ip + 3]],
                 u16::from_be_bytes([packet[header + port], packet[header + port + 1]]))
            };
            News::Nobody(end(12, 0), end(16, 2))
        }
        _ => News::Nothing,
    }
}

/// Pings a host. Returns how many milliseconds it took to answer.
pub fn ping(to: [u8; 4], ms: u64) -> Option<u64> {
    echo(to, ms, || {
        pump();
        wait_a_moment();
    }).map(|cycles| cycles / crate::time::ms(1).max(1))
}

/// The same with nobody but the card's keeper looking for the answer, and
/// in cycles.
pub fn ping_unasked(to: [u8; 4], ms: u64) -> Option<u64> {
    echo(to, ms, crate::thread::yield_now)
}

fn echo(to: [u8; 4], ms: u64, meanwhile: impl Fn()) -> Option<u64> {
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
    if !send_ipv4(ours(), to, 1, 64, &body) {
        return None;
    }
    while crate::time::ms_since(began) < ms {
        if *ECHO.lock() == Some((id, seq)) {
            return Some(crate::time::cycles() - began);
        }
        meanwhile();
    }
    None
}

// ---- UDP --------------------------------------------------------------

fn read_udp<'a>(from: [u8; 4], to: [u8; 4], to_all: bool, packet: &'a [u8], body: &'a [u8]) -> News<'a> {
    if body.len() < 8 {
        return News::Nothing;
    }
    let from_port = u16::from_be_bytes([body[0], body[1]]);
    let to_port = u16::from_be_bytes([body[2], body[3]]);
    let length = u16::from_be_bytes([body[4], body[5]]) as usize;
    if length < 8 || length > body.len() {
        return News::Nothing;
    }
    let body = &body[..length];
    // A checksum of zero is a sender that did not make one.
    if body[6..8] != [0, 0] && sum_over(from, to, 17, body) != 0 {
        return News::Nothing;
    }
    News::Datagram {
        from: (from, from_port), to: (to, to_port), data: &body[8..], to_all,
        start: &packet[..packet.len().min(((packet[0] & 0x0F) as usize) * 4 + 8)],
    }
}

/// Sends a datagram.
///
/// The checksum covers a header that is not in the packet - the
/// addresses and the protocol from the IP header above it. That
/// pseudo-header is why UDP cannot be built without knowing what it is
/// being carried by, and why getting it wrong gives a packet that
/// arrives and is thrown away.
pub fn send_datagram(from: crate::tcp::End, to: crate::tcp::End, ttl: u8, payload: &[u8]) -> bool {
    let length = 8 + payload.len();
    if length + 20 > MTU {
        return false;
    }
    let mut datagram = alloc::vec![0u8; length];
    datagram[0..2].copy_from_slice(&from.1.to_be_bytes());
    datagram[2..4].copy_from_slice(&to.1.to_be_bytes());
    datagram[4..6].copy_from_slice(&(length as u16).to_be_bytes());
    datagram[8..].copy_from_slice(payload);
    let sum = sum_over(from.0, to.0, 17, &datagram);
    // Zero means "not computed" in UDP, so a checksum that really comes
    // out zero is sent as all ones instead.
    let sum = if sum == 0 { 0xFFFF } else { sum };
    datagram[6..8].copy_from_slice(&sum.to_be_bytes());
    send_ipv4(from.0, to.0, 17, ttl, &datagram)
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
    let Some(socket) = crate::socket::kernel_datagrams(CLIENT) else {
        return false;
    };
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
            crate::socket::kernel_close(socket);
            return false;
        }
        if crate::time::ms_since(asked) > 400 || asked == 0 {
            asked = crate::time::cycles();
            let message = match offered {
                None => build(1, None, None),
                Some((ip, server)) => build(3, Some(ip), Some(server)),
            };
            crate::socket::kernel_send_to(socket, ([0xFF; 4], SERVER), &message);
        }
        if let Some(n) = crate::socket::kernel_recv_from(socket, &mut reply) {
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
                        crate::socket::kernel_close(socket);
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
    // A port of its own each time, and any that nobody has, so that a
    // late answer to an earlier question is not taken for this one's.
    let socket = crate::socket::kernel_datagrams(0)?;

    let id = next_id();
    // At most a name and a header.
    let mut query = alloc::vec::Vec::with_capacity(32 + name.len());
    query.extend_from_slice(&id.to_be_bytes());
    // Recursion desired: we want the answer, not a referral we cannot
    // follow.
    query.extend_from_slice(&0x0100u16.to_be_bytes());
    query.extend_from_slice(&1u16.to_be_bytes()); // one question
    query.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    for label in name.split('.') {
        if label.is_empty() || label.len() > 63 {
            crate::socket::kernel_close(socket);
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
            crate::socket::kernel_send_to(socket, (server, 53), &query);
        }
        if let Some(n) = crate::socket::kernel_recv_from(socket, &mut reply) {
            if let Some(address) = read_answer(&reply[..n], id) {
                break Some(address);
            }
        }
        wait_a_moment();
    };
    crate::socket::kernel_close(socket);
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

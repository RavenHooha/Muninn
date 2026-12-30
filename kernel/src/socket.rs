//! Sockets, shaped like neither API that will ask for one.
//!
//! Two personalities sit on this: Winsock for Windows programs and the
//! Linux socket calls for ELF ones. Putting the stack in the kernel is
//! only worth anything if neither of them shows through - so a socket
//! here has no notion of `WSAStartup`, no `SOCKET` type, no `errno`.
//! Those belong to the front ends, which are thin on purpose.
//!
//! One table, under one lock, holds every socket and everything a packet
//! has to be matched against. Three rules keep that from being trouble:
//!
//! - Nothing waits, sends or wakes while it is held. What there is to
//!   send is put in a list and goes out after (`flush`), through one
//!   thread at a time so that it leaves in the order it was made.
//! - A packet for this machine itself goes through the same list and in
//!   at the other end, so a connection to 127.0.0.1 is TCP like any
//!   other and not a special case of it.
//! - Kernel threads can be taken off their core, and a system call
//!   spins with interrupts off; so the lock is only ever taken with
//!   preemption off (`enter`).
//!
//! What a socket has *seen* - bytes came, somebody arrived, a connection
//! was made or lost - is kept on it as a set of news, each with why. It
//! is news and not state: a program that is told by event of each thing
//! that happens needs to be told once, and one that asks later needs to
//! hear of what it missed. Winsock's network events are exactly this and
//! give the bits their numbers; nothing here depends on that.

use crate::tcp::{Conn, End, Ended, KeepAlive, Segment, Shape, State, ACK, RST, SYN};
use crate::thread::{NoPreempt, Wait};
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;

/// A handle with this in it is a socket, not a file or a pipe.
pub const SOCKET_MARK: u64 = 0x6000_0000;
/// With this in it, a number is a socket's own (`state` says it) and not
/// a handle's. For the library that serves a program's sockets, which is
/// told of them by that number, and which has to reach one whatever
/// becomes of the handle it was last asked through.
pub const BY_NUMBER: u64 = 1 << 32;

/// Why a socket call could not be done.
///
/// A system call answers with one as a number just under what any count
/// or handle can be, so a caller tells them apart by size alone. The
/// numbers are this kernel's own; each front end has its API's name for
/// them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Fault {
    /// Not a socket of the caller's.
    NotSocket = 1,
    /// Nothing yet, and the caller did not want to wait.
    WouldBlock = 2,
    /// Not in this state, or not with this argument.
    Invalid = 3,
    NotConnected = 4,
    Refused = 5,
    TimedOut = 6,
    /// The other end threw the connection away.
    Reset = 7,
    /// This end did.
    Aborted = 8,
    InUse = 9,
    Access = 10,
    /// Not an address of this machine, or not one that can be gone to.
    NoAddress = 11,
    /// There is no network to go by.
    NoNetwork = 12,
    TooLong = 13,
    /// That direction has been shut.
    Shut = 14,
    Connected = 15,
    /// Not for this kind of socket.
    Unsupported = 16,
    /// The caller has as many sockets as it may.
    TooMany = 17,
    /// The socket was closed, or the program told to end, while waiting.
    Interrupted = 18,
    /// The machine has as many as it will keep.
    NoRoom = 19,
}

impl Fault {
    pub fn code(self) -> u64 {
        u64::MAX - 1000 - self as u64
    }
}

impl From<Ended> for Fault {
    fn from(why: Ended) -> Fault {
        match why {
            Ended::Refused => Fault::Refused,
            Ended::Reset => Fault::Reset,
            Ended::TimedOut => Fault::TimedOut,
            Ended::Aborted => Fault::Aborted,
        }
    }
}

// What a socket can have news of.
pub const READ: u32 = 1;
pub const WRITE: u32 = 2;
pub const ACCEPT: u32 = 8;
pub const CONNECT: u32 = 16;
pub const CLOSE: u32 = 32;

/// How many sockets one process may have, and how many there may be:
/// enough that no program meets either, and that one which opens sockets
/// for ever stops itself and not the rest.
const EACH: usize = 4096;
const ALL: usize = 32_768;
/// Somebody who knocks and never comes in takes one of these for ten
/// seconds.
const HALF_OPEN: usize = 128;
/// The most a listener keeps waiting to be accepted.
const BACKLOG: usize = 200;
/// What a connection may hold each way to begin with unless the program
/// says, how far that may grow where the line can carry more, and what all
/// of them together are kept to by giving each less.
const BUFFER: usize = 256 << 10;
const GROWN: usize = 4 << 20;
const SMALLEST: usize = 16 << 10;
const BUDGET: usize = 64 << 20;
/// The most a program can ask for.
const LARGEST: usize = 4 << 20;
/// What a datagram socket holds unless told otherwise, and how many
/// datagrams whatever their size.
const DATAGRAMS: usize = 64 << 10;
const DATAGRAM_COUNT: usize = 4096;
/// The largest datagram there is, and the largest one frame carries.
pub const LONGEST: usize = 65_507;
const ONE_FRAME: usize = crate::net::MTU - 28;
/// The first port given to a socket that did not choose.
const EPHEMERAL: u16 = 49_152;

const HOME: [u8; 4] = [127, 0, 0, 1];
const ANY: [u8; 4] = [0; 4];

enum Item {
    From(End, Vec<u8>),
    /// A datagram sent earlier came to a machine where nobody has that
    /// port.
    Nobody,
}

enum Body {
    /// A stream socket that is nothing yet.
    Idle,
    Listening { backlog: usize, queue: VecDeque<u32>, coming: Vec<u32> },
    Stream(Box<Conn>),
    Datagram { queue: VecDeque<Item>, bytes: usize, peer: Option<End>, home: Option<[u8; 4]> },
}

struct Socket {
    owner: u64,
    /// How many handles name it. None: nobody holds it, and it is here
    /// until its connection has finished, or until it is accepted.
    handles: usize,
    /// The listener it arrived at and has not been accepted from.
    parent: Option<u32>,
    stream: bool,
    bound: Option<End>,
    body: Body,
    /// Why the last attempt to connect came to nothing.
    failed: Option<Fault>,
    made_at: Option<u64>,

    nonblocking: bool,
    reuse: bool,
    exclusive: bool,
    broadcast: bool,
    /// Whether to be told of a port nobody has.
    told_nobody: bool,
    keep_on: bool,
    keep: KeepAlive,
    linger: Option<u64>,
    incoming: Option<usize>,
    outgoing: Option<usize>,
    ttl: u8,
    /// The same for what goes to a group, which stays on this network
    /// unless the program says otherwise.
    group_ttl: u8,
    shut_in: bool,
    shut_out: bool,

    news: u32,
    /// The part of the news nobody has been woken for.
    untold: u32,
    connect_error: Option<Fault>,
    close_error: Option<Fault>,
    /// A send found no room, and wants to hear when there is some.
    wants_room: bool,
    /// Whether its owner's `news_for` reports it, and whether it is in
    /// the list to be.
    watched: bool,
    listed: bool,
    sleepers: usize,
}

impl Socket {
    fn new(owner: u64, stream: bool) -> Socket {
        Socket {
            owner,
            handles: 0,
            parent: None,
            stream,
            bound: None,
            body: if stream {
                Body::Idle
            } else {
                Body::Datagram { queue: VecDeque::new(), bytes: 0, peer: None, home: None }
            },
            failed: None,
            made_at: None,
            nonblocking: false,
            reuse: false,
            exclusive: false,
            broadcast: false,
            told_nobody: true,
            keep_on: false,
            keep: KeepAlive { after: 7_200_000, every: 1000, times: 10 },
            linger: None,
            incoming: None,
            outgoing: None,
            ttl: 128,
            group_ttl: 1,
            shut_in: false,
            shut_out: false,
            // A datagram can be sent from the start.
            news: if stream { 0 } else { WRITE },
            untold: if stream { 0 } else { WRITE },
            connect_error: None,
            close_error: None,
            wants_room: false,
            watched: false,
            listed: false,
            sleepers: 0,
        }
    }

    fn note(&mut self, what: u32) {
        self.news |= what;
        self.untold |= what;
    }

    /// After something was taken: there is more, which is news again, or
    /// there is not, and that anything came no longer is.
    fn left(&mut self, what: u32, more: bool) {
        if more {
            self.note(what);
        } else {
            self.news &= !what;
        }
    }

    fn local(&self) -> Option<End> {
        match &self.body {
            Body::Stream(c) => Some(c.us),
            Body::Datagram { home: Some(home), .. } => self.bound.map(|b| (*home, b.1)),
            _ => self.bound,
        }
    }

    fn peer(&self) -> Option<End> {
        match &self.body {
            Body::Stream(c) => Some(c.them),
            Body::Datagram { peer, .. } => *peer,
            _ => None,
        }
    }
}

/// What of a connection its socket has to notice a change in.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    state: State,
    fin: bool,
    waiting: usize,
    room: usize,
    unsent: bool,
}

impl Look {
    fn at(c: &Conn) -> Look {
        Look { state: c.state, fin: c.their_fin, waiting: c.waiting(), room: c.room().unwrap_or(0), unsent: c.unsent() }
    }

    fn connecting(&self) -> bool {
        matches!(self.state, State::SynSent | State::SynReceived)
    }
}

/// Something to send, once the table is let go.
enum Out {
    Tcp(Segment, u8),
    Udp { from: End, to: End, ttl: u8, data: Vec<u8> },
}

struct Owner {
    handles: BTreeMap<u16, u32>,
    next: u16,
    sockets: usize,
    /// Its watched sockets that have had something happen to them.
    list: VecDeque<u32>,
}

struct Table {
    sockets: BTreeMap<u32, Socket>,
    next: u32,
    owners: BTreeMap<u64, Owner>,
    /// Connections, by this end and that one.
    connections: BTreeMap<(End, End), u32>,
    /// Who is bound to a port: streams' and datagrams' are two sets.
    ports: BTreeMap<(bool, u16), Vec<u32>>,
    out: VecDeque<Out>,
    wakes: Vec<u64>,
    /// Connections that have had something and not answered for it yet.
    unsettled: Vec<u32>,
    /// The connection being worked on, for `begin_again`.
    on: u32,
    /// When it last had to begin again and was at no connection.
    lost_at: u64,
}

impl Table {
    const fn new() -> Table {
        Table {
            sockets: BTreeMap::new(),
            next: 1,
            owners: BTreeMap::new(),
            connections: BTreeMap::new(),
            ports: BTreeMap::new(),
            out: VecDeque::new(),
            wakes: Vec::new(),
            unsettled: Vec::new(),
            on: 0,
            lost_at: 0,
        }
    }

    /// Something in here panicked, and what it was at is half done. The one
    /// connection it was at is thrown away, as if the other end had: whoever
    /// has it hears that, and connects again. What is worked out from the
    /// sockets - who has which port, which connection is whose - is worked
    /// out again. Everybody else goes on.
    ///
    /// If it was at none, nobody is thrown away the first time, and everybody
    /// the second within a second. If even that cannot be done, the sockets
    /// go too.
    fn begin_again(&mut self) {
        let now = now();
        let on = core::mem::take(&mut self.on);
        let all = on == 0 && self.lost_at != 0 && now - self.lost_at < 1000;
        if on == 0 {
            self.lost_at = now.max(1);
        }
        let done = crate::fence::run(|| {
            self.connections = self.sockets.iter().filter_map(|(&id, s)| match &s.body {
                Body::Stream(c) if c.state != State::Closed => Some(((c.us, c.them), id)),
                _ => None,
            }).collect();
            self.ports = BTreeMap::new();
            for (&id, s) in &self.sockets {
                if let Some((_, port)) = s.bound {
                    self.ports.entry((s.stream, port)).or_default().push(id);
                }
            }
            self.unsettled.retain(|id| self.sockets.contains_key(id));
            let lost: Vec<u32> = if all { self.connections.values().copied().collect() } else { Vec::from([on]) };
            let mut n = 0;
            for id in lost {
                n += self.work(id, |c, _, to| c.lose(to)).is_some() as usize;
            }
            self.on = 0;
            n
        });
        match done {
            Some(n) => crate::log_println!("  network: begun again, {} of {} connection(s) lost", n, self.connections.len() + n),
            None => {
                let next = self.next;
                core::mem::forget(core::mem::replace(self, Table::new()));
                (self.next, self.lost_at) = (next, now.max(1));
                crate::log_println!("  network: begun again with nothing");
            }
        }
    }
}

static TABLE: crate::lock::Mutex<Table> = crate::lock::Mutex::new(Table::new());

/// What is answered when the work was thrown away in the middle.
trait Lost {
    fn lost() -> Self;
}
impl Lost for () {
    fn lost() {}
}
impl Lost for bool {
    fn lost() -> bool {
        false
    }
}
impl Lost for usize {
    fn lost() -> usize {
        0
    }
}
impl Lost for (bool, bool) {
    fn lost() -> (bool, bool) {
        (false, false)
    }
}
impl<T> Lost for Option<T> {
    fn lost() -> Option<T> {
        None
    }
}
impl<T> Lost for Result<T, Fault> {
    fn lost() -> Result<T, Fault> {
        Err(Fault::Reset)
    }
}

/// How many times somebody wants it to go wrong yet (`crash net`).
static TRIPS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
pub fn trip(times: u32) {
    TRIPS.store(times, core::sync::atomic::Ordering::Relaxed);
}

#[cold]
#[inline(never)]
fn tripped() {
    TRIPS.fetch_sub(1, core::sync::atomic::Ordering::Relaxed);
    panic!("asked for, in the middle of a connection");
}

/// The subject of a wait for any of a process's sockets, beside those
/// for one socket, which are its number.
const OF_OWNER: u64 = 1 << 48;

fn now() -> u64 {
    crate::time::ms_since(0)
}

/// Runs with the table, and wakes whoever that concerned.
fn enter<R: Lost>(f: impl FnOnce(&mut Table) -> R) -> (R, bool) {
    let (r, wakes, more) = {
        let _pinned = NoPreempt::new();
        let mut table = TABLE.lock();
        // Everything in here works on the table and on nothing else, so
        // what goes wrong in here ends here.
        let r = crate::fence::run(|| f(&mut table)).unwrap_or_else(|| {
            table.begin_again();
            R::lost()
        });
        (r, core::mem::take(&mut table.wakes), !table.out.is_empty())
    };
    for who in wakes {
        crate::thread::wake(Wait::Net(who));
    }
    (r, more)
}

/// The same, and sends what came of it.
fn with<R: Lost>(f: impl FnOnce(&mut Table) -> R) -> R {
    let (r, more) = enter(f);
    if more {
        flush();
    }
    r
}

/// Sends everything there is to send, unless somebody is: then it is
/// theirs to, and they look again after they stop.
fn flush() {
    use core::sync::atomic::{AtomicBool, Ordering};
    static SENDING: AtomicBool = AtomicBool::new(false);
    loop {
        let _pinned = NoPreempt::new();
        if SENDING.swap(true, Ordering::AcqRel) {
            return;
        }
        while let (Some(out), _) = enter(|t| t.out.pop_front()) {
            emit(out);
        }
        SENDING.store(false, Ordering::Release);
        // What was for this machine has all been handed over, so whoever
        // got it answers for it. While the card's frames are being taken
        // it is not all, and whoever takes them sees to it (`settle`).
        if enter(|t| {
            if t.out.is_empty() && !TAKING.load(Ordering::Acquire) {
                t.settle();
            }
            t.out.is_empty()
        }).0 {
            return;
        }
    }
}

fn local(ip: [u8; 4]) -> bool {
    ip[0] == 127 || ip == crate::net::ours() && ip != ANY
}

fn emit(out: Out) {
    match out {
        Out::Tcp(s, _) if local(s.to.0) => {
            enter(|t| t.arrive(s));
        }
        Out::Tcp(s, ttl) => {
            let mut bytes = s.bytes();
            let sum = crate::net::sum_over(s.from.0, s.to.0, 6, &bytes);
            bytes[16..18].copy_from_slice(&sum.to_be_bytes());
            crate::net::send_ipv4(s.from.0, s.to.0, 6, ttl, &bytes);
        }
        Out::Udp { from, to, data, .. } if local(to.0) => {
            if !enter(|t| t.hear(from, to, &data, false)).0 {
                enter(|t| t.nobody(from, to));
            }
        }
        Out::Udp { from, to, ttl, data } => {
            crate::net::send_datagram(from, to, ttl, &data);
        }
    }
}

// ---- what the network brings -------------------------------------------

/// Whether frames are being taken off the card, one after another.
static TAKING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Several segments may be about to come at once: one acknowledgement does
/// for all that `settle` finds.
pub fn more_to_come() {
    TAKING.store(true, core::sync::atomic::Ordering::Release);
}

/// That was all there is for now.
pub fn settle() {
    TAKING.store(false, core::sync::atomic::Ordering::Release);
    with(|t| t.settle());
}

/// A TCP segment has come for this machine.
pub fn segment(s: Segment) {
    with(|t| t.arrive(s));
}

/// A datagram has. False if nobody has the port.
pub fn datagram(from: End, to: End, data: &[u8], to_all: bool) -> bool {
    with(|t| t.hear(from, to, data, to_all))
}

/// Word has come that nobody has the port a datagram went to.
pub fn unreachable(from: End, to: End) {
    with(|t| t.nobody(from, to));
}

/// Time has passed, for every connection there is.
pub fn tick() {
    with(|t| {
        let now = now();
        let due: Vec<u32> = t.connections.values().copied()
            .filter(|id| matches!(t.sockets.get(id), Some(Socket { body: Body::Stream(c), .. }) if c.due(now)))
            .collect();
        for id in due {
            t.work(id, |c, now, to| c.tick(now, to));
        }
    });
}

impl Table {
    /// Does something to a connection: takes what it has to send, and
    /// notices what changed.
    fn work<R>(&mut self, id: u32, f: impl FnOnce(&mut Conn, u64, &mut Vec<Segment>) -> R) -> Option<R> {
        let s = self.sockets.get_mut(&id)?;
        let ttl = s.ttl;
        let Body::Stream(c) = &mut s.body else { return None };
        self.on = id;
        let was = Look::at(c);
        let mut segments = Vec::new();
        let r = f(c, now(), &mut segments);
        let is = Look::at(c);
        if TRIPS.load(core::sync::atomic::Ordering::Relaxed) != 0 && !is.connecting() && is.state != State::Closed {
            tripped();
        }
        self.out.extend(segments.into_iter().map(|s| Out::Tcp(s, ttl)));
        if was != is {
            self.changed(id, was, is);
        }
        self.on = 0;
        Some(r)
    }

    /// Every connection that something came for in order answers for it.
    fn settle(&mut self) {
        while let Some(id) = self.unsettled.pop() {
            self.work(id, |c, now, to| c.settle(now, to));
        }
    }

    fn changed(&mut self, id: u32, was: Look, is: Look) {
        let Some(s) = self.sockets.get_mut(&id) else { return };
        let Body::Stream(c) = &s.body else { return };
        let (key, ended) = ((c.us, c.them), c.ended);
        let over = is.state == State::Closed;
        if over {
            self.connections.remove(&key);
        }
        if was.connecting() && !is.connecting() {
            if let Some(parent) = s.parent {
                if over {
                    self.sockets.remove(&id);
                } else {
                    s.made_at = Some(now());
                }
                self.arrived(parent, id, !over);
                if over {
                    return;
                }
            } else if over {
                let why = ended.map_or(Fault::Aborted, Fault::from);
                s.failed = Some(why);
                s.connect_error = Some(why);
                s.body = Body::Idle;
                s.note(CONNECT);
                if s.handles == 0 {
                    self.sockets.remove(&id);
                    return;
                }
                self.stir(id);
                return;
            } else {
                s.made_at = Some(now());
                s.connect_error = None;
                s.note(CONNECT | WRITE);
            }
        }
        let Some(s) = self.sockets.get_mut(&id) else { return };
        if is.waiting > was.waiting {
            s.note(READ);
        }
        if is.fin && !was.fin {
            s.close_error = None;
            s.note(CLOSE);
        }
        if over && matches!(ended, Some(Ended::Reset | Ended::TimedOut)) {
            // The connection is what was lost, whoever threw it away.
            s.close_error = Some(Fault::Aborted);
            s.note(CLOSE);
        }
        // Not for the first byte: a program told of every one would send
        // by the byte.
        if s.wants_room && is.room > was.room && (is.room >= 2048 || !is.unsent) {
            s.wants_room = false;
            s.note(WRITE);
        }
        if over && s.handles == 0 && s.parent.is_none() {
            self.sockets.remove(&id);
            return;
        }
        self.stir(id);
    }

    /// Something happened to a socket: whoever waits for it looks again.
    fn stir(&mut self, id: u32) {
        let Some(s) = self.sockets.get_mut(&id) else { return };
        if s.sleepers > 0 {
            self.wakes.push(id as u64);
        }
        if s.watched && !s.listed {
            s.listed = true;
            if let Some(o) = self.owners.get_mut(&s.owner) {
                o.list.push_back(id);
                self.wakes.push(OF_OWNER | s.owner);
            }
        }
    }

    /// Somebody has come all the way in to a listener, or given up.
    fn arrived(&mut self, parent: u32, child: u32, made: bool) {
        let Some(l) = self.sockets.get_mut(&parent) else { return };
        let Body::Listening { queue, coming, .. } = &mut l.body else { return };
        coming.retain(|&c| c != child);
        if made {
            queue.push_back(child);
            l.note(ACCEPT);
            self.stir(parent);
        }
    }

    fn shape(&self, s: Option<&Socket>, to: [u8; 4]) -> Shape {
        let mut first = [0u8; 4];
        if !crate::random::fill(&mut first) {
            first = (crate::time::cycles() as u32).to_le_bytes();
        }
        let share = BUDGET / (self.connections.len() + 1);
        let each = share.clamp(SMALLEST, BUFFER);
        let most = share.clamp(each, GROWN);
        let (incoming, outgoing) = (s.and_then(|s| s.incoming), s.and_then(|s| s.outgoing));
        Shape {
            first: u32::from_le_bytes(first),
            mss: if local(to) { 16_384 } else { (crate::net::MTU - 40) as u16 },
            in_limit: incoming.unwrap_or(each),
            out_limit: outgoing.unwrap_or(each),
            in_most: incoming.is_none().then_some(most),
            out_most: outgoing.is_none().then_some(most),
        }
    }

    fn add(&mut self, s: Socket) -> u32 {
        loop {
            let id = self.next;
            self.next = self.next.wrapping_add(1).max(1);
            if let alloc::collections::btree_map::Entry::Vacant(e) = self.sockets.entry(id) {
                e.insert(s);
                return id;
            }
        }
    }

    fn arrive(&mut self, s: Segment) {
        let key = (s.to, s.from);
        if let Some(&id) = self.connections.get(&key) {
            let resting = matches!(self.sockets.get(&id), Some(Socket { body: Body::Stream(c), .. }) if c.state == State::TimeWait);
            if !(resting && s.flags & (SYN | ACK | RST) == SYN) {
                let owes = self.work(id, |c, now, to| {
                    c.arrive(s, now, to);
                    c.unsettled()
                });
                if owes == Some(true) && !self.unsettled.contains(&id) {
                    self.unsettled.push(id);
                }
                return;
            }
            // The last connection between these two is only being kept in
            // case of stragglers, and this is a new one.
            self.work(id, |c, _, to| c.abort(to));
        }
        if s.flags & (SYN | ACK | RST) == SYN {
            if let Some(l) = self.listener(s.to) {
                let sock = &self.sockets[&l];
                let Body::Listening { backlog, queue, coming } = &sock.body else { return };
                if coming.len() >= HALF_OPEN || self.sockets.len() >= ALL {
                    // It will ask again.
                    return;
                }
                if queue.len() + coming.len() < *backlog {
                    let mut out = Vec::new();
                    let mut child = Socket::new(sock.owner, true);
                    child.parent = Some(l);
                    child.nonblocking = sock.nonblocking;
                    child.keep_on = sock.keep_on;
                    child.keep = sock.keep;
                    child.linger = sock.linger;
                    child.incoming = sock.incoming;
                    child.outgoing = sock.outgoing;
                    child.ttl = sock.ttl;
                    let mut c = Conn::answer(&s, self.shape(Some(sock), s.from.0), now(), &mut out);
                    c.keep = child.keep_on.then_some(child.keep);
                    let ttl = child.ttl;
                    child.body = Body::Stream(Box::new(c));
                    let id = self.add(child);
                    self.connections.insert(key, id);
                    if let Some(Socket { body: Body::Listening { coming, .. }, .. }) = self.sockets.get_mut(&l) {
                        coming.push(id);
                    }
                    self.out.extend(out.into_iter().map(|s| Out::Tcp(s, ttl)));
                    return;
                }
            }
        }
        self.out.extend(s.refusal().map(|s| Out::Tcp(s, 128)));
    }

    /// Who listens at an address: one that named it before one that takes
    /// any.
    fn listener(&self, at: End) -> Option<u32> {
        let mut any = None;
        for id in self.ports.get(&(true, at.1))? {
            let s = self.sockets.get(id)?;
            if !matches!(s.body, Body::Listening { .. }) {
                continue;
            }
            match s.bound {
                Some((ip, _)) if ip == at.0 => return Some(*id),
                Some((ANY, _)) => any = any.or(Some(*id)),
                _ => {}
            }
        }
        any
    }

    fn hear(&mut self, from: End, to: End, data: &[u8], to_all: bool) -> bool {
        let Some(ids) = self.ports.get(&(false, to.1)) else { return false };
        // A socket connected to the sender first, then one with this
        // very address, then one that takes anything.
        let mut somebody = false;
        let mut hearers: Vec<(u8, u32)> = ids.iter().filter_map(|&id| {
            let s = self.sockets.get(&id)?;
            let Body::Datagram { peer, .. } = &s.body else { return None };
            let at = s.local()?.0;
            if at != ANY && at != to.0 && !to_all {
                return None;
            }
            // One connected to somebody else does not hear it, but the
            // port is not nobody's.
            somebody = true;
            if peer.is_some_and(|p| p != from) {
                return None;
            }
            Some((if peer.is_some() { 0 } else if at != ANY { 1 } else { 2 }, id))
        }).collect();
        hearers.sort();
        if !to_all {
            hearers.truncate(1);
        }
        for &(_, id) in &hearers {
            let Some(s) = self.sockets.get_mut(&id) else { continue };
            let limit = s.incoming.unwrap_or(DATAGRAMS);
            let Body::Datagram { queue, bytes, .. } = &mut s.body else { continue };
            // Full: the newest is dropped, as every stack does. The
            // sender is told nothing either way, and a protocol over UDP
            // expects it. One larger than all the room is let in alone.
            if s.shut_in || queue.len() >= DATAGRAM_COUNT || *bytes > 0 && *bytes + data.len() > limit {
                continue;
            }
            *bytes += data.len();
            queue.push_back(Item::From(from, Vec::from(data)));
            s.note(READ);
            self.stir(id);
        }
        somebody
    }

    fn nobody(&mut self, from: End, to: End) {
        let Some(ids) = self.ports.get(&(false, from.1)) else { return };
        for id in ids.clone() {
            let Some(s) = self.sockets.get_mut(&id) else { continue };
            let told = s.told_nobody;
            let Body::Datagram { queue, peer, .. } = &mut s.body else { continue };
            if !told || peer.is_some_and(|p| p != to) || matches!(queue.back(), Some(Item::Nobody)) {
                continue;
            }
            queue.push_back(Item::Nobody);
            s.note(READ);
            self.stir(id);
        }
    }

    // ---- ports ----

    /// Whether a socket may have an address, as those who have it and
    /// the two sockets' options say.
    fn may_have(&self, stream: bool, at: End, reuse: bool, exclusive: bool) -> Result<(), Fault> {
        let mut answer = Ok(());
        for id in self.ports.get(&(stream, at.1)).into_iter().flatten() {
            let Some(s) = self.sockets.get(id) else { continue };
            let Some((ip, _)) = s.bound else { continue };
            let no = if ip == at.0 {
                match (s.reuse, reuse) {
                    (true, true) => continue,
                    (_, true) => Fault::Access,
                    _ => Fault::InUse,
                }
            } else if ip == ANY && s.exclusive {
                Fault::Access
            } else if at.0 == ANY && exclusive {
                Fault::InUse
            } else {
                continue;
            };
            answer = Err(no);
        }
        answer
    }

    /// Gives a socket an address, choosing the port if it is 0.
    fn bind(&mut self, id: u32, at: End) -> Result<(), Fault> {
        let s = self.sockets.get(&id).ok_or(Fault::NotSocket)?;
        let (stream, reuse, exclusive) = (s.stream, s.reuse, s.exclusive);
        let port = if at.1 != 0 {
            self.may_have(stream, at, reuse, exclusive)?;
            at.1
        } else {
            let mut start = [0u8; 2];
            crate::random::fill(&mut start);
            let many = u16::MAX - EPHEMERAL;
            let start = (u16::from_le_bytes(start) ^ self.next as u16) % many;
            (0..many)
                .map(|n| EPHEMERAL + (start + n) % many)
                .find(|p| !self.ports.contains_key(&(stream, *p))
                    && !(stream && self.connections.keys().any(|k| k.0.1 == *p)))
                .ok_or(Fault::NoRoom)?
        };
        self.ports.entry((stream, port)).or_default().push(id);
        self.sockets.get_mut(&id).ok_or(Fault::NotSocket)?.bound = Some((at.0, port));
        Ok(())
    }

    fn unbind(&mut self, id: u32) {
        let Some(s) = self.sockets.get_mut(&id) else { return };
        let Some((_, port)) = s.bound.take() else { return };
        let key = (s.stream, port);
        if let Some(ids) = self.ports.get_mut(&key) {
            ids.retain(|&i| i != id);
            if ids.is_empty() {
                self.ports.remove(&key);
            }
        }
    }

    // ---- handles ----

    fn named(&self, owner: u64, handle: u64) -> Option<u32> {
        if handle >> 32 == 1 {
            let id = handle as u32;
            return self.sockets.get(&id).filter(|s| s.owner == owner && s.handles > 0).map(|_| id);
        }
        if handle & !0xFFFF != SOCKET_MARK {
            return None;
        }
        self.owners.get(&owner)?.handles.get(&(handle as u16)).copied()
    }

    /// Another handle for a socket. Numbers go round rather than being
    /// used again at once, so that a program which closes one twice does
    /// not close a stranger's.
    fn name(&mut self, owner: u64, id: u32) -> Result<u64, Fault> {
        let o = self.owners.get_mut(&owner).ok_or(Fault::NotSocket)?;
        if o.handles.len() >= 16_000 {
            return Err(Fault::TooMany);
        }
        loop {
            o.next = o.next.wrapping_add(4);
            if o.next != 0 && !o.handles.contains_key(&o.next) {
                break;
            }
        }
        o.handles.insert(o.next, id);
        let handle = SOCKET_MARK | o.next as u64;
        if let Some(s) = self.sockets.get_mut(&id) {
            s.handles += 1;
        }
        Ok(handle)
    }

    /// A process's own part of the table, there from its first socket on.
    fn owner(&mut self, who: u64) -> &mut Owner {
        self.owners.entry(who)
            .or_insert_with(|| Owner { handles: BTreeMap::new(), next: 0x100, sockets: 0, list: VecDeque::new() })
    }

    fn may_open(&mut self, owner: u64) -> Result<(), Fault> {
        let o = self.owner(owner);
        if o.sockets >= EACH {
            return Err(Fault::TooMany);
        }
        if self.sockets.len() >= ALL {
            return Err(Fault::NoRoom);
        }
        Ok(())
    }

    /// Whether a call on a socket waits: not when it was asked not to,
    /// nor on a socket that never does.
    fn waits(&self, id: u32, nowait: bool) -> bool {
        !nowait && self.sockets.get(&id).is_some_and(|s| !s.nonblocking)
    }

    /// One handle fewer on a socket, `who`'s. Whether it closed with it.
    ///
    /// What happens to a socket is told to one process, the one that made
    /// it. If that one has no handle on it any more and another has, it
    /// is that one's from now on.
    fn let_go(&mut self, id: u32, who: u64) -> Option<bool> {
        let s = self.sockets.get_mut(&id)?;
        s.handles = s.handles.saturating_sub(1);
        if s.handles == 0 {
            self.close(id);
            return Some(true);
        }
        let holds = |o: &Owner| o.handles.values().any(|&i| i == id);
        if s.owner == who && !self.owners.get(&who).is_some_and(holds) {
            if let Some(next) = self.owners.iter().find(|(_, o)| holds(o)).map(|(&w, _)| w) {
                s.owner = next;
                s.watched = false;
                s.listed = false;
                for (whose, more) in [(who, false), (next, true)] {
                    if let Some(o) = self.owners.get_mut(&whose) {
                        o.sockets = if more { o.sockets + 1 } else { o.sockets.saturating_sub(1) };
                        o.list.retain(|&i| i != id);
                    }
                }
            }
        }
        Some(false)
    }

    /// The end of a socket nobody holds any more.
    fn close(&mut self, id: u32) {
        self.unbind(id);
        let Some(s) = self.sockets.get_mut(&id) else { return };
        s.handles = 0;
        // That it has gone is the last thing to happen to it, and
        // whoever watches may still have work waiting on it.
        if core::mem::take(&mut s.watched) && !s.listed {
            if let Some(o) = self.owners.get_mut(&s.owner) {
                o.list.push_back(id);
                self.wakes.push(OF_OWNER | s.owner);
            }
        }
        if s.sleepers > 0 {
            self.wakes.push(id as u64);
        }
        if let Some(o) = self.owners.get_mut(&s.owner) {
            o.sockets = o.sockets.saturating_sub(1);
        }
        match &mut s.body {
            Body::Listening { queue, coming, .. } => {
                let children: Vec<u32> = queue.drain(..).chain(coming.drain(..)).collect();
                self.sockets.remove(&id);
                for child in children {
                    self.work(child, |c, _, to| c.abort(to));
                    self.sockets.remove(&child);
                }
            }
            Body::Stream(c) if c.state != State::Closed => {
                let abort = s.linger == Some(0);
                self.work(id, |c, now, to| if abort { c.abort(to) } else { c.let_go(now, to) });
            }
            _ => {
                self.sockets.remove(&id);
            }
        }
    }

    /// The address a socket sends from to reach another.
    fn source(&self, bound: Option<End>, to: [u8; 4]) -> Result<[u8; 4], Fault> {
        let ours = crate::net::ours();
        let from = match bound {
            Some((ip, _)) if ip != ANY => {
                if (ip[0] == 127) != (to[0] == 127) {
                    return Err(Fault::NoAddress);
                }
                ip
            }
            _ if to[0] == 127 => HOME,
            _ => ours,
        };
        if from == ANY { Err(Fault::NoNetwork) } else { Ok(from) }
    }

    fn connect(&mut self, id: u32, to: End) -> Result<(), Fault> {
        let s = self.sockets.get(&id).ok_or(Fault::NotSocket)?;
        let bound = s.bound;
        match &s.body {
            Body::Datagram { .. } if to == (ANY, 0) => {
                // Connected no longer.
                if let Some(Socket { body: Body::Datagram { peer, home, .. }, .. }) = self.sockets.get_mut(&id) {
                    (*peer, *home) = (None, None);
                }
                return Ok(());
            }
            Body::Idle | Body::Datagram { .. } => {}
            Body::Listening { .. } => return Err(Fault::Invalid),
            Body::Stream(c) if matches!(c.state, State::SynSent) => return Err(Fault::Invalid),
            Body::Stream(_) => return Err(Fault::Connected),
        }
        let everybody = to.0 == [255; 4] || to.0[0] >= 224 && s.stream;
        if to.1 == 0 || to.0 == ANY || everybody && s.stream {
            return Err(Fault::NoAddress);
        }
        if everybody && !s.broadcast {
            return Err(Fault::Access);
        }
        let from = self.source(bound, to.0)?;
        if bound.is_none() {
            self.bind(id, (ANY, 0))?;
        }
        let shape = self.shape(self.sockets.get(&id), to.0);
        let s = self.sockets.get_mut(&id).ok_or(Fault::NotSocket)?;
        let us = (from, s.bound.map_or(0, |b| b.1));
        if let Body::Datagram { peer, home, .. } = &mut s.body {
            (*peer, *home) = (Some(to), Some(from));
            return Ok(());
        }
        if self.connections.contains_key(&(us, to)) {
            return Err(Fault::InUse);
        }
        s.failed = None;
        s.news = 0;
        s.untold = 0;
        let mut out = Vec::new();
        let mut c = Conn::connect(us, to, shape, now(), &mut out);
        c.keep = s.keep_on.then_some(s.keep);
        s.body = Body::Stream(Box::new(c));
        let ttl = s.ttl;
        self.connections.insert((us, to), id);
        self.out.extend(out.into_iter().map(|s| Out::Tcp(s, ttl)));
        Ok(())
    }

    /// How an attempt to connect stands.
    fn connected(&self, id: u32) -> Result<(), Fault> {
        let s = self.sockets.get(&id).ok_or(Fault::Interrupted)?;
        match &s.body {
            Body::Stream(c) if matches!(c.state, State::SynSent | State::SynReceived) => Err(Fault::WouldBlock),
            Body::Stream(_) | Body::Datagram { .. } => Ok(()),
            _ => Err(s.failed.unwrap_or(Fault::NotConnected)),
        }
    }

    /// Takes the next to have arrived at a listener.
    fn accept(&mut self, id: u32) -> Result<u32, Fault> {
        let s = self.sockets.get_mut(&id).ok_or(Fault::NotSocket)?;
        if !s.stream {
            return Err(Fault::Unsupported);
        }
        let Body::Listening { queue, .. } = &mut s.body else { return Err(Fault::Invalid) };
        let child = queue.pop_front();
        let more = !queue.is_empty();
        s.left(ACCEPT, more);
        if more {
            self.stir(id);
        }
        let child = child.ok_or(Fault::WouldBlock)?;
        let c = self.sockets.get_mut(&child).ok_or(Fault::WouldBlock)?;
        c.parent = None;
        c.note(WRITE);
        Ok(child)
    }

    /// Takes what a stream has, or says why there is nothing.
    fn take(&mut self, id: u32, into: &mut [u8], leave: bool) -> Result<usize, Fault> {
        let s = self.sockets.get(&id).ok_or(Fault::NotSocket)?;
        let Body::Stream(c) = &s.body else { return Err(Fault::NotConnected) };
        if matches!(c.state, State::SynSent | State::SynReceived) {
            return Err(Fault::NotConnected);
        }
        if s.shut_in {
            return Err(Fault::Shut);
        }
        if c.waiting() == 0 {
            return match c.ended {
                Some(why) => Err(why.into()),
                None if c.their_fin || c.state == State::Closed => Ok(0),
                None => Err(Fault::WouldBlock),
            };
        }
        let n = self.work(id, |c, now, to| c.read(into, leave, now, to)).unwrap_or(0);
        if let Some(s) = self.sockets.get_mut(&id) {
            let more = matches!(&s.body, Body::Stream(c) if c.waiting() > 0);
            s.left(READ, more);
            if more {
                self.stir(id);
            }
        }
        Ok(n)
    }

    /// Gives a stream as much as it has room for.
    fn give(&mut self, id: u32, data: &[u8], tell: bool) -> Result<usize, Fault> {
        let s = self.sockets.get_mut(&id).ok_or(Fault::NotSocket)?;
        let Body::Stream(c) = &s.body else { return Err(Fault::NotConnected) };
        if matches!(c.state, State::SynSent | State::SynReceived) {
            return Err(Fault::NotConnected);
        }
        if s.shut_out {
            return Err(Fault::Shut);
        }
        if let Some(why) = c.ended {
            return Err(why.into());
        }
        if data.is_empty() {
            return Ok(0);
        }
        match c.room() {
            None => return Err(Fault::Aborted),
            Some(0) => {
                s.wants_room |= tell;
                return Err(Fault::WouldBlock);
            }
            Some(_) => {}
        }
        self.work(id, |c, now, to| c.write(data, now, to)).ok_or(Fault::NotSocket)
    }

    fn send_to(&mut self, id: u32, to: Option<End>, data: Vec<u8>) -> Result<(), Fault> {
        let s = self.sockets.get(&id).ok_or(Fault::NotSocket)?;
        let Body::Datagram { peer, home, .. } = &s.body else { return Err(Fault::Unsupported) };
        if s.shut_out {
            return Err(Fault::Shut);
        }
        let to = to.or(*peer).ok_or(Fault::NotConnected)?;
        // Port 0 is nobody's, and is told so like any other.
        if to.0 == ANY {
            return Err(Fault::NoAddress);
        }
        if data.len() > LONGEST || !local(to.0) && data.len() > ONE_FRAME {
            return Err(Fault::TooLong);
        }
        let everybody = crate::net::everybody(to.0);
        if everybody && !s.broadcast {
            return Err(Fault::Access);
        }
        let from = match home {
            Some(home) if (home[0] == 127) == (to.0[0] == 127) => *home,
            // The question that gets this machine its address is asked
            // by one without.
            _ if everybody && s.owner == 0 => crate::net::ours(),
            _ => self.source(s.bound, to.0)?,
        };
        let ttl = if to.0[0] >> 4 == 14 { s.group_ttl } else { s.ttl };
        if s.bound.is_none() {
            self.bind(id, (ANY, 0))?;
        }
        let port = self.sockets.get(&id).and_then(|s| s.bound).map_or(0, |b| b.1);
        self.out.push_back(Out::Udp { from: (from, port), to, ttl, data });
        Ok(())
    }

    fn take_datagram(&mut self, id: u32, into: &mut [u8], leave: bool) -> Result<(usize, End), Fault> {
        let s = self.sockets.get_mut(&id).ok_or(Fault::NotSocket)?;
        let bound = s.bound.is_some();
        let Body::Datagram { queue, bytes, .. } = &mut s.body else { return Err(Fault::Unsupported) };
        if s.shut_in {
            return Err(Fault::Shut);
        }
        if !bound {
            return Err(Fault::Invalid);
        }
        let answer = match queue.front() {
            None => return Err(Fault::WouldBlock),
            Some(Item::Nobody) => Err(Fault::Reset),
            Some(Item::From(from, data)) => {
                let n = data.len().min(into.len());
                into[..n].copy_from_slice(&data[..n]);
                Ok((data.len(), *from))
            }
        };
        if !leave || answer.is_err() {
            queue.pop_front();
            if let Ok((n, _)) = answer {
                *bytes -= n;
            }
        }
        let more = !queue.is_empty();
        s.left(READ, more);
        if more {
            self.stir(id);
        }
        answer
    }
}

// ---- waiting ------------------------------------------------------------

/// Moves the network on: for whoever is about to find nothing there.
fn service() {
    crate::net::pump();
    tick();
}

/// Tries something until it is no longer "nothing yet", or the time is
/// up. `ms` of None waits as long as it takes.
fn wait_for<R>(id: u32, ms: Option<u64>, mut f: impl FnMut(&mut Table) -> Result<R, Fault>) -> Result<R, Fault> {
    let began = now();
    let count = |by: isize| {
        with(|t| if let Some(s) = t.sockets.get_mut(&id) {
            s.sleepers = s.sleepers.saturating_add_signed(by);
        })
    };
    count(1);
    let scheduled = crate::thread::ready();
    let answer = loop {
        if scheduled {
            crate::thread::arm(Wait::Net(id as u64));
        }
        service();
        match with(&mut f) {
            Err(Fault::WouldBlock) => {}
            // It was there when this began.
            Err(Fault::NotSocket) => break Err(Fault::Interrupted),
            other => break other,
        }
        let waited = now() - began;
        if ms.is_some_and(|ms| waited >= ms) {
            break Err(Fault::TimedOut);
        }
        if scheduled && crate::thread::leaving() {
            break Err(Fault::Interrupted);
        }
        if scheduled {
            crate::thread::sleep_at_most(ms.map_or(10, |ms| (ms - waited).clamp(1, 10)));
        } else {
            crate::time::spin_ms(1);
        }
    };
    if scheduled {
        crate::thread::disarm();
    }
    count(-1);
    answer
}

/// One try, a second when the network has been moved on, and then the
/// wait, if there is to be one.
fn attempt<R>(id: u32, nowait: bool, ms: u64, mut f: impl FnMut(&mut Table) -> Result<R, Fault>) -> Result<R, Fault> {
    let first = with(&mut f);
    if !matches!(first, Err(Fault::WouldBlock)) {
        return first;
    }
    if !with(|t| t.waits(id, nowait)) {
        service();
        return with(&mut f);
    }
    wait_for(id, (ms != 0).then_some(ms), f)
}

// ---- the calls ----------------------------------------------------------

fn whose() -> u64 {
    crate::process::current().map_or(0, |p| p.id)
}

/// The socket a handle of the caller's names.
pub fn named(handle: u64) -> Option<u32> {
    // Told apart from a file before the lock: every read and write a
    // Linux program does asks this.
    if handle & !0xFFFF != SOCKET_MARK && handle >> 32 != 1 {
        return None;
    }
    let owner = whose();
    enter(|t| t.named(owner, handle)).0
}

fn owned(handle: u64) -> Result<u32, Fault> {
    named(handle).ok_or(Fault::NotSocket)
}

/// A new socket, of one kind or the other.
pub fn open(stream: bool) -> Result<u64, Fault> {
    crate::net::keep_serviced();
    let owner = whose();
    with(|t| {
        t.may_open(owner)?;
        let id = t.add(Socket::new(owner, stream));
        let handle = t.name(owner, id);
        match handle {
            Ok(_) => t.owners.get_mut(&owner).ok_or(Fault::NotSocket)?.sockets += 1,
            Err(_) => {
                t.sockets.remove(&id);
            }
        }
        handle
    })
}

/// Another handle on the socket a handle of `from`'s names, for `to`, and
/// closed independently of it.
pub fn duplicate(handle: u64, from: u64, to: u64) -> Result<u64, Fault> {
    with(|t| {
        let id = t.named(from, handle).ok_or(Fault::NotSocket)?;
        t.owner(to);
        t.name(to, id)
    })
}

/// Whether `who` has a handle of that number.
pub fn is_open(handle: u64, who: u64) -> bool {
    enter(|t| t.named(who, handle)).0.is_some()
}

/// Which socket a handle is on.
pub fn which(handle: u64, who: u64) -> Option<u64> {
    enter(|t| t.named(who, handle)).0.map(|id| id as u64)
}

/// A child's handle on a socket of its parent's, of the same number.
pub fn inherit(handle: u64, parent: u64, child: u64) -> bool {
    with(|t| {
        let Some(id) = t.named(parent, handle).filter(|_| handle >> 32 == 0) else { return false };
        if t.owner(child).handles.insert(handle as u16, id).is_none() {
            if let Some(s) = t.sockets.get_mut(&id) {
                s.handles += 1;
            }
        }
        true
    })
}

/// Closes one handle on a socket, and the socket with the last of them.
/// None for a handle that names none of the caller's sockets; otherwise
/// whether the socket itself closed.
///
/// What was sent before still arrives: the connection finishes by itself
/// after. A program that set a time to linger waits here for that long
/// for it to, and throws the rest away.
pub fn close_handle(handle: u64) -> Option<bool> {
    close_in(handle, whose())
}

/// The same for a handle of `owner`'s.
pub fn close_in(handle: u64, owner: u64) -> Option<bool> {
    let id = enter(|t| t.named(owner, handle)).0?;
    let (last, linger) = with(|t| {
        let s = t.sockets.get(&id)?;
        let made = matches!(&s.body, Body::Stream(c) if c.made());
        Some((s.handles == 1, s.linger.filter(|&ms| made && ms > 0 && !s.nonblocking)))
    })?;
    if let (true, Some(ms)) = (last, linger) {
        with(|t| t.work(id, |c, now, to| c.finish(now, to)));
        let sent = wait_for(id, Some(ms), |t| match t.sockets.get(&id) {
            Some(Socket { body: Body::Stream(c), .. }) if c.unsent() => Err(Fault::WouldBlock),
            _ => Ok(()),
        });
        if sent.is_err() {
            with(|t| t.work(id, |c, _, to| c.abort(to)));
        }
    }
    with(|t| {
        if handle >> 32 != 0 {
            return None;
        }
        t.owners.get_mut(&owner)?.handles.remove(&(handle as u16))?;
        t.let_go(id, owner)
    })
}

/// Closes every handle a process held on a socket, when it goes.
pub fn close_all(owner: u64) {
    with(|t| {
        let Some(o) = t.owners.remove(&owner) else { return };
        for id in o.handles.into_values() {
            t.let_go(id, owner);
        }
    });
}

pub fn bind(handle: u64, at: End) -> Result<(), Fault> {
    let id = owned(handle)?;
    if at.0 != ANY && !local(at.0) {
        return Err(Fault::NoAddress);
    }
    with(|t| {
        let s = t.sockets.get(&id).ok_or(Fault::NotSocket)?;
        if s.bound.is_some() || matches!(s.body, Body::Stream(_)) {
            return Err(Fault::Invalid);
        }
        t.bind(id, at)
    })
}

/// Connects. For a stream that is a handshake, which goes on by itself
/// when the caller does not wait for it; for a datagram it only records
/// where `send` goes and who is heard, which is what connecting means
/// there.
pub fn connect(handle: u64, to: End, nowait: bool) -> Result<(), Fault> {
    let id = owned(handle)?;
    let stream = with(|t| {
        t.connect(id, to)?;
        t.sockets.get(&id).map(|s| s.stream).ok_or(Fault::NotSocket)
    })?;
    if !stream {
        return Ok(());
    }
    // Even when it has been made already, which it may have to this
    // machine itself: a caller that does not wait looks for that later.
    if !with(|t| t.waits(id, nowait)) {
        return Err(Fault::WouldBlock);
    }
    wait_for(id, None, |t| t.connected(id))
}

pub fn listen(handle: u64, backlog: i32) -> Result<(), Fault> {
    let id = owned(handle)?;
    let most = if backlog <= 0 { 1 } else { (backlog as usize).min(BACKLOG) };
    with(|t| {
        let s = t.sockets.get_mut(&id).ok_or(Fault::NotSocket)?;
        if !s.stream {
            return Err(Fault::Unsupported);
        }
        match &mut s.body {
            Body::Listening { backlog, .. } => *backlog = most,
            Body::Idle if s.bound.is_some() => {
                s.body = Body::Listening { backlog: most, queue: VecDeque::new(), coming: Vec::new() };
            }
            Body::Idle => return Err(Fault::Invalid),
            _ => return Err(Fault::Connected),
        }
        Ok(())
    })
}

/// Waits for somebody to arrive on a listening socket and hands back a
/// socket for them.
pub fn accept(handle: u64, nowait: bool, ms: u64) -> Result<u64, Fault> {
    let id = owned(handle)?;
    let owner = whose();
    attempt(id, nowait, ms, |t| {
        t.may_open(owner)?;
        let child = t.accept(id)?;
        let handle = t.name(owner, child);
        match handle {
            Ok(_) => t.owners.get_mut(&owner).ok_or(Fault::NotSocket)?.sockets += 1,
            Err(_) => t.close(child),
        }
        handle
    })
}

/// The same into a socket the caller has made already, which must be
/// nothing yet.
pub fn accept_into(handle: u64, into: u64) -> Result<(), Fault> {
    let (id, target) = (owned(handle)?, owned(into)?);
    with(|t| {
        let s = t.sockets.get(&target).ok_or(Fault::NotSocket)?;
        if !matches!(s.body, Body::Idle) || s.bound.is_some() {
            return Err(Fault::Invalid);
        }
        let child = t.accept(id)?;
        let from = t.sockets.remove(&child).ok_or(Fault::WouldBlock)?;
        let Body::Stream(c) = from.body else { return Err(Fault::WouldBlock) };
        if c.state != State::Closed {
            t.connections.insert((c.us, c.them), target);
        }
        let s = t.sockets.get_mut(&target).ok_or(Fault::NotSocket)?;
        s.body = Body::Stream(c);
        s.made_at = from.made_at;
        s.close_error = from.close_error;
        s.note(from.news);
        t.stir(target);
        Ok(())
    })
}

/// Sends on a stream, or on a datagram socket to where it is connected.
///
/// One that waits returns when everything has been taken. One that does
/// not takes what there is room for, which may be less than it was
/// given.
///
/// Finding no room is news when there is some again, unless `quietly`:
/// for a caller that looks after that itself.
pub fn send(handle: u64, data: &[u8], nowait: bool, quietly: bool, ms: u64) -> Result<usize, Fault> {
    let id = owned(handle)?;
    let (stream, waits) = with(|t| (t.sockets.get(&id).is_none_or(|s| s.stream), t.waits(id, nowait)));
    if !stream {
        return send_to(handle, None, data);
    }
    let mut done = 0;
    loop {
        match attempt(id, nowait, ms, |t| t.give(id, &data[done..], !waits && !quietly)) {
            Ok(n) => done += n,
            Err(why) if done == 0 => return Err(why),
            // Some went. That is the answer now, and why no more did is
            // the next call's.
            Err(_) => return Ok(done),
        }
        if done == data.len() || !waits {
            return Ok(done);
        }
    }
}

/// Receives. Zero means the other end finished, which is not the same as
/// nothing yet. `leave` looks without taking.
pub fn recv(handle: u64, into: &mut [u8], leave: bool, nowait: bool, ms: u64) -> Result<usize, Fault> {
    let id = owned(handle)?;
    if !with(|t| t.sockets.get(&id).is_none_or(|s| s.stream)) {
        return recv_from(handle, into, leave, nowait, ms).map(|(whole, _)| whole);
    }
    attempt(id, nowait, ms, |t| t.take(id, into, leave))
}

/// Sends one datagram to an address, or with none to where `connect`
/// pointed the socket. Where the socket is pointed does not change: the
/// next `send` still goes there, and two threads sending to two places
/// through one socket do not send to each other's.
pub fn send_to(handle: u64, to: Option<End>, data: &[u8]) -> Result<usize, Fault> {
    let id = owned(handle)?;
    let held = Vec::from(data);
    with(|t| t.send_to(id, to, held))?;
    Ok(data.len())
}

/// Receives one datagram and says who sent it. The length is the
/// datagram's own, which is more than was copied when it did not fit.
pub fn recv_from(handle: u64, into: &mut [u8], leave: bool, nowait: bool, ms: u64) -> Result<(usize, End), Fault> {
    let id = owned(handle)?;
    attempt(id, nowait, ms, |t| t.take_datagram(id, into, leave))
}

/// Ends one direction or both: bit 0 receiving, bit 1 sending. With bit
/// 2 the connection is let go of altogether, to finish by itself, and
/// the socket is as it was before it had one.
pub fn shut(handle: u64, how: u64) -> Result<(), Fault> {
    let id = owned(handle)?;
    with(|t| {
        let s = t.sockets.get_mut(&id).ok_or(Fault::NotSocket)?;
        match &s.body {
            Body::Stream(c) if !matches!(c.state, State::SynSent) => {}
            Body::Datagram { .. } if how & 4 == 0 => {
                s.shut_in |= how & 1 != 0;
                s.shut_out |= how & 2 != 0;
                return Ok(());
            }
            _ => return Err(Fault::NotConnected),
        }
        if how & 4 == 0 {
            s.shut_in |= how & 1 != 0;
            s.shut_out |= how & 2 != 0;
            t.work(id, |c, now, to| {
                if how & 1 != 0 {
                    c.deafen();
                }
                if how & 2 != 0 {
                    c.finish(now, to);
                }
            });
            return Ok(());
        }
        let Body::Stream(c) = core::mem::replace(&mut s.body, Body::Idle) else { return Err(Fault::NotConnected) };
        (s.shut_in, s.shut_out, s.made_at) = (false, false, None);
        (s.news, s.untold) = (0, 0);
        let mut rest = Socket::new(s.owner, true);
        rest.ttl = s.ttl;
        let (key, over) = ((c.us, c.them), c.state == State::Closed);
        rest.body = Body::Stream(c);
        t.unbind(id);
        if !over {
            let rest = t.add(rest);
            t.connections.insert(key, rest);
            t.work(rest, |c, now, to| c.let_go(now, to));
        }
        Ok(())
    })
}

/// How a socket stands, as sixteen words. The front ends' `select`,
/// `getsockname` and options are all read from this.
///
/// 0 the socket's own number, whichever handle asked; 1 whether it is a
/// stream (1) or for datagrams (2); 2 the flags below; 3 the bytes
/// waiting; 4 how many datagrams or arrivals; 5 why connecting failed;
/// 6 the length of the first datagram; 7 room for sending; 8 and 9 this
/// end's address and port; 10 and 11 the other's; 12 milliseconds since
/// it was connected, or all ones.
pub mod stands {
    pub const BOUND: u32 = 1;
    pub const LISTENING: u32 = 2;
    pub const CONNECTING: u32 = 4;
    pub const CONNECTED: u32 = 8;
    /// The other end has finished, and what is waiting is the last.
    pub const FINISHED: u32 = 0x10;
    /// The connection was lost.
    pub const LOST: u32 = 0x20;
    pub const SHUT_IN: u32 = 0x40;
    pub const SHUT_OUT: u32 = 0x80;
    pub const NONBLOCKING: u32 = 0x100;
    /// Something sent has not been acknowledged.
    pub const UNSENT: u32 = 0x200;
    /// There is another end: words 10 and 11 say who.
    pub const PEER: u32 = 0x400;
    /// A receive would answer at once, if only with why not.
    pub const READABLE: u32 = 0x800;
    pub const WRITABLE: u32 = 0x1000;
}

pub fn state(handle: u64) -> Result<[u32; 16], Fault> {
    use stands::*;
    let id = owned(handle)?;
    service();
    with(|t| {
        let s = t.sockets.get(&id).ok_or(Fault::NotSocket)?;
        let mut w = [0u32; 16];
        w[0] = id;
        w[1] = if s.stream { 1 } else { 2 };
        w[5] = s.failed.map_or(0, |f| f as u32);
        w[12] = u32::MAX;
        let mut flags = [(s.bound.is_some(), BOUND), (s.shut_in, SHUT_IN), (s.shut_out, SHUT_OUT), (s.nonblocking, NONBLOCKING)]
            .iter().filter(|f| f.0).fold(0, |a, f| a | f.1);
        match &s.body {
            Body::Idle => {}
            Body::Listening { queue, .. } => {
                flags |= LISTENING;
                if !queue.is_empty() {
                    flags |= READABLE;
                }
                w[4] = queue.len() as u32;
            }
            Body::Stream(c) => {
                w[3] = c.waiting() as u32;
                w[7] = c.room().unwrap_or(0) as u32;
                let connecting = matches!(c.state, State::SynSent | State::SynReceived);
                if connecting {
                    flags |= CONNECTING;
                } else {
                    let lost = c.ended.is_some();
                    let done = c.their_fin || c.state == State::Closed;
                    if !lost {
                        flags |= CONNECTED;
                    }
                    if done && !lost {
                        flags |= FINISHED;
                    }
                    if lost {
                        flags |= LOST;
                    }
                    if c.waiting() > 0 || done || lost || s.shut_in {
                        flags |= READABLE;
                    }
                    if w[7] > 0 || c.room().is_none() {
                        flags |= WRITABLE;
                    }
                    w[12] = s.made_at.map_or(u32::MAX, |at| (now() - at) as u32);
                }
                if c.unsent() {
                    flags |= UNSENT;
                }
            }
            Body::Datagram { queue, bytes, .. } => {
                flags |= WRITABLE;
                if !queue.is_empty() || s.shut_in {
                    flags |= READABLE;
                }
                w[3] = *bytes as u32;
                w[4] = queue.iter().filter(|i| matches!(i, Item::From(..))).count() as u32;
                w[6] = match queue.front() {
                    Some(Item::From(_, data)) => data.len() as u32,
                    _ => 0,
                };
            }
        }
        if let Some((ip, port)) = s.local() {
            (w[8], w[9]) = (u32::from_be_bytes(ip), port as u32);
        }
        if let Some((ip, port)) = s.peer() {
            flags |= PEER;
            (w[10], w[11]) = (u32::from_be_bytes(ip), port as u32);
        }
        w[2] = flags;
        Ok(w)
    })
}

/// What a socket has for its owner right now: bytes waiting, whether it
/// is connected, whether the other end has finished.
pub fn ready(handle: u64) -> Option<(usize, bool, bool)> {
    let w = state(handle).ok()?;
    let waiting = if w[1] == 1 { w[3] } else { w[6] };
    Some((waiting as usize, w[2] & stands::CONNECTED != 0, w[2] & (stands::FINISHED | stands::LOST) != 0))
}

/// Takes a socket's news, of the kinds in `mask`: what it is, and the
/// faults that came with a connection made and one lost.
///
/// `how` 0 looks and leaves it. 1 takes it. 2 takes it only as far as
/// whoever is to be woken by it is concerned: a program told of
/// something is still to find out what it was. 3 looks at what is both
/// still so and untold. The fourth word is the socket's own number.
pub fn news(handle: u64, mask: u32, how: u64) -> Result<[u32; 4], Fault> {
    let id = owned(handle)?;
    with(|t| {
        let s = t.sockets.get_mut(&id).ok_or(Fault::NotSocket)?;
        let what = mask & match how {
            2 => s.untold,
            3 => s.untold & s.news,
            _ => s.news,
        };
        match how {
            1 => {
                s.news &= !what;
                s.untold &= !what;
            }
            2 => s.untold &= !what,
            _ => {}
        }
        let why = |f: Option<Fault>, bit: u32| if what & bit != 0 { f.map_or(0, |f| f as u32) } else { 0 };
        Ok([what, why(s.connect_error, CONNECT), why(s.close_error, CLOSE), id])
    })
}

/// Waits until something has happened to any of the caller's watched
/// sockets and says which, by their own numbers. None of them if the
/// time ran out or the program is ending.
pub fn news_for(out: &mut [u32], ms: u64) -> usize {
    let owner = whose();
    let began = now();
    loop {
        crate::thread::arm(Wait::Net(OF_OWNER | owner));
        let n = with(|t| {
            let Some(o) = t.owners.get_mut(&owner) else { return 0 };
            let mut n = 0;
            while n < out.len() {
                let Some(id) = o.list.pop_front() else { break };
                if let Some(s) = t.sockets.get_mut(&id) {
                    s.listed = false;
                }
                out[n] = id;
                n += 1;
            }
            n
        });
        let waited = now() - began;
        if n > 0 || waited >= ms || crate::thread::leaving() {
            crate::thread::disarm();
            return n;
        }
        crate::thread::sleep_at_most((ms - waited).clamp(1, 100));
    }
}

/// The settings a program can make, by number.
pub fn set(handle: u64, what: u64, value: u64) -> Result<(), Fault> {
    let id = owned(handle)?;
    let on = value != 0;
    with(|t| {
        let s = t.sockets.get_mut(&id).ok_or(Fault::NotSocket)?;
        // Less than a segment or so is no room at all: nothing would
        // ever go.
        let room = (value as usize).clamp(4096, LARGEST);
        match what {
            1 => s.nonblocking = on,
            2 => s.reuse = on,
            3 => s.exclusive = on,
            4 => s.broadcast = on,
            5 => s.keep_on = on,
            6 => s.keep.after = value,
            7 => s.keep.every = value.max(1),
            8 => s.incoming = Some(room),
            9 => s.outgoing = Some(room),
            // Milliseconds, and one more so that none is not none.
            10 => s.linger = value.checked_sub(1),
            11 => s.told_nobody = on,
            12 => {
                s.watched = on;
                if on {
                    // Whatever has happened already was before anybody
                    // watched.
                    t.stir(id);
                }
                return Ok(());
            }
            13 => s.ttl = value as u8,
            14 => s.group_ttl = value as u8,
            15 => s.keep.times = value.clamp(1, 255) as u32,
            _ => return Err(Fault::Invalid),
        }
        let (keep, incoming, outgoing) = (s.keep_on.then_some(s.keep), s.incoming, s.outgoing);
        if let Body::Stream(c) = &mut s.body {
            match what {
                5..=7 | 15 => c.keep = keep,
                8 => c.limits(incoming, None),
                9 => c.limits(None, outgoing),
                _ => {}
            }
        }
        Ok(())
    })
}

// ---- the kernel's own ---------------------------------------------------
//
// What looks a name up, asks for an address and fetches a page from in
// here. They hold a socket by its number; owner 0 is the kernel.

/// Opens a connection and waits for it to be established.
pub fn kernel_connect(to: End, ms: u64) -> Option<u32> {
    let id = with(|t| {
        let mut s = Socket::new(0, true);
        s.handles = 1;
        let id = t.add(s);
        match t.connect(id, to) {
            Ok(()) => Some(id),
            Err(_) => {
                t.close(id);
                None
            }
        }
    })?;
    match wait_for(id, Some(ms), |t| t.connected(id)) {
        Ok(()) => Some(id),
        Err(_) => {
            with(|t| t.close(id));
            None
        }
    }
}

/// Queues bytes to send. Returns how many were taken.
pub fn kernel_send(id: u32, data: &[u8]) -> usize {
    with(|t| t.give(id, data, false)).unwrap_or(0)
}

/// Takes what has arrived: None when there will be no more.
pub fn kernel_recv(id: u32, into: &mut [u8]) -> Option<usize> {
    service();
    match with(|t| t.take(id, into, false)) {
        Ok(0) => None,
        Ok(n) => Some(n),
        Err(Fault::WouldBlock) => Some(0),
        Err(_) => None,
    }
}

pub fn kernel_close(id: u32) {
    with(|t| t.close(id));
}

/// A datagram socket on a port, or on any with 0.
pub fn kernel_datagrams(port: u16) -> Option<u32> {
    with(|t| {
        let mut s = Socket::new(0, false);
        s.handles = 1;
        s.broadcast = true;
        s.told_nobody = false;
        let id = t.add(s);
        if t.bind(id, (ANY, port)).is_err() {
            t.close(id);
            return None;
        }
        Some(id)
    })
}

pub fn kernel_send_to(id: u32, to: End, data: &[u8]) -> bool {
    let held = Vec::from(data);
    with(|t| t.send_to(id, Some(to), held)).is_ok()
}

pub fn kernel_recv_from(id: u32, into: &mut [u8]) -> Option<usize> {
    crate::net::pump();
    with(|t| t.take_datagram(id, into, false)).ok().map(|(whole, _)| whole.min(into.len()))
}

/// Whether anybody has a socket, and so may be waiting for what the
/// keeper brings: what it asks before it decides how long to sleep. A
/// connection that only sits out its last minutes is in no hurry.
pub fn busy() -> bool {
    enter(|t| t.sockets.values().any(|s| s.handles > 0)).0
}

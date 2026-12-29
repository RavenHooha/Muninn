//! One TCP connection, as a machine that is fed segments and time and
//! answers with segments.
//!
//! There is no clock in here, no lock and no card. Whoever holds a
//! connection (`socket.rs`) gives it what arrived and what time it is,
//! and sends what it leaves in the list. Two things come of that. It can
//! be run on the host, two of them joined by a line that loses, repeats
//! and reorders (tools/tcpcheck), which is where a TCP goes wrong and
//! where an emulator's perfect network never shows it. And nothing is
//! ever sent while a lock is held: sending used to wait for an ARP
//! answer with the table locked, and the packet that brought the answer
//! could be one that needed the table.
//!
//! What is here: RFC 9293's states, both ways of opening and half-closed
//! connections; the segment size and window scale options; segments out
//! of order kept until the hole is filled; the retransmission timer of
//! RFC 6298; slow start, congestion avoidance and fast recovery (RFC
//! 5681, 6582); probing a closed window; keep-alives; the reset checks
//! of RFC 5961.
//!
//! What is not: selective acknowledgement, timestamps, urgent data, and
//! Nagle's delay - every write goes out as soon as the windows let it.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// One end of a connection: an address and a port.
pub type End = ([u8; 4], u16);

pub const FIN: u8 = 0x01;
pub const SYN: u8 = 0x02;
pub const RST: u8 = 0x04;
pub const PSH: u8 = 0x08;
pub const ACK: u8 = 0x10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Closed,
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

/// Why a connection is over, when it did not simply finish.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ended {
    /// Nobody listens there.
    Refused,
    /// The other end threw it away.
    Reset,
    /// Nothing came back for too long.
    TimedOut,
    /// This end threw it away.
    Aborted,
}

/// A segment, taken apart.
#[derive(Clone, Debug)]
pub struct Segment {
    pub from: End,
    pub to: End,
    pub seq: u32,
    pub ack: u32,
    pub flags: u8,
    pub window: u16,
    /// The options a SYN carries: the largest segment it can take, and
    /// how far its windows are shifted.
    pub mss: Option<u16>,
    pub scale: Option<u8>,
    pub data: Vec<u8>,
}

impl Segment {
    /// How much sequence space it takes: its data, and one each for SYN
    /// and FIN.
    pub fn length(&self) -> u32 {
        self.data.len() as u32 + (self.flags & SYN != 0) as u32 + (self.flags & FIN != 0) as u32
    }

    /// The answer to a segment nobody here is waiting for, or None for a
    /// reset, which is never answered.
    pub fn refusal(&self) -> Option<Segment> {
        if self.flags & RST != 0 {
            return None;
        }
        let (seq, ack, flags) = if self.flags & ACK != 0 {
            (self.ack, 0, RST)
        } else {
            (0, self.seq.wrapping_add(self.length()), RST | ACK)
        };
        Some(Segment {
            from: self.to, to: self.from, seq, ack, flags, window: 0, mss: None, scale: None, data: Vec::new(),
        })
    }

    /// As it goes in an IP packet, the checksum left zero: that covers
    /// the addresses, and is the sender's to fill in.
    pub fn bytes(&self) -> Vec<u8> {
        let mut options = Vec::new();
        if let Some(mss) = self.mss {
            options.extend_from_slice(&[2, 4, (mss >> 8) as u8, mss as u8]);
        }
        if let Some(scale) = self.scale {
            options.extend_from_slice(&[1, 3, 3, scale]);
        }
        let header = 20 + options.len();
        let mut b = Vec::with_capacity(header + self.data.len());
        b.extend_from_slice(&self.from.1.to_be_bytes());
        b.extend_from_slice(&self.to.1.to_be_bytes());
        b.extend_from_slice(&self.seq.to_be_bytes());
        b.extend_from_slice(&self.ack.to_be_bytes());
        b.push((header as u8 / 4) << 4);
        b.push(self.flags);
        b.extend_from_slice(&self.window.to_be_bytes());
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&options);
        b.extend_from_slice(&self.data);
        b
    }

    /// Out of an IP packet's body. None for one whose lengths do not add
    /// up. The checksum is the caller's to have looked at.
    pub fn read(from: [u8; 4], to: [u8; 4], body: &[u8]) -> Option<Segment> {
        if body.len() < 20 {
            return None;
        }
        let header = (body[12] >> 4) as usize * 4;
        if header < 20 || body.len() < header {
            return None;
        }
        let two = |at: usize| u16::from_be_bytes([body[at], body[at + 1]]);
        let four = |at: usize| u32::from_be_bytes([body[at], body[at + 1], body[at + 2], body[at + 3]]);
        let (mut mss, mut scale) = (None, None);
        let mut options = &body[20..header];
        while let [kind, rest @ ..] = options {
            match kind {
                0 => break,
                1 => options = rest,
                _ => {
                    let length = rest.first().copied().unwrap_or(0) as usize;
                    if length < 2 || length > options.len() {
                        break;
                    }
                    match (kind, length) {
                        (2, 4) => mss = Some(u16::from_be_bytes([options[2], options[3]])),
                        (3, 3) => scale = Some(options[2].min(14)),
                        _ => {}
                    }
                    options = &options[length..];
                }
            }
        }
        Some(Segment {
            from: (from, two(0)),
            to: (to, two(2)),
            seq: four(4),
            ack: four(8),
            flags: body[13] & 0x1F,
            window: two(14),
            mss,
            scale,
            data: Vec::from(&body[header..]),
        })
    }
}

/// Whether `a` comes before `b`, in numbers that go round.
fn before(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

/// How long to wait for an answer before one has been timed, and the
/// bounds of the wait after (RFC 6298, with a lower floor than its one
/// second, as every stack has).
const FIRST_WAIT: u64 = 1000;
const SHORTEST_WAIT: u64 = 200;
const LONGEST_WAIT: u64 = 60_000;
/// How long a connection is tried for: Windows' own twenty-one seconds.
const CONNECT_FOR: u64 = 21_000;
/// How long somebody who knocked has to finish coming in.
const ANSWER_FOR: u64 = 10_000;
/// How many times a segment is sent again before the other end is given
/// up on: something over a minute, for a line that answered quickly.
const TRIES: u32 = 8;
/// How long the ports stay taken after this end closed first, so that a
/// straggler is not mistaken for part of the next connection.
const LINGER: u64 = 30_000;
/// How long a connection nobody holds waits for the other end to finish.
const ORPHAN: u64 = 60_000;
/// Our window is told in units of 2^5, enough for two megabytes.
const OUR_SCALE: u8 = 5;
/// The most kept of what came out of order, in pieces.
const PIECES: usize = 512;
const CWND_LIMIT: u32 = 4 << 20;

/// Keep-alives: after how long a silence, how far apart, and how many
/// unanswered ones are the end.
#[derive(Clone, Copy)]
pub struct KeepAlive {
    pub after: u64,
    pub every: u64,
    pub times: u32,
}

pub struct Conn {
    pub state: State,
    pub us: End,
    pub them: End,
    /// Why it is over, once it is.
    pub ended: Option<Ended>,

    // ---- what we send ----
    /// The oldest number not acknowledged, the next to send, and the
    /// highest ever sent - `nxt` goes back to `una` to send again.
    una: u32,
    nxt: u32,
    max: u32,
    /// Their window, and which segment said so.
    window: u32,
    window_seq: u32,
    window_ack: u32,
    /// What was written and is not acknowledged; the first of it is
    /// number `base`.
    out: VecDeque<u8>,
    base: u32,
    out_limit: usize,
    /// Nothing more will be written: FIN after the last of `out`.
    finish: bool,
    mss: u32,
    their_scale: u8,
    our_scale: u8,
    congestion: u32,
    threshold: u32,
    repeats: u32,
    recover: Option<u32>,

    // ---- what they send ----
    rcv: u32,
    inbox: VecDeque<u8>,
    in_limit: usize,
    /// What came past a hole, in order.
    later: Vec<(u32, Vec<u8>)>,
    fin_at: Option<u32>,
    /// Whether they have finished, and everything before it has come.
    pub their_fin: bool,
    /// The highest number they have been told they may send up to.
    told: u32,
    /// Nobody will read what comes: it is acknowledged and dropped.
    deaf: bool,
    /// Nobody holds this end any more.
    orphan: bool,

    // ---- time ----
    wait: u64,
    smooth: Option<(u64, u64)>,
    timed: Option<(u32, u64)>,
    alarm: Option<u64>,
    tries: u32,
    give_up: u64,
    until: Option<u64>,
    ack_due: bool,
    pub keep: Option<KeepAlive>,
    heard: u64,
    probes: u32,
}

/// How a connection is to be made.
#[derive(Clone, Copy)]
pub struct Shape {
    /// The first sequence number, which nobody should be able to guess.
    pub first: u32,
    /// The largest segment this end can take, and send.
    pub mss: u16,
    pub in_limit: usize,
    pub out_limit: usize,
}

impl Conn {
    fn new(state: State, us: End, them: End, shape: Shape, now: u64) -> Conn {
        Conn {
            state,
            us,
            them,
            ended: None,
            una: shape.first,
            nxt: shape.first,
            max: shape.first,
            window: 0,
            window_seq: 0,
            window_ack: 0,
            out: VecDeque::new(),
            base: shape.first.wrapping_add(1),
            out_limit: shape.out_limit,
            finish: false,
            mss: shape.mss as u32,
            their_scale: 0,
            our_scale: 0,
            congestion: 10 * shape.mss as u32,
            threshold: CWND_LIMIT,
            repeats: 0,
            recover: None,
            rcv: 0,
            inbox: VecDeque::new(),
            in_limit: shape.in_limit,
            later: Vec::new(),
            fin_at: None,
            their_fin: false,
            told: 0,
            deaf: false,
            orphan: false,
            wait: FIRST_WAIT,
            smooth: None,
            timed: None,
            alarm: None,
            tries: 0,
            give_up: 0,
            until: None,
            ack_due: false,
            keep: None,
            heard: now,
            probes: 0,
        }
    }

    /// Starts connecting.
    pub fn connect(us: End, them: End, shape: Shape, now: u64, to: &mut Vec<Segment>) -> Conn {
        let mut c = Conn::new(State::SynSent, us, them, shape, now);
        c.give_up = now + CONNECT_FOR;
        c.greet(now, to);
        c
    }

    /// Answers a SYN that came to a listener.
    pub fn answer(syn: &Segment, shape: Shape, now: u64, to: &mut Vec<Segment>) -> Conn {
        let mut c = Conn::new(State::SynReceived, syn.to, syn.from, shape, now);
        c.give_up = now + ANSWER_FOR;
        c.greeted(syn);
        c.greet(now, to);
        c
    }

    /// Reads the other end's SYN.
    fn greeted(&mut self, syn: &Segment) {
        self.rcv = syn.seq.wrapping_add(1);
        self.told = self.rcv;
        // A SYN that names no size can take 536 (RFC 9293, 3.7.1).
        self.mss = self.mss.min(syn.mss.unwrap_or(536).max(64) as u32);
        self.congestion = 10 * self.mss;
        // Scaling is only on when both ends offer it.
        if let Some(scale) = syn.scale {
            self.their_scale = scale;
            self.our_scale = OUR_SCALE;
        }
        // A SYN's own window is never scaled.
        self.window = syn.window as u32;
        self.window_seq = syn.seq;
        self.window_ack = syn.ack;
    }

    /// Sends our SYN, with an acknowledgement if theirs has come.
    fn greet(&mut self, now: u64, to: &mut Vec<Segment>) {
        let answering = self.state == State::SynReceived;
        let offer = !answering || self.our_scale != 0;
        let window = self.in_limit.min(0xFFFF) as u32;
        if answering {
            self.told = self.rcv.wrapping_add(window);
        }
        to.push(Segment {
            from: self.us,
            to: self.them,
            seq: self.una,
            ack: if answering { self.rcv } else { 0 },
            flags: if answering { SYN | ACK } else { SYN },
            window: window as u16,
            mss: Some(self.mss as u16),
            scale: offer.then_some(OUR_SCALE),
            data: Vec::new(),
        });
        self.nxt = self.una.wrapping_add(1);
        self.max = self.nxt;
        if self.timed.is_none() && self.tries == 0 {
            self.timed = Some((self.nxt, now));
        }
        self.alarm = Some((now + self.wait).min(self.give_up.max(now + 1)));
    }

    // ---- the owner's side ----------------------------------------------

    /// Whether writing and reading mean anything: the connection was made
    /// and is not over.
    pub fn made(&self) -> bool {
        !matches!(self.state, State::SynSent | State::SynReceived | State::Closed)
    }

    /// Room for writing. None once nothing more may be written.
    pub fn room(&self) -> Option<usize> {
        (matches!(self.state, State::Established | State::CloseWait) && !self.finish)
            .then(|| self.out_limit.saturating_sub(self.out.len()))
    }

    /// Takes as much of `data` as there is room for.
    pub fn write(&mut self, data: &[u8], now: u64, to: &mut Vec<Segment>) -> usize {
        let take = self.room().unwrap_or(0).min(data.len());
        self.out.extend(&data[..take]);
        self.push(now, to);
        take
    }

    pub fn waiting(&self) -> usize {
        self.inbox.len()
    }

    /// Whether anything written has still to be acknowledged.
    pub fn unsent(&self) -> bool {
        !self.out.is_empty()
    }

    /// Copies out what has come, and takes it unless `leave`.
    pub fn read(&mut self, into: &mut [u8], leave: bool, now: u64, to: &mut Vec<Segment>) -> usize {
        let n = into.len().min(self.inbox.len());
        let (a, b) = self.inbox.as_slices();
        let first = n.min(a.len());
        into[..first].copy_from_slice(&a[..first]);
        into[first..n].copy_from_slice(&b[..n - first]);
        if !leave && n > 0 {
            self.inbox.drain(..n);
            // They are told of the room when it is worth a segment, or
            // when they had been left with next to none.
            let grown = self.offer().wrapping_sub(self.told);
            if self.made() && !self.their_fin && grown as usize >= (2 * self.mss as usize).min(self.in_limit / 2) {
                self.ack_due = true;
                self.push(now, to);
            }
        }
        n
    }

    pub fn limits(&mut self, incoming: Option<usize>, outgoing: Option<usize>) {
        self.in_limit = incoming.unwrap_or(self.in_limit);
        self.out_limit = outgoing.unwrap_or(self.out_limit);
    }

    /// Nothing more will be written. What was is still sent, and FIN
    /// after it.
    pub fn finish(&mut self, now: u64, to: &mut Vec<Segment>) {
        if !self.finish && matches!(self.state, State::Established | State::CloseWait) {
            self.finish = true;
            self.push(now, to);
        }
    }

    /// Nobody will read any more.
    pub fn deafen(&mut self) {
        self.deaf = true;
        self.inbox.clear();
    }

    /// The owner has let go: finish, and be gone when that is done. Data
    /// nobody read is a reset instead, so that the other end does not
    /// take it for received (RFC 1122, 4.2.2.13) - as Windows does.
    pub fn let_go(&mut self, now: u64, to: &mut Vec<Segment>) {
        self.orphan = true;
        match self.state {
            State::SynSent => self.over(None),
            State::SynReceived => self.abort(to),
            _ if !self.inbox.is_empty() => self.abort(to),
            _ => {
                self.finish(now, to);
                self.until = self.until.or(Some(now + ORPHAN));
            }
        }
    }

    /// Throws the connection away, and says so.
    pub fn abort(&mut self, to: &mut Vec<Segment>) {
        if self.made() && self.state != State::TimeWait || self.state == State::SynReceived {
            to.push(self.segment(self.max, RST | ACK, Vec::new()));
        }
        if self.state != State::Closed {
            // One that both ends have finished ended well.
            self.over(if self.state == State::TimeWait { None } else { Some(Ended::Aborted) });
        }
    }

    fn over(&mut self, why: Option<Ended>) {
        self.state = State::Closed;
        self.ended = why;
        self.out = VecDeque::new();
        self.later = Vec::new();
        self.alarm = None;
        self.until = None;
        self.ack_due = false;
        if why.is_some() {
            self.inbox = VecDeque::new();
        }
    }

    // ---- sending -------------------------------------------------------

    /// The highest number they may be told to send up to. It never goes
    /// back: what was offered stays offered.
    fn offer(&self) -> u32 {
        let kept: usize = self.later.iter().map(|p| p.1.len()).sum();
        let free = self.in_limit.saturating_sub(self.inbox.len() + kept) as u32;
        let most = 0xFFFFu32 << self.our_scale;
        let new = self.rcv.wrapping_add(free.min(most) >> self.our_scale << self.our_scale);
        if before(new, self.told) { self.told } else { new }
    }

    fn segment(&mut self, seq: u32, flags: u8, data: Vec<u8>) -> Segment {
        let mut offer = self.offer();
        // Not by crumbs: a window that opens by a few bytes has the other
        // end send a few bytes.
        let grown = offer.wrapping_sub(self.told) as usize;
        if grown < (self.mss as usize).min(self.in_limit / 2) {
            offer = self.told;
        }
        // What is told is what the shifted number says, rounded up so
        // that nothing already offered is taken back.
        let unit = 1u32 << self.our_scale;
        let units = (offer.wrapping_sub(self.rcv).div_ceil(unit)).min(0xFFFF);
        self.told = self.rcv.wrapping_add(units << self.our_scale);
        self.ack_due = false;
        Segment {
            from: self.us, to: self.them, seq, ack: self.rcv, flags, window: units as u16, mss: None, scale: None, data,
        }
    }

    fn slice(&self, seq: u32, n: usize) -> Vec<u8> {
        let at = seq.wrapping_sub(self.base) as usize;
        self.out.range(at..at + n).copied().collect()
    }

    /// The number after the last byte written, which is FIN's own.
    fn last(&self) -> u32 {
        self.base.wrapping_add(self.out.len() as u32)
    }

    /// Sends what the two windows allow, and an acknowledgement if one is
    /// owed and nothing carried it.
    fn push(&mut self, now: u64, to: &mut Vec<Segment>) {
        if matches!(self.state, State::Closed | State::SynSent | State::SynReceived) {
            return;
        }
        if self.state != State::TimeWait {
            loop {
                let flight = self.nxt.wrapping_sub(self.una);
                let allowed = self.window.min(self.congestion).saturating_sub(flight);
                let last = self.last();
                let unsent = if before(self.nxt, last) { last.wrapping_sub(self.nxt) } else { 0 };
                let n = unsent.min(allowed).min(self.mss);
                // A crumb of window is not worth a segment while another
                // is on its way and will bring news of more.
                if n < unsent && n < self.mss && flight > 0 {
                    break;
                }
                let fin = self.finish && self.nxt.wrapping_add(n) == last;
                if n == 0 && !fin {
                    break;
                }
                let data = self.slice(self.nxt, n as usize);
                let flags = ACK | if n == unsent && n > 0 { PSH } else { 0 } | if fin { FIN } else { 0 };
                let segment = self.segment(self.nxt, flags, data);
                to.push(segment);
                self.nxt = self.nxt.wrapping_add(n + fin as u32);
                if before(self.max, self.nxt) {
                    self.max = self.nxt;
                    if self.timed.is_none() {
                        self.timed = Some((self.nxt, now));
                    }
                }
                if self.alarm.is_none() {
                    self.alarm = Some(now + self.wait);
                }
                if fin {
                    self.state = match self.state {
                        State::Established => State::FinWait1,
                        State::CloseWait => State::LastAck,
                        other => other,
                    };
                    break;
                }
            }
            // Their window is shut and nothing is on its way that would
            // bring news of it opening: ask, when the time comes.
            if self.alarm.is_none() && before(self.nxt, self.last()) {
                self.alarm = Some(now + self.wait);
            }
        }
        if self.ack_due {
            let ack = self.segment(self.max, ACK, Vec::new());
            to.push(ack);
        }
    }

    /// Sends the oldest unacknowledged segment again.
    fn again(&mut self, to: &mut Vec<Segment>) {
        let last = self.last();
        let n = if before(self.una, last) { last.wrapping_sub(self.una).min(self.mss) } else { 0 };
        let end = self.una.wrapping_add(n);
        let fin = self.finish && end == last && self.max == last.wrapping_add(1);
        let data = self.slice(self.una, n as usize);
        let segment = self.segment(self.una, ACK | if fin { FIN } else { 0 }, data);
        to.push(segment);
        self.timed = None;
    }

    /// Time has passed.
    pub fn tick(&mut self, now: u64, to: &mut Vec<Segment>) {
        if self.state == State::Closed {
            return;
        }
        if self.until.is_some_and(|at| now >= at) {
            if self.state != State::TimeWait {
                self.abort(to);
            }
            self.over(None);
            return;
        }
        if self.alarm.is_some_and(|at| now >= at) {
            self.alarm = None;
            self.timed = None;
            self.tries += 1;
            self.wait = (self.wait * 2).min(LONGEST_WAIT);
            if matches!(self.state, State::SynSent | State::SynReceived) {
                if now >= self.give_up {
                    self.over(Some(Ended::TimedOut));
                } else {
                    self.greet(now, to);
                }
                return;
            }
            if self.tries > TRIES {
                self.over(Some(Ended::TimedOut));
                return;
            }
            if self.window == 0 && before(self.una, self.last()) {
                // One byte past the window, for the answer it brings.
                let byte = self.slice(self.una, 1);
                let probe = self.segment(self.una, ACK, byte);
                to.push(probe);
                self.nxt = self.una.wrapping_add(1);
                if before(self.max, self.nxt) {
                    self.max = self.nxt;
                }
                self.alarm = Some(now + self.wait);
                return;
            }
            let flight = self.max.wrapping_sub(self.una);
            self.threshold = (flight / 2).max(2 * self.mss);
            self.congestion = self.mss;
            self.repeats = 0;
            self.recover = None;
            self.nxt = self.una;
            self.push(now, to);
            return;
        }
        if let Some(keep) = self.keep {
            let idle = matches!(self.state, State::Established | State::CloseWait) && self.una == self.max;
            if idle && now >= self.heard + keep.after + keep.every * self.probes as u64 {
                if self.probes >= keep.times {
                    self.over(Some(Ended::TimedOut));
                    return;
                }
                self.probes += 1;
                let probe = self.segment(self.una.wrapping_sub(1), ACK, Vec::new());
                to.push(probe);
            }
        }
    }

    // ---- receiving -----------------------------------------------------

    /// A segment for this connection has come.
    pub fn arrive(&mut self, mut s: Segment, now: u64, to: &mut Vec<Segment>) {
        match self.state {
            State::Closed => return,
            State::SynSent => return self.met(s, now, to),
            _ => {}
        }
        // A SYN again, because our answer to it was lost.
        if self.state == State::SynReceived && s.flags & (SYN | ACK | RST) == SYN && s.seq.wrapping_add(1) == self.rcv {
            let tries = core::mem::replace(&mut self.tries, 1);
            self.greet(now, to);
            self.tries = tries;
            return;
        }
        // Both ends called at once, and this is their answer to our SYN.
        // The SYN in it has been read already; the rest is what counts.
        if self.state == State::SynReceived && s.flags & (SYN | ACK | RST) == SYN | ACK && s.seq.wrapping_add(1) == self.rcv {
            s.flags &= !SYN;
            s.seq = self.rcv;
        }
        // Does any of it fall where something is expected?
        let window = self.told.wrapping_sub(self.rcv);
        let (start, length) = (s.seq, s.length());
        let inside = |n: u32| !before(n, self.rcv) && before(n, self.rcv.wrapping_add(window.max(1)));
        let good = if length == 0 {
            inside(start)
        } else {
            inside(start) || inside(start.wrapping_add(length - 1)) || (before(start, self.rcv) && before(self.rcv, start.wrapping_add(length)))
        };
        if !good {
            if s.flags & RST == 0 {
                // An old one again: our acknowledgement of it was lost.
                // It may still carry a newer acknowledgement of ours -
                // a full window must not make us deaf to that.
                if s.flags & ACK != 0 && self.state != State::SynReceived {
                    self.acknowledged(&s, now, to);
                }
                self.ack_due = true;
                self.push(now, to);
            }
            return;
        }
        if s.flags & RST != 0 {
            // Only one exactly where the next byte belongs is believed;
            // one merely near is asked about.
            if s.seq == self.rcv {
                self.over(if self.state == State::TimeWait { None } else { Some(Ended::Reset) });
            } else {
                self.ack_due = true;
                self.push(now, to);
            }
            return;
        }
        if s.flags & SYN != 0 {
            self.ack_due = true;
            self.push(now, to);
            return;
        }
        if s.flags & ACK == 0 {
            return;
        }
        self.heard = now;
        self.probes = 0;
        if self.state == State::SynReceived {
            if s.ack != self.max {
                to.extend(s.refusal());
                return;
            }
            self.state = State::Established;
            self.window_seq = s.seq.wrapping_sub(1);
        }
        self.acknowledged(&s, now, to);
        if self.state == State::Closed {
            return;
        }
        // A keep-alive probe repeats a number we have had, and wants to
        // hear from us; one in place with nothing in it does not.
        if length == 0 && s.seq != self.rcv {
            self.ack_due = true;
        }
        if length > 0 {
            if self.orphan && !s.data.is_empty() && before(self.rcv, s.seq.wrapping_add(s.data.len() as u32)) {
                // Nobody will ever read it, and they should know.
                self.abort(to);
                return;
            }
            self.take(s);
            self.ack_due = true;
            self.finished(now);
        }
        self.push(now, to);
    }

    /// The first answer to our SYN.
    fn met(&mut self, s: Segment, now: u64, to: &mut Vec<Segment>) {
        let ours = s.flags & ACK != 0 && s.ack == self.max;
        if s.flags & ACK != 0 && !ours {
            to.extend(s.refusal());
            return;
        }
        if s.flags & RST != 0 {
            if ours {
                self.over(Some(Ended::Refused));
            }
            return;
        }
        if s.flags & SYN == 0 {
            return;
        }
        self.greeted(&s);
        self.heard = now;
        if ours {
            self.una = s.ack;
            self.clock(s.ack, now);
            self.alarm = None;
            self.tries = 0;
            self.state = State::Established;
            self.ack_due = true;
            self.push(now, to);
        } else {
            // Both ends called at once.
            self.state = State::SynReceived;
            self.greet(now, to);
        }
    }

    /// Reads a round trip off an acknowledgement, if one was being timed.
    fn clock(&mut self, ack: u32, now: u64) {
        let Some((seq, at)) = self.timed else {
            // Nothing timed since something was sent again: the wait goes
            // back to what was known before it was doubled.
            if let Some((mean, spread)) = self.smooth {
                self.wait = (mean + (4 * spread).max(10)).clamp(SHORTEST_WAIT, LONGEST_WAIT);
            }
            return;
        };
        if before(ack, seq) {
            return;
        }
        self.timed = None;
        let took = now.saturating_sub(at);
        let (mean, spread) = match self.smooth {
            None => (took, took / 2),
            Some((mean, spread)) => ((7 * mean + took) / 8, (3 * spread + mean.abs_diff(took)) / 4),
        };
        self.smooth = Some((mean, spread));
        self.wait = (mean + (4 * spread).max(10)).clamp(SHORTEST_WAIT, LONGEST_WAIT);
    }

    /// The acknowledgement and window in a segment.
    fn acknowledged(&mut self, s: &Segment, now: u64, to: &mut Vec<Segment>) {
        if before(self.max, s.ack) {
            // Of something never sent.
            self.ack_due = true;
            return;
        }
        let window = (s.window as u32) << self.their_scale;
        let fresh = s.ack.wrapping_sub(self.una);
        if before(self.una, s.ack) {
            let gone = (s.ack.wrapping_sub(self.base) as usize).min(self.out.len());
            if !before(s.ack, self.base) {
                self.out.drain(..gone);
                self.base = self.base.wrapping_add(gone as u32);
            }
            self.una = s.ack;
            if before(self.nxt, self.una) {
                self.nxt = self.una;
            }
            self.clock(s.ack, now);
            self.tries = 0;
            self.repeats = 0;
            match self.recover {
                Some(to_here) if before(s.ack, to_here) => {
                    // Part of what was out when a loss was seen: the next
                    // hole is the next to fill.
                    self.congestion = self.congestion.saturating_sub(fresh).max(self.mss) + self.mss;
                    self.again(to);
                }
                Some(_) => {
                    self.recover = None;
                    self.congestion = self.threshold;
                }
                None if self.congestion < self.threshold => self.congestion += fresh.min(2 * self.mss),
                None => self.congestion += (self.mss * self.mss / self.congestion).max(1),
            }
            self.congestion = self.congestion.min(CWND_LIMIT);
            self.alarm = (self.una != self.max).then_some(now + self.wait);
            // Our FIN is the last number there is.
            if self.finish && self.una == self.last().wrapping_add(1) {
                match self.state {
                    State::FinWait1 => self.state = State::FinWait2,
                    State::Closing => self.rest(now),
                    State::LastAck => {
                        self.over(None);
                        return;
                    }
                    _ => {}
                }
            }
        } else if s.ack == self.una && s.data.is_empty() && s.flags & FIN == 0 && window == self.window && self.una != self.max
            && self.window > 0
        {
            // The same again: something after it has arrived and
            // something before that has not.
            self.repeats += 1;
            if self.repeats == 3 && self.recover.is_none() {
                self.threshold = (self.max.wrapping_sub(self.una) / 2).max(2 * self.mss);
                self.congestion = self.threshold + 3 * self.mss;
                self.recover = Some(self.max);
                self.again(to);
                self.alarm = Some(now + self.wait);
            } else if self.repeats > 3 {
                self.congestion = (self.congestion + self.mss).min(CWND_LIMIT);
            }
        }
        // A window from a segment older than the last is old news.
        if before(self.window_seq, s.seq) || (self.window_seq == s.seq && !before(s.ack, self.window_ack)) {
            if self.window == 0 && window > 0 {
                // Opened. What the probes sent and nobody took goes again.
                self.nxt = self.una;
                self.alarm = None;
                self.tries = 0;
                self.wait = self.smooth.map_or(FIRST_WAIT, |(m, v)| (m + (4 * v).max(10)).clamp(SHORTEST_WAIT, LONGEST_WAIT));
            }
            if self.window == 0 {
                // Shut still, and somebody there: ask for ever.
                self.tries = 0;
            }
            self.window = window;
            self.window_seq = s.seq;
            self.window_ack = s.ack;
        }
    }

    /// Files a segment's data where it belongs.
    fn take(&mut self, s: Segment) {
        let end = s.seq.wrapping_add(s.data.len() as u32);
        if s.flags & FIN != 0 && self.fin_at.is_none() {
            self.fin_at = Some(end);
        }
        // Only what is new and was offered.
        let (mut seq, mut data) = (s.seq, s.data);
        if before(seq, self.rcv) {
            let old = (self.rcv.wrapping_sub(seq) as usize).min(data.len());
            data.drain(..old);
            seq = seq.wrapping_add(old as u32);
        }
        if before(self.told, end) {
            let room = if before(seq, self.told) { self.told.wrapping_sub(seq) as usize } else { 0 };
            data.truncate(room);
            // A FIN past the end of the window is not here yet.
            if self.fin_at == Some(end) {
                self.fin_at = None;
            }
        }
        if data.is_empty() {
            return;
        }
        if seq != self.rcv {
            if self.later.len() < PIECES {
                let at = self.later.iter().position(|p| !before(p.0, seq)).unwrap_or(self.later.len());
                // The same piece again is not worth keeping twice.
                if self.later.get(at).is_none_or(|p| p.0 != seq || p.1.len() < data.len()) {
                    self.later.insert(at, (seq, data));
                }
            }
            return;
        }
        self.keep_data(data);
        while let Some((seq, _)) = self.later.first() {
            if before(self.rcv, *seq) {
                break;
            }
            let (seq, mut data) = self.later.remove(0);
            let old = self.rcv.wrapping_sub(seq) as usize;
            if old < data.len() {
                data.drain(..old);
                self.keep_data(data);
            }
        }
    }

    fn keep_data(&mut self, data: Vec<u8>) {
        self.rcv = self.rcv.wrapping_add(data.len() as u32);
        if !self.deaf {
            self.inbox.extend(&data);
        }
    }

    /// Whether everything up to their FIN has come, and what then.
    fn finished(&mut self, now: u64) {
        if self.their_fin || self.fin_at != Some(self.rcv) {
            return;
        }
        self.their_fin = true;
        self.rcv = self.rcv.wrapping_add(1);
        if before(self.told, self.rcv) {
            self.told = self.rcv;
        }
        match self.state {
            State::Established => self.state = State::CloseWait,
            State::FinWait1 => self.state = State::Closing,
            State::FinWait2 => self.rest(now),
            _ => {}
        }
    }

    /// Both have finished, and this end first.
    fn rest(&mut self, now: u64) {
        self.state = State::TimeWait;
        self.alarm = None;
        self.until = Some(now + LINGER);
    }

    /// Whether there is anything a clock would bring: what the keeper of
    /// a table of these asks before it takes the trouble.
    pub fn due(&self, now: u64) -> bool {
        let at = |t: Option<u64>| t.is_some_and(|t| now >= t);
        at(self.alarm) || at(self.until) || self.keep.is_some()
    }
}

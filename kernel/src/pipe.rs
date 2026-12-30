//! Pipes: bytes, or messages, from whoever holds one end to whoever holds
//! the other.
//!
//! One kind of pipe, as on Windows, where an anonymous one is a named one
//! nobody is told the name of. A pipe has a server's end and a client's,
//! and a way for bytes in one direction or both. `CreatePipe` makes one
//! already joined, the server reading and the client writing;
//! `CreateNamedPipe` makes one waiting for a client, who opens it by name.
//!
//! A pipe is bounded, which is the whole design. A writer that fills it
//! must wait for the reader, and a reader with nothing to read must wait
//! for the writer - so two programs that produce and consume at different
//! speeds stay in step without either being told to.
//!
//! Nothing here waits. A call that cannot be done yet says so, having
//! first noted - under the same lock - that the holder wants to know when
//! that may have changed. The callers wait: a thread that asked to
//! (syscall.rs), or, for a program's overlapped calls, the one thread of
//! it that finishes those (`news`, and kernel32's pipes.rs).
//!
//! A handle is an entry in one table for the whole system, and names the
//! processes that hold it. It is no use to any other: a handle's number is
//! easily guessed, and a pipe is how a program is told what to do.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use crate::thread::Wait;

pub const SERVER: usize = 0;
pub const CLIENT: usize = 1;

/// How much a pipe holds when nobody says: a page, as on Windows.
const ROOM: usize = 4096;
/// The most it holds whatever is asked. Windows takes the sizes given as
/// advice too.
const MOST_ROOM: usize = 1024 * 1024;
/// The largest single message.
pub const MOST_MESSAGE: usize = 16 * 1024 * 1024;

/// Windows' error codes, which are what a refusal here is.
pub mod error {
    pub const FILE_NOT_FOUND: u32 = 2;
    pub const ACCESS_DENIED: u32 = 5;
    pub const INVALID_HANDLE: u32 = 6;
    pub const NOT_ENOUGH_MEMORY: u32 = 8;
    pub const INVALID_PARAMETER: u32 = 87;
    pub const BROKEN_PIPE: u32 = 109;
    pub const SEM_TIMEOUT: u32 = 121;
    pub const BAD_PIPE: u32 = 230;
    pub const PIPE_BUSY: u32 = 231;
    pub const NO_DATA: u32 = 232;
    pub const NOT_CONNECTED: u32 = 233;
    pub const PIPE_CONNECTED: u32 = 535;
    pub const PIPE_LISTENING: u32 = 536;
    pub const IO_PENDING: u32 = 997;
}
use error::*;

/// What an end's mode can say.
pub const READS_MESSAGES: u8 = 2;
pub const NO_WAIT: u8 = 1;

/// One direction: what has been written and not read.
struct Way {
    bytes: VecDeque<u8>,
    /// How long each message in it is, for a pipe of messages.
    messages: VecDeque<usize>,
    room: usize,
}

impl Way {
    fn new(room: usize) -> Way {
        let room = if room == 0 { ROOM } else { room.clamp(ROOM, MOST_ROOM) };
        Way { bytes: VecDeque::new(), messages: VecDeque::new(), room }
    }

    fn empty(&self) -> bool {
        self.bytes.is_empty() && self.messages.is_empty()
    }

    fn take(&mut self, n: usize, into: &mut Vec<u8>) {
        let (a, b) = self.bytes.as_slices();
        let first = n.min(a.len());
        into.extend_from_slice(&a[..first]);
        into.extend_from_slice(&b[..n - first]);
        self.bytes.drain(..n);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// A server's end that a client may open.
    Listening,
    /// Both ends there, or having been.
    Joined,
    /// The server let its client go, and has not asked for another.
    Dropped,
}

struct Pipe {
    /// In small letters, as names are compared. Empty for one without.
    name: String,
    /// The name as whoever made the pipe wrote it, which is what a
    /// handle is told its name is.
    spelled: String,
    message: bool,
    /// By who writes it: `ways[SERVER]` goes to the client.
    ways: [Option<Way>; 2],
    state: State,
    /// Which joining of client to server this is. A client's handle is
    /// for the one it was made in, and is on nothing once that is over.
    turn: u64,
    /// Open handles on each end.
    opens: [usize; 2],
    modes: [u8; 2],
    /// The process that made each end, and the id it goes by.
    who: [u64; 2],
    known_as: [u32; 2],
    /// How many of the name there may be, and how long to wait for one.
    most: u32,
    patience: u32,
    /// The client has a read waiting, or has said that one follows what
    /// it is writing (`TransactNamedPipe`). On Windows what the server
    /// writes then is in the reader's hands at once.
    awaited: bool,
    /// What such a read was owed when the server let the client go: the
    /// joining it was for, and the bytes. The read still gets them.
    parting: Option<(u64, Vec<u8>)>,
}

/// One open handle on one end.
struct Open {
    pipe: usize,
    side: usize,
    /// The joining a client's handle belongs to; the pipe's own number for
    /// a server's, so that an entry never outlives its pipe unnoticed.
    turn: u64,
    read: bool,
    write: bool,
    /// Handles that are duplicates of one another share this.
    object: u64,
    /// The processes that hold it.
    holders: Vec<u64>,
    /// Whether its holders asked to be told when something changes.
    watched: bool,
}

struct All {
    pipes: Vec<Option<Pipe>>,
    opens: Vec<Option<Open>>,
    /// By process: how many times something it was watching changed.
    news: Vec<(u64, u64)>,
    /// Numbers for turns and objects, each used once.
    next: u64,
}

static ALL: crate::lock::Mutex<All> =
    crate::lock::Mutex::new(All { pipes: Vec::new(), opens: Vec::new(), news: Vec::new(), next: 1 });

/// The process asking; zero for the kernel itself.
fn me() -> u64 {
    crate::process::current().map_or(0, |p| p.id)
}

fn known_as() -> u32 {
    crate::process::current().map_or(0, |p| p.body.pid)
}

/// What to wake once the lock is let go: a woken thread runs straight
/// into it.
#[derive(Default)]
struct Wakes {
    reasons: Vec<Wait>,
}

impl Wakes {
    fn send(self) {
        for r in self.reasons {
            crate::thread::wake(r);
        }
    }
}

/// The waits for each way of each pipe.
pub fn data_wait(pipe: usize, writer: usize) -> Wait {
    Wait::PipeData(pipe * 2 + writer)
}
pub fn room_wait(pipe: usize, writer: usize) -> Wait {
    Wait::PipeRoom(pipe * 2 + writer)
}
/// A server's end becoming free to open, for `WaitNamedPipe`.
const FREE_WAIT: Wait = Wait::PipeNews(0);

impl All {
    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn open(&self, handle: usize) -> Result<&Open, u32> {
        self.open_in(handle, me())
    }

    fn open_in(&self, handle: usize, who: u64) -> Result<&Open, u32> {
        match self.opens.get(handle) {
            Some(Some(o)) if who == 0 || o.holders.contains(&who) => Ok(o),
            _ => Err(INVALID_HANDLE),
        }
    }

    /// The pipe an entry is on. `Err(NOT_CONNECTED)` for a client whose
    /// server let it go.
    fn on(&mut self, handle: usize) -> Result<(usize, usize, &mut Pipe), u32> {
        let (slot, side, turn) = {
            let o = self.open(handle)?;
            (o.pipe, o.side, o.turn)
        };
        match self.pipes.get_mut(slot) {
            Some(Some(p)) if side == SERVER || p.turn == turn => Ok((slot, side, p)),
            _ => Err(NOT_CONNECTED),
        }
    }

    /// Everybody who may care that a pipe changed.
    fn changed(&mut self, slot: usize, wakes: &mut Wakes) {
        for side in [SERVER, CLIENT] {
            wakes.reasons.push(data_wait(slot, side));
            wakes.reasons.push(room_wait(slot, side));
        }
        let All { opens, news, .. } = self;
        for o in opens.iter_mut().flatten().filter(|o| o.pipe == slot && o.watched) {
            o.watched = false;
            for &who in &o.holders {
                tell(news, who, wakes);
            }
        }
    }

    fn watch(&mut self, handle: usize) {
        if let Some(Some(o)) = self.opens.get_mut(handle) {
            o.watched = true;
        }
    }

    fn add_open(&mut self, open: Open) -> Option<usize> {
        let slot = match self.opens.iter().position(|o| o.is_none()) {
            Some(i) => i,
            None => {
                // As many as fit in a handle under its mark.
                if self.opens.len() > 0xFFFF {
                    return None;
                }
                self.opens.push(None);
                self.opens.len() - 1
            }
        };
        self.opens[slot] = Some(open);
        Some(slot)
    }

    fn add_pipe(&mut self, pipe: Pipe) -> usize {
        match self.pipes.iter().position(|p| p.is_none()) {
            Some(i) => {
                self.pipes[i] = Some(pipe);
                i
            }
            None => {
                self.pipes.push(Some(pipe));
                self.pipes.len() - 1
            }
        }
    }

    /// Takes one hold on a handle away, and the handle with the last.
    fn let_go(&mut self, handle: usize, who: u64, wakes: &mut Wakes) -> bool {
        let Some(Some(o)) = self.opens.get_mut(handle) else { return false };
        match o.holders.iter().position(|h| *h == who) {
            Some(i) => {
                o.holders.swap_remove(i);
            }
            // The kernel closing for a program that has gone.
            None if who == 0 => {
                o.holders.pop();
            }
            None => return false,
        }
        if !o.holders.is_empty() {
            return true;
        }
        let Some(o) = self.opens[handle].take() else { return true };
        let Some(Some(p)) = self.pipes.get_mut(o.pipe) else { return true };
        if o.side == CLIENT && p.turn != o.turn {
            return true;
        }
        p.opens[o.side] -= 1;
        let (server, client) = (p.opens[SERVER], p.opens[CLIENT]);
        self.changed(o.pipe, wakes);
        if server == 0 && client == 0 {
            self.pipes[o.pipe] = None;
        }
        true
    }
}

fn tell(news: &mut Vec<(u64, u64)>, who: u64, wakes: &mut Wakes) {
    match news.iter_mut().find(|n| n.0 == who) {
        Some(n) => n.1 += 1,
        None => news.push((who, 1)),
    }
    let reason = Wait::PipeNews(who);
    if !wakes.reasons.contains(&reason) {
        wakes.reasons.push(reason);
    }
}

// ---- making --------------------------------------------------------------------

/// An anonymous pipe: a handle on each end, the reading one first.
pub fn make(room: usize) -> Option<(usize, usize)> {
    let who = me();
    let mut all = ALL.lock();
    let turn = all.number();
    let slot = all.add_pipe(Pipe {
        name: String::new(),
        spelled: String::new(),
        message: false,
        ways: [None, Some(Way::new(room))],
        state: State::Joined,
        turn,
        opens: [1, 1],
        modes: [0, 0],
        who: [who, who],
        known_as: [known_as(); 2],
        most: 1,
        patience: 0,
        awaited: false,
        parting: None,
    });
    let mut end = |side: usize| {
        let object = all.number();
        all.add_open(Open {
            pipe: slot, side, turn, read: side == SERVER, write: side == CLIENT, object,
            holders: alloc::vec![who], watched: false,
        })
    };
    match (end(SERVER), end(CLIENT)) {
        (Some(r), Some(w)) => Some((r, w)),
        (one, other) => {
            for h in [one, other].into_iter().flatten() {
                all.opens[h] = None;
            }
            all.pipes[slot] = None;
            None
        }
    }
}

/// What `CreateNamedPipe` is asked for.
pub struct Named {
    /// As it was written; pipes of one name differ at most in the case
    /// of its letters.
    pub name: String,
    /// The client writes to it, and the server does.
    pub inbound: bool,
    pub outbound: bool,
    pub message: bool,
    pub mode: u8,
    /// This must be the first of the name.
    pub first: bool,
    /// 255 for as many as there is room for.
    pub most: u32,
    pub out_room: usize,
    pub in_room: usize,
    pub patience: u32,
}

/// A new instance of a named pipe, waiting for its client: the server's
/// handle, and whether there were others.
pub fn create(want: Named) -> Result<(usize, bool), u32> {
    let who = me();
    let name = want.name.to_ascii_lowercase();
    let mut all = ALL.lock();
    let mut others = 0;
    // The name is the first instance's, however the later ones wrote it.
    let mut spelled = None;
    // A program that was given a server's end of the name - a child, as
    // a rule - is one of its servers.
    let serves = all.opens.iter().flatten().any(|o| {
        o.side == SERVER && o.holders.contains(&who) && all.pipes[o.pipe].as_ref().is_some_and(|p| p.name == name)
    });
    for p in all.pipes.iter().flatten().filter(|p| p.name == name && p.opens[SERVER] > 0) {
        others += 1;
        spelled.get_or_insert_with(|| p.spelled.clone());
        let same = p.ways[CLIENT].is_some() == want.inbound
            && p.ways[SERVER].is_some() == want.outbound
            && p.message == want.message;
        if want.first || !same {
            return Err(ACCESS_DENIED);
        }
        // Whoever makes a name's first decides how many there may be.
        if p.most != 255 && others >= p.most {
            return Err(PIPE_BUSY);
        }
        // And is whose it is: another program adding its own instance
        // would be answering its clients.
        if p.who[SERVER] != who && who != 0 && !serves {
            return Err(ACCESS_DENIED);
        }
    }
    let turn = all.number();
    let slot = all.add_pipe(Pipe {
        name,
        spelled: spelled.unwrap_or(want.name),
        message: want.message,
        ways: [want.outbound.then(|| Way::new(want.out_room)), want.inbound.then(|| Way::new(want.in_room))],
        state: State::Listening,
        turn,
        opens: [1, 0],
        modes: [want.mode, 0],
        who: [who, 0],
        known_as: [known_as(), 0],
        most: want.most,
        patience: want.patience,
        awaited: false,
        parting: None,
    });
    let object = all.number();
    let made = all.add_open(Open {
        pipe: slot, side: SERVER, turn, read: want.inbound, write: want.outbound, object,
        holders: alloc::vec![who], watched: false,
    });
    let Some(handle) = made else {
        all.pipes[slot] = None;
        return Err(NOT_ENOUGH_MEMORY);
    };
    drop(all);
    crate::thread::wake(FREE_WAIT);
    Ok((handle, others > 0))
}

/// A client's handle on a free instance of a name.
pub fn join(name: &str, read: bool, write: bool) -> Result<usize, u32> {
    let who = me();
    let mut wakes = Wakes::default();
    let mut all = ALL.lock();
    let mut there = false;
    let mut free = None;
    for (i, p) in all.pipes.iter().enumerate() {
        let Some(p) = p.as_ref().filter(|p| p.name == name && p.opens[SERVER] > 0) else { continue };
        there = true;
        if (read && p.ways[SERVER].is_none()) || (write && p.ways[CLIENT].is_none()) {
            return Err(ACCESS_DENIED);
        }
        if p.state == State::Listening && free.is_none() {
            free = Some(i);
        }
    }
    let Some(slot) = free else { return Err(if there { PIPE_BUSY } else { FILE_NOT_FOUND }) };
    let turn = all.number();
    let object = all.number();
    let handle = all
        .add_open(Open {
            pipe: slot, side: CLIENT, turn, read, write, object,
            holders: alloc::vec![who], watched: false,
        })
        .ok_or(NOT_ENOUGH_MEMORY)?;
    if let Some(p) = all.pipes[slot].as_mut() {
        p.state = State::Joined;
        p.turn = turn;
        p.opens[CLIENT] = 1;
        p.modes[CLIENT] = 0;
        p.who[CLIENT] = who;
        p.known_as[CLIENT] = known_as();
        p.awaited = false;
        p.parting = None;
    }
    all.changed(slot, &mut wakes);
    drop(all);
    wakes.send();
    Ok(handle)
}

/// Whether a server's end has its client: `Ok` never, because being told
/// so is always one of the refusals - there already, gone already, or not
/// yet. A server that had let its last one go is open to another.
///
/// `arrived` is for asking again after having waited, when a client being
/// there is what was waited for.
pub fn connect(handle: usize, watch: bool, arrived: bool) -> Result<(), u32> {
    let mut freed = false;
    let answer = {
        let mut all = ALL.lock();
        if all.open(handle)?.side != SERVER {
            return Err(INVALID_PARAMETER);
        }
        let (_, _, p) = all.on(handle)?;
        if p.state == State::Dropped {
            p.state = State::Listening;
            freed = true;
        }
        match p.state {
            State::Joined if arrived => Ok(()),
            State::Joined if p.opens[CLIENT] > 0 => Err(PIPE_CONNECTED),
            State::Joined => Err(NO_DATA),
            _ if p.modes[SERVER] & NO_WAIT != 0 => Err(PIPE_LISTENING),
            _ => {
                if watch {
                    all.watch(handle);
                }
                Err(IO_PENDING)
            }
        }
    };
    if freed {
        crate::thread::wake(FREE_WAIT);
    }
    answer
}

/// What a server's end waits on for a client.
pub fn waits_for_client(handle: usize) -> Result<Wait, u32> {
    let mut all = ALL.lock();
    all.on(handle).map(|(slot, _, _)| data_wait(slot, CLIENT))
}

/// A client says that a read follows what it is about to write, as one
/// call: the answer is its own even if the server lets it go at once.
pub fn expect(handle: usize) -> Result<(), u32> {
    let mut all = ALL.lock();
    let (_, side, p) = all.on(handle)?;
    p.awaited |= side == CLIENT;
    Ok(())
}

/// The server lets its client go, and what neither had read with it -
/// but for what a waiting read of the client's was owed.
pub fn disconnect(handle: usize) -> Result<(), u32> {
    let mut wakes = Wakes::default();
    let mut all = ALL.lock();
    if all.open(handle)?.side != SERVER {
        return Err(INVALID_PARAMETER);
    }
    let turn = all.number();
    let (slot, _, p) = all.on(handle)?;
    if p.state == State::Dropped {
        return Err(NOT_CONNECTED);
    }
    p.state = State::Dropped;
    p.opens[CLIENT] = 0;
    // A read that was waiting when the server wrote has what was written:
    // the next message, or of bytes all there are.
    if core::mem::take(&mut p.awaited) {
        if let Some(way) = p.ways[SERVER].as_mut().filter(|w| !w.empty()) {
            let n = way.messages.front().copied().unwrap_or(way.bytes.len());
            let mut owed = Vec::new();
            way.take(n, &mut owed);
            p.parting = Some((p.turn, owed));
        }
    }
    for w in p.ways.iter_mut().flatten() {
        w.bytes.clear();
        w.messages.clear();
    }
    // The client's handles were watching the turn that is over.
    all.changed(slot, &mut wakes);
    if let Some(p) = all.pipes[slot].as_mut() {
        p.turn = turn;
    }
    drop(all);
    wakes.send();
    Ok(())
}

/// Whether a name has an instance a client could open now, and otherwise
/// how long its maker says to wait for one.
pub fn free(name: &str) -> Result<Option<u32>, u32> {
    let all = ALL.lock();
    let mut patience = None;
    for p in all.pipes.iter().flatten().filter(|p| p.name == name && p.opens[SERVER] > 0) {
        if p.state == State::Listening {
            return Ok(None);
        }
        patience = Some(p.patience);
    }
    patience.map(Some).ok_or(FILE_NOT_FOUND)
}

/// Waits for one to be, at most `ms` - `None` for as long as its maker
/// said, `u32::MAX` for ever.
pub fn wait_free(name: &str, ms: Option<u32>) -> Result<(), u32> {
    let mut until = None;
    loop {
        crate::thread::arm(FREE_WAIT);
        let patience = match free(name) {
            Ok(Some(p)) => p,
            other => {
                crate::thread::disarm();
                return other.map(|_| ());
            }
        };
        let ms = ms.unwrap_or(if patience == 0 { 50 } else { patience });
        let end = *until.get_or_insert_with(|| {
            if ms == u32::MAX { u64::MAX } else { crate::time::cycles() + crate::time::ms(ms as u64) }
        });
        let now = crate::time::cycles();
        if now >= end || crate::thread::leaving() {
            crate::thread::disarm();
            return Err(SEM_TIMEOUT);
        }
        crate::thread::sleep_at_most((crate::time::us_between(now, end) / 1000 + 1).min(100));
    }
}

// ---- reading and writing -------------------------------------------------------

/// What a read took: the bytes, and whether they are only part of a
/// message.
pub struct Taken {
    pub bytes: Vec<u8>,
    pub more: bool,
}

/// Takes up to `most` bytes, or the next message or as much of it as that.
/// `IO_PENDING` when there is nothing yet, with the pipe and way to wait
/// on; a read of no bytes waits for there to be some and takes none.
pub fn read(handle: usize, most: usize, watch: bool) -> Result<Taken, (u32, Option<Wait>)> {
    let mut wakes = Wakes::default();
    let mut all = ALL.lock();
    let (reads, at, joined) = {
        let o = all.open(handle).map_err(|e| (e, None))?;
        (o.read, o.pipe, o.turn)
    };
    if !reads {
        return Err((ACCESS_DENIED, None));
    }
    // Let go by its server: what a waiting read was owed is still its.
    if let Some(Some(p)) = all.pipes.get_mut(at) {
        if let Some((_, owed)) = p.parting.as_mut().filter(|(turn, _)| *turn == joined && p.turn != joined) {
            let n = owed.len().min(most);
            let bytes: Vec<u8> = owed.drain(..n).collect();
            let more = !owed.is_empty();
            if !more && most > 0 {
                p.parting = None;
            }
            return Ok(Taken { bytes, more });
        }
    }
    let (slot, side, p) = all.on(handle).map_err(|e| (e, None))?;
    let writer = 1 - side;
    let by_message = p.modes[side] & READS_MESSAGES != 0;
    let no_wait = p.modes[side] & NO_WAIT != 0;
    let (state, writers) = (p.state, p.opens[writer]);
    let Some(way) = p.ways[writer].as_mut() else { return Err((ACCESS_DENIED, None)) };
    if way.empty() {
        let refusal = match state {
            State::Listening => PIPE_LISTENING,
            State::Dropped => NOT_CONNECTED,
            // Nobody left to write: the end of the stream, which a reader
            // that takes it for "nothing yet" waits past for ever.
            State::Joined if writers == 0 => BROKEN_PIPE,
            State::Joined if no_wait => NO_DATA,
            State::Joined => {
                p.awaited |= side == CLIENT;
                if watch {
                    all.watch(handle);
                }
                return Err((IO_PENDING, Some(data_wait(slot, writer))));
            }
        };
        return Err((refusal, None));
    }
    let mut bytes = Vec::new();
    let mut more = false;
    if by_message {
        let whole = way.messages.front().copied().unwrap_or(way.bytes.len());
        let n = whole.min(most);
        way.take(n, &mut bytes);
        more = n < whole;
        match way.messages.front_mut() {
            Some(m) if more => *m -= n,
            _ => {
                way.messages.pop_front();
            }
        }
    } else {
        let n = way.bytes.len().min(most);
        way.take(n, &mut bytes);
        // The messages those bytes were, if they were.
        let mut left = n;
        while let Some(m) = way.messages.front_mut() {
            if *m > left {
                *m -= left;
                break;
            }
            // One of nothing is still a read's worth, unless more came
            // with it.
            left -= *m;
            way.messages.pop_front();
            if left == 0 {
                break;
            }
        }
    }
    if side == CLIENT && most > 0 {
        if let Some(p) = all.pipes[slot].as_mut() {
            p.awaited = false;
        }
    }
    if most > 0 {
        all.changed(slot, &mut wakes);
    }
    drop(all);
    wakes.send();
    Ok(Taken { bytes, more })
}

/// Puts in what there is room for - all of a message or none - and says
/// how much that was. `Ok((n, true))` when that is all it will be: a pipe
/// told not to wait takes the whole of a write or nothing.
pub fn write(handle: usize, from: &[u8], watch: bool) -> Result<(usize, bool, Option<Wait>), u32> {
    let mut wakes = Wakes::default();
    let mut all = ALL.lock();
    if !all.open(handle)?.write {
        return Err(ACCESS_DENIED);
    }
    let (slot, side, p) = all.on(handle)?;
    match p.state {
        State::Listening => return Err(PIPE_LISTENING),
        State::Dropped => return Err(NOT_CONNECTED),
        // Nobody to read it, now or later.
        State::Joined if p.opens[1 - side] == 0 => return Err(NO_DATA),
        State::Joined => {}
    }
    let (message, no_wait) = (p.message, p.modes[side] & NO_WAIT != 0);
    let Some(way) = p.ways[side].as_mut() else { return Err(ACCESS_DENIED) };
    let room = way.room.saturating_sub(way.bytes.len());
    // A message larger than the pipe goes in when there is nothing before
    // it, or it never would.
    let fits = from.len() <= room || (message && way.empty() && !no_wait);
    let n = if fits {
        from.len()
    } else if message || no_wait {
        0
    } else {
        room
    };
    if n > 0 || (fits && message) {
        way.bytes.extend(&from[..n]);
        if message {
            way.messages.push_back(n);
        }
        all.changed(slot, &mut wakes);
    }
    let done = fits || no_wait;
    if !done && watch {
        all.watch(handle);
    }
    drop(all);
    wakes.send();
    Ok((n, done, (!done).then(|| room_wait(slot, side))))
}

/// Whether everything written through a handle has been read; the wait
/// for it if not.
pub fn drained(handle: usize) -> Result<Option<Wait>, u32> {
    let mut all = ALL.lock();
    if !all.open(handle)?.write {
        return Err(ACCESS_DENIED);
    }
    let (slot, side, p) = all.on(handle)?;
    if p.ways[side].as_ref().is_none_or(|w| w.empty()) {
        return Ok(None);
    }
    // What is left nobody will read.
    if p.opens[1 - side] == 0 { Err(BROKEN_PIPE) } else { Ok(Some(room_wait(slot, side))) }
}

/// What is there to read without taking it: up to `most` bytes, how many
/// there are in all, and how much of the first message is past those.
pub fn peek(handle: usize, most: usize) -> Result<(Vec<u8>, usize, usize), u32> {
    let mut all = ALL.lock();
    if !all.open(handle)?.read {
        return Err(ACCESS_DENIED);
    }
    let (_, side, p) = all.on(handle)?;
    let writer = 1 - side;
    let (state, writers, by_message) = (p.state, p.opens[writer], p.modes[side] & READS_MESSAGES != 0);
    let Some(way) = p.ways[writer].as_ref() else { return Err(ACCESS_DENIED) };
    if way.empty() {
        match state {
            State::Joined if writers > 0 => {}
            State::Joined => return Err(BROKEN_PIPE),
            _ => return Err(BAD_PIPE),
        }
    }
    let first = way.messages.front().copied();
    let n = match first {
        Some(m) if by_message => m.min(most),
        _ => way.bytes.len().min(most),
    };
    let bytes = way.bytes.iter().take(n).copied().collect();
    Ok((bytes, way.bytes.len(), first.map_or(0, |m| m.saturating_sub(n))))
}

// ---- asking about one ----------------------------------------------------------

/// A handle's end and its pipe, for the calls that describe one.
#[repr(C)]
#[derive(Default)]
pub struct About {
    pub server: u32,
    pub message: u32,
    pub out_room: u32,
    pub in_room: u32,
    pub most: u32,
    pub mode: u32,
    pub instances: u32,
    pub client_process: u32,
    pub server_process: u32,
    pub patience: u32,
}

pub fn about(handle: usize) -> Result<About, u32> {
    let mut all = ALL.lock();
    let (slot, side, p) = all.on(handle)?;
    let room = |w: &Option<Way>| w.as_ref().map_or(0, |w| w.room as u32);
    let mut a = About {
        server: (side == SERVER) as u32,
        message: p.message as u32,
        out_room: room(&p.ways[SERVER]),
        in_room: room(&p.ways[CLIENT]),
        most: p.most,
        mode: p.modes[side] as u32,
        instances: 1,
        client_process: p.known_as[CLIENT],
        server_process: p.known_as[SERVER],
        patience: p.patience,
    };
    let name = p.name.clone();
    if !name.is_empty() {
        a.instances += all
            .pipes
            .iter()
            .enumerate()
            .filter(|(i, q)| *i != slot && q.as_ref().is_some_and(|q| q.name == name && q.opens[SERVER] > 0))
            .count() as u32;
    }
    Ok(a)
}

pub fn set_mode(handle: usize, mode: u8) -> Result<(), u32> {
    let mut all = ALL.lock();
    let (_, side, p) = all.on(handle)?;
    if mode & !(READS_MESSAGES | NO_WAIT) != 0 || (mode & READS_MESSAGES != 0 && !p.message) {
        return Err(INVALID_PARAMETER);
    }
    p.modes[side] = mode;
    Ok(())
}

/// Whether a write through a handle has to be put in whole or not at all.
pub fn whole(handle: usize) -> Result<bool, u32> {
    let mut all = ALL.lock();
    let (_, side, p) = all.on(handle)?;
    Ok(p.message || p.modes[side] & NO_WAIT != 0)
}

/// Whether a process holds such a handle, and what it allows.
pub fn is_open(handle: usize, who: u64) -> Option<u32> {
    ALL.lock().open_in(handle, who).ok().map(|o| {
        (if o.read { MAY_READ } else { 0 }) | (if o.write { MAY_WRITE } else { 0 })
    })
}

/// Which end a handle is on: the same for a duplicate of it, and for no
/// other.
pub fn which(handle: usize, who: u64) -> Option<u64> {
    ALL.lock().open_in(handle, who).ok().map(|o| o.object)
}

// ---- handles -------------------------------------------------------------------

/// What a handle allows.
pub const MAY_READ: u32 = 1;
pub const MAY_WRITE: u32 = 2;

/// A second handle on the end one of `from`'s names, for `to`. It allows
/// `access`, which may be less than the first does and not more; the same
/// for None.
pub fn duplicate(handle: usize, from: u64, to: u64, access: Option<u32>) -> Result<usize, u32> {
    let mut all = ALL.lock();
    let o = all.open_in(handle, from)?;
    let access = access.unwrap_or(u32::MAX);
    if access != u32::MAX && ((access & MAY_READ != 0 && !o.read) || (access & MAY_WRITE != 0 && !o.write)) {
        return Err(ACCESS_DENIED);
    }
    let copy = Open {
        pipe: o.pipe, side: o.side, turn: o.turn, object: o.object,
        read: o.read && access & MAY_READ != 0, write: o.write && access & MAY_WRITE != 0,
        holders: alloc::vec![to], watched: false,
    };
    let (slot, side, turn) = (copy.pipe, copy.side, copy.turn);
    let made = all.add_open(copy).ok_or(NOT_ENOUGH_MEMORY)?;
    if let Some(Some(p)) = all.pipes.get_mut(slot) {
        if side == SERVER || p.turn == turn {
            p.opens[side] += 1;
        }
    }
    Ok(made)
}

/// The name of a handle's pipe as its maker wrote it, the same at both
/// ends; empty for a pipe without one.
pub fn spelled(handle: usize) -> Result<String, u32> {
    let mut all = ALL.lock();
    let (_, _, p) = all.on(handle)?;
    Ok(p.spelled.clone())
}

/// Another handle this process holds that is a duplicate of one.
pub fn sibling(handle: usize) -> Option<usize> {
    let who = me();
    let all = ALL.lock();
    let object = all.open(handle).ok()?.object;
    all.opens.iter().enumerate().position(|(i, o)| {
        i != handle && o.as_ref().is_some_and(|o| o.object == object && o.holders.contains(&who))
    })
}

/// A child holds a handle its parent does. The number is the same in
/// both: it is the whole system's.
pub fn inherit(handle: usize, parent: u64, child: u64) -> bool {
    match ALL.lock().opens.get_mut(handle) {
        Some(Some(o)) if o.holders.contains(&parent) => {
            if !o.holders.contains(&child) {
                o.holders.push(child);
            }
            true
        }
        _ => false,
    }
}

/// Closes this process's hold on a handle. False if it has none.
pub fn close_handle(handle: usize) -> bool {
    close_in(handle, me())
}

pub fn close_in(handle: usize, who: u64) -> bool {
    let mut wakes = Wakes::default();
    let done = ALL.lock().let_go(handle, who, &mut wakes);
    wakes.send();
    done
}

/// Everything a process that has ended still held.
pub fn close_all(who: u64) {
    let mut wakes = Wakes::default();
    {
        let mut all = ALL.lock();
        for handle in 0..all.opens.len() {
            while matches!(&all.opens[handle], Some(o) if o.holders.contains(&who)) {
                all.let_go(handle, who, &mut wakes);
            }
        }
        all.news.retain(|n| n.0 != who);
    }
    wakes.send();
}

// ---- being told ----------------------------------------------------------------

/// How many times something this process was watching has changed, once
/// that is not `seen` or `ms` have passed.
pub fn news(seen: u64, ms: u64) -> u64 {
    let who = me();
    let end = crate::time::cycles().saturating_add(crate::time::ms(ms));
    loop {
        crate::thread::arm(Wait::PipeNews(who));
        let now = ALL.lock().news.iter().find(|n| n.0 == who).map_or(0, |n| n.1);
        let clock = crate::time::cycles();
        if now != seen || clock >= end || crate::thread::leaving() {
            crate::thread::disarm();
            return now;
        }
        crate::thread::sleep_at_most((crate::time::us_between(clock, end) / 1000 + 1).min(1000));
    }
}

/// How many pipes exist, for the prompt and for a check.
pub fn count() -> usize {
    ALL.lock().pipes.iter().filter(|p| p.is_some()).count()
}

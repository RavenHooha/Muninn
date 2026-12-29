//! Sockets, shaped like neither API that will ask for one.
//!
//! Two personalities sit on this: Winsock for Windows programs and the
//! Linux socket calls for ELF ones. Putting the stack in the kernel is
//! only worth anything if neither of them shows through - so a socket
//! here has no notion of `WSAStartup`, no `SOCKET` type, no `errno`.
//! Those belong to the front ends, which are thin on purpose.
//!
//! Blocking, because that is what both APIs do by default: a `recv` on a
//! fresh socket waits for data rather than returning nothing. It yields
//! while it waits, and it is also the only thing moving the stack -
//! there is no interrupt, so a program that never calls into here is a
//! program whose acknowledgements go out late. TCP survives that by
//! resending; a thread of the kernel's own that pumped on a timer would
//! be the better answer and is not written.

/// A handle with this in it is a socket, not a file or a pipe.
pub const SOCKET_MARK: u64 = 0x6000_0000;

#[derive(Clone, Copy)]
pub struct Socket {
    pub used: bool,
    /// Which process it belongs to, so one cannot use another's.
    pub owner: u64,
    pub stream: bool,
    /// The TCP connection, for a stream.
    pub link: usize,
    /// The port, for a datagram socket.
    pub port: u16,
    pub peer: [u8; 4],
    pub peer_port: u16,
    pub connected: bool,
    /// Which of its handle numbers are open, one bit each: bit 0 is the
    /// number it was made with, and `DuplicateHandle` adds others. The
    /// socket closes with the last of them, not the first - a duplicate
    /// closed independently of its original is what makes it one.
    pub handles: [u64; 4],
}

impl Socket {
    const fn empty() -> Socket {
        Socket {
            used: false,
            owner: 0,
            stream: false,
            link: usize::MAX,
            port: 0,
            peer: [0; 4],
            peer_port: 0,
            connected: false,
            handles: [0; 4],
        }
    }
}

const SOCKETS: usize = 16;
static TABLE: crate::lock::Mutex<[Socket; SOCKETS]> =
    crate::lock::Mutex::new([Socket::empty(); SOCKETS]);

fn whose() -> u64 {
    crate::process::current().map_or(0, |p| p.id)
}

/// Whether a handle names a socket, and which.
///
/// A handle is the mark, which of the socket's handle numbers it is in
/// bits 8-15, and the slot in the low byte - so every handle on one
/// socket shares its low byte, which is what ws2_32 keeps its own state
/// for a socket by.
pub fn slot(handle: u64) -> Option<usize> {
    if handle & 0xFFFF_0000 != SOCKET_MARK {
        return None;
    }
    let which = (handle & 0xFF) as usize;
    let number = ((handle >> 8) & 0xFF) as usize;
    let table = TABLE.lock();
    let s = table.get(which)?;
    if s.used && s.owner == whose() && s.handles[number / 64] & 1 << (number % 64) != 0 {
        Some(which)
    } else {
        None
    }
}

pub fn handle_of(which: usize) -> u64 {
    SOCKET_MARK | which as u64
}

/// Another handle on the socket a handle names, closed independently of
/// it. None for a handle that names none of the caller's sockets, or a
/// socket with all 256 of its numbers open.
pub fn duplicate(handle: u64) -> Option<u64> {
    let which = slot(handle)?;
    let mut table = TABLE.lock();
    let s = table.get_mut(which)?;
    let number = (0..256).find(|n| s.handles[n / 64] & 1 << (n % 64) == 0)?;
    s.handles[number / 64] |= 1 << (number % 64);
    Some(SOCKET_MARK | (number as u64) << 8 | which as u64)
}

/// Closes one handle on a socket, and the socket with the last of them.
/// None for a handle that names none of the caller's sockets; otherwise
/// whether the socket itself closed.
pub fn close_handle(handle: u64) -> Option<bool> {
    let which = slot(handle)?;
    let number = ((handle >> 8) & 0xFF) as usize;
    let last = {
        let mut table = TABLE.lock();
        let s = table.get_mut(which)?;
        s.handles[number / 64] &= !(1 << (number % 64));
        s.handles == [0; 4]
    };
    if last {
        close(which);
    }
    Some(last)
}

/// A new socket, of one kind or the other.
pub fn open(stream: bool) -> Option<usize> {
    let mut table = TABLE.lock();
    let which = table.iter().position(|s| !s.used)?;
    table[which] = Socket {
        used: true,
        owner: whose(),
        stream,
        handles: [1, 0, 0, 0],
        ..Socket::empty()
    };
    Some(which)
}

/// Gives a datagram socket a port of its own, so replies can be kept.
fn ensure_port(which: usize) -> bool {
    let mut table = TABLE.lock();
    let Some(s) = table.get_mut(which) else { return false };
    if s.port != 0 {
        return true;
    }
    // Ephemeral, from a range nothing listens on.
    for _ in 0..64 {
        let port = 49_152 + (crate::time::cycles() as u16 % 16_000);
        if port != 0 && crate::net::bind_udp(port) {
            s.port = port;
            return true;
        }
    }
    false
}

/// Binds a datagram socket to a port it chose.
pub fn bind(which: usize, port: u16) -> bool {
    let mut table = TABLE.lock();
    let Some(s) = table.get_mut(which) else { return false };
    if s.stream {
        // A listening stream socket is a different thing and is set up
        // by `listen`.
        s.port = port;
        return true;
    }
    if !crate::net::bind_udp(port) {
        return false;
    }
    s.port = port;
    true
}

/// Connects. For a stream that is a handshake; for a datagram it only
/// records where `send` should go, which is what connect means there.
pub fn connect(which: usize, to: [u8; 4], port: u16, ms: u64) -> bool {
    let stream = {
        let table = TABLE.lock();
        match table.get(which) {
            Some(s) if s.used => s.stream,
            _ => return false,
        }
    };
    if !stream {
        if !ensure_port(which) {
            return false;
        }
        let mut table = TABLE.lock();
        let Some(s) = table.get_mut(which) else { return false };
        s.peer = to;
        s.peer_port = port;
        s.connected = true;
        return true;
    }

    let Some(link) = crate::net::tcp_connect(to, port, ms) else {
        return false;
    };
    let mut table = TABLE.lock();
    let Some(s) = table.get_mut(which) else {
        crate::net::tcp_close(link);
        return false;
    };
    s.link = link;
    s.peer = to;
    s.peer_port = port;
    s.connected = true;
    true
}

/// Listens for connections on a stream socket.
pub fn listen(which: usize) -> bool {
    let mut table = TABLE.lock();
    let Some(s) = table.get_mut(which) else { return false };
    if !s.stream || s.port == 0 {
        return false;
    }
    match crate::net::tcp_listen(s.port) {
        Some(link) => {
            s.link = link;
            true
        }
        None => false,
    }
}

/// Waits for somebody to arrive on a listening socket and hands back a
/// socket for them.
pub fn accept(which: usize, ms: u64) -> Option<usize> {
    let link = {
        let table = TABLE.lock();
        let s = table.get(which)?;
        if !s.stream || s.link == usize::MAX {
            return None;
        }
        s.link
    };
    let began = crate::time::cycles();
    while crate::time::ms_since(began) < ms {
        crate::net::pump();
        if crate::net::tcp_state(link) == crate::net::State::Established {
            let fresh = open(true)?;
            let (peer, peer_port) = crate::net::tcp_peer(link);
            let mut table = TABLE.lock();
            let s = table.get_mut(fresh)?;
            s.link = link;
            s.peer = peer;
            s.peer_port = peer_port;
            s.connected = true;
            // The listening socket needs a new ear, since this one has
            // become a conversation.
            drop(table);
            let port = TABLE.lock().get(which).map_or(0, |s| s.port);
            if let Some(next) = crate::net::tcp_listen(port) {
                if let Some(l) = TABLE.lock().get_mut(which) {
                    l.link = next;
                }
            }
            return Some(fresh);
        }
        crate::thread::yield_now();
    }
    None
}

/// Sends. Returns how many bytes went, or none if the socket cannot.
pub fn send(which: usize, data: &[u8]) -> Option<usize> {
    let (stream, link, peer, peer_port, port) = {
        let table = TABLE.lock();
        let s = table.get(which)?;
        if !s.used || !s.connected {
            return None;
        }
        (s.stream, s.link, s.peer, s.peer_port, s.port)
    };
    if !stream {
        return if crate::net::send_udp(peer, peer_port, port, data) {
            Some(data.len())
        } else {
            None
        };
    }
    if link == usize::MAX {
        return None;
    }
    // Keeps offering the rest until the window opens, because a `send`
    // that reports fewer bytes than it was given is correct and almost
    // every program gets it wrong.
    let mut sent = 0;
    let began = crate::time::cycles();
    while sent < data.len() {
        let took = crate::net::tcp_send(link, &data[sent..]);
        sent += took;
        if sent >= data.len() {
            break;
        }
        if crate::time::ms_since(began) > 10_000 {
            break;
        }
        crate::net::pump();
        crate::thread::yield_now();
        if matches!(
            crate::net::tcp_state(link),
            crate::net::State::Closed | crate::net::State::TimeWait
        ) {
            break;
        }
    }
    Some(sent)
}

/// Receives, waiting until something arrives. Zero means the other end
/// finished, which is not the same as nothing yet - that is why this
/// waits rather than returning zero for both.
pub fn recv(which: usize, into: &mut [u8], ms: u64) -> Option<usize> {
    let (stream, link, port) = {
        let table = TABLE.lock();
        let s = table.get(which)?;
        if !s.used {
            return None;
        }
        (s.stream, s.link, s.port)
    };
    let began = crate::time::cycles();
    loop {
        if stream {
            if link == usize::MAX {
                return None;
            }
            let n = crate::net::tcp_recv(link, into);
            if n > 0 {
                return Some(n);
            }
            if crate::net::tcp_finished(link) {
                return Some(0);
            }
        } else {
            crate::net::pump();
            if let Some((from, from_port, n)) = crate::net::take_udp(port, into) {
                let mut table = TABLE.lock();
                if let Some(s) = table.get_mut(which) {
                    if !s.connected {
                        s.peer = from;
                        s.peer_port = from_port;
                    }
                }
                return Some(n);
            }
        }
        if crate::time::ms_since(began) > ms {
            return None;
        }
        crate::thread::yield_now();
    }
}

/// Why a datagram call could not be done.
pub enum Refused {
    /// Not a datagram socket, or the network would not take it.
    No,
    /// Nothing has arrived.
    Empty,
    /// A receive on a socket with no port of its own, or a send with no
    /// destination on a socket that was never pointed at one.
    Unnamed,
}

/// Sends one datagram to an address, or with none to where `connect`
/// pointed the socket. Where the socket is pointed does not change: the
/// next `send` still goes there, and two threads sending to two places
/// through one socket do not send to each other's.
pub fn send_to(which: usize, to: Option<([u8; 4], u16)>, data: &[u8]) -> Result<usize, Refused> {
    let to = {
        let table = TABLE.lock();
        let s = table.get(which).filter(|s| s.used && !s.stream).ok_or(Refused::No)?;
        match to {
            Some(to) => to,
            None if s.connected => (s.peer, s.peer_port),
            None => return Err(Refused::Unnamed),
        }
    };
    // The first send gives a socket its port, so the answer has
    // somewhere to come to.
    if !ensure_port(which) {
        return Err(Refused::No);
    }
    let port = TABLE.lock().get(which).map_or(0, |s| s.port);
    if crate::net::send_udp(to.0, to.1, port, data) { Ok(data.len()) } else { Err(Refused::No) }
}

/// Receives one datagram and says who sent it: the two are taken
/// together, so the address is this datagram's and not a later one's.
/// The length is the datagram's own, which is more than was copied when
/// it did not fit. `leave` looks without taking.
pub fn recv_from(which: usize, into: &mut [u8], leave: bool, ms: u64) -> Result<(usize, [u8; 4], u16), Refused> {
    let began = crate::time::cycles();
    loop {
        // Looked up each time round: the socket may be closed by another
        // thread while this one waits.
        let port = {
            let table = TABLE.lock();
            table.get(which).filter(|s| s.used && !s.stream).ok_or(Refused::No)?.port
        };
        if port == 0 {
            return Err(Refused::Unnamed);
        }
        crate::net::pump();
        if let Some((from, from_port, whole)) = crate::net::next_udp(port, into, leave) {
            return Ok((whole, from, from_port));
        }
        if crate::time::ms_since(began) >= ms {
            return Err(Refused::Empty);
        }
        crate::net::wait_a_moment();
    }
}

/// What a socket has for its owner right now: bytes waiting, whether it
/// is connected, whether the other end has finished. None for a handle
/// that is not a live socket of this process.
///
/// For a datagram socket the bytes waiting are the length of the
/// datagram its port is holding, which is what `FIONREAD` means there;
/// it is never connected or finished in this sense, because a datagram
/// socket has no connection to have.
pub fn ready(which: usize) -> Option<(usize, bool, bool)> {
    let (stream, link, owner, port) = {
        let table = TABLE.lock();
        let s = table.get(which)?;
        if !s.used {
            return None;
        }
        (s.stream, s.link, s.owner, s.port)
    };
    if owner != whose() {
        return None;
    }
    if !stream {
        let waiting = if port == 0 { None } else { crate::net::udp_waiting(port) };
        return Some((waiting.unwrap_or(0), false, false));
    }
    if link == usize::MAX {
        return Some((0, false, false));
    }
    Some(crate::net::tcp_ready(link))
}

/// The bytes a stream socket has waiting, copied and left there.
pub fn peek(which: usize, into: &mut [u8]) -> Option<usize> {
    let (stream, link) = {
        let table = TABLE.lock();
        let s = table.get(which)?;
        if !s.used || s.owner != whose() {
            return None;
        }
        (s.stream, s.link)
    };
    if !stream || link == usize::MAX {
        return Some(0);
    }
    Some(crate::net::tcp_peek(link, into))
}

/// Who the other end is, for a program that asks.
pub fn peer(which: usize) -> Option<([u8; 4], u16)> {
    let table = TABLE.lock();
    let s = table.get(which)?;
    Some((s.peer, s.peer_port))
}

pub fn close(which: usize) {
    let taken = {
        let mut table = TABLE.lock();
        match table.get_mut(which) {
            Some(s) if s.used => {
                let was = *s;
                *s = Socket::empty();
                Some(was)
            }
            _ => None,
        }
    };
    let Some(s) = taken else { return };
    if s.stream && s.link != usize::MAX {
        crate::net::tcp_close(s.link);
        crate::net::tcp_release(s.link);
    }
    if !s.stream && s.port != 0 {
        crate::net::unbind_udp(s.port);
    }
}

/// Closes every socket a process held, when it goes.
pub fn close_all(owner: u64) {
    let mine: alloc::vec::Vec<usize> = {
        let table = TABLE.lock();
        table
            .iter()
            .enumerate()
            .filter(|(_, s)| s.used && s.owner == owner)
            .map(|(i, _)| i)
            .collect()
    };
    for which in mine {
        close(which);
    }
}

//! The kernel's sockets: the calls, why they fail, and how one stands.
//!
//! What the numbers mean is written down on the other side, at the
//! system calls (kernel/src/syscall.rs) and in kernel/src/socket.rs.

pub const SYS_SOCKET: u64 = 39;
pub const SYS_CONNECT: u64 = 40;
pub const SYS_SEND: u64 = 41;
pub const SYS_RECV: u64 = 42;
pub const SYS_SHUT: u64 = 43;
pub const SYS_RESOLVE: u64 = 44;
pub const SYS_BIND: u64 = 45;
pub const SYS_LISTEN: u64 = 46;
pub const SYS_ACCEPT: u64 = 47;
pub const SYS_NETINFO: u64 = 48;
pub const SYS_SENDTO: u64 = 98;
pub const SYS_RECVFROM: u64 = 99;
pub const SYS_SOCKSTATE: u64 = 100;
pub const SYS_SOCKWAIT: u64 = 101;
pub const SYS_SOCKNEWS: u64 = 102;
pub const SYS_SOCKSET: u64 = 103;
pub const SYS_SOCKEND: u64 = 104;
pub const SYS_ACCEPTINTO: u64 = 105;

pub const SYS_HANDLE: u64 = 112;

pub const REFUSED: u64 = u64::MAX;

/// `how` of the calls that can wait.
pub const NOWAIT: u64 = 1;
pub const LEAVE: u64 = 2;
/// Of a send: no news when there is room again.
pub const QUIETLY: u64 = 2;

pub const WSAEINTR: u32 = 10004;
pub const WSAEACCES: u32 = 10013;
pub const WSAEFAULT: u32 = 10014;
pub const WSAEINVAL: u32 = 10022;
pub const WSAEMFILE: u32 = 10024;
pub const WSAEWOULDBLOCK: u32 = 10035;
pub const WSAENOTSOCK: u32 = 10038;
pub const WSAEMSGSIZE: u32 = 10040;
pub const WSAENOPROTOOPT: u32 = 10042;
pub const WSAEOPNOTSUPP: u32 = 10045;
pub const WSAEAFNOSUPPORT: u32 = 10047;
pub const WSAEADDRINUSE: u32 = 10048;
pub const WSAEADDRNOTAVAIL: u32 = 10049;
pub const WSAENETDOWN: u32 = 10050;
pub const WSAENETUNREACH: u32 = 10051;
pub const WSAECONNABORTED: u32 = 10053;
pub const WSAECONNRESET: u32 = 10054;
pub const WSAENOBUFS: u32 = 10055;
pub const WSAEISCONN: u32 = 10056;
pub const WSAENOTCONN: u32 = 10057;
pub const WSAESHUTDOWN: u32 = 10058;
pub const WSAETIMEDOUT: u32 = 10060;
pub const WSAECONNREFUSED: u32 = 10061;

/// The kernel's faults, by number, in Winsock's.
const FAULTS: [u32; 20] = [
    0, WSAENOTSOCK, WSAEWOULDBLOCK, WSAEINVAL, WSAENOTCONN, WSAECONNREFUSED, WSAETIMEDOUT, WSAECONNRESET,
    WSAECONNABORTED, WSAEADDRINUSE, WSAEACCES, WSAEADDRNOTAVAIL, WSAENETUNREACH, WSAEMSGSIZE, WSAESHUTDOWN,
    WSAEISCONN, WSAEOPNOTSUPP, WSAEMFILE, WSAEINTR, WSAENOBUFS,
];

pub fn fault(number: u32) -> u32 {
    FAULTS.get(number as usize).copied().unwrap_or(WSAENETDOWN)
}

/// A call's answer: what it says, or the Winsock error that is.
/// Refused altogether is memory that was not the program's.
pub fn answer(r: u64) -> Result<u64, u32> {
    match r {
        REFUSED => Err(WSAEFAULT),
        r if r >= u64::MAX - 1100 => Err(fault((u64::MAX - 1000).wrapping_sub(r) as u32)),
        r => Ok(r),
    }
}

/// A system call, with its arguments in the order the kernel reads them.
pub unsafe fn raw(n: u64, a: [u64; 6]) -> u64 {
    let out: u64;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") n => out,
            in("rdi") a[0],
            in("rsi") a[1],
            in("rdx") a[2],
            in("r10") a[3],
            in("r8") a[4],
            in("r9") a[5],
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    out
}

pub unsafe fn call(n: u64, a: u64, b: u64, c: u64) -> u64 {
    unsafe { raw(n, [a, b, c, 0, 0, 0]) }
}

pub fn try_call(n: u64, a: [u64; 6]) -> Result<u64, u32> {
    answer(unsafe { raw(n, a) })
}

/// A socket by its own number, wherever a handle is asked for.
pub fn by_number(id: u32) -> usize {
    1 << 32 | id as usize
}

/// How a socket stands.
#[derive(Clone, Copy)]
pub struct State(pub [u32; 16]);

pub const BOUND: u32 = 1;
pub const LISTENING: u32 = 2;
pub const CONNECTING: u32 = 4;
pub const CONNECTED: u32 = 8;
pub const FINISHED: u32 = 0x10;
pub const LOST: u32 = 0x20;
pub const NONBLOCKING: u32 = 0x100;
pub const UNSENT: u32 = 0x200;
pub const PEER: u32 = 0x400;
pub const READABLE: u32 = 0x800;
pub const WRITABLE: u32 = 0x1000;

impl State {
    pub fn is(&self, flags: u32) -> bool {
        self.0[2] & flags != 0
    }

    pub fn id(&self) -> u32 {
        self.0[0]
    }

    pub fn stream(&self) -> bool {
        self.0[1] == 1
    }

    /// Why the last attempt to connect failed, or 0.
    pub fn failed(&self) -> u32 {
        if self.0[5] == 0 { 0 } else { fault(self.0[5]) }
    }

    pub fn local(&self) -> ([u8; 4], u16) {
        (self.0[8].to_be_bytes(), self.0[9] as u16)
    }

    pub fn peer(&self) -> ([u8; 4], u16) {
        (self.0[10].to_be_bytes(), self.0[11] as u16)
    }
}

pub fn state(s: usize) -> Result<State, u32> {
    let mut w = [0u32; 16];
    try_call(SYS_SOCKSTATE, [s as u64, w.as_mut_ptr() as u64, 0, 0, 0, 0])?;
    Ok(State(w))
}

/// Whether a handle is a socket of this process.
pub fn is_socket(s: usize) -> bool {
    state(s).is_ok()
}

pub const SET_NONBLOCKING: u64 = 1;
pub const SET_KEEP: u64 = 5;
pub const SET_KEEP_AFTER: u64 = 6;
pub const SET_KEEP_EVERY: u64 = 7;
pub const SET_NOBODY_TOLD: u64 = 11;
pub const SET_WATCHED: u64 = 12;

pub fn set(s: usize, what: u64, value: u64) -> Result<(), u32> {
    try_call(SYS_SOCKSET, [s as u64, what, value, 0, 0, 0]).map(|_| ())
}

/// What has happened to a socket.
pub struct News {
    pub bits: u32,
    pub connect: u32,
    pub close: u32,
    pub id: u32,
}

pub const LOOK: u64 = 0;
pub const TAKE: u64 = 1;
pub const TAKE_UNTOLD: u64 = 2;
pub const LOOK_UNTOLD: u64 = 3;

pub fn news(s: usize, mask: u32, how: u64) -> Result<News, u32> {
    let mut w = [0u32; 4];
    try_call(SYS_SOCKNEWS, [s as u64, mask as u64, how, w.as_mut_ptr() as u64, 0, 0])?;
    let error = |n: u32| if n == 0 { 0 } else { fault(n) };
    Ok(News { bits: w[0], connect: error(w[1]), close: error(w[2]), id: w[3] })
}

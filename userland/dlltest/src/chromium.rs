//! What Chromium's chrome.dll imports from winmm, bcryptprimitives,
//! ws2_32 and crypt32 beyond what Unity's player did.
//!
//! The sockets here talk to each other over 127.0.0.1, so this needs no
//! network; NETTEST asks a real server.

use crate::{check, error_is, say, wide_eq, Handle, SetLastError, BOGUS};
use core::ffi::c_void;
use core::ptr::{null, null_mut};

pub unsafe fn run() {
    unsafe {
        midi();
        prng();
        overlapped();
        ports();
        many();
        catalog();
        stores();
        certificates();
        secrets();
    }
}

fn last(code: u32, ok: bool, what: &[u8]) {
    let (e, got) = error_is(code);
    check(ok && e, what, got);
}

// ---- winmm ------------------------------------------------------------

#[link(name = "winmm", kind = "raw-dylib")]
unsafe extern "system" {
    fn midiInGetNumDevs() -> u32;
    fn midiOutGetNumDevs() -> u32;
    fn midiInGetDevCapsW(device: usize, caps: *mut u8, size: u32) -> u32;
    fn midiOutGetDevCapsW(device: usize, caps: *mut u8, size: u32) -> u32;
    fn midiInOpen(midi: *mut Handle, device: u32, callback: usize, instance: usize, flags: u32) -> u32;
    fn midiOutOpen(midi: *mut Handle, device: u32, callback: usize, instance: usize, flags: u32) -> u32;
    fn midiInClose(midi: Handle) -> u32;
    fn midiInStart(midi: Handle) -> u32;
    fn midiInReset(midi: Handle) -> u32;
    fn midiInAddBuffer(midi: Handle, header: *mut c_void, size: u32) -> u32;
    fn midiInPrepareHeader(midi: Handle, header: *mut c_void, size: u32) -> u32;
    fn midiInUnprepareHeader(midi: Handle, header: *mut c_void, size: u32) -> u32;
    fn midiOutClose(midi: Handle) -> u32;
    fn midiOutReset(midi: Handle) -> u32;
    fn midiOutShortMsg(midi: Handle, message: u32) -> u32;
    fn midiOutLongMsg(midi: Handle, header: *mut c_void, size: u32) -> u32;
    fn midiOutPrepareHeader(midi: Handle, header: *mut c_void, size: u32) -> u32;
    fn midiOutUnprepareHeader(midi: Handle, header: *mut c_void, size: u32) -> u32;
    fn waveOutPause(wave: Handle) -> u32;
    fn waveOutRestart(wave: Handle) -> u32;
}

#[inline(never)]
unsafe fn midi() {
    say(b"winmm: MIDI\n");
    unsafe {
        check(midiInGetNumDevs() == 0 && midiOutGetNumDevs() == 0, b"no MIDI devices, in or out", 0);
        let mut caps = [0u8; 128];
        let r = [midiInGetDevCapsW(0, caps.as_mut_ptr(), 76), midiOutGetDevCapsW(0, caps.as_mut_ptr(), 84)];
        check(r == [2, 2], b"device 0's caps: MMSYSERR_BADDEVICEID, both", r[0] as u64);
        let r = midiOutGetDevCapsW(u32::MAX as usize, caps.as_mut_ptr(), 84);
        check(r == 6, b"MIDI_MAPPER's caps: MMSYSERR_NODRIVER", r as u64);
        let mut h: Handle = BOGUS;
        let r = midiInOpen(&mut h, 0, 0, 0, 0);
        check(r == 2 && h.is_null(), b"midiInOpen(0): MMSYSERR_BADDEVICEID, handle NULL", r as u64);
        h = BOGUS;
        let r = midiOutOpen(&mut h, 0, 0, 0, 0);
        check(r == 2 && h.is_null(), b"midiOutOpen(0): MMSYSERR_BADDEVICEID, handle NULL", r as u64);
        let r = midiOutOpen(&mut h, u32::MAX, 0, 0, 0);
        check(r == 68 && h.is_null(), b"midiOutOpen(MIDI_MAPPER): MIDIERR_NODEVICE", r as u64);
        let hdr = null_mut();
        let r = [
            midiInClose(BOGUS), midiInStart(BOGUS), midiInReset(BOGUS), midiInAddBuffer(BOGUS, hdr, 120),
            midiInPrepareHeader(BOGUS, hdr, 120), midiInUnprepareHeader(BOGUS, hdr, 120), midiOutClose(BOGUS),
            midiOutReset(BOGUS), midiOutShortMsg(BOGUS, 0), midiOutLongMsg(BOGUS, hdr, 120),
            midiOutPrepareHeader(BOGUS, hdr, 120), midiOutUnprepareHeader(BOGUS, hdr, 120), waveOutPause(BOGUS),
            waveOutRestart(BOGUS),
        ];
        check(r.iter().all(|&x| x == 5),
              b"every call on a MIDI handle, waveOutPause and waveOutRestart: MMSYSERR_INVALHANDLE (14 calls)", r[0] as u64);
    }
}

// ---- bcryptprimitives -------------------------------------------------

#[link(name = "bcryptprimitives", kind = "raw-dylib")]
unsafe extern "system" {
    fn ProcessPrng(data: *mut u8, length: usize) -> i32;
}

#[inline(never)]
unsafe fn prng() {
    say(b"bcryptprimitives\n");
    unsafe {
        // Where there is no generator the call ends the process, as it
        // must; CPUID says whether there is one.
        let one = core::arch::x86_64::__cpuid_count(1, 0).ecx & 1 << 30;
        let seven = core::arch::x86_64::__cpuid_count(7, 0).ebx & 1 << 18;
        if one | seven == 0 {
            say(b"  this processor has no random generator; ProcessPrng is not called\n");
            return;
        }
        let (mut a, mut b) = ([0u8; 77], [0u8; 77]);
        let r = ProcessPrng(a.as_mut_ptr(), 77) & ProcessPrng(b.as_mut_ptr(), 76);
        let zeros = a.iter().filter(|&&x| x == 0).count();
        check(r == 1 && a[..76] != b[..76] && zeros < 10 && b[76] == 0,
              b"ProcessPrng: TRUE, all of the bytes asked for and no more, different each time", zeros as u64);
        check(ProcessPrng(null_mut(), 0) == 1, b"ProcessPrng of no bytes: TRUE", 0);
    }
}

// ---- ws2_32 -----------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct WsaBuf {
    length: u32,
    buffer: *mut u8,
}

#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u64,
    event: Handle,
}

fn overlapped_with(event: Handle) -> Overlapped {
    Overlapped { internal: 0x5EED, internal_high: 0x5EED, offset: 0, event }
}

type Routine = unsafe extern "system" fn(u32, u32, *mut Overlapped, u32);

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn WSAStartup(version: u16, data: *mut u8) -> i32;
    fn socket(family: i32, kind: i32, protocol: i32) -> usize;
    fn bind(s: usize, name: *const u8, length: i32) -> i32;
    fn ioctlsocket(s: usize, command: i32, argument: *mut u32) -> i32;
    fn closesocket(s: usize) -> i32;
    fn WSASend(s: usize, buffers: *const WsaBuf, count: u32, sent: *mut u32, flags: u32, overlapped: *mut Overlapped, routine: Option<Routine>) -> i32;
    fn WSASendTo(s: usize, buffers: *const WsaBuf, count: u32, sent: *mut u32, flags: u32, to: *const u8, to_length: i32, overlapped: *mut Overlapped, routine: Option<Routine>) -> i32;
    fn WSARecvFrom(s: usize, buffers: *const WsaBuf, count: u32, received: *mut u32, flags: *mut u32, from: *mut u8, from_length: *mut i32, overlapped: *mut Overlapped, routine: Option<Routine>) -> i32;
    fn WSAGetOverlappedResult(s: usize, overlapped: *mut Overlapped, transferred: *mut u32, wait: i32, flags: *mut u32) -> i32;
    fn WSAEnumProtocolsW(wanted: *const i32, into: *mut u8, length: *mut u32) -> i32;
    fn WSCEnumProtocols(wanted: *const i32, into: *mut u8, length: *mut u32, error: *mut i32) -> i32;
    fn WSCGetProviderPath(provider: *const u8, path: *mut u16, length: *mut i32, error: *mut i32) -> i32;
    fn WSADuplicateSocketW(s: usize, process: u32, info: *mut u8) -> i32;
    fn WSAEnumNameSpaceProvidersW(length: *mut u32, into: *mut u8) -> i32;
    fn WSALookupServiceBeginW(wanted: *const u8, flags: u32, handle: *mut usize) -> i32;
    fn WSALookupServiceNextW(handle: usize, flags: u32, length: *mut u32, into: *mut u8) -> i32;
    fn WSALookupServiceEnd(handle: usize) -> i32;
    fn WSASetServiceW(service: *const u8, what: i32, flags: u32) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateEventW(security: *mut c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
    fn SleepEx(ms: u32, alertable: i32) -> u32;
    fn CloseHandle(handle: Handle) -> i32;
    fn CreateIoCompletionPort(file: Handle, port: Handle, key: usize, threads: u32) -> Handle;
    fn GetQueuedCompletionStatus(port: Handle, bytes: *mut u32, key: *mut usize, overlapped: *mut *mut Overlapped, ms: u32) -> i32;
    fn LocalFree(at: *mut c_void) -> *mut c_void;
}

const INVALID_SOCKET: usize = usize::MAX;
const FIONBIO: i32 = 0x8004_667Eu32 as i32;
const WSAEFAULT: u32 = 10014;
const WSAEINVAL: u32 = 10022;
const WSAEMFILE: u32 = 10024;
const WSAEWOULDBLOCK: u32 = 10035;
const WSAEMSGSIZE: u32 = 10040;
const WSAEOPNOTSUPP: u32 = 10045;
const WSAEAFNOSUPPORT: u32 = 10047;
const WSAENOTCONN: u32 = 10057;
const WSA_IO_PENDING: u32 = 997;
const WSA_OPERATION_ABORTED: u32 = 995;
const STATUS_CANCELLED: usize = 0xC000_0120;

fn address(family: u8, ip: [u8; 4], port: u16) -> [u8; 16] {
    let p = port.to_be_bytes();
    [family, 0, p[0], p[1], ip[0], ip[1], ip[2], ip[3], 0, 0, 0, 0, 0, 0, 0, 0]
}

fn buffer(b: &mut [u8]) -> WsaBuf {
    WsaBuf { length: b.len() as u32, buffer: b.as_mut_ptr() }
}

const HERE: u16 = 47_321;
static mut STARTUP: [u8; 512] = [0; 512];

/// A socket bound on 127.0.0.1 and another with no port yet.
unsafe fn pair() -> (usize, usize) {
    unsafe {
        let a = socket(2, 2, 17);
        let b = socket(2, 2, 17);
        let bound = bind(a, address(2, [127, 0, 0, 1], HERE).as_ptr(), 16);
        check(a != INVALID_SOCKET && b != INVALID_SOCKET && bound == 0, b"two datagram sockets, one bound to 127.0.0.1", 0);
        (a, b)
    }
}

unsafe fn send(s: usize, text: &[u8], to: &[u8; 16]) -> bool {
    let b = WsaBuf { length: text.len() as u32, buffer: text.as_ptr() as *mut u8 };
    let mut sent = 0;
    unsafe { WSASendTo(s, &b, 1, &mut sent, 0, to.as_ptr(), 16, null_mut(), None) == 0 && sent as usize == text.len() }
}

static mut ROUTINE_SAID: [usize; 4] = [0; 4];

unsafe extern "system" fn routine(error: u32, bytes: u32, overlapped: *mut Overlapped, flags: u32) {
    unsafe { ROUTINE_SAID = [error as usize + 1, bytes as usize, overlapped as usize, flags as usize] };
}

#[inline(never)]
unsafe fn overlapped() {
    say(b"ws2_32: WSASendTo and WSARecvFrom, on events\n");
    unsafe {
        WSAStartup(0x0202, &raw mut STARTUP as *mut u8);
        let (a, b) = pair();
        let there = address(2, [127, 0, 0, 1], HERE);
        let mut on = 1u32;
        ioctlsocket(a, FIONBIO, &mut on);

        let (mut one, mut two) = ([0u8; 4], [0u8; 60]);
        let into = [buffer(&mut one), buffer(&mut two)];
        let (mut got, mut flags) = (0u32, 0u32);
        let mut from = [0xEEu8; 16];
        let mut from_length = 16i32;
        let r = WSARecvFrom(a, into.as_ptr(), 2, &mut got, &mut flags, from.as_mut_ptr(), &mut from_length, null_mut(), None);
        last(WSAEWOULDBLOCK, r == -1, b"WSARecvFrom, not overlapped, non-blocking, nothing there: WSAEWOULDBLOCK");

        // The event starts set, and must not be when the call returns.
        let event = CreateEventW(null_mut(), 1, 1, null());
        let mut ov = overlapped_with(event);
        {
            // An array of buffers that is gone before the data comes.
            let short_lived = into;
            let r = WSARecvFrom(a, short_lived.as_ptr(), 2, null_mut(), &mut flags, from.as_mut_ptr(), &mut from_length, &mut ov, None);
            last(WSA_IO_PENDING, r == -1 && ov.internal == 0x103 && WaitForSingleObject(event, 0) == 258,
                 b"  overlapped: WSA_IO_PENDING, STATUS_PENDING in Internal, the event reset");
        }
        let r = WSAGetOverlappedResult(a, &mut ov, &mut got, 0, &mut flags);
        last(996, r == 0, b"  WSAGetOverlappedResult: WSA_IO_INCOMPLETE");

        let (mut hello, mut world) = (*b"hello ", *b"world");
        let parts = [buffer(&mut hello), buffer(&mut world)];
        let sent_event = CreateEventW(null_mut(), 1, 0, null());
        let mut sent_ov = overlapped_with(sent_event);
        let mut sent = 0;
        let r = WSASendTo(b, parts.as_ptr(), 2, &mut sent, 0, there.as_ptr(), 16, &mut sent_ov, None);
        check(r == 0 && sent == 11 && sent_ov.internal == 0 && sent_ov.internal_high == 11
              && WaitForSingleObject(sent_event, 0) == 0,
              b"WSASendTo of two buffers, overlapped: 0, 11 bytes, and complete", sent as u64);
        let woke = WaitForSingleObject(event, 5000);
        let r = WSAGetOverlappedResult(a, &mut ov, &mut got, 0, &mut flags);
        check(woke == 0 && r == 1 && got == 11 && flags == 0 && &one == b"hell" && &two[..7] == b"o world",
              b"  the event is set, 11 bytes in one datagram, spread over both buffers", got as u64);
        let port = u16::from_be_bytes([from[2], from[3]]);
        check(from_length == 16 && from[..2] == [2, 0] && from[4..8] == [127, 0, 0, 1] && port != 0 && port != HERE,
              b"  and who sent it: 127.0.0.1 and the port it was given", port as u64);

        // Back to where it came from, to a socket that never bound.
        let mut back = [0u8; 16];
        let into = buffer(&mut back);
        let went = send(a, b"and back", &from);
        let r = WSARecvFrom(b, &into, 1, &mut got, &mut flags, null_mut(), null_mut(), null_mut(), None);
        check(went && r == 0 && got == 8 && &back[..8] == b"and back", b"  a reply to that address arrives, blocking", got as u64);
        let r = WSASend(b, parts.as_ptr(), 2, &mut sent, 0, null_mut(), None);
        last(WSAENOTCONN, r == -1, b"  WSASendTo connected it to nowhere: WSASend is WSAENOTCONN");

        // One already there completes in the call.
        send(b, b"early", &there);
        let into = buffer(&mut two);
        let mut ov = overlapped_with(event);
        let mut peek = 2u32;
        let r = WSARecvFrom(a, &into, 1, &mut got, &mut peek, null_mut(), null_mut(), null_mut(), None);
        check(r == 0 && got == 5, b"MSG_PEEK: 5 bytes", got as u64);
        let r = WSARecvFrom(a, &into, 1, &mut got, &mut flags, null_mut(), null_mut(), &mut ov, None);
        check(r == 0 && got == 5 && ov.internal == 0 && ov.internal_high == 5 && WaitForSingleObject(event, 0) == 0,
              b"  and still there for an overlapped receive, which returns 0 with the completion made", got as u64);

        // Too long for the buffer: what fits, and WSAEMSGSIZE.
        let into = buffer(&mut one);
        send(b, b"0123456789", &there);
        send(b, b"next", &there);
        let r = WSARecvFrom(a, &into, 1, &mut got, &mut flags, null_mut(), null_mut(), null_mut(), None);
        last(WSAEMSGSIZE, r == -1 && &one == b"0123", b"10 bytes into 4: WSAEMSGSIZE, and the first 4");
        let r = WSARecvFrom(a, &into, 1, &mut got, &mut flags, null_mut(), null_mut(), null_mut(), None);
        check(r == 0 && got == 4 && &one == b"next", b"  the rest is gone; the next is the next datagram", got as u64);
        let mut ov = overlapped_with(event);
        WSARecvFrom(a, &into, 1, null_mut(), &mut flags, null_mut(), null_mut(), &mut ov, None);
        send(b, b"9876543210", &there);
        WaitForSingleObject(event, 5000);
        let r = WSAGetOverlappedResult(a, &mut ov, &mut got, 0, &mut flags);
        last(WSAEMSGSIZE, r == 0 && got == 4 && &one == b"9876", b"  the same for one that was pending");

        // A completion routine runs on this thread when it waits for one.
        let quiet = CreateEventW(null_mut(), 1, 0, null());
        let mut ov = overlapped_with(quiet);
        let r = WSARecvFrom(a, &into, 1, null_mut(), &mut flags, null_mut(), null_mut(), &mut ov, Some(routine));
        last(WSA_IO_PENDING, r == -1, b"pending with a completion routine");
        send(b, b"call", &there);
        SleepEx(100, 0);
        let before = (&raw const ROUTINE_SAID).read()[0];
        let woke = SleepEx(5000, 1);
        let said = (&raw const ROUTINE_SAID).read();
        check(before == 0 && woke == 0xC0 && said == [1, 4, &raw const ov as usize, 0] && WaitForSingleObject(quiet, 0) == 258,
              b"  it runs in an alertable sleep and not before: (0, 4, overlapped, 0), the event untouched", woke as u64);

        // The refusals.
        let mut short = 8i32;
        let r = WSARecvFrom(a, &into, 1, &mut got, &mut flags, from.as_mut_ptr(), &mut short, null_mut(), None);
        last(WSAEFAULT, r == -1, b"no room for the sender's address: WSAEFAULT");
        let mut peek = 2u32;
        let r = WSARecvFrom(a, &into, 1, &mut got, &mut peek, null_mut(), null_mut(), &mut ov, None);
        last(WSAEOPNOTSUPP, r == -1, b"MSG_PEEK, overlapped: WSAEOPNOTSUPP");
        let c = socket(2, 2, 17);
        let r = WSARecvFrom(c, &into, 1, &mut got, &mut flags, null_mut(), null_mut(), &mut ov, None);
        last(WSAEINVAL, r == -1, b"receiving on a socket with no port: WSAEINVAL");
        let r = WSASendTo(c, parts.as_ptr(), 2, &mut sent, 0, null(), 0, null_mut(), None);
        last(WSAENOTCONN, r == -1, b"sending to nowhere: WSAENOTCONN");
        let r = WSASendTo(c, parts.as_ptr(), 2, &mut sent, 0, address(23, [0; 4], 5).as_ptr(), 16, null_mut(), None);
        last(WSAEAFNOSUPPORT, r == -1, b"sending to an IPv6 address: WSAEAFNOSUPPORT");
        // One more than the largest there is.
        static mut LARGE: [u8; 65_508] = [0; 65_508];
        let big = WsaBuf { length: 65_508, buffer: &raw mut LARGE as *mut u8 };
        let r = WSASendTo(c, &big, 1, &mut sent, 0, there.as_ptr(), 16, null_mut(), None);
        last(WSAEMSGSIZE, r == -1, b"a datagram of 65508 bytes: WSAEMSGSIZE");
        closesocket(c);

        // Closing the socket completes what waits on it.
        let mut ov = overlapped_with(event);
        WSARecvFrom(a, &into, 1, null_mut(), &mut flags, null_mut(), null_mut(), &mut ov, None);
        let r = closesocket(a);
        check(r == 0 && ov.internal == STATUS_CANCELLED && ov.internal_high == 0 && WaitForSingleObject(event, 0) == 0,
              b"closesocket with a receive pending: completed, STATUS_CANCELLED, the event set", ov.internal as u64);
        closesocket(b);
        CloseHandle(event);
        CloseHandle(quiet);
        CloseHandle(sent_event);
    }
}

#[inline(never)]
unsafe fn ports() {
    say(b"ws2_32: the same on a completion port\n");
    unsafe {
        let (a, b) = pair();
        let there = address(2, [127, 0, 0, 1], HERE);
        let mut on = 1u32;
        ioctlsocket(a, FIONBIO, &mut on);
        let port = CreateIoCompletionPort(a as Handle, null_mut(), 77, 1);
        check(!port.is_null(), b"the socket on a completion port", 0);
        let mut space = [[0u8; 8]; 3];
        let mut ovs = [overlapped_with(null_mut()), overlapped_with(null_mut()), overlapped_with(null_mut())];
        let mut flags = 0u32;
        let mut pending = true;
        for i in 0..3 {
            let into = buffer(&mut space[i]);
            pending &= WSARecvFrom(a, &into, 1, null_mut(), &mut flags, null_mut(), null_mut(), &mut ovs[i], None) == -1;
        }
        last(WSA_IO_PENDING, pending, b"three receives pending");
        send(b, b"1", &there);
        send(b, b"22", &there);
        send(b, b"333", &there);
        let mut right = 0;
        for i in 0..3 {
            let (mut bytes, mut key, mut which) = (0u32, 0usize, null_mut());
            let r = GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut which, 5000);
            let mine = &raw mut ovs[i];
            right += (r == 1 && bytes as usize == i + 1 && key == 77 && which == mine && space[i][0] == b'1' + i as u8) as u64;
        }
        check(right == 3, b"  three datagrams come out in the order the receives went in", right);

        send(b, b"4444", &there);
        let into = buffer(&mut space[0]);
        let mut got = 0u32;
        let r = WSARecvFrom(a, &into, 1, &mut got, &mut flags, null_mut(), null_mut(), &mut ovs[0], None);
        let (mut bytes, mut key, mut which) = (0u32, 0usize, null_mut());
        let q = GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut which, 0);
        check(r == 0 && got == 4 && q == 1 && bytes == 4 && which == &raw mut ovs[0],
              b"one that finishes at once is on the port as well", bytes as u64);

        // Forty at once, more than are asked for: kept, and in order.
        for i in 0..40u8 {
            send(b, &[i], &there);
        }
        let mut in_order = 0u64;
        for i in 0..40u8 {
            let r = WSARecvFrom(a, &into, 1, &mut got, &mut flags, null_mut(), null_mut(), null_mut(), None);
            in_order += (r == 0 && got == 1 && space[0][0] == i) as u64;
        }
        check(in_order == 40, b"forty datagrams sent before one is read: all there, in order", in_order);

        WSARecvFrom(a, &into, 1, null_mut(), &mut flags, null_mut(), null_mut(), &mut ovs[1], None);
        closesocket(a);
        SetLastError(0);
        let q = GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut which, 0);
        last(WSA_OPERATION_ABORTED, q == 0 && which == &raw mut ovs[1] && key == 77,
             b"closesocket with one pending: it comes out as ERROR_OPERATION_ABORTED");
        closesocket(b);
        CloseHandle(port);
    }
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// How many sockets one program may have, which is a number of this
/// system's and not of Windows': more than any program wants, and not
/// all there are.
#[inline(never)]
unsafe fn many() {
    say(b"ws2_32: as many sockets as one program may have\n");
    unsafe {
        static mut ALL: [usize; 5000] = [0; 5000];
        let all = &mut *(&raw mut ALL);
        let mut n = 0;
        while n < all.len() {
            all[n] = socket(2, 2 - n as i32 % 2, 0);
            if all[n] == usize::MAX {
                break;
            }
            n += 1;
        }
        last(WSAEMFILE, n >= 4000 && n < all.len(), b"thousands at once, and then WSAEMFILE");
        closesocket(all[0]);
        all[0] = socket(2, 1, 6);
        check(all[0] != usize::MAX, b"  one closed: room for one", 0);
        let mut closed = 0u64;
        for &s in all[..n].iter() {
            closed += (closesocket(s) == 0) as u64;
        }
        check(closed == n as u64, b"  all closed", closed);
    }
}

#[inline(never)]
unsafe fn catalog() {
    say(b"ws2_32: protocols and name spaces\n");
    unsafe {
        const ONE: usize = 628;
        static mut SPACE: [u8; 2048] = [0; 2048];
        let space = &mut *(&raw mut SPACE);
        let mut length = 0u32;
        let r = WSAEnumProtocolsW(null(), null_mut(), &mut length);
        last(10055, r == -1 && length as usize == ONE * 2, b"WSAEnumProtocolsW with no room: WSAENOBUFS, and 1256 bytes needed");
        length = 2048;
        let r = WSAEnumProtocolsW(null(), space.as_mut_ptr(), &mut length);
        let kinds = [word(space, 76), word(space, 88), word(space, 92), word(space, ONE + 76), word(space, ONE + 88), word(space, ONE + 92)];
        check(r == 2 && kinds == [2, 1, 6, 2, 2, 17], b"  TCP and UDP, over IPv4", r as u64);
        check(word(space, 0) & 0x2_0000 == 0 && word(space, 40) == 1, b"  neither a file handle nor a chain", word(space, 0) as u64);
        let mut error = 0;
        length = 2048;
        let r = WSCEnumProtocols([17, 0].as_ptr(), space.as_mut_ptr(), &mut length, &mut error);
        check(r == 1 && word(space, 92) == 17, b"WSCEnumProtocols of UDP alone: one", r as u64);
        let mut path = [0u16; 260];
        let mut room = 260;
        let r = WSCGetProviderPath(space.as_ptr().add(20), path.as_mut_ptr(), &mut room, &mut error);
        check(r == 0 && room > 10 && path[room as usize - 1] == 0 && path[room as usize - 2] | 32 == b'l' as u16,
              b"  its library has a path", room as u64);
        let r = WSCGetProviderPath([0u8; 16].as_ptr(), path.as_mut_ptr(), &mut room, &mut error);
        check(r == -1 && error == WSAEINVAL as i32, b"  a provider there is not: WSAEINVAL", error as u64);

        length = 0;
        let r = WSAEnumNameSpaceProvidersW(&mut length, null_mut());
        last(WSAEFAULT, r == -1 && length > 80, b"WSAEnumNameSpaceProvidersW with no room: WSAEFAULT, and the size");
        let r = WSAEnumNameSpaceProvidersW(&mut length, space.as_mut_ptr());
        check(r == 2 && word(space, 16) == 12 && word(space, 56) == 15, b"  DNS and network location", r as u64);

        let mut query = [0u8; 120];
        query[0] = 120;
        query[40] = 15;
        let mut handle = 0usize;
        let r = WSALookupServiceBeginW(query.as_ptr(), 0xFF0, &mut handle);
        check(r == 0 && handle != 0, b"WSALookupServiceBeginW for networks: a handle", r as u64);
        length = 2048;
        let r = WSALookupServiceNextW(handle, 0x10, &mut length, space.as_mut_ptr());
        if r == 0 {
            let name = (space.as_ptr().add(8) as *const *const u16).read_unaligned();
            check(word(space, 0) == 120 && wide_eq(name, w!("Network")), b"  one network", 0);
            WSALookupServiceNextW(handle, 0x10, &mut length, space.as_mut_ptr());
        }
        last(10110, true, b"  and no more: WSA_E_NO_MORE");
        let first = WSALookupServiceEnd(handle);
        let r = WSALookupServiceEnd(handle);
        last(6, first == 0 && r == -1, b"  ended once, and not twice: WSA_INVALID_HANDLE");
        query[40] = 12;
        let r = WSALookupServiceBeginW(query.as_ptr(), 0xFF0, &mut handle);
        last(10108, r == -1, b"  DNS is not searched this way: WSASERVICE_NOT_FOUND");
        let r = WSASetServiceW(query.as_ptr(), 0, 0);
        last(10108, r == -1, b"WSASetServiceW: WSASERVICE_NOT_FOUND");
        let s = socket(2, 1, 6);
        let r = WSADuplicateSocketW(s, 4, space.as_mut_ptr());
        last(WSAEINVAL, r == -1, b"WSADuplicateSocketW: WSAEINVAL");
        closesocket(s);
        let r = WSADuplicateSocketW(s, 4, space.as_mut_ptr());
        last(10038, r == -1, b"  of a closed one: WSAENOTSOCK");
    }
}

// ---- crypt32 ----------------------------------------------------------

/// CERT_CONTEXT.
#[repr(C)]
struct Certificate {
    encoding: u32,
    encoded: *const u8,
    size: u32,
    info: *const u8,
    store: Handle,
}

#[repr(C)]
struct Blob {
    size: u32,
    data: *mut u8,
}

#[link(name = "crypt32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CertOpenStore(provider: usize, encoding: u32, crypt: usize, flags: u32, parameter: *const c_void) -> Handle;
    fn CertOpenSystemStoreW(crypt: usize, name: *const u16) -> Handle;
    fn CertCloseStore(store: Handle, flags: u32) -> i32;
    fn CertControlStore(store: Handle, flags: u32, control: u32, parameter: *const c_void) -> i32;
    fn CertAddStoreToCollection(collection: Handle, store: Handle, flags: u32, priority: u32) -> i32;
    fn CertAddCertificateContextToStore(store: Handle, context: *const Certificate, disposition: u32, out: *mut *const Certificate) -> i32;
    fn CertEnumCertificatesInStore(store: Handle, previous: *const Certificate) -> *const Certificate;
    fn CertFindCertificateInStore(store: Handle, encoding: u32, flags: u32, kind: u32, parameter: *const c_void, previous: *const Certificate) -> *const Certificate;
    fn CertFindChainInStore(store: Handle, encoding: u32, flags: u32, kind: u32, parameter: *const c_void, previous: *const c_void) -> *const c_void;
    fn CertFreeCertificateChain(chain: *const c_void);
    fn CertFreeCertificateContext(context: *const Certificate) -> i32;
    fn CertGetCertificateContextProperty(context: *const Certificate, id: u32, into: *mut u8, size: *mut u32) -> i32;
    fn CertGetEnhancedKeyUsage(context: *const Certificate, flags: u32, usage: *mut u8, size: *mut u32) -> i32;
    fn CertGetIntendedKeyUsage(encoding: u32, info: *const u8, into: *mut u8, length: u32) -> i32;
    fn CertGetNameStringW(context: *const Certificate, kind: u32, flags: u32, parameter: *const c_void, into: *mut u16, room: u32) -> u32;
    fn CertCompareCertificateName(encoding: u32, a: *const c_void, b: *const c_void) -> i32;
    fn CertVerifyTimeValidity(time: *const u64, info: *const u8) -> i32;
    fn CryptVerifyCertificateSignatureEx(crypt: usize, encoding: u32, subject_kind: u32, subject: *const c_void, issuer_kind: u32, issuer: *const c_void, flags: u32, extra: *mut c_void) -> i32;
    fn CryptAcquireCertificatePrivateKey(context: *const Certificate, flags: u32, parameters: *mut c_void, key: *mut usize, spec: *mut u32, frees: *mut i32) -> i32;
    fn CryptQueryObject(object_kind: u32, object: *const c_void, contents: u32, formats: u32, flags: u32, encoding: *mut u32, content: *mut u32, format: *mut u32, store: *mut Handle, message: *mut Handle, context: *mut *const c_void) -> i32;
    fn CryptMsgClose(message: Handle) -> i32;
    fn CryptMsgGetParam(message: Handle, part: u32, index: u32, into: *mut u8, size: *mut u32) -> i32;
    fn CryptProtectData(data: *const Blob, description: *const u16, entropy: *const Blob, reserved: *mut c_void, prompt: *const c_void, flags: u32, out: *mut Blob) -> i32;
    fn CryptUnprotectData(data: *const Blob, description: *mut *mut u16, entropy: *const Blob, reserved: *mut c_void, prompt: *const c_void, flags: u32, out: *mut Blob) -> i32;
    fn CryptProtectMemory(at: *mut u8, length: u32, flags: u32) -> i32;
    fn CryptUnprotectMemory(at: *mut u8, length: u32, flags: u32) -> i32;
}

const MEMORY: usize = 2;
const SYSTEM: usize = 10;
const COLLECTION: usize = 11;
const REGISTRY: usize = 13;
const LOCAL_MACHINE: u32 = 2 << 16;
const EXISTING: u32 = 0xC000;
const CRYPT_E_NOT_FOUND: u32 = 0x8009_2004;
const SHA1: u32 = 1 << 16;
const SUBJECT_NAME: u32 = 2 << 16 | 7;

unsafe fn count(store: Handle) -> u64 {
    let mut n = 0;
    let mut c = null();
    loop {
        c = unsafe { CertEnumCertificatesInStore(store, c) };
        if c.is_null() {
            return n;
        }
        n += 1;
    }
}

unsafe fn named(provider: usize, flags: u32, name: &[u16]) -> Handle {
    unsafe { CertOpenStore(provider, 0, 0, flags, name.as_ptr() as *const c_void) }
}

#[inline(never)]
unsafe fn stores() {
    say(b"crypt32: stores, as Chromium's trust_store_win.cc reads them\n");
    unsafe {
        // Its own steps: a collection for the roots, each place opened
        // from the registry, added, and closed again.
        let roots = CertOpenStore(COLLECTION, 0, 0, 0, null());
        check(!roots.is_null() && count(roots) == 0, b"a collection store, empty", 0);
        let mut opened = 0;
        for location in [2u32, 8, 9, 1, 7] {
            let s = named(REGISTRY, location << 16 | EXISTING, w!("ROOT"));
            opened += (!s.is_null() && CertAddStoreToCollection(roots, s, 0, 0) == 1 && CertCloseStore(s, 0) == 1) as u64;
        }
        check(opened == 5, b"  ROOT from all five places, added and closed", opened);
        let logical = named(SYSTEM, LOCAL_MACHINE, w!("ROOT"));
        let (n, all) = (count(roots), count(logical));
        check(all >= n, b"  the machine's whole ROOT has at least those (AuthRoot's as well)", all);
        let user = CertOpenSystemStoreW(0, w!("ROOT").as_ptr());
        check(count(user) == all, b"CertOpenSystemStoreW(\"ROOT\"): the user sees the machine's", count(user));
        CertCloseStore(user, 0);
        let my = CertOpenSystemStoreW(0, w!("MY").as_ptr());
        check(!my.is_null() && count(my) == 0, b"  \"MY\": the user has no certificates", 0);
        let r = CertFindChainInStore(my, 1, 0, 1, [56u64, 0, 0, 0, 0, 0, 0].as_ptr() as *const c_void, null());
        last(CRYPT_E_NOT_FOUND, r.is_null(), b"  CertFindChainInStore: none to show a server, CRYPT_E_NOT_FOUND");
        CertCloseStore(my, 0);
        let none = named(SYSTEM, LOCAL_MACHINE | EXISTING, w!("Nonsense"));
        last(2, none.is_null(), b"a store there is not, that must exist: ERROR_FILE_NOT_FOUND");

        let mut event: Handle = null_mut();
        let p = &raw mut event as *const c_void;
        let r = [CertControlStore(logical, 0, 2, p), CertControlStore(roots, 0, 2, p), CertControlStore(logical, 0, 1, p)];
        check(r == [1, 1, 1], b"CertControlStore: told of changes, and resynchronised", r[0] as u64);
        let memory = CertOpenStore(MEMORY, 0, 0, 0, null());
        let r = CertControlStore(memory, 0, 2, p);
        last(50, r == 0, b"  a memory store has nothing to be in step with: ERROR_NOT_SUPPORTED");

        // The rest needs a certificate. The emulator's disk has a store
        // the build makes; a machine with no Windows has none.
        let first = CertEnumCertificatesInStore(roots, null());
        if first.is_null() {
            say(b"  this machine has no root store; the rest is not tried\n");
        } else {
            let r = CertAddCertificateContextToStore(logical, first, 4, null_mut());
            last(0x8007_0005, r == 0, b"adding to a system store: E_ACCESSDENIED");
            let r = CertAddCertificateContextToStore(roots, first, 4, null_mut());
            last(0x8007_0005, r == 0, b"  and to a collection of them");
            let mut copy = null();
            let r = CertAddCertificateContextToStore(memory, first, 1, &mut copy);
            check(r == 1 && !copy.is_null() && copy != first && (*copy).size == (*first).size && (*copy).store == memory,
                  b"  to a memory store: a copy of its own", r as u64);
            let r = CertAddCertificateContextToStore(memory, first, 1, null_mut());
            last(0x8009_2005, r == 0, b"  a second time, CERT_STORE_ADD_NEW: CRYPT_E_EXISTS");
            let mut again = null();
            CertAddCertificateContextToStore(memory, first, 2, &mut again);
            check(again == copy, b"  CERT_STORE_ADD_USE_EXISTING: the one there", 0);
            CertFreeCertificateContext(again);
            CertAddStoreToCollection(roots, memory, 1, 5);
            check(count(roots) == n + 1, b"  the collection has one more with that store in it", count(roots));
            let r = CertAddStoreToCollection(memory, roots, 0, 0);
            last(0x8007_0057, r == 0, b"  a memory store is no collection: E_INVALIDARG");
            let r = CertCloseStore(memory, 2);
            last(0x8009_200F, r == 0, b"  closed with the check flag and a certificate held: CRYPT_E_PENDING_CLOSE");
            check(count(roots) == n + 1, b"  and still in the collection", count(roots));
            CertFreeCertificateContext(copy);
            CertFreeCertificateContext(first);
        }
        CertCloseStore(roots, 0);
        CertCloseStore(logical, 0);
    }
}

#[inline(never)]
unsafe fn certificates() {
    say(b"crypt32: one certificate\n");
    unsafe {
        static mut SPACE: [u8; 8192] = [0; 8192];
        let space = &mut *(&raw mut SPACE);
        let store = named(SYSTEM, LOCAL_MACHINE, w!("ROOT"));
        // A root signed with something that is checked here: its own
        // signature is by its own key.
        let mut c = null();
        loop {
            c = CertEnumCertificatesInStore(store, c);
            if c.is_null() {
                say(b"  this machine has no root store; this is not tried\n");
                CertCloseStore(store, 0);
                return;
            }
            let p = c as *const c_void;
            if (*c).size < 8192 && CryptVerifyCertificateSignatureEx(0, 1, 2, p, 2, p, 0, null_mut()) == 1 {
                break;
            }
        }
        let p = c as *const c_void;
        check(true, b"CryptVerifyCertificateSignatureEx: a root is signed by itself", 0);
        let size = (*c).size as usize;
        core::ptr::copy_nonoverlapping((*c).encoded, space.as_mut_ptr(), size);
        let blob = Blob { size: size as u32, data: space.as_mut_ptr() };
        let key = (*c).info.add(96) as *const c_void;
        let r = CryptVerifyCertificateSignatureEx(0, 1, 1, &blob as *const Blob as *const c_void, 1, key, 0, null_mut());
        check(r == 1, b"  the same given as bytes and a bare key", r as u64);
        space[size - 1] ^= 1;
        let r = CryptVerifyCertificateSignatureEx(0, 1, 1, &blob as *const Blob as *const c_void, 1, key, 0, null_mut());
        last(0x8009_0006, r == 0, b"  one bit of the signature changed: NTE_BAD_SIGNATURE");

        let mut hash = [0u8; 32];
        let mut n = 0u32;
        let r = CertGetCertificateContextProperty(c, 3, null_mut(), &mut n);
        check(r == 1 && n == 20, b"CertGetCertificateContextProperty(SHA-1): 20 bytes", n as u64);
        n = 4;
        let r = CertGetCertificateContextProperty(c, 3, hash.as_mut_ptr(), &mut n);
        last(234, r == 0 && n == 20, b"  into 4: ERROR_MORE_DATA");
        CertGetCertificateContextProperty(c, 3, hash.as_mut_ptr(), &mut n);
        let r = CertGetCertificateContextProperty(c, 2, null_mut(), &mut n);
        last(CRYPT_E_NOT_FOUND, r == 0, b"  where its private key is: CRYPT_E_NOT_FOUND");

        let wanted = Blob { size: 20, data: hash.as_mut_ptr() };
        let w = &wanted as *const Blob as *const c_void;
        let found = CertFindCertificateInStore(store, 1, 0, SHA1, w, null());
        check(!found.is_null() && (*found).size as usize == size, b"CertFindCertificateInStore by that hash: it", 0);
        // The same root can be filed twice, under Root and AuthRoot.
        let mut found = found;
        let mut same = true;
        while !found.is_null() {
            same &= (*found).size as usize == size;
            found = CertFindCertificateInStore(store, 1, 0, SHA1, w, found);
        }
        last(CRYPT_E_NOT_FOUND, same, b"  and no other certificate: CRYPT_E_NOT_FOUND");
        let subject = (*c).info.add(80) as *const c_void;
        let found = CertFindCertificateInStore(store, 1, 0, SUBJECT_NAME, subject, null());
        check(!found.is_null() && CertCompareCertificateName(1, subject, (*found).info.add(80) as *const c_void) == 1,
              b"  by its subject: one with the same name", 0);
        CertFreeCertificateContext(found);

        let mut name = [0u16; 128];
        let n = CertGetNameStringW(c, 4, 0, null(), name.as_mut_ptr(), 128);
        let need = CertGetNameStringW(c, 4, 0, null(), null_mut(), 0);
        check(n > 1 && n == need && name[n as usize - 1] == 0, b"CertGetNameStringW: it has a name", n as u64);
        let found = CertFindCertificateInStore(store, 1, 0, 8 << 16 | 7, name.as_ptr() as *const c_void, null());
        check(!found.is_null(), b"  and is found by it", 0);
        CertFreeCertificateContext(found);

        // Every root in the store says what it is for, or that it is for
        // everything, and never leaves a caller unable to tell.
        let (mut any, mut some, mut odd) = (0u64, 0u64, 0u64);
        let mut each = null();
        loop {
            each = CertEnumCertificatesInStore(store, each);
            if each.is_null() {
                break;
            }
            SetLastError(0x5EED);
            let mut n = 8192;
            let r = CertGetEnhancedKeyUsage(each, 0, space.as_mut_ptr(), &mut n);
            let (not_found, e) = error_is(CRYPT_E_NOT_FOUND);
            match (r, word(space, 0)) {
                (1, 0) if not_found => any += 1,
                (1, 0) if e == 0 => some += 1,
                (1, k) if n as usize > 16 + 8 * k as usize => some += 1,
                _ => odd += 1,
            }
        }
        check(odd == 0 && any + some > 0, b"CertGetEnhancedKeyUsage of every root: a list, or for everything, or for nothing", odd);
        let mut usage = [0xEEu8; 2];
        let r = CertGetIntendedKeyUsage(1, (*c).info, usage.as_mut_ptr(), 2);
        let (none, _) = error_is(0);
        check((r == 1 && usage[0] & 4 != 0) || (r == 0 && none && usage == [0, 0]),
              b"CertGetIntendedKeyUsage: to sign certificates, or nothing said", usage[0] as u64);
        let before = ((*c).info.add(64) as *const u64).read();
        let after = ((*c).info.add(72) as *const u64).read();
        let r = [CertVerifyTimeValidity(&(before - 1), (*c).info), CertVerifyTimeValidity(&before, (*c).info),
                 CertVerifyTimeValidity(&(after + 1), (*c).info)];
        check(r == [-1, 0, 1], b"CertVerifyTimeValidity: before, during, after", r[0] as u64);

        // Without its key asked for, a chain can be found by an issuer.
        let issuer = (*c).info.add(48);
        let mut para = [0u64; 7];
        para[0] = 56;
        para[3] = 1;
        para[4] = issuer as u64;
        let chain = CertFindChainInStore(store, 1, 0x4000, 1, para.as_ptr() as *const c_void, null());
        check(!chain.is_null(), b"CertFindChainInStore by its issuer, no key needed: a chain", 0);
        CertFreeCertificateChain(chain);

        let (mut key, mut spec, mut frees) = (9usize, 9u32, 9i32);
        let r = CryptAcquireCertificatePrivateKey(c, 0, null_mut(), &mut key, &mut spec, &mut frees);
        last(0x8009_200B, r == 0 && key == 0 && frees == 0, b"CryptAcquireCertificatePrivateKey: CRYPT_E_NO_KEY_PROPERTY");
        CertFreeCertificateContext(c);
        CertCloseStore(store, 0);

        let mut message = BOGUS;
        let r = CryptQueryObject(1, w!("C:\\CHROME.DLL").as_ptr() as *const c_void, 1 << 10, 2, 0, null_mut(), null_mut(),
                                 null_mut(), null_mut(), &mut message, null_mut());
        last(50, r == 0 && message.is_null(), b"CryptQueryObject: ERROR_NOT_SUPPORTED, no message");
        let mut n = 0;
        check(CryptMsgClose(null_mut()) == 1 && CryptMsgGetParam(null_mut(), 5, 0, null_mut(), &mut n) == 0,
              b"CryptMsgClose(NULL): TRUE; CryptMsgGetParam of nothing: FALSE", 0);
    }
}

#[inline(never)]
unsafe fn secrets() {
    say(b"crypt32: secrets\n");
    unsafe {
        let mut memory = *b"thirty-two bytes of a password..";
        let plain = memory;
        let r = CryptProtectMemory(memory.as_mut_ptr(), 32, 0);
        if r == 0 {
            last(0x8009_0020, memory == plain, b"no random generator: CryptProtectMemory is NTE_FAIL, and so is the rest");
            return;
        }
        let hidden = memory != plain;
        let r = CryptUnprotectMemory(memory.as_mut_ptr(), 32, 0);
        check(hidden && r == 1 && memory == plain, b"CryptProtectMemory and back", r as u64);
        let r = CryptProtectMemory(memory.as_mut_ptr(), 20, 0);
        last(87, r == 0 && memory == plain, b"  20 bytes, not a multiple of 16: ERROR_INVALID_PARAMETER");
        let r = CryptProtectMemory(memory.as_mut_ptr(), 32, 1);
        last(50, r == 0 && memory == plain, b"  for another process: ERROR_NOT_SUPPORTED");

        let secret = Blob { size: 32, data: memory.as_mut_ptr() };
        let mut word = *b"pepper";
        let entropy = Blob { size: 6, data: word.as_mut_ptr() };
        let mut sealed = Blob { size: 9, data: null_mut() };
        SetLastError(0);
        let r = CryptProtectData(&secret, w!("a title").as_ptr(), &entropy, null_mut(), null(), 1, &mut sealed);
        let (_, e) = error_is(0);
        check(r == 1 && sealed.size > 32 && !sealed.data.is_null(), b"CryptProtectData: a blob", e);
        if r == 0 {
            return;
        }
        let shown = core::slice::from_raw_parts(sealed.data, sealed.size as usize).windows(8).any(|w| w == &plain[..8]);
        let mut title: *mut u16 = null_mut();
        let mut opened = Blob { size: 0, data: null_mut() };
        let r = CryptUnprotectData(&sealed, &mut title, &entropy, null_mut(), null(), 1, &mut opened);
        check(!shown && r == 1 && opened.size == 32 && core::slice::from_raw_parts(opened.data, 32) == &plain[..]
              && wide_eq(title, w!("a title")), b"  and back, with its description", r as u64);
        LocalFree(title as *mut c_void);
        LocalFree(opened.data as *mut c_void);
        let r = CryptUnprotectData(&sealed, null_mut(), null(), null_mut(), null(), 1, &mut opened);
        last(13, r == 0 && opened.data.is_null(), b"  without the entropy: ERROR_INVALID_DATA");
        *sealed.data.add(sealed.size as usize - 20) ^= 1;
        let r = CryptUnprotectData(&sealed, null_mut(), &entropy, null_mut(), null(), 1, &mut opened);
        last(13, r == 0 && opened.data.is_null(), b"  one bit changed: ERROR_INVALID_DATA");
        LocalFree(sealed.data as *mut c_void);
    }
}

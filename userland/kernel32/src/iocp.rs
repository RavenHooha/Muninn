//! I/O completion ports.
//!
//! A port is a queue of completion packets - a key, a byte count, an
//! OVERLAPPED pointer and a status - that threads take from with
//! `GetQueuedCompletionStatus(Ex)`. Packets arrive two ways: posted by
//! the program (`PostQueuedCompletionStatus`), or posted by the system
//! when an overlapped operation on a handle associated with the port
//! finishes, carrying the key the handle was associated with.
//!
//! Every operation here finishes before the call that started it
//! returns - the file system and the sockets are not asynchronous - so
//! the second kind is posted from inside `ReadFile`, `WriteFile`,
//! `WSASend` and `WSARecv`, just before they return success. That is
//! still what Windows does for an operation that happens to complete at
//! once: it returns TRUE *and* queues a packet, unless the handle was
//! told `FILE_SKIP_COMPLETION_PORT_ON_SUCCESS`, in which case a success
//! returned at once means no packet. A failure returned at once never
//! queues one. `complete` below is that rule, and the one place the I/O
//! calls go through: it fills in the OVERLAPPED, sets its event (unless
//! told not to), and posts to the port if there is one.
//!
//! What is not done: the concurrency value. Windows releases at most
//! that many threads from a port at once, counting a released thread as
//! running until it waits on the port again - but not while it is
//! blocked on something else, which is the part that makes the limit
//! safe, and this system cannot see a thread block. Enforcing the limit
//! without that would leave a packet queued while its only eligible
//! thread waited on a lock held by a thread that needed the packet. So
//! the value is accepted and kept, and every waiting thread may take a
//! packet.
//!
//! A handle is a place in a table of handles, under a mark, naming a
//! port's slot; a port counts its handles and closes with the last of
//! them, so a duplicate closed leaves the original working. (The handle
//! was the slot and a generation, one number per port.)

use super::*;
use core::sync::atomic::AtomicU64;

const PORT_MARK: usize = 0x4300_0000;
const PORTS: usize = 64;
/// Handles associated with a port, or given completion modes, at once.
const LINKS: usize = 512;

const WAIT_TIMEOUT: u32 = 258;
const ERROR_ABANDONED_WAIT_0: u32 = 735;
const SYS_ADDRESS: u64 = 60;

/// `FILE_SKIP_COMPLETION_PORT_ON_SUCCESS` and `FILE_SKIP_SET_EVENT_ON_HANDLE`.
const SKIP_PORT_ON_SUCCESS: u32 = 1;
const SKIP_SET_EVENT: u32 = 2;

#[derive(Clone, Copy)]
struct Packet {
    key: u64,
    overlapped: u64,
    status: u32,
    bytes: u32,
}

struct Port {
    /// 0 free, 1 open, 2 closed and waiting for its waiters to leave.
    state: AtomicU32,
    lock: AtomicU32,
    /// Bumped on every post and on close; waiters sleep on it.
    posted: AtomicU32,
    /// Threads inside a wait on it, so a close can free the queue only
    /// once none is looking.
    waiters: AtomicU32,
    concurrency: AtomicU32,
    /// The queue: a ring in the process heap, grown by doubling.
    ring: AtomicU64,
    capacity: AtomicU32,
    head: AtomicU32,
    count: AtomicU32,
    /// Handles open on it.
    refs: AtomicU32,
}

static PORT_TABLE: [Port; PORTS] = [const {
    Port {
        state: AtomicU32::new(0),
        lock: AtomicU32::new(0),
        posted: AtomicU32::new(0),
        waiters: AtomicU32::new(0),
        concurrency: AtomicU32::new(0),
        ring: AtomicU64::new(0),
        capacity: AtomicU32::new(0),
        head: AtomicU32::new(0),
        count: AtomicU32::new(0),
        refs: AtomicU32::new(0),
    }
}; PORTS];

/// Handles open on ports at once.
const PORT_HANDLES: usize = 256;

/// By handle: the port's slot plus one, 0 for a free place.
static PORT_HANDLE_TABLE: [AtomicU32; PORT_HANDLES] = [const { AtomicU32::new(0) }; PORT_HANDLES];

fn new_port_handle(slot: usize) -> Handle {
    for (i, h) in PORT_HANDLE_TABLE.iter().enumerate() {
        if h.compare_exchange(0, slot as u32 + 1, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            return (PORT_MARK | i << 2) as Handle;
        }
    }
    core::ptr::null_mut()
}

/// A handle's association: which port and key, its completion modes, or
/// a thread-pool I/O object it completes to instead (threadpool.rs).
struct Link {
    handle: AtomicU64,
    /// Port slot plus one, 0 for none.
    port: AtomicU32,
    modes: AtomicU32,
    key: AtomicU64,
    pool_io: AtomicU64,
}

static LINK_TABLE: [Link; LINKS] = [const {
    Link {
        handle: AtomicU64::new(0),
        port: AtomicU32::new(0),
        modes: AtomicU32::new(0),
        key: AtomicU64::new(0),
        pool_io: AtomicU64::new(0),
    }
}; LINKS];

static LINK_LOCK: AtomicU32 = AtomicU32::new(0);

fn take(word: &AtomicU32) {
    while word.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
        unsafe { call(SYS_YIELD, 0, 0, 0) };
    }
}

fn give(word: &AtomicU32) {
    word.store(0, Ordering::Release);
}

fn wake(word: &AtomicU32) {
    unsafe { call(SYS_ADDRESS, 0, word.as_ptr() as u64, 0) };
}

fn now_ms() -> u64 {
    (unsafe { call(SYS_UPTIME, 0, 0, 0) }) / (clock_hz() / 1000).max(1)
}

/// The slot a port handle names, if it is an open handle on a live port.
fn port_of(handle: Handle) -> Option<(usize, &'static Port)> {
    let h = handle as usize;
    if h & 0xFF00_0000 != PORT_MARK {
        return None;
    }
    let i = PORT_HANDLE_TABLE.get((h & 0x00FF_FFFF) >> 2)?.load(Ordering::Acquire).checked_sub(1)? as usize;
    let p = PORT_TABLE.get(i)?;
    (p.state.load(Ordering::Acquire) == 1).then_some((i, p))
}

pub fn is_port(handle: Handle) -> bool {
    (handle as usize) & 0xFF00_0000 == PORT_MARK
}

/// Whether a handle is an open one on a port.
pub fn is_open(handle: Handle) -> bool {
    port_of(handle).is_some()
}

/// `DuplicateHandle` for a port: one more handle on it.
pub fn duplicate(handle: Handle) -> Result<Handle, u32> {
    let (i, p) = port_of(handle).ok_or(ERROR_INVALID_HANDLE)?;
    p.refs.fetch_add(1, Ordering::AcqRel);
    let h = new_port_handle(i);
    if h.is_null() {
        p.refs.fetch_sub(1, Ordering::AcqRel);
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    Ok(h)
}

fn new_port(concurrency: u32) -> Handle {
    for (i, p) in PORT_TABLE.iter().enumerate() {
        if p.state.compare_exchange(0, 3, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            p.head.store(0, Ordering::Relaxed);
            p.count.store(0, Ordering::Relaxed);
            p.capacity.store(0, Ordering::Relaxed);
            p.ring.store(0, Ordering::Relaxed);
            p.waiters.store(0, Ordering::Relaxed);
            // Zero means "as many as there are processors" - the
            // number is kept and reported, not enforced (see the top).
            let n = if concurrency == 0 { processors() } else { concurrency };
            p.concurrency.store(n, Ordering::Relaxed);
            p.refs.store(1, Ordering::Relaxed);
            let h = new_port_handle(i);
            if h.is_null() {
                p.state.store(0, Ordering::Release);
                break;
            }
            p.state.store(1, Ordering::Release);
            return h;
        }
    }
    set_error(ERROR_NOT_ENOUGH_MEMORY);
    core::ptr::null_mut()
}

fn processors() -> u32 {
    let mut info = [0u8; 48];
    unsafe { crate::mem::GetSystemInfo(info.as_mut_ptr() as *mut _) };
    u32::from_le_bytes([info[32], info[33], info[34], info[35]]).max(1)
}

/// Adds a packet. False when the heap has no room for a bigger ring.
fn post(p: &Port, packet: Packet) -> bool {
    take(&p.lock);
    if p.state.load(Ordering::Acquire) != 1 {
        give(&p.lock);
        return false;
    }
    let count = p.count.load(Ordering::Relaxed);
    let mut capacity = p.capacity.load(Ordering::Relaxed);
    let mut ring = p.ring.load(Ordering::Relaxed) as *mut Packet;
    if count == capacity {
        let grown = if capacity == 0 { 64 } else { capacity * 2 };
        let fresh = crate::heap_alloc(grown as usize * core::mem::size_of::<Packet>()) as *mut Packet;
        if fresh.is_null() {
            give(&p.lock);
            return false;
        }
        let head = p.head.load(Ordering::Relaxed);
        for k in 0..count {
            unsafe { fresh.add(k as usize).write(ring.add(((head + k) % capacity) as usize).read()) };
        }
        if !ring.is_null() {
            crate::heap_free(ring as *mut u8);
        }
        ring = fresh;
        capacity = grown;
        p.ring.store(ring as u64, Ordering::Relaxed);
        p.capacity.store(capacity, Ordering::Relaxed);
        p.head.store(0, Ordering::Relaxed);
    }
    let head = p.head.load(Ordering::Relaxed);
    unsafe { ring.add(((head + count) % capacity) as usize).write(packet) };
    p.count.store(count + 1, Ordering::Relaxed);
    p.posted.fetch_add(1, Ordering::AcqRel);
    give(&p.lock);
    wake(&p.posted);
    true
}

/// Takes up to `out.len()` packets, oldest first.
fn take_packets(p: &Port, out: &mut [Packet]) -> usize {
    take(&p.lock);
    let count = p.count.load(Ordering::Relaxed);
    let capacity = p.capacity.load(Ordering::Relaxed);
    let ring = p.ring.load(Ordering::Relaxed) as *const Packet;
    let n = (count as usize).min(out.len());
    let mut head = p.head.load(Ordering::Relaxed);
    for slot in out.iter_mut().take(n) {
        *slot = unsafe { ring.add(head as usize).read() };
        head = (head + 1) % capacity.max(1);
    }
    p.head.store(head, Ordering::Relaxed);
    p.count.store(count - n as u32, Ordering::Relaxed);
    give(&p.lock);
    n
}

enum Waited {
    Got(usize),
    TimedOut,
    Closed,
    Apc,
}

/// Waits for packets on a port: as many as there are, up to the room,
/// once there is at least one.
fn wait_packets(p: &Port, out: &mut [Packet], ms: u32, alertable: bool) -> Waited {
    let until = if ms == u32::MAX { None } else { Some(now_ms() + ms as u64) };
    p.waiters.fetch_add(1, Ordering::AcqRel);
    let result = loop {
        // Read before looking, so a post between the look and the sleep
        // changes the word and the sleep is refused.
        let seen = p.posted.load(Ordering::Acquire);
        if p.state.load(Ordering::Acquire) != 1 {
            break Waited::Closed;
        }
        let n = take_packets(p, out);
        if n > 0 {
            break Waited::Got(n);
        }
        if alertable && crate::apc::deliver() {
            break Waited::Apc;
        }
        if matches!(until, Some(d) if now_ms() >= d) {
            break Waited::TimedOut;
        }
        let at = p.posted.as_ptr() as u64;
        if !alertable || crate::apc::about_to_nap(at) {
            unsafe { call(SYS_ADDRESS, 4, at, seen as u64) };
        }
        if alertable {
            crate::apc::about_to_nap(0);
        }
    };
    p.waiters.fetch_sub(1, Ordering::AcqRel);
    result
}

/// `CloseHandle` on a port: threads waiting on it return with
/// ERROR_ABANDONED_WAIT_0, packets still queued are dropped, and the
/// slot is free once the last waiter has left. None for a handle that is
/// not a port.
pub fn close(handle: Handle) -> Option<i32> {
    if !is_port(handle) {
        return None;
    }
    let place = PORT_HANDLE_TABLE.get(((handle as usize) & 0x00FF_FFFF) >> 2);
    let i = match place.map(|p| p.swap(0, Ordering::AcqRel)) {
        Some(s) if s != 0 => s as usize - 1,
        _ => {
            set_error(ERROR_INVALID_HANDLE);
            return Some(0);
        }
    };
    let p = &PORT_TABLE[i];
    // Another handle still open on it: only this one goes.
    if p.refs.fetch_sub(1, Ordering::AcqRel) > 1 {
        return Some(1);
    }
    take(&p.lock);
    p.state.store(2, Ordering::Release);
    p.posted.fetch_add(1, Ordering::AcqRel);
    give(&p.lock);
    wake(&p.posted);
    while p.waiters.load(Ordering::Acquire) != 0 {
        unsafe { call(SYS_YIELD, 0, 0, 0) };
    }
    let ring = p.ring.swap(0, Ordering::AcqRel);
    if ring != 0 {
        crate::heap_free(ring as *mut u8);
    }
    // Whatever was associated with it is associated with nothing now.
    take(&LINK_LOCK);
    for l in LINK_TABLE.iter() {
        if l.port.load(Ordering::Relaxed) == i as u32 + 1 {
            l.port.store(0, Ordering::Relaxed);
            if l.modes.load(Ordering::Relaxed) == 0 && l.pool_io.load(Ordering::Relaxed) == 0 {
                l.handle.store(0, Ordering::Release);
            }
        }
    }
    give(&LINK_LOCK);
    p.state.store(0, Ordering::Release);
    Some(1)
}

/// `CloseHandle` on any handle: forgets its association and modes, so a
/// later handle with the same number starts clean.
pub fn forget(handle: Handle) {
    if handle.is_null() {
        return;
    }
    take(&LINK_LOCK);
    for l in LINK_TABLE.iter() {
        if l.handle.load(Ordering::Relaxed) == handle as u64 {
            l.port.store(0, Ordering::Relaxed);
            l.modes.store(0, Ordering::Relaxed);
            l.pool_io.store(0, Ordering::Relaxed);
            l.handle.store(0, Ordering::Release);
        }
    }
    give(&LINK_LOCK);
}

/// The same for a library that closes its handles itself (ws2_32's
/// `closesocket`): a socket number is reused, and the next socket must
/// not inherit the last one's port.
#[unsafe(no_mangle)]
pub extern "win64" fn muninn_iocp_forget(handle: Handle) {
    forget(handle);
    crate::handles::forget_flags(handle);
}

/// The link for a handle, made if `make`. Called with `LINK_LOCK` held.
fn link(handle: Handle, make: bool) -> Option<&'static Link> {
    if let Some(l) = LINK_TABLE.iter().find(|l| l.handle.load(Ordering::Relaxed) == handle as u64) {
        return Some(l);
    }
    if !make {
        return None;
    }
    let l = LINK_TABLE.iter().find(|l| l.handle.load(Ordering::Relaxed) == 0)?;
    l.port.store(0, Ordering::Relaxed);
    l.modes.store(0, Ordering::Relaxed);
    l.key.store(0, Ordering::Relaxed);
    l.pool_io.store(0, Ordering::Relaxed);
    l.handle.store(handle as u64, Ordering::Release);
    Some(l)
}

/// A duplicate's association is its original's: the port and key, the
/// completion modes, a thread-pool I/O object. Windows keeps them on the
/// file, which both handles name; here they are kept by handle, so the
/// duplicate is given a copy.
pub fn copy_link(from: Handle, to: Handle) {
    take(&LINK_LOCK);
    if let Some(l) = link(from, false) {
        let (port, modes, key, pool) = (
            l.port.load(Ordering::Relaxed),
            l.modes.load(Ordering::Relaxed),
            l.key.load(Ordering::Relaxed),
            l.pool_io.load(Ordering::Relaxed),
        );
        if let Some(n) = link(to, true) {
            n.key.store(key, Ordering::Relaxed);
            n.modes.store(modes, Ordering::Relaxed);
            n.pool_io.store(pool, Ordering::Relaxed);
            n.port.store(port, Ordering::Release);
        }
    }
    give(&LINK_LOCK);
}

/// Binds a handle to a thread-pool I/O object, for `CreateThreadpoolIo`.
/// False if the handle is already bound to a port or another object.
pub fn bind_pool_io(handle: Handle, object: u64) -> bool {
    take(&LINK_LOCK);
    let ok = match link(handle, true) {
        Some(l) if l.port.load(Ordering::Relaxed) == 0 && l.pool_io.load(Ordering::Relaxed) == 0 => {
            l.pool_io.store(object, Ordering::Release);
            true
        }
        _ => false,
    };
    give(&LINK_LOCK);
    ok
}

pub fn unbind_pool_io(object: u64) {
    take(&LINK_LOCK);
    for l in LINK_TABLE.iter() {
        if l.pool_io.load(Ordering::Relaxed) == object {
            l.pool_io.store(0, Ordering::Relaxed);
        }
    }
    give(&LINK_LOCK);
}

/// Where a finished operation on a handle is to be reported, beyond the
/// OVERLAPPED itself.
enum Destination {
    Nowhere,
    Port(&'static Port, u64),
    PoolIo(u64),
}

fn destination(handle: Handle) -> (Destination, u32) {
    take(&LINK_LOCK);
    let found = match link(handle, false) {
        Some(l) => {
            let modes = l.modes.load(Ordering::Relaxed);
            let port = l.port.load(Ordering::Relaxed);
            let pool = l.pool_io.load(Ordering::Relaxed);
            if port != 0 {
                (Destination::Port(&PORT_TABLE[port as usize - 1], l.key.load(Ordering::Relaxed)), modes)
            } else if pool != 0 {
                (Destination::PoolIo(pool), modes)
            } else {
                (Destination::Nowhere, modes)
            }
        }
        None => (Destination::Nowhere, 0),
    };
    give(&LINK_LOCK);
    found
}

/// Whether a finished operation on `handle` goes somewhere beyond its
/// OVERLAPPED - a completion port, or a thread pool's I/O object, which
/// on Windows is a completion port too. Such a handle cannot also take
/// an APC completion routine (`ReadFileEx`): Windows refuses that with
/// STATUS_INVALID_PARAMETER.
pub fn bound(handle: Handle) -> bool {
    !matches!(destination(handle).0, Destination::Nowhere)
}

/// Reports an overlapped operation on `handle` that has finished, the
/// way Windows reports one: the OVERLAPPED's status and count, its event
/// set (unless the handle skips that), and - for a success - a packet on
/// the handle's port or a callback for its thread-pool I/O object,
/// unless the handle skips completion on success or the event handle
/// has its low bit set (Windows' way of asking for no packet). Every
/// operation here has finished by the time it returns, so "finished" is
/// always "finished at once".
///
/// This is the hook `ReadFile`, `WriteFile` and the other overlapped
/// calls report through.
pub unsafe fn complete(handle: Handle, overlapped: *mut usize, status: u32, count: u64) {
    if overlapped.is_null() {
        return;
    }
    let (to, modes) = destination(handle);
    unsafe {
        overlapped.write_volatile(status as usize);
        overlapped.add(1).write_volatile(count as usize);
        let event = overlapped.add(3).read_volatile();
        if event & !1 != 0 && modes & SKIP_SET_EVENT == 0 {
            SetEvent((event & !1) as Handle);
        }
        let quiet = event & 1 != 0 || (status == 0 && modes & SKIP_PORT_ON_SUCCESS != 0) || status != 0;
        if quiet {
            return;
        }
    }
    deliver(to, overlapped as u64, status, count as u32);
}

fn deliver(to: Destination, overlapped: u64, status: u32, bytes: u32) -> bool {
    match to {
        Destination::Nowhere => false,
        Destination::Port(p, key) => post(p, Packet { key, overlapped, status, bytes }),
        Destination::PoolIo(object) => {
            crate::threadpool::io_completed(object, overlapped, status, bytes);
            true
        }
    }
}

/// The same hook for a library that fills in the OVERLAPPED and sets the
/// event itself (ws2_32): only the packet. 1 if one was posted. This one
/// is for what was done before its call returned.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn muninn_iocp_complete(
    handle: Handle, status: u32, bytes: u32, overlapped: *mut c_void,
) -> i32 {
    let (to, modes) = destination(handle);
    if status == 0 && modes & SKIP_PORT_ON_SUCCESS != 0 {
        return 0;
    }
    deliver(to, overlapped as u64, status, bytes) as i32
}

/// And for what was left pending: the port is told of it whatever the
/// handle says of successes, which is only of those known at once.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn muninn_iocp_complete_late(
    handle: Handle, status: u32, bytes: u32, overlapped: *mut c_void,
) -> i32 {
    deliver(destination(handle).0, overlapped as u64, status, bytes) as i32
}

// ---- the calls --------------------------------------------------------

/// `CreateIoCompletionPort`: a new port (no file, no existing port), a
/// new port with a handle associated (a file, no existing port), or a
/// handle associated with an existing port (both). A handle can be
/// associated with one port, once; asking again is ERROR_INVALID_PARAMETER,
/// as on Windows.
#[unsafe(no_mangle)]
pub extern "win64" fn CreateIoCompletionPort(
    file: Handle, existing: Handle, key: usize, concurrency: u32,
) -> Handle {
    let no_file = file as isize == -1;
    if no_file && !existing.is_null() {
        set_error(ERROR_INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    if file.is_null() {
        set_error(ERROR_INVALID_HANDLE);
        return core::ptr::null_mut();
    }
    let (port, made) = if existing.is_null() {
        let h = new_port(concurrency);
        if h.is_null() {
            return h;
        }
        (h, true)
    } else {
        if port_of(existing).is_none() {
            set_error(ERROR_INVALID_HANDLE);
            return core::ptr::null_mut();
        }
        (existing, false)
    };
    if no_file {
        return port;
    }
    let (slot, _) = port_of(port).unwrap();
    take(&LINK_LOCK);
    let ok = match link(file, true) {
        Some(l) if l.port.load(Ordering::Relaxed) == 0 && l.pool_io.load(Ordering::Relaxed) == 0 => {
            l.key.store(key as u64, Ordering::Relaxed);
            l.port.store(slot as u32 + 1, Ordering::Release);
            true
        }
        Some(_) => {
            set_error(ERROR_INVALID_PARAMETER);
            false
        }
        None => {
            set_error(ERROR_NOT_ENOUGH_MEMORY);
            false
        }
    };
    give(&LINK_LOCK);
    if !ok {
        if made {
            close(port);
        }
        return core::ptr::null_mut();
    }
    port
}

/// `PostQueuedCompletionStatus`: a packet of the program's own.
#[unsafe(no_mangle)]
pub extern "win64" fn PostQueuedCompletionStatus(
    port: Handle, bytes: u32, key: usize, overlapped: *mut c_void,
) -> i32 {
    let Some((_, p)) = port_of(port) else {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    if !post(p, Packet { key: key as u64, overlapped: overlapped as u64, status: 0, bytes }) {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    1
}

/// `GetQueuedCompletionStatus`. A packet for an operation that failed is
/// returned with FALSE, its OVERLAPPED non-null and the operation's
/// error; a timeout is FALSE with a null OVERLAPPED and WAIT_TIMEOUT.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetQueuedCompletionStatus(
    port: Handle, bytes: *mut u32, key: *mut usize, overlapped: *mut *mut c_void, ms: u32,
) -> i32 {
    unsafe {
        if bytes.is_null() || key.is_null() || overlapped.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        let Some((_, p)) = port_of(port) else {
            *overlapped = core::ptr::null_mut();
            set_error(ERROR_INVALID_HANDLE);
            return 0;
        };
        let mut got = [Packet { key: 0, overlapped: 0, status: 0, bytes: 0 }];
        match wait_packets(p, &mut got, ms, false) {
            Waited::Got(_) => {
                let packet = got[0];
                *bytes = packet.bytes;
                *key = packet.key as usize;
                *overlapped = packet.overlapped as *mut c_void;
                if packet.status != 0 {
                    set_error(dos_error(packet.status));
                    return 0;
                }
                1
            }
            Waited::TimedOut => {
                *overlapped = core::ptr::null_mut();
                set_error(WAIT_TIMEOUT);
                0
            }
            Waited::Closed | Waited::Apc => {
                *overlapped = core::ptr::null_mut();
                set_error(ERROR_ABANDONED_WAIT_0);
                0
            }
        }
    }
}

/// Reports an overlapped operation on a pipe: like `complete`, and `later`
/// for one that was left pending, which is always told to the port - a
/// failure too, and whatever the handle says of successes.
pub unsafe fn report(handle: Handle, overlapped: *mut usize, status: u32, count: u32, later: bool) {
    let (to, modes) = destination(handle);
    unsafe {
        let event = overlapped.add(3).read_unaligned();
        overlapped.add(1).write_volatile(count as usize);
        overlapped.write_volatile(status as usize);
        if event & !1 != 0 && (later || modes & SKIP_SET_EVENT == 0) {
            SetEvent((event & !1) as Handle);
        }
        if event & 1 != 0 || (!later && status == 0 && modes & SKIP_PORT_ON_SUCCESS != 0) {
            return;
        }
    }
    deliver(to, overlapped as u64, status, count);
}

/// The error a failed operation's status means, for the ones the I/O
/// here can end with.
pub(crate) fn dos_error(status: u32) -> u32 {
    match status {
        0xC000_0011 => 38,  // STATUS_END_OF_FILE: ERROR_HANDLE_EOF
        0xC000_0120 => 995, // STATUS_CANCELLED: ERROR_OPERATION_ABORTED
        0xC000_0008 => ERROR_INVALID_HANDLE,
        s => RtlNtStatusToDosError(s as i32),
    }
}

/// `OVERLAPPED_ENTRY`.
#[repr(C)]
struct Entry {
    key: u64,
    overlapped: u64,
    internal: u64,
    bytes: u32,
}

/// `GetQueuedCompletionStatusEx`: up to `count` packets in one call.
/// Alertable, it also returns - FALSE, nothing removed, with
/// WAIT_IO_COMPLETION - when it ran APCs.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn GetQueuedCompletionStatusEx(
    port: Handle, entries: *mut c_void, count: u32, removed: *mut u32, ms: u32, alertable: i32,
) -> i32 {
    unsafe {
        if entries.is_null() || count == 0 || removed.is_null() {
            set_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        *removed = 0;
        let Some((_, p)) = port_of(port) else {
            set_error(ERROR_INVALID_HANDLE);
            return 0;
        };
        let mut got = [Packet { key: 0, overlapped: 0, status: 0, bytes: 0 }; 64];
        let room = (count as usize).min(got.len());
        match wait_packets(p, &mut got[..room], ms, alertable != 0) {
            Waited::Got(n) => {
                let out = entries as *mut Entry;
                for (i, packet) in got[..n].iter().enumerate() {
                    out.add(i).write_unaligned(Entry {
                        key: packet.key,
                        overlapped: packet.overlapped,
                        internal: packet.status as u64,
                        bytes: packet.bytes,
                    });
                }
                *removed = n as u32;
                1
            }
            Waited::TimedOut => {
                set_error(WAIT_TIMEOUT);
                0
            }
            Waited::Apc => {
                set_error(crate::apc::WAIT_IO_COMPLETION);
                0
            }
            Waited::Closed => {
                set_error(ERROR_ABANDONED_WAIT_0);
                0
            }
        }
    }
}

/// `SetFileCompletionNotificationModes`: whether a success returned at
/// once still queues a packet, and whether the file's own handle is
/// signalled (here: whether the OVERLAPPED's event is set).
#[unsafe(no_mangle)]
pub extern "win64" fn SetFileCompletionNotificationModes(file: Handle, flags: u8) -> i32 {
    if file.is_null() || file as isize == -1 {
        set_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    if flags as u32 & !(SKIP_PORT_ON_SUCCESS | SKIP_SET_EVENT) != 0 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    take(&LINK_LOCK);
    let ok = match link(file, true) {
        Some(l) => {
            l.modes.store(flags as u32, Ordering::Release);
            true
        }
        None => false,
    };
    give(&LINK_LOCK);
    if !ok {
        set_error(ERROR_NOT_ENOUGH_MEMORY);
    }
    ok as i32
}

// ---- IoRing ------------------------------------------------------------
//
// Windows 11's I/O ring: a submission and completion queue shared with
// the kernel, which DirectStorage uses when it is there and goes around
// when it is not. It is not here - the kernel has no such queue - so
// asking for its capabilities says so, the documented way, and
// DirectStorage takes its other path. The rest are only ever reached
// with a ring that could not have been made.

const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;

/// `QueryIoRingCapabilities`: E_NOTIMPL, with the capabilities zeroed -
/// `IORING_VERSION_INVALID` and no operations - for a caller that reads
/// them anyway.
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn QueryIoRingCapabilities(capabilities: *mut c_void) -> i32 {
    if !capabilities.is_null() {
        // IORING_CAPABILITIES: version, max version, submission and
        // completion queue sizes, feature flags - five 32-bit words.
        unsafe { core::ptr::write_bytes(capabilities as *mut u8, 0, 20) };
    }
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "win64" fn IsIoRingOpSupported(_ring: *mut c_void, _op: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "win64" fn CreateIoRing(
    _version: u32, _flags: u64, _submission: u32, _completion: u32, ring: *mut *mut c_void,
) -> i32 {
    if !ring.is_null() {
        unsafe { *ring = core::ptr::null_mut() };
    }
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "win64" fn GetIoRingInfo(_ring: *mut c_void, _info: *mut c_void) -> i32 {
    E_INVALIDARG
}

#[unsafe(no_mangle)]
pub extern "win64" fn SubmitIoRing(_ring: *mut c_void, _wait: u32, _ms: u32, _submitted: *mut u32) -> i32 {
    E_INVALIDARG
}

#[unsafe(no_mangle)]
pub extern "win64" fn CloseIoRing(_ring: *mut c_void) -> i32 {
    E_INVALIDARG
}

#[unsafe(no_mangle)]
pub extern "win64" fn PopIoRingCompletion(_ring: *mut c_void, _cqe: *mut c_void) -> i32 {
    E_INVALIDARG
}

#[unsafe(no_mangle)]
pub extern "win64" fn SetIoRingCompletionEvent(_ring: *mut c_void, _event: Handle) -> i32 {
    E_INVALIDARG
}

#[unsafe(no_mangle)]
pub extern "win64" fn BuildIoRingCancelRequest(
    _ring: *mut c_void, _file: *const c_void, _op: usize, _user: usize,
) -> i32 {
    E_INVALIDARG
}

#[unsafe(no_mangle)]
pub extern "win64" fn BuildIoRingReadFile(
    _ring: *mut c_void, _file: *const c_void, _buffer: *const c_void,
    _size: u32, _offset: u64, _user: usize, _flags: u32,
) -> i32 {
    E_INVALIDARG
}

#[unsafe(no_mangle)]
pub extern "win64" fn BuildIoRingRegisterFileHandles(
    _ring: *mut c_void, _count: u32, _handles: *const Handle, _user: usize,
) -> i32 {
    E_INVALIDARG
}

#[unsafe(no_mangle)]
pub extern "win64" fn BuildIoRingRegisterBuffers(
    _ring: *mut c_void, _count: u32, _buffers: *const c_void, _user: usize,
) -> i32 {
    E_INVALIDARG
}

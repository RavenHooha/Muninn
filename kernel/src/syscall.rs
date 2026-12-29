//! The boundary. Ring 3 asks, ring 0 decides.
//!
//! `syscall` is a deliberately thin instruction: it loads CS and SS
//! from a register, puts the return address in rcx and the flags in
//! r11, and jumps. It does not switch stacks, it does not save
//! anything, and it does not touch the page tables. Everything that
//! makes the transition safe is in the stub below, and anything the
//! stub forgets is a hole straight into the kernel.
//!
//! Two things are deliberately not done yet, and both arrive with real
//! processes rather than one program:
//!
//! - One program at a time. The boundary and the address space are
//!   per-process; the scheduler is not, so nothing yet decides which
//!   of several programs holds a core.
//! - `alloc` hands out of a region mapped when the program was
//!   loaded, and there is no `free`. Allocating a frame inside a
//!   system call needs the frame allocator reachable from one, which
//!   means making it global - a real change, and not one to make as a
//!   side effect of wanting `alloc` to work.

use core::sync::atomic::{AtomicU64, Ordering};
use x86_64::registers::model_specific::{Efer, EferFlags, LStar, SFMask, Star};
use x86_64::registers::rflags::RFlags;
use x86_64::VirtAddr;

/// How many calls have come across the boundary.
pub static CALLS: AtomicU64 = AtomicU64::new(0);

/// The program's general registers, as the stub leaves them: the first
/// fifteen words of the trap frame it builds (`interrupts::Frame`), in
/// the same order. The rest of that frame - the mark, `rip`, the
/// selectors, `rflags` and `rsp` - sits just above.
#[repr(C)]
pub struct Regs {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    /// The flags to restore. `syscall` put them here; `sysret` takes
    /// them back out.
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    /// The address to return to, for the same reason.
    pub rcx: u64,
    pub rbx: u64,
    /// In on the way across: which call. Out: the answer.
    pub rax: u64,
}

/// The numbers. Small and stable; this is an interface.
pub const SYS_EXIT: u64 = 0;
pub const SYS_WRITE: u64 = 1;
pub const SYS_YIELD: u64 = 2;
pub const SYS_ALLOC: u64 = 3;
pub const SYS_UPTIME: u64 = 4;
pub const SYS_OPEN: u64 = 5;
pub const SYS_READ: u64 = 6;
pub const SYS_CLOSE: u64 = 7;
pub const SYS_SIZE: u64 = 8;
pub const SYS_SEEK: u64 = 9;
/// `spawn(entry, arg, stack)` - a thread in this process, or REFUSED.
/// `stack` is how many bytes of stack it wants; zero means what the
/// program's image asks for, as `CreateThread` means by zero.
pub const SYS_SPAWN: u64 = 10;
/// `joined(which)` - whether a thread has finished.
pub const SYS_JOINED: u64 = 11;
/// `leave()` - this thread is done; the process is not.
pub const SYS_LEAVE: u64 = 12;
/// `run(name, len)` - start another program, or REFUSED.
pub const SYS_RUN: u64 = 13;
/// `stat(name, len)` - 1 for a directory, 0 for a file, REFUSED if
/// there is nothing of that name. A program uses this to test existence
/// and to tell the two apart, and answering "file" for everything makes
/// every check for a directory wrong.
pub const SYS_STAT: u64 = 14;
/// `remove(name, len)` - 0 on success.
pub const SYS_REMOVE: u64 = 15;
/// `mkdir(name, len)` - 0 on success.
pub const SYS_MKDIR: u64 = 16;
/// `rename(from, from_len, to)` - 0 on success. The new name is
/// NUL-terminated and measured here, because three lengths will not fit
/// alongside three pointers.
pub const SYS_RENAME: u64 = 17;
/// `append(name, len, data, data_len)` - adds to the end, creating the
/// file if there is none. Four arguments, so the data pointer and its
/// length go in the fourth and fifth registers.
pub const SYS_APPEND: u64 = 18;
/// `entry(dir, len, index, into)` - the nth thing in a directory,
/// written into a caller's buffer as a name, a size and a flag.
///
/// By index rather than by handle, which is unusual and deliberate: a
/// handle would mean the kernel keeping a cursor per program and
/// cleaning it up when the program dies. An index means the caller keeps
/// its own place and the kernel keeps nothing. The cost is that listing
/// a directory is quadratic in its length, which for a directory nothing
/// here fills with thousands of files is a cost nobody pays.
pub const SYS_ENTRY: u64 = 19;
/// `status(thread)` - what the program that thread ran exited with.
pub const SYS_STATUS: u64 = 20;
/// `unshare(handle)` - drops a handle. The frames go back with the last
/// of them, not with the first.
pub const SYS_UNSHARE: u64 = 23;
/// `pipe()` - a pipe's two ends, the read end in the low 32 bits and the
/// write end in the high ones.
pub const SYS_PIPE: u64 = 24;
/// `write_to(handle, ptr, len)` - a write that says where.
///
/// `write` has no handle: it goes to the console, which was the only
/// place anything could write. This one takes a handle so a program's
/// output can be a pipe, which is what a shell pipeline is.
pub const SYS_WRITE_TO: u64 = 25;
/// `std(which)` - what this program's standard input, output or error
/// is, as its parent chose. Zero means the console.
pub const SYS_STD: u64 = 26;
/// `descriptor(what, which, handle)` - the process's own table of
/// descriptors, which a child inherits.
///
/// `what` is 0 to read one, 1 to set one, 2 to take the first free one.
/// Three operations in one call rather than three calls, because they
/// are one table and splitting them would make three numbers to keep in
/// step with the runtime that uses them.
pub const SYS_DESCRIPTOR: u64 = 27;
/// `map(at, bytes, commit)` - address space, and pages in it.
///
/// What `VirtualAlloc` is. Separate from the heap because the two mean
/// different things: the heap is a run of pages a program subdivides,
/// this is the program asking for pages directly.
pub const SYS_MAP: u64 = 28;
/// `window(what, a, b, c)` - a rectangle of the screen a program owns.
///
/// `what` is 0 to make one, 1 to ask where its buffer is and how big,
/// 2 to show or hide it, 3 to put it on the screen. One call rather
/// than four, because they are one object and four numbers would be
/// four things to keep in step with the library that uses them.
pub const SYS_WINDOW: u64 = 29;
/// `key()` - a character that has been typed, or zero.
///
/// Does not wait. `read` on the console waits for a whole line, which is
/// right for a program reading input and wrong for one drawing frames:
/// a window's message loop asks what has happened and carries on either
/// way.
pub const SYS_KEY: u64 = 30;
/// `truncate(name, len)` - empty a file, or make an empty one.
pub const SYS_TRUNCATE: u64 = 31;
/// `glyph(char, into, max)` - one character's shape, one intensity byte
/// a pixel, with the width in the low 32 bits of the answer and the
/// height in the high ones. With a null buffer it reports the size of a
/// character cell and writes nothing.
pub const SYS_GLYPH: u64 = 32;
/// `rest(what, which)` - give up the core until something happens.
///
/// `what` 0 waits for a thread to finish, 1 waits for a number of
/// milliseconds. Both used to be a spin: `WaitForSingleObject` asked
/// whether a thread was done in a loop, and `Sleep` watched the clock -
/// so a program that waited held the processor for as long as it waited.
pub const SYS_REST: u64 = 33;
/// `clone(handle)` - a second handle on the same thing, closed
/// independently of the first.
///
/// What `DuplicateHandle` is, and what `dup2` needs: two descriptors
/// naming one pipe end must hold two handles, or closing either closes
/// both. A pipe end, a socket or an open file, told apart by the number;
/// a file mapping's handle has numbers that overlap files', and is
/// `SYS_SECTION`'s. REFUSED for a number that names none of the caller's
/// - anything else used to come back unchanged, which is a "duplicate"
/// whose close closes the original.
pub const SYS_CLONE: u64 = 34;
/// `section(op, a, b)` - handles on memory two processes can both see
/// (`shm.rs`). A failure is `vm::FAILED` with the Win32 error in it.
///
/// `op` 0 makes one, or takes a handle on one there by that name, from a
/// `SectionAsk` at `a`, which it answers in; 1 only opens one by name, so
/// that a program which meant to open is not given a new one of zeroes;
/// 2 duplicates handle `a`, allowing `b` or, with bit 32 of it set, the
/// same; 3 says what handle `a` is, to a `SectionIs` at `b`; 4 settles one
/// just filled as protection `b` with, in its high half, what `a` is then
/// to allow - less than it was made with, never more. A view of one
/// is `vm::OP_VIEW`, and `SYS_UNSHARE` closes a handle.
pub const SYS_SECTION: u64 = 110;

#[repr(C)]
#[derive(Clone, Copy)]
struct SectionAsk {
    name: u64,
    /// Zero for one with no name.
    name_len: u64,
    bytes: u64,
    /// The page protection, and the SEC_ flags.
    how: u32,
    /// What the handle is to allow.
    access: u32,
    /// What its descriptor grants to later comers.
    grant: u32,
    /// Answered: whether it was there already.
    existed: u32,
    /// Answered: the handle, and how many bytes of memory there are.
    handle: u64,
    size: u64,
}

#[repr(C)]
struct SectionIs {
    bytes: u64,
    size: u64,
    how: u32,
    access: u32,
}

fn section_call(op: u64, a: u64, b: u64) -> Result<u64, u32> {
    use crate::shm;
    const ERROR_INVALID_PARAMETER: u32 = 87;
    const ERROR_NOACCESS: u32 = 998;
    let p = crate::process::current().ok_or(shm::ERROR_INVALID_HANDLE)?;
    match op {
        0 | 1 => {
            let room = core::mem::size_of::<SectionAsk>() as u64;
            if !crate::user::readable(a, room) || !crate::user::writable(a, room) {
                return Err(ERROR_NOACCESS);
            }
            let mut ask = unsafe { (a as *const SectionAsk).read_unaligned() };
            let name = match ask.name_len {
                0 => None,
                n => Some(name_from_user(ask.name, n).ok_or(ERROR_INVALID_PARAMETER)?),
            };
            let (region, size, existed) = if op == 0 {
                let made = shm::Made { bytes: ask.bytes, how: ask.how, grant: ask.grant };
                shm::create(name.as_deref(), made, ask.access)?
            } else {
                let (region, size) = shm::open(&name.ok_or(ERROR_INVALID_PARAMETER)?, ask.access)?;
                (region, size, true)
            };
            // A number in this process's own table: what the program is
            // given names a region only here.
            ask.handle = p.add_mapping(crate::process::Held { region, access: ask.access });
            ask.size = size;
            ask.existed = existed as u32;
            unsafe { (a as *mut SectionAsk).write_unaligned(ask) };
            Ok(0)
        }
        2 => p.duplicate_mapping(a, (b >> 32 == 0).then_some(b as u32)),
        3 => {
            let held = p.mapping(a).ok_or(shm::ERROR_INVALID_HANDLE)?;
            let (made, size) = shm::made(held.region).ok_or(shm::ERROR_INVALID_HANDLE)?;
            if !crate::user::writable(b, core::mem::size_of::<SectionIs>() as u64) {
                return Err(ERROR_NOACCESS);
            }
            let is = SectionIs { bytes: made.bytes, size, how: made.how, access: held.access };
            unsafe { (b as *mut SectionIs).write_unaligned(is) };
            Ok(0)
        }
        4 => p.settle_mapping(a, b as u32, (b >> 32) as u32).map(|_| 0),
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}
/// `handler(what, address)` - the program's own exception dispatcher.
///
/// `what` 0 registers it, 1 says a dispatch has finished, 2 says nothing
/// wanted the exception. Without the second, a program that handles four
/// faults is treated as one whose handler is itself faulting, which is
/// the only way to tell those apart from here. Without the third, an
/// exception nobody caught would end the program quietly and the fault
/// report - the one with the call stack in it - would never be printed.
pub const SYS_HANDLER: u64 = 35;
/// `unwind(context, out)` - one frame, from the program's own tables.
///
/// What `RtlVirtualUnwind` does. The parsing stays in the kernel because
/// it was already here for fault reports and because a program whose
/// tables are corrupt should get a refusal rather than a kernel that
/// followed them; the deciding - which handler to call, where to
/// transfer - is ring 3's, because it means running the program's code.
pub const SYS_UNWIND: u64 = 36;
/// `self()` - which thread is asking.
///
/// `GetCurrentThreadId` answered 1 for every thread, which is fine until
/// something keys on it. The C++ runtime does: the exception a `throw;`
/// re-throws is the one *this* thread is handling, and with one id for
/// all of them two threads in catch blocks would rethrow each other's.
///
/// One higher than the thread's handle, so that zero can mean "could not
/// tell" rather than naming the first thread. The handle rather than the
/// slot, because a slot is reused once its thread finishes and names a
/// different thread on every core: a thread that inherited a slot must
/// not be mistaken for the one that held a lock before it, and the id
/// `CreateThread` reports for a thread - its handle plus one - must be
/// the id that thread then sees for itself.
pub const SYS_SELF: u64 = 37;
/// `module(at)` - the base of the image an address is in, or zero.
///
/// A C++ throw carries the image its type tables are offsets into,
/// because the thing thrown and the thing catching need not be in the
/// same image - a library throws `std::out_of_range` and a program
/// catches it. `_CxxThrowException` used to fill that in with the
/// program's base because that was the only one it knew, which is right
/// exactly until something else throws.
pub const SYS_MODULE: u64 = 38;

// Sockets. Deliberately not shaped like either API that will ask for
// one: no `WSAStartup`, no `errno`, no `sockaddr`. A front end turns
// its own vocabulary into these and nothing of it shows through.
///
/// Every one that takes a handle answers with why it could not as a
/// number just under `u64::MAX - 1000` (`socket::Fault`), which no count
/// or handle can be. "Not to wait" is a wish: a call on a socket set
/// never to wait does not either way, and says `WouldBlock`.
/// `socket(stream)` - one, of the kind asked for.
pub const SYS_SOCKET: u64 = 39;
/// `connect(handle, address, port, how)`. The address is four bytes in a
/// word, most significant first, which is how it is written down. `how`
/// bit 0 does not wait for the handshake: it goes on by itself.
pub const SYS_CONNECT: u64 = 40;
/// `send(handle, bytes, length, how, ms)`. How many went, which is all
/// of them unless `how` bit 0 says not to wait. Bit 1 with it: that
/// there is room again later is not news. `ms` is the longest to wait
/// for room, 0 for as long as it takes.
pub const SYS_SEND: u64 = 41;
/// `recv(handle, into, length, how, ms)`. Zero means the other end
/// finished. `how` bit 0 does not wait, bit 1 leaves what it read.
pub const SYS_RECV: u64 = 42;
/// `shut(handle)` - closes one handle on a socket: 0 when the socket
/// closed with it, 1 when a duplicate still holds it open.
pub const SYS_SHUT: u64 = 43;
/// `resolve(name, length, into)` - a name to four bytes.
pub const SYS_RESOLVE: u64 = 44;
/// `bind(handle, port, address)`, port 0 for any that is free.
pub const SYS_BIND: u64 = 45;
/// `listen(handle, backlog)`.
pub const SYS_LISTEN: u64 = 46;
/// `accept(handle, how, ms)` - a socket for whoever came. `how` bit 0
/// does not wait.
pub const SYS_ACCEPT: u64 = 47;
/// `netinfo(which)` - this machine's address, its gateway, its mask or
/// its resolver, its card's hardware address or the card's state, as
/// one word (`net::info` says which is which). For a program that wants
/// to report them.
pub const SYS_NETINFO: u64 = 48;

/// `registry(operation, request)` - the whole of it through one call.
///
/// One call rather than ten because the arguments are the same every
/// time: a path, a value name, a buffer, and lengths both ways. They go
/// in a structure the caller owns, which is also how `RegQueryValueEx`
/// is shaped - it is handed a buffer and a length and writes back how
/// much it needed.
pub const SYS_REGISTRY: u64 = 49;

/// `mouse()` - where the pointer is over this program's window, and
/// which buttons are down, as one packed word. Zero when the program
/// has no window on the glass or the pointer is elsewhere.
pub const SYS_MOUSE: u64 = 50;
/// Libraries at run time: 0 loads one by name (or finds it), 1 finds
/// one by name without loading, 2 finds a function by name in one.
pub const SYS_LIBRARY: u64 = 51;
/// A line for the serial log and nothing else: a program's diagnostic
/// that must never land in its output, which may be a pipe someone is
/// hashing.
pub const SYS_LOG: u64 = 52;
/// A socket's readiness, taking nothing: bit 63 set when the handle is
/// a live socket, bit 62 when connected, bit 61 when the other end has
/// finished, and the bytes waiting in the low 32.
pub const SYS_SOCKREADY: u64 = 53;
/// The graphics card, for a program (kernel/src/gpu.rs). `rdi` is the
/// operation: 0 open, 1 memory (bytes, where to write the program and
/// card addresses), 2 free (program address), 3 submit (card address,
/// words) giving a fence, 4 wait (fence, milliseconds), 5 close, 6 the
/// class-engine ids for SET_OBJECT (where to write the 3D and copy ids),
/// 7 a window's swapchain into the channel (window, where to write its
/// shape), 8 acquire (window, milliseconds), 9 present (window, fence,
/// mode and image packed).
pub const SYS_GPU: u64 = 54;
/// How many `SYS_UPTIME` counts make a second: the processor's
/// time-stamp counter, as the kernel calibrated it at boot. Before this,
/// programs assumed three gigahertz - and on the laptop, whose counter
/// runs about ten percent faster, every Windows timer ran fast with it.
pub const SYS_CLOCK_HZ: u64 = 55;
/// `wallclock(0)` - the battery-backed clock at boot, in seconds since
/// 1970, or 0 when it could not be read; `wallclock(1)` - the
/// `SYS_UPTIME` count at that moment. Together they are the date: what
/// `GetSystemTimeAsFileTime` reports, and what a certificate's validity
/// is checked against.
pub const SYS_WALLCLOCK: u64 = 56;
/// `address(size, at, value)` - sleep while a word of memory holds a
/// value; `address(0, at)` - wake everything sleeping on it.
///
/// What `WaitOnAddress` and `WakeByAddress*` are, and so what every
/// critical section, slim reader/writer lock, condition variable, event
/// and semaphore in `kernel32` waits through. They polled: a waiter
/// yielded and looked again, so a program with six threads parked on
/// condition variables - which is DXVK at rest - kept the core busy
/// handing it round six threads with nothing to do.
///
/// `size` is 1, 2, 4 or 8, and the word must be aligned to it. The
/// sleep is armed before the word is read, so a wake that lands between
/// the read and the sleep cancels the sleep rather than being lost. It
/// returns after a wake, or after the scheduler's one-millisecond
/// backstop; either way the caller reads the word again and decides,
/// which is also how a timeout is kept - ring 3 holds the deadline.
/// Returns 1 if the word already differed, 0 if it slept.
///
/// Numbered well clear of the last call so that a call added on another
/// branch at 56 does not collide with this one.
pub const SYS_ADDRESS: u64 = 60;
/// `suspend(thread, more)`: raise (more = 1) or lower (0) a thread's
/// suspend count, and return the count before - `SuspendThread` and
/// `ResumeThread`. `u64::MAX` names the calling thread. Only a thread of
/// the caller's own process; anything else is refused.
///
/// Raising another thread's count does not return until that thread has
/// stopped: off the processor, in the kernel, with its registers in its
/// trap frame and its vector registers saved (`thread::hold_still`). A
/// count past 127 is `TOO_SUSPENDED`, Windows' limit.
pub const SYS_SUSPEND: u64 = 61;
/// What `suspend` answers for a count already at the limit, which
/// kernel32 reports as ERROR_SIGNAL_REFUSED.
pub const TOO_SUSPENDED: u64 = u64::MAX - 1;
/// `context(thread, write, at)`: another thread's registers, as the
/// Windows CONTEXT at `at` (1232 bytes, sixteen-byte aligned) asks for
/// them by its ContextFlags - read into it (`write = 0`) or written from
/// it (`write = 1`). The thread is held still for the length of the call
/// whether or not it was suspended, the way Windows' own call is. Only a
/// thread of the caller's process, and not the caller itself, which
/// kernel32 answers in ring 3 (it is `RtlCaptureContext`). 0 when done;
/// REFUSED for a handle that names none of the caller's threads (another
/// process's answer the same, running or finished),
/// `BAD_CONTEXT` for a CONTEXT that is not readable and writable or not
/// aligned, `THREAD_GONE` for a thread that has finished, and
/// `BAD_VALUES` for a write whose `Rip` or `Rsp` is not a user address.
///
/// Numbered far from the rest so a call added on another branch does
/// not land on it.
pub const SYS_CONTEXT: u64 = 92;
/// `terminate(thread, code)` - tell a thread of the caller's process to
/// end with this exit code, the caller itself included. 0 when told,
/// whether or not it has ended yet; REFUSED for a handle that names none of
/// the caller's threads.
pub const SYS_TERMINATE: u64 = 93;
pub const BAD_CONTEXT: u64 = u64::MAX - 1;
pub const THREAD_GONE: u64 = u64::MAX - 2;
pub const BAD_VALUES: u64 = u64::MAX - 3;
/// `fileinfo(what, path, len, into)`, about a path:
///
/// - `what = 0`: 48 bytes into `into` - FILE_ATTRIBUTE_* bits at 0, flags
///   at 4 (bit 0 a directory, bit 1 on a read-only volume), the size at
///   8, then four FILETIMEs: created 16, written 24, accessed 32,
///   changed 40 (zero where the volume keeps none). REFUSED if nothing
///   is there.
/// - `what = 1`: whether the path could be changed - 1 yes, 0 no
///   because it is on the read-only Windows volume, REFUSED if neither
///   it nor its directory is anywhere. kernel32 asks this after a write
///   was refused, to give the reason Windows would give.
///
/// Numbered far from the others for the same reason as SYS_ADDRESS, and
/// clear of 70, which the address-space work took for `SYS_VM` on another
/// branch at the same time.
pub const SYS_FILEINFO: u64 = 74;
/// `fopen(path, len, args)` - a file opened the way `CreateFile` opens
/// one. `args` points at four u32s: the access (`vfs::READ`, `WRITE`,
/// `APPEND`, `DELETE`), the sharing allowed to others (FILE_SHARE_*),
/// the disposition (CREATE_NEW .. TRUNCATE_EXISTING, Windows' values)
/// and flags (`vfs::DELETE_ON_CLOSE`, `OVERLAPPED`, `WRITE_THROUGH`).
/// The handle, with bit 40 set if the file was already there; or an
/// error (`file_error`).
///
/// The file calls from 80 up answer a refusal with the Win32 error code
/// itself, as `u64::MAX - code`, so kernel32 can give a program the
/// reason Windows would - a sharing violation, a full disk - rather
/// than guessing one from REFUSED. Numbered clear of the others so a
/// call added on another branch does not collide.
pub const SYS_FOPEN: u64 = 80;
/// `write_at(handle, offset, data, len)` - bytes written at `offset`,
/// at the end if `offset` is `AT_END`, or at the handle's position
/// (which then moves past them) if it is `AT_POSITION`. How many were
/// written - all of them - or an error. A write at a stated offset also
/// moves the position, unless the handle was opened OVERLAPPED.
pub const SYS_WRITE_AT: u64 = 81;
/// `read_at(handle, offset, into, len)` - as `read`, at `offset` or, for
/// `AT_POSITION`, where the handle is.
pub const SYS_READ_AT: u64 = 82;
/// `set_len(handle, len)` - `SetEndOfFile`. 0 or an error.
pub const SYS_SET_LEN: u64 = 83;
/// `flush(handle)` - `FlushFileBuffers`: everything written is on the
/// medium when this returns. 0 or an error.
pub const SYS_FLUSH: u64 = 84;
/// `fctl(handle, what, arg)`: `what` 0 marks the open to delete its file
/// when it closes (arg 1) or unmarks it (arg 0); 1 opens the same file
/// again privately for a mapping and returns that handle; 2 returns the
/// handle's access bits, its flags shifted left 8, and bit 16 if its
/// volume cannot be written; 3 duplicates the handle.
pub const SYS_FCTL: u64 = 85;
/// `ran(which, of)` - cycles a program's thread has held a core since it
/// joined the program: `which` a thread, or u64::MAX for this one. With
/// `of` 1, all the program's threads, ended ones too. REFUSED for a thread
/// that has gone, or one that is not a program's.
pub const SYS_RAN: u64 = 86;
/// `functions(table, count, base)` - a function table for code the program
/// made, so a walk of its stack can cross it; `count` 0 forgets the one at
/// `table`. 0, or REFUSED.
pub const SYS_FUNCTIONS: u64 = 87;
/// `pipes(op, handle, a, b, c)` - everything about pipes but making an
/// anonymous one: see `pipe_call`. A refusal is the Win32 error under
/// `u64::MAX`.
pub const SYS_PIPES: u64 = 88;
/// `sendto(handle, bytes, length, address, port)` - one datagram to an
/// address written as `connect` takes one, with bit 16 of `port` set; or
/// without it to where the socket was connected. How many bytes went.
///
/// `send` after a `connect` does the same for one correspondent. It
/// cannot answer several: the connect and the send are two calls, and
/// another thread's connect can fall between them.
pub const SYS_SENDTO: u64 = 98;
/// `recvfrom(handle, into, length, how, who, ms)` - one datagram, and in
/// the eight bytes at `who` its sender: four of address, two of port
/// (low byte first), two of nothing. `how` as `recv`'s. The datagram's
/// whole length, which is more than `length` when it did not fit.
pub const SYS_RECVFROM: u64 = 99;
/// `sockstate(handle, into)` - how it stands, in sixteen words
/// (`socket::stands`).
pub const SYS_SOCKSTATE: u64 = 100;
/// `sockwait(into, room, ms)` - waits until something happens to any
/// socket the program watches, and writes which, by the numbers
/// `sockstate` gives them. How many; none when the time is up.
pub const SYS_SOCKWAIT: u64 = 101;
/// `socknews(handle, mask, how, into)` - what has happened to one, and
/// the faults that came with it, in four words (`socket::news`).
pub const SYS_SOCKNEWS: u64 = 102;
/// `sockset(handle, what, value)` - a setting (`socket::set`).
pub const SYS_SOCKSET: u64 = 103;
/// `sockend(handle, how)` - ends receiving (bit 0), sending (bit 1), or
/// the connection and not the socket (bit 2).
pub const SYS_SOCKEND: u64 = 104;
/// `acceptinto(listener, handle)` - `accept`, without waiting, into a
/// socket made for it.
pub const SYS_ACCEPTINTO: u64 = 105;
/// `write_at`'s and `read_at`'s offsets that are not offsets.
pub const AT_END: u64 = u64::MAX;
pub const AT_POSITION: u64 = u64::MAX - 1;

/// A refused file call's answer: the Win32 error under `u64::MAX`.
fn file_error(e: crate::vfs::Error) -> u64 {
    u64::MAX - e.win32() as u64
}

/// What a non-blocking receive returns when there is nothing yet.
pub const WOULD_BLOCK: u64 = u64::MAX - 1;

/// What a registry call is given. Laid out so that `advapi32` can build
/// one without the kernel knowing anything about `HKEY`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RegRequest {
    /// The whole path, including the root: `HKEY_LOCAL_MACHINE\...`.
    pub path: u64,
    /// The value's name, or where to write it when enumerating.
    pub name: u64,
    pub data: u64,
    /// In: how much room `name` has. Out: how much was written.
    pub name_length: u64,
    /// In: how much room `data` has. Out: how much there is.
    pub length: u64,
    pub kind: u32,
    pub index: u32,
}

/// A handle with this in its high byte is one end of a pipe. The low
/// bits are which open handle, not which pipe: two handles can name the
/// same end and be closed independently, which is what `dup` means and
/// what counting per pipe could not express.
pub const PIPE_MARK: u64 = 0x5000_0000;

/// A handle with this in its high byte is the sound device.
///
/// One device, one handle value, no table entry - because there is one
/// sound card and a second opener would get a second DMA engine
/// feeding the same converter, which is two drivers fighting over one
/// wire. Everything that makes a handle an object rather than a number
/// - duplication, independent closing, per-process ownership - is
/// deliberately absent until something needs it, and naming that here
/// is better than discovering it later.
///
/// It was 0x6000_0000 - the socket mark, and exactly the handle of the
/// first socket - so a `CloseHandle` of that socket drained and released
/// the sound card, and a `WriteFile` to it went to the loudspeaker.
pub const AUDIO_MARK: u64 = 0x6800_0000;

/// Whether a handle names the sound device.
pub fn is_audio(handle: u64) -> bool {
    handle & 0xFF00_0000 == AUDIO_MARK
}

/// Whether a name asks for it.
///
/// Three spellings, because two personalities spell it differently and
/// a program should not have to know which kernel it is talking to.
/// Windows reaches a device as `\\.\name`; everything else reaches it
/// as a path under `/dev`.
fn names_audio(name: &str) -> bool {
    let n = name.trim();
    n.eq_ignore_ascii_case("audio")
        || n.eq_ignore_ascii_case("/dev/audio")
        || n.eq_ignore_ascii_case("\\\\.\\audio")
}

/// Whether a handle is a pipe's at all.
pub fn is_pipe(handle: u64) -> bool {
    handle & 0xFF00_0000 == PIPE_MARK
}

/// The handle entry a pipe handle refers to.
pub fn pipe_slot(handle: u64) -> Option<usize> {
    if is_pipe(handle) {
        Some((handle & 0xFFFF) as usize)
    } else {
        None
    }
}

/// What a call returns when it will not do what was asked. Not an
/// errno - there is no errno yet, and inventing one before anything
/// needs to tell two failures apart is inventing it in the dark.
pub const REFUSED: u64 = u64::MAX;

/// The longest path a program may pass, in bytes of UTF-8.
///
/// This was 64, "long enough for anything FAT32 can hold" - which a
/// single long name is not, let alone a path of them: FAT's names run to
/// 255 UTF-16 units, and a game keeps its data four directories down
/// under names sixty characters long. Now it is what Windows allows a
/// `\\?\` path, 32 767 UTF-16 units, at the three bytes of UTF-8 the
/// widest of those units takes. Still a bound, so a bad length is refused
/// rather than walked; the length of each name within it is the
/// filesystem's to judge, and kernel32 has already judged it the way
/// Windows does.
pub const PATH_MAX: u64 = 32_767 * 3;

/// Records what the running program passed to exit.
///
/// On the process rather than in a static, so that two programs cannot
/// read each other's. The whole class of bug that produced today -
/// a heap cursor that did not reset, a GS base left behind - came from
/// state with no owner.
///
/// And ends the process, every thread of it: see `Process::end`.
fn record_exit(status: u64) {
    if let Some(p) = crate::process::current() {
        p.end(status);
    }
}

/// The way in.
///
/// It builds the same trap frame an interrupt from ring 3 leaves
/// (`interrupts::Frame`), at the same place - the top of this thread's
/// landing stack - so that a thread asleep in a system call can be
/// described and changed exactly like one preempted in the program:
/// `rcx` stands in the frame's `rip` slot and `r11` in its `rflags` slot,
/// because that is where `syscall` left them, and the user selectors
/// stand where the processor would have pushed them. `Regs` is the
/// frame's first fifteen words, which is what `dispatch` has always been
/// handed.
///
/// Two ways out. A frame nobody rewrote goes back with `sysret`, which
/// takes the return address and flags from `rcx` and `r11` - the same
/// values, still in their slots. A frame `SetThreadContext` rewrote is
/// marked `RESTORE_ALL` and goes back with `iretq`, every register as
/// written, `rcx` and `r11` included; the frame's selectors and flags
/// were checked when it was written (`context::apply`).
#[unsafe(naked)]
unsafe extern "C" fn entry() {
    core::arch::naked_asm!(
        // GS is the first thing, because everything after it is read
        // through GS and ring 3 can set the GS base to zero just by
        // loading a selector into it. `swapgs` brings back the value
        // parked in KERNEL_GS_BASE, which ring 3 cannot reach at all.
        "swapgs",
        // The user's stack is not to be trusted and not to be used.
        // Park it and move to this thread's landing stack before
        // touching memory.
        "mov gs:[{user_rsp}], rsp",
        "mov rsp, gs:[{kernel_rsp}]",
        // And immediately into the frame, where it belongs.
        //
        // The slot in the per-core block is one word for the whole
        // processor. That is correct while one thread at a time can be
        // inside a system call and wrong the moment the call can be
        // left and re-entered by somebody else - and two programs
        // sharing a virtual layout makes the wrong value look like a
        // plausible one. A stack pointer belongs to the call that
        // owns it.
        "push {uss}",
        "push qword ptr gs:[{user_rsp}]",
        "push r11",
        "push {ucs}",
        "push rcx",
        "push -1",
        "push rax", "push rbx", "push rcx", "push rdx",
        "push rsi", "push rdi", "push rbp",
        "push r8", "push r9", "push r10", "push r11",
        "push r12", "push r13", "push r14", "push r15",
        "mov rdi, rsp",
        // Twenty-one pushes off a 16-aligned top leave it eight off; the
        // ABI wants the call made from a boundary.
        "sub rsp, 8",
        "call {dispatch}",
        "add rsp, 8",
        "cmp qword ptr [rsp + 15 * 8], -1",
        "jne 2f",
        "pop r15", "pop r14", "pop r13", "pop r12",
        "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rbp", "pop rdi", "pop rsi", "pop rdx",
        "pop rcx", "pop rbx", "pop rax",
        // Past the mark to the processor-shaped words, and back onto the
        // program's stack from this call's own frame, not a shared slot.
        "add rsp, 8",
        "mov rsp, [rsp + 24]",
        "swapgs",
        "sysretq",
        "2:",
        "pop r15", "pop r14", "pop r13", "pop r12",
        "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rbp", "pop rdi", "pop rsi", "pop rdx",
        "pop rcx", "pop rbx", "pop rax",
        "add rsp, 8",
        "swapgs",
        "iretq",
        user_rsp = const crate::percpu::OFF_USER_RSP,
        kernel_rsp = const crate::percpu::OFF_KERNEL_RSP,
        uss = const crate::user::USER_SS,
        ucs = const crate::user::USER_CS,
        dispatch = sym dispatch,
    )
}

/// A system call's name, for a report on a thread that is inside one.
/// The numbers are this kernel's own; a Linux program's are not these.
pub fn call_name(n: u64) -> &'static str {
    match n {
        SYS_EXIT => "exit", SYS_WRITE => "write", SYS_YIELD => "yield",
        SYS_ALLOC => "alloc", SYS_UPTIME => "uptime", SYS_OPEN => "open",
        SYS_READ => "read", SYS_CLOSE => "close", SYS_SIZE => "size",
        SYS_SEEK => "seek", SYS_SPAWN => "spawn", SYS_JOINED => "joined",
        SYS_LEAVE => "leave", SYS_RUN => "run", SYS_STAT => "stat",
        SYS_REMOVE => "remove", SYS_MKDIR => "mkdir", SYS_RENAME => "rename",
        SYS_APPEND => "append", SYS_ENTRY => "entry", SYS_STATUS => "status",
        SYS_SECTION => "section", SYS_UNSHARE => "unshare",
        SYS_PIPE => "pipe", SYS_WRITE_TO => "write_to", SYS_STD => "std",
        SYS_DESCRIPTOR => "descriptor", SYS_MAP => "map", SYS_WINDOW => "window",
        SYS_KEY => "key", SYS_TRUNCATE => "truncate", SYS_GLYPH => "glyph",
        SYS_REST => "rest", SYS_CLONE => "clone", SYS_HANDLER => "handler",
        SYS_UNWIND => "unwind", SYS_SELF => "self", SYS_MODULE => "module",
        SYS_SOCKET => "socket", SYS_CONNECT => "connect", SYS_SEND => "send",
        SYS_RECV => "recv", SYS_SHUT => "shut", SYS_RESOLVE => "resolve",
        SYS_BIND => "bind", SYS_LISTEN => "listen", SYS_ACCEPT => "accept",
        SYS_NETINFO => "netinfo", SYS_REGISTRY => "registry", SYS_MOUSE => "mouse",
        SYS_LIBRARY => "library", SYS_LOG => "log", SYS_SOCKREADY => "sockready",
        SYS_GPU => "gpu", SYS_CLOCK_HZ => "clock_hz", SYS_WALLCLOCK => "wallclock", SYS_ADDRESS => "address",
        SYS_SUSPEND => "suspend", SYS_TERMINATE => "terminate", SYS_CONTEXT => "context", SYS_FILEINFO => "fileinfo", crate::vm::SYS_VM => "vm",
        SYS_FOPEN => "fopen", SYS_WRITE_AT => "write_at", SYS_READ_AT => "read_at",
        SYS_SET_LEN => "set_len", SYS_FLUSH => "flush", SYS_FCTL => "fctl", SYS_RAN => "ran", SYS_FUNCTIONS => "functions",
        SYS_PIPES => "pipes", SYS_SENDTO => "sendto", SYS_RECVFROM => "recvfrom",
        SYS_SOCKSTATE => "sockstate", SYS_SOCKWAIT => "sockwait", SYS_SOCKNEWS => "socknews",
        SYS_SOCKSET => "sockset", SYS_SOCKEND => "sockend", SYS_ACCEPTINTO => "acceptinto",
        _ => "an unknown call",
    }
}

/// How a thread that is not running last came into the kernel from
/// ring 3, read off the top of its landing stack.
///
/// Every way in leaves the program's registers there, at the very top,
/// in one layout (`interrupts::Frame`): the system call stub switches to
/// the landing stack and builds it, and an interrupt or fault from ring
/// 3 has the processor switch to the same stack (the task state
/// segment's, which `install` keeps pointed at it) and push its five
/// words, the stub the rest. Anything the kernel does after that is
/// further down. So the top always holds the outermost entry - for a
/// thread asleep in a system call, that call.
///
/// Which it was is the frame's `error` slot: the system call stub marks
/// its own.
pub enum Entered {
    /// Inside a system call: which, its first three arguments, and every
    /// register the program had, which is enough to walk its stack
    /// exactly.
    Call { number: u64, args: [u64; 3], frame: crate::unwind::Frame },
    /// Interrupted while running in ring 3 - by the timer, almost always
    /// - with every register, now that the timer's stub saves them all.
    Interrupted { frame: crate::unwind::Frame },
}

pub fn entered(landing_top: u64) -> Option<Entered> {
    if landing_top == 0 || landing_top % 8 != 0 {
        return None;
    }
    // Kernel memory, the thread's own landing stack: always mapped.
    let f = unsafe { core::ptr::read_volatile(crate::interrupts::frame_on(landing_top)) };
    if f.cs != crate::user::USER_CS || f.ss != crate::user::USER_SS || f.rip == 0 {
        // Nothing has entered from ring 3 on this stack yet.
        return None;
    }
    let reg = f.numbered();
    let frame = crate::unwind::Frame { rip: f.rip, rsp: f.rsp, reg };
    if f.from_syscall() {
        return Some(Entered::Call { number: f.rax, args: [f.rdi, f.rsi, f.rdx], frame });
    }
    Some(Entered::Interrupted { frame })
}

/// Every system call, and then the question every call has to ask on
/// its way back out: is the program it is returning to still there?
///
/// A process ends as a whole - its own `exit` from any thread, or a stop
/// from outside - and the threads that were in the kernel at that moment
/// find out here, after finishing what they were doing rather than in
/// the middle of it. Finishing first is the point: a call holds locks
/// and half-written state, and leaving partway would leave those behind.
/// Out here it holds nothing, so leaving is the same act `exit` is.
///
/// A raw pointer, not a reference: the memory is shared with whoever
/// holds this thread for as long as the call runs (below).
extern "C" fn dispatch(r: *mut Regs) {
    let frame = r as *mut crate::interrupts::Frame;
    // The call runs on a copy of the registers that is this thread's
    // alone. From `came_from_user` until `park_while_suspended` hands it
    // back, the frame belongs to whoever is holding this thread - a
    // `SetThreadContext` from a sibling may rewrite it while the call is
    // asleep - and a call that read its arguments out of it after a
    // sleep would act on registers the program never passed: a buffer
    // checked as the program's, then written at an address somebody
    // else chose. So the arguments are taken here, once, before anyone
    // else can see the frame, and the frame is not touched again until
    // it is this thread's again.
    let mut call = unsafe { core::ptr::read(r) };
    crate::thread::came_from_user(frame);
    serve(&mut call);
    // And whether it is wanted back yet: a thread suspended - by another
    // thread, or by itself in this very call - waits here, holding
    // nothing, until it is resumed or its process ends; and nobody is
    // reading or writing its registers when this returns.
    crate::thread::park_while_suspended();
    // The frame is this thread's again. The answer goes in - unless a
    // SetThreadContext wrote the general registers while the call was
    // stopped, in which case they are what the program asked for and the
    // answer is not one of them.
    //
    // The answer is the only register a call gives back today; no call
    // rewrites the rest of its caller's frame (exceptions are delivered
    // from the fault path, which never publishes its frame, and `exit`
    // never comes back). A call that one day needs to must do it here,
    // after `park_while_suspended`, and not from inside `serve`.
    unsafe {
        if (*frame).error != crate::interrupts::REWRITTEN {
            (*frame).rax = call.rax;
        }
    }
    if crate::thread::leaving() {
        unsafe { end_here() }
    }
}

/// Leaves ring 3 for good from this thread, because its process is over,
/// or because another thread told this one to end (`thread::terminate`) -
/// which is `SYS_LEAVE` with somebody else's exit code.
///
/// What `exit` does after recording the status, for a thread that did
/// not call it. Callable from a system call or from an interrupt that
/// arrived from ring 3 - both run with interrupts off, on this thread's
/// landing stack, with this core's block active in GS.
///
/// # Safety
/// The current thread must be running a program, and be in the kernel
/// on the way back to it.
pub unsafe fn end_here() -> ! {
    if let Some(code) = crate::thread::told_to_end().filter(|_| !crate::process::ending()) {
        crate::thread::set_status(crate::thread::current_handle(), code as u64);
        crate::thread::finish_thread();
    }
    // As `exit` does: the kernel's block back in KERNEL_GS_BASE, since
    // the way out below does not pass the stub's `swapgs`.
    unsafe {
        x86_64::registers::model_specific::KernelGsBase::write(
            x86_64::VirtAddr::new(crate::percpu::block_address()),
        );
        leave_user()
    }
}

fn serve(r: &mut Regs) {
    crate::trace!(CallIn, r.rax, r.rcx, crate::thread::current_slot());
    let called = r.rax;
    CALLS.fetch_add(1, Ordering::Relaxed);

    // Which table this program is asking for. A Linux binary and one
    // of ours both arrive here with a number in `rax`, and the numbers
    // mean different things.
    if matches!(
        crate::process::current().map(|p| p.abi),
        Some(crate::process::Abi::Linux)
    ) {
        r.rax = linux(r);
        crate::trace!(CallOut, called, r.rcx, r.rax);
        return;
    }

    let began = crate::time::cycles();
    r.rax = match r.rax {
        SYS_EXIT => {
            // Put the kernel's own block back in KERNEL_GS_BASE before
            // anything else can happen.
            //
            // Every other system call leaves through the stub, whose
            // trailing `swapgs` does this. `exit` does not leave
            // through the stub - it jumps to where the kernel entered
            // ring 3 - so without this the register keeps holding the
            // dying program's thread block.
            //
            // With one program that was merely untidy, and was tidied
            // afterwards by the code that started it. With two it is a
            // window: a timer interrupt here switches to the other
            // thread, whose next system call swaps that thread block
            // in as though it were the kernel's, reads a kernel stack
            // pointer out of its StackBase field, and saves fifteen
            // registers onto the stack of the program it is serving.
            //
            // Interrupts are off for the whole of a system call, so
            // doing it here closes the window rather than narrowing
            // it.
            //
            // The whole process ends, not only this thread - which is
            // what `ExitProcess` means. Its other threads leave at their
            // next way back to ring 3; the thread that started the
            // program waits for them before anything is freed.
            record_exit(r.rdi);
            crate::user::stopped();
            // Nothing to return to. The program is over, and the kernel
            // picks up where it dropped into ring 3.
            unsafe { end_here() }
        }
        SYS_WRITE => write(r.rdi, r.rsi),
        SYS_YIELD => {
            crate::thread::yield_now();
            0
        }
        SYS_ALLOC => crate::user::alloc(r.rdi),
        SYS_UPTIME => crate::time::cycles(),
        SYS_ADDRESS => address_wait(r.rdi, r.rsi, r.rdx),
        SYS_WALLCLOCK => crate::clock::at_boot(r.rdi),
        SYS_CLOCK_HZ => match crate::time::hz() {
            0 => 3_000_000_000,
            hz => hz,
        },
        SYS_OPEN => open(r.rdi, r.rsi),
        // Descriptor zero is the console, not a file. A program that
        // opened nothing and reads from zero is asking for what was
        // typed, which is what every other system means by it.
        SYS_READ => {
            if let Some(h) = pipe_slot(r.rdi) {
                read_pipe(h, r.rsi, r.rdx)
            } else if r.rdi == 0 {
                unsafe { crate::user::read_console(r.rsi, r.rdx) }
            } else {
                read(r.rdi, r.rsi, r.rdx)
            }
        }
        SYS_CLOSE => {
            if is_audio(r.rdi) {
                // Drained and then stopped, because a program that
                // wrote a sound and closed the handle meant for the
                // sound to be heard. Stopping on the spot would cut
                // off up to a third of a second of it, and the program
                // has no way to know that or to wait.
                crate::sound::drain();
                crate::sound::release();
                return_zero()
            } else if let Some(h) = pipe_slot(r.rdi) {
                // A real close again, now that a handle is its own
                // object: two descriptors naming one end hold two
                // handles, so dropping one says nothing about the other.
                // This was a no-op for a while because counting per
                // process made every honest version of it wrong.
                if crate::pipe::close_handle(h) { return_zero() } else { REFUSED }
            } else if crate::vfs::close_by(r.rdi) {
                0
            } else {
                REFUSED
            }
        }
        SYS_SIZE => crate::vfs::size_ex(r.rdi).map_or(REFUSED, |n| n as u64),
        // A refusal is the reason, under u64::MAX (see SYS_FOPEN): a C
        // runtime opening a file seeks to one byte before the end and
        // needs ERROR_NEGATIVE_SEEK, by name, when the file is empty.
        SYS_SEEK => crate::vfs::seek_ex(r.rdi, r.rsi as i64, r.rdx as u32)
            .unwrap_or_else(file_error),
        SYS_FOPEN => fopen(r.rdi, r.rsi, r.rdx),
        SYS_WRITE_AT => write_at(r.rdi, r.rsi, r.rdx, r.r10),
        SYS_READ_AT => read_at(r.rdi, r.rsi, r.rdx, r.r10),
        SYS_SET_LEN => crate::vfs::set_len(r.rdi, r.rsi).map_or_else(file_error, |_| 0),
        SYS_FLUSH => crate::vfs::flush(r.rdi).map_or_else(file_error, |_| 0),
        SYS_FCTL => match r.rsi {
            0 => crate::vfs::set_delete_on_close(r.rdi, r.rdx != 0).map_or_else(file_error, |_| 0),
            1 => crate::vfs::reopen(r.rdi).unwrap_or_else(|| file_error(crate::vfs::Error::BadHandle)),
            2 => match crate::vfs::handle_info(r.rdi) {
                Some((access, flags, read_only)) => {
                    access as u64 | (flags as u64) << 8 | (read_only as u64) << 16
                }
                None => file_error(crate::vfs::Error::BadHandle),
            },
            3 => crate::vfs::duplicate(r.rdi).unwrap_or_else(|| file_error(crate::vfs::Error::BadHandle)),
            _ => file_error(crate::vfs::Error::Invalid),
        },
        // `run(name, len, line)` - the third argument is the command
        // line, which is a separate string from the file to load because
        // Windows treats them separately: a program can be told it was
        // invoked as something other than its own filename.
        SYS_RUN => match name_from_user(r.rdi, r.rsi) {
            Some(name) => {
                let line = if r.rdx == 0 {
                    name.clone()
                } else {
                    name_from_user(r.rdx, name_length(r.rdx)).unwrap_or_else(|| name.clone())
                };
                // Three handles, if the caller gave any: there is one
                // register left and three things to say, so they come
                // across as a small array rather than as arguments - and
                // behind them, whether handles are inherited.
                let mut given = [0u64; 4];
                if r.r10 != 0 && crate::user::readable(r.r10, 32) {
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            r.r10 as *const u64, given.as_mut_ptr(), 4);
                    }
                }
                let standard = [given[0], given[1], given[2]];
                unsafe {
                    crate::user::spawn_process_with(&name, &line, standard, given[3] != 0)
                        .map_or(REFUSED, |h| h.as_u64())
                }
            }
            None => REFUSED,
        },
        // The third argument, if not zero, is where to write the size:
        // `GetFileAttributesEx` reports it, and opening a file to learn it
        // reads the whole file into memory here.
        SYS_STAT => match name_from_user(r.rdi, r.rsi) {
            Some(name) => match crate::vfs::stat_size(&name) {
                Some((directory, size)) => {
                    if r.rdx != 0 && crate::user::writable(r.rdx, 8) {
                        unsafe { (r.rdx as *mut u64).write_unaligned(size) };
                    }
                    if directory { 1 } else { 0 }
                }
                None => REFUSED,
            },
            None => REFUSED,
        },
        // A refusal is the reason (see SYS_FOPEN): a file open without
        // FILE_SHARE_DELETE is a sharing violation, not "access denied".
        SYS_REMOVE => match name_from_user(r.rdi, r.rsi) {
            Some(name) => crate::vfs::remove_ex(&name).map_or_else(file_error, |_| 0),
            None => REFUSED,
        },
        SYS_MKDIR => match name_from_user(r.rdi, r.rsi) {
            Some(name) => {
                if crate::vfs::mkdir(&name).is_some() { 0 } else { REFUSED }
            }
            None => REFUSED,
        },
        // The fourth argument's lowest bit replaces a file already
        // there, in the same hold of the volume as the rename. A refusal
        // is the reason (see SYS_FOPEN).
        SYS_RENAME => {
            let from = name_from_user(r.rdi, r.rsi);
            let to = name_from_user(r.rdx, name_length(r.rdx));
            match (from, to) {
                (Some(a), Some(b)) => crate::vfs::rename_ex(&a, &b, r.r10 & 1 != 0)
                    .map_or_else(file_error, |_| 0),
                _ => REFUSED,
            }
        }
        SYS_APPEND => match name_from_user(r.rdi, r.rsi) {
            Some(name) => {
                const MOST: u64 = 1024 * 1024;
                if r.rdx == 0 || r.r10 == 0 || r.r10 > MOST
                    || !crate::user::readable(r.rdx, r.r10)
                {
                    REFUSED
                } else {
                    // Copied in first: writing the disk waits for it.
                    let mut data = alloc::vec![0u8; r.r10 as usize];
                    if !crate::vm::copy_from_user(&mut data, r.rdx) {
                        REFUSED
                    } else if crate::vfs::append(&name, &data).is_some() { 0 } else { REFUSED }
                }
            }
            None => REFUSED,
        },
        // 832 bytes: the size at 0, flags at 8 (bit 0 a directory), the
        // 8.3 alias at 16 as UTF-8 with room for 47 bytes and a NUL, and
        // the long name at 64 as UTF-8 with room for 767 and a NUL. The
        // layout is the kernel's and the shim's to agree on, and it is
        // written down in both places because there is no third.
        //
        // It was 72 bytes with room for 55 of name, and a longer name was
        // handed over as its alias - which opens the same file, but is
        // not the name, and a program that lists a directory to find a
        // file by name never found it.
        SYS_ENTRY => match name_from_user(r.rdi, r.rsi) {
            Some(dir) => {
                const RECORD: u64 = 832;
                const ALIAS_AT: usize = 16;
                const ALIAS_ROOM: usize = 47;
                const NAME_AT: usize = 64;
                const NAME_ROOM: usize = 767;
                if !crate::user::writable(r.r10, RECORD) {
                    REFUSED
                } else {
                    match crate::vfs::entry(&dir, r.rdx as usize) {
                        // Neither can be longer than its room - 255 units
                        // is at most 765 bytes, an alias at most twelve
                        // characters - but a record cut short would be a
                        // different name, so a name that did not fit would
                        // be refused rather than written.
                        Some(e) if e.name.len() <= NAME_ROOM && e.short.len() <= ALIAS_ROOM => unsafe {
                            let into = r.r10 as *mut u8;
                            core::ptr::write_bytes(into, 0, RECORD as usize);
                            (into as *mut u64).write_unaligned(e.size as u64);
                            (into.add(8) as *mut u64)
                                .write_unaligned(if e.directory { 1 } else { 0 });
                            core::ptr::copy_nonoverlapping(
                                e.short.as_ptr(), into.add(ALIAS_AT), e.short.len());
                            core::ptr::copy_nonoverlapping(
                                e.name.as_ptr(), into.add(NAME_AT), e.name.len());
                            0
                        },
                        _ => REFUSED,
                    }
                }
            }
            None => REFUSED,
        },
        // The fourth argument's lowest bit starts the thread suspended,
        // which is `CREATE_SUSPENDED`.
        SYS_SPAWN => unsafe {
            // Bit 0 of the fourth: created suspended. Bits 8-15: one more
            // than the core the program would like it on, or zero for
            // this one - `PROC_THREAD_ATTRIBUTE_IDEAL_PROCESSOR`.
            let core = match (r.r10 >> 8) & 0xFF {
                0 => None,
                n => Some(n as usize - 1),
            };
            crate::user::spawn_thread(r.rdi, r.rsi, r.rdx, r.r10 & 1 != 0, core)
                .map_or(REFUSED, |h| h.as_u64())
        },
        SYS_FUNCTIONS => {
            let done = crate::process::current().is_some_and(|p| match r.rsi {
                0 => p.drop_functions(r.rdi),
                n => u32::try_from(n).is_ok_and(|n| p.add_functions(r.rdi, n, r.rdx)),
            });
            if done { 0 } else { REFUSED }
        }
        SYS_RAN => {
            let which = match r.rdi {
                u64::MAX => crate::thread::current_handle(),
                n => crate::thread::Handle::from_u64(n),
            };
            let whose = crate::thread::owner_of(which);
            if whose.is_null() {
                REFUSED
            } else if r.rsi == 1 {
                crate::process::spent_in(whose).unwrap_or(REFUSED)
            } else {
                crate::thread::ran(which).unwrap_or(REFUSED)
            }
        }
        SYS_SUSPEND => suspend_call(r.rdi, r.rsi != 0),
        SYS_TERMINATE => terminate_call(r.rdi, r.rsi as u32),
        SYS_CONTEXT => context_call(r.rdi, r.rsi != 0, r.rdx),
        SYS_FILEINFO => file_info(r.rdi, r.rsi, r.rdx, r.r10),
        SYS_JOINED => {
            if crate::thread::finished(crate::thread::Handle::from_u64(r.rdi)) { 1 } else { 0 }
        }
        // What a finished program exited with. Asked after `joined`
        // says it has; a running one reports zero, which is why the two
        // are separate calls rather than one that tries to mean both.
        SYS_STATUS => crate::thread::status(crate::thread::Handle::from_u64(r.rdi)),
        SYS_SECTION => section_call(r.rdi, r.rsi, r.rdx).unwrap_or_else(|e| crate::vm::FAILED | e as u64),
        // Closes a handle - once. The region is let go only when the
        // handle was really in this process's table: closing the same
        // handle twice used to drop the region's count twice, and a view
        // still mapping its frames found them handed to somebody else.
        SYS_UNSHARE => match crate::process::current().and_then(|p| p.take_mapping(r.rdi)) {
            Some(region) => {
                crate::shm::close(region);
                0
            }
            None => REFUSED,
        },
        SYS_PIPE => match crate::pipe::make(r.rdi as usize) {
            Some((read_end, write_end)) => {
                return_pair(PIPE_MARK | read_end as u64, PIPE_MARK | write_end as u64)
            }
            None => REFUSED,
        },
        SYS_PIPES => pipe_call(r.rdi, r.rsi, r.rdx, r.r10, r.r8).unwrap_or_else(|e| u64::MAX - e as u64),
        SYS_WRITE_TO => write_to(r.rdi, r.rsi, r.rdx),
        SYS_WINDOW => window_call(r.rdi, r.rsi, r.rdx, r.r10),
        SYS_GPU => gpu_call(r.rdi, r.rsi, r.rdx),
        // Off the desktop a program reads the hardware, as it
        // always did. On it, the compositor has already taken that
        // key and put it where focus says it belongs - so a program
        // reads the queue of the window it owns, and a program whose
        // window is not focused reads nothing rather than stealing
        // what was typed at the shell.
        // Where the pointer is. Only meaningful on the desktop, and
        // only for the window that has it.
        SYS_MOUSE => match crate::process::current() {
            Some(p) => crate::window::pointer_for_owner(p.id),
            None => 0,
        },
        SYS_KEY => {
            if crate::commands::desktop_routes_input() {
                match crate::process::current() {
                    // The key in the low half, the window it is for as
                    // its handle plus one in the high half.
                    Some(p) => crate::window::key_for_owner(p.id)
                        .map_or(0, |(c, h)| c as u64 | (h as u64 + 1) << 32),
                    None => 0,
                }
            } else {
                crate::input::key().map_or(0, |c| c as u64)
            }
        }
        SYS_HANDLER => match crate::process::current() {
            Some(p) => match r.rdi {
                0 => {
                    p.dispatcher.store(r.rsi, Ordering::Relaxed);
                    0
                }
                1 => {
                    let depth = p.dispatch_depth();
                    p.set_dispatch_depth(depth.saturating_sub(1));
                    0
                }
                // Nothing handled it. This is the second chance: on
                // Windows an unhandled exception goes to the debugger
                // and then to the default handler, which reports and
                // ends the process. There is no debugger here, so the
                // report is the whole of it - and it is the one with
                // the call stack.
                2 => {
                    unsafe { crate::user::report_unhandled(r.rsi, r.rdx) };
                    0
                }
                // A first chance the dispatcher chose to report: its line
                // about it, and the context to walk the stack from.
                3 => {
                    unsafe { crate::user::report_first_chance(r.rsi, r.rdx) };
                    0
                }
                _ => REFUSED,
            },
            None => REFUSED,
        },
        SYS_UNWIND => unwind_one(r.rdi, r.rsi, r.rdx),
        SYS_SELF => crate::thread::current_handle().as_u64() + 1,
        SYS_MODULE => crate::process::module_at(r.rdi).map_or(0, |m| m.base),
        SYS_LIBRARY => library_call(r.rdi, r.rsi, r.rdx, r.r10),
        SYS_LOG => log_line(r.rdi, r.rsi),
        SYS_SOCKREADY => match crate::socket::ready(r.rdi) {
            Some((waiting, connected, finished)) => {
                1 << 63 | (connected as u64) << 62 | (finished as u64) << 61
                    | (waiting as u64 & 0xFFFF_FFFF)
            }
            None => 0,
        },

        // A program kept off the network makes no socket, and so sends
        // and hears nothing: every other network call takes a socket.
        SYS_SOCKET if crate::process::refuse_network("socket") => REFUSED,
        SYS_SOCKET => socket_answer(crate::socket::open(r.rdi != 0)),
        SYS_CONNECT => {
            let to = ((r.rsi as u32).to_be_bytes(), r.rdx as u16);
            socket_answer(crate::socket::connect(r.rdi, to, r.r10 & 1 != 0).map(|_| 0))
        }
        SYS_SEND if !sendable(r.rsi, r.rdx) => REFUSED,
        SYS_SEND => {
            // Copied in first: a send waits for room, and the buffer may
            // not be there when there is some. A megabyte at a time, so
            // that a large one does not take that much of the kernel.
            let nowait = r.r10 & 1 != 0;
            let mut done = 0u64;
            loop {
                let n = (r.rdx - done).min(1 << 20) as usize;
                let mut data = alloc::vec![0u8; n];
                if !crate::vm::copy_from_user(&mut data, r.rsi + done) {
                    break REFUSED;
                }
                match crate::socket::send(r.rdi, &data, nowait, r.r10 & 2 != 0, r.r8) {
                    Ok(went) => {
                        done += went as u64;
                        if went < n || done >= r.rdx {
                            break done;
                        }
                    }
                    Err(_) if done > 0 => break done,
                    Err(why) => break why.code(),
                }
            }
        }
        SYS_RECV if !receivable(r.rsi, r.rdx) => REFUSED,
        SYS_RECV => {
            // Into the kernel, and out after: a receive can wait for
            // ever, and the buffer need not.
            let mut into = alloc::vec![0u8; r.rdx.min(1 << 20) as usize];
            match crate::socket::recv(r.rdi, &mut into, r.r10 & 2 != 0, r.r10 & 1 != 0, r.r8) {
                Ok(n) if crate::vm::copy_to_user(r.rsi, &into[..n.min(into.len())]) => n as u64,
                Ok(_) => REFUSED,
                Err(why) => why.code(),
            }
        }
        SYS_SENDTO if !sendable(r.rsi, r.rdx) => REFUSED,
        SYS_SENDTO if r.rdx as usize > crate::socket::LONGEST => crate::socket::Fault::TooLong.code(),
        SYS_SENDTO => {
            let mut data = alloc::vec![0u8; r.rdx as usize];
            let to = (r.r8 >> 16 & 1 != 0).then(|| ((r.r10 as u32).to_be_bytes(), r.r8 as u16));
            if crate::vm::copy_from_user(&mut data, r.rsi) {
                socket_answer(crate::socket::send_to(r.rdi, to, &data).map(|n| n as u64))
            } else {
                REFUSED
            }
        }
        SYS_RECVFROM if !receivable(r.rsi, r.rdx) || !crate::user::writable(r.r8, 8) => REFUSED,
        SYS_RECVFROM => {
            let mut into = alloc::vec![0u8; (r.rdx as usize).min(crate::socket::LONGEST)];
            match crate::socket::recv_from(r.rdi, &mut into, r.r10 & 2 != 0, r.r10 & 1 != 0, r.r9) {
                Ok((whole, (from, port))) => {
                    let port = port.to_le_bytes();
                    let who = [from[0], from[1], from[2], from[3], port[0], port[1], 0, 0];
                    let n = whole.min(into.len());
                    if crate::vm::copy_to_user(r.rsi, &into[..n]) && crate::vm::copy_to_user(r.r8, &who) {
                        whole as u64
                    } else {
                        REFUSED
                    }
                }
                Err(why) => why.code(),
            }
        }
        SYS_SOCKSTATE => match crate::socket::state(r.rdi) {
            Ok(words) => words_out(r.rsi, &words, 0),
            Err(why) => why.code(),
        },
        SYS_SOCKWAIT if !crate::user::writable(r.rdi, r.rsi.min(256) * 4) => REFUSED,
        SYS_SOCKWAIT => {
            let mut which = alloc::vec![0u32; r.rsi.min(256) as usize];
            let n = crate::socket::news_for(&mut which, r.rdx);
            words_out(r.rdi, &which[..n], n as u64)
        }
        SYS_SOCKNEWS => match crate::socket::news(r.rdi, r.rsi as u32, r.rdx) {
            Ok(words) => words_out(r.r10, &words, 0),
            Err(why) => why.code(),
        },
        SYS_SOCKSET => socket_answer(crate::socket::set(r.rdi, r.rsi, r.rdx).map(|_| 0)),
        SYS_SOCKEND => socket_answer(crate::socket::shut(r.rdi, r.rsi).map(|_| 0)),
        SYS_ACCEPTINTO => socket_answer(crate::socket::accept_into(r.rdi, r.rsi).map(|_| 0)),
        // One handle on the socket: 0 when the socket itself closed with
        // it, 1 when another handle (a duplicate) still holds it open.
        SYS_SHUT => match crate::socket::close_handle(r.rdi) {
            Some(true) => 0,
            Some(false) => 1,
            None => REFUSED,
        },
        // Nor does it look up a name - that is a packet too.
        SYS_RESOLVE if crate::process::refuse_network("resolve") => REFUSED,
        SYS_RESOLVE => {
            if !crate::user::readable(r.rdi, r.rsi) || !crate::user::writable(r.rdx, 4) {
                REFUSED
            } else {
                let bytes = unsafe {
                    core::slice::from_raw_parts(r.rdi as *const u8, r.rsi as usize)
                };
                match core::str::from_utf8(bytes)
                    .ok()
                    .and_then(|name| crate::net::resolve_name(name, 5_000))
                {
                    Some(ip) => {
                        unsafe { (r.rdx as *mut [u8; 4]).write_unaligned(ip) };
                        0
                    }
                    None => REFUSED,
                }
            }
        }
        SYS_BIND => {
            let at = ((r.rdx as u32).to_be_bytes(), r.rsi as u16);
            socket_answer(crate::socket::bind(r.rdi, at).map(|_| 0))
        }
        SYS_LISTEN => socket_answer(crate::socket::listen(r.rdi, r.rsi as i32).map(|_| 0)),
        SYS_ACCEPT => socket_answer(crate::socket::accept(r.rdi, r.rsi & 1 != 0, r.rdx)),
        SYS_REGISTRY => registry_call(r.rdi, r.rsi),

        SYS_NETINFO => crate::net::info(r.rdi),
        SYS_CLONE => match pipe_slot(r.rdi) {
            Some(h) => match crate::pipe::duplicate(h) {
                Some(made) => PIPE_MARK | made as u64,
                None => REFUSED,
            },
            None if crate::socket::named(r.rdi).is_some() => {
                crate::socket::duplicate(r.rdi).unwrap_or(REFUSED)
            }
            // An open file gets a second number for the same open, as
            // `DuplicateHandle` gives on Windows - a C runtime's `_dup2`
            // pointing standard output at a log file is this. Anything
            // else is refused: it used to come back unchanged, a
            // "duplicate" that closed the original with it.
            None => crate::vfs::duplicate(r.rdi).unwrap_or(REFUSED),
        },
        SYS_REST => match r.rdi {
            0 => {
                // Armed first for the same reason a pipe read is: the
                // thread may finish between the question and the sleep.
                crate::thread::arm(crate::thread::Wait::Thread(crate::thread::Handle::from_u64(r.rsi)));
                if crate::thread::finished(crate::thread::Handle::from_u64(r.rsi)) {
                    crate::thread::disarm();
                } else {
                    crate::thread::sleep();
                    crate::thread::disarm();
                }
                0
            }
            1 => {
                let until =
                    crate::time::cycles() + r.rsi.saturating_mul(crate::time::ms(1).max(1));
                // Nothing wakes a deadline but the clock, so there is
                // no race to close - arming and sleeping are one act.
                crate::thread::arm(crate::thread::Wait::Until(until));
                // Except being told to end, which wakes a sleeper once: told
                // before the arm, that wake has been and gone.
                if !crate::thread::leaving() {
                    crate::thread::sleep();
                }
                crate::thread::disarm();
                0
            }
            _ => REFUSED,
        },
        SYS_GLYPH => {
            // The size alone, for a caller laying text out before it
            // draws any.
            if r.rsi == 0 {
                let (w, h) = crate::screen::glyph_size();
                return_pair(w as u64, h as u64)
            } else if !crate::user::writable(r.rsi, r.rdx) || r.rdx > 4096 {
                REFUSED
            } else {
                let into = unsafe {
                    core::slice::from_raw_parts_mut(r.rsi as *mut u8, r.rdx as usize)
                };
                let c = char::from_u32(r.rdi as u32).unwrap_or('?');
                match crate::screen::glyph(c, into) {
                    Some((w, h)) => return_pair(w as u64, h as u64),
                    None => REFUSED,
                }
            }
        }
        SYS_TRUNCATE => match name_from_user(r.rdi, r.rsi) {
            Some(name) => {
                if crate::vfs::truncate(&name).is_some() { 0 } else { REFUSED }
            }
            None => REFUSED,
        },
        // The old way in, kept for anything built against it: reserve,
        // and commit too when asked, read-write.
        SYS_MAP => match crate::process::current() {
            Some(p) => {
                let kind = match (r.rdi != 0, r.rdx != 0) {
                    (true, true) => crate::vad::MEM_COMMIT,
                    (_, true) => crate::vad::MEM_RESERVE | crate::vad::MEM_COMMIT,
                    (_, false) => crate::vad::MEM_RESERVE,
                };
                crate::vm::allocate(p, r.rdi, r.rsi, kind, crate::vad::PAGE_READWRITE)
                    .unwrap_or(REFUSED)
            }
            None => REFUSED,
        },
        crate::vm::SYS_VM => crate::vm::call(r.rdi, r.rsi, r.rdx, r.r10, r.r8),
        SYS_DESCRIPTOR => match crate::process::current() {
            Some(p) => {
                let mut table = p.descriptors.lock();
                match r.rdi {
                    // Read.
                    0 => match table.get(r.rsi as usize) {
                        Some(h) => *h,
                        None => 0,
                    },
                    // Set, including to nothing, which is how a
                    // descriptor is released.
                    1 => {
                        if (r.rsi as usize) >= table.len() {
                            REFUSED
                        } else {
                            table[r.rsi as usize] = r.rdx;
                            r.rsi
                        }
                    }
                    // Take the first free one. From three, because zero,
                    // one and two are the standard three and handing
                    // one of those out would redirect the program that
                    // asked.
                    2 => {
                        let mut found = REFUSED;
                        for i in 3..table.len() {
                            if table[i] == 0 {
                                table[i] = r.rdx;
                                found = i as u64;
                                break;
                            }
                        }
                        found
                    }
                    _ => REFUSED,
                }
            }
            None => REFUSED,
        },
        SYS_STD => match crate::process::current() {
            Some(p) => match r.rdi {
                0 => p.std_in,
                1 => p.std_out,
                2 => p.std_err,
                _ => 0,
            },
            None => 0,
        },
        // This thread leaves ring 3; the process carries on without it.
        //
        // The difference from `exit` is the whole reason it exists: exit
        // ends the program, and a thread finishing its work is not the
        // program finishing. Each thread's return point is its own, so
        // leaving here lands back in the kernel where *this* thread went
        // into ring 3 rather than where some other one did.
        SYS_LEAVE => {
            // The thread's exit code, which `GetExitCodeThread` reads
            // back through SYS_STATUS. It was dropped: every thread ended
            // with 0, whatever its routine returned or `ExitThread` was
            // given.
            crate::thread::set_status(crate::thread::current_handle(), r.rdi);
            unsafe {
                x86_64::registers::model_specific::KernelGsBase::write(
                    x86_64::VirtAddr::new(crate::percpu::block_address()),
                );
            }
            crate::thread::finish_thread();
            unsafe { leave_user() }
        }
        _ => REFUSED,
    };
    // A call that held its thread for more than a quarter of a second,
    // to the log. A test on the laptop took 28 seconds where QEMU takes
    // one and the log could not say where; this says which call, and
    // will say it for a real program too.
    let took = crate::time::ms_since(began);
    // Calls whose whole job is to wait are left out.
    let waits = matches!(called, SYS_REST | SYS_READ | SYS_RECV | SYS_CONNECT
                         | SYS_RECVFROM | SYS_ACCEPT | SYS_RESOLVE | SYS_JOINED | SYS_ADDRESS | SYS_WRITE_TO | SYS_PIPES
                         | SYS_SEND | SYS_SHUT | SYS_SOCKWAIT);
    if took > 250 && !waits {
        crate::log_println!("  slow call: {} took {} ms", called, took);
    }
    crate::trace!(CallOut, called, r.rcx, r.rax);
}

/// `write(ptr, len)` - the one call that proves the whole path.
///
/// The pointer comes from ring 3 and is therefore a claim, not a fact.
/// It gets bounded before it is read: a length that is absurd, or a
/// range that leaves the window user code is allowed, is refused rather
/// than followed.
/// What a program wrote, kept for a check to look at.
///
/// A check can start a program and see how it exited; it could not see
/// what the program said. For a program of ours that is enough - it is
/// written to exit with a number that means something. For a program
/// that came from somewhere else there is no such arrangement: the only
/// thing `busybox md5sum` reports is a hash on its output, and a check
/// that cannot read the output can only confirm that it exited quietly.
///
/// So writes are copied here while a check is watching. Off by default
/// and bounded - a program that writes more than this fills it and the
/// rest is dropped, which `captured_overflowed` reports rather than
/// hides.
pub struct Capture {
    buffer: [u8; 1024],
    at: usize,
    on: bool,
    lost: bool,
}

static CAPTURE: crate::lock::Mutex<Capture> = crate::lock::Mutex::new(Capture {
    buffer: [0; 1024],
    at: 0,
    on: false,
    lost: false,
});

/// Starts recording, discarding anything recorded before.
pub fn capture_start() {
    let mut c = CAPTURE.lock();
    c.at = 0;
    c.lost = false;
    c.on = true;
}

/// Stops recording and says what was recorded, and whether any of it
/// was dropped for want of room.
pub fn capture_take(into: &mut [u8]) -> (usize, bool) {
    let mut c = CAPTURE.lock();
    c.on = false;
    let n = c.at.min(into.len());
    into[..n].copy_from_slice(&c.buffer[..n]);
    (n, c.lost || c.at > into.len())
}

fn write(ptr: u64, len: u64) -> u64 {
    const MAX: u64 = 4096;
    if len == 0 || len > MAX {
        return u64::MAX;
    }
    if !crate::user::readable(ptr, len) {
        return u64::MAX;
    }
    let bytes = unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) };
    let Ok(text) = core::str::from_utf8(bytes) else {
        return u64::MAX;
    };
    // Both, not just the port. This said `serial_print!` for its first
    // outing, which on the laptop - no serial port at all - meant every
    // program ran correctly and silently, with the kernel reporting
    // that it had and nothing on screen to show for it.
    crate::serial::_both(format_args!("{}", text));
    {
        let mut c = CAPTURE.lock();
        if c.on {
            let at = c.at;
            let room = c.buffer.len() - at;
            let take = bytes.len().min(room);
            c.buffer[at..at + take].copy_from_slice(&bytes[..take]);
            c.at = at + take;
            if take < bytes.len() {
                c.lost = true;
            }
        }
    }
    len
}

/// Two small numbers in one word, which is how a call that has to report
/// a width and a height does it with one register.
fn return_pair(low: u64, high: u64) -> u64 {
    (low & 0xFFFF_FFFF) | (high << 32)
}

/// What `RtlVirtualUnwind` reports back: where the frame it just left
/// started, and the language handler for it if there is one.
///
/// Laid out here and read by the shim, so it is written down in both
/// places - there is no header to share.
#[repr(C)]
struct Unwound {
    establisher_frame: u64,
    handler: u64,
    handler_data: u64,
    image_base: u64,
    /// Where this function's own `.pdata` entry is, which is a field of
    /// `DISPATCHER_CONTEXT` and was zero until a handler needed it. The
    /// compressed C++ tables write addresses relative to the start of
    /// the function, and this is the only thing that says where that is.
    /// Zero for a leaf, which has none.
    function_entry: u64,
    /// Which passes the handler is for: `UNW_FLAG_EHANDLER` (1) for the
    /// search, `UNW_FLAG_UHANDLER` (2) for the unwind. Zero when there is
    /// no handler, or the address is in a prologue or an epilogue, where
    /// none applies.
    handler_kind: u64,
    /// In, not out: where to write `KNONVOLATILE_CONTEXT_POINTERS`, or
    /// zero. Left as it was on the way back.
    pointers: u64,
}

/// The image an address is in, as the three things a walk needs of it.
///
/// Asked per address rather than once per walk. A stack that runs from a
/// library's code into the program's crosses images, and each frame has
/// to be read against the table and the base of its own - which is why a
/// throw from inside a library used to stop at the first frame.
fn image_for(at: u64) -> Option<crate::unwind::Image<'static>> {
    crate::process::current()?.image_for(at)
}

/// The address of the `.pdata` entry covering an address.
///
/// A pointer into the image rather than a copy, because that is what the
/// field holds and a handler may read the entry itself.
///
/// By binary search, the way `unwind::function_for` does it: the format
/// requires the table sorted by start address. This was a linear scan,
/// which was nothing for a program of ours and is twelve and a half
/// thousand entries for d3d11.dll - per frame, per exception, and a C++
/// throw looks a frame up several times on the way through.
fn entry_for(image: &[u8], table: core::ops::Range<usize>, base: u64, pc: u64) -> Option<u64> {
    let rva = u32::try_from(pc.checked_sub(base)?).ok()?;
    let word = |at: usize| -> Option<u32> {
        let b = image.get(at..at + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let (mut low, mut high) = (0usize, (table.end - table.start) / 12);
    while low < high {
        let middle = (low + high) / 2;
        let at = table.start + middle * 12;
        let (begin, end) = (word(at)?, word(at + 4)?);
        if rva < begin {
            high = middle;
        } else if rva >= end {
            low = middle + 1;
        } else {
            return Some(base + at as u64);
        }
    }
    None
}

/// Takes one frame off a `CONTEXT` the program owns.
///
/// The context is updated in place, which is what the real call does -
/// a caller walks by handing the same structure back repeatedly: the
/// general registers, `rip` and `rsp`, and the XMM registers a frame
/// saved with `UWOP_SAVE_XMM128` - XMM6 to XMM15 belong to the caller,
/// and a catch that resumed a function with the thrower's values in them
/// would hand it somebody else's floating-point variables.
///
/// An address in an image with a function table but no entry for it is a
/// leaf, as the x64 rules say: it moved nothing, and its return address
/// is the word the stack pointer points at.
fn unwind_one(context: u64, out: u64, pc: u64) -> u64 {
    const CONTEXT_RAX: u64 = 0x78;
    const CONTEXT_RSP: u64 = 0x98;
    const CONTEXT_RIP: u64 = 0xF8;
    const CONTEXT_XMM0: u64 = 0x1A0;

    let looking_up = context == 0;
    if !looking_up && !crate::user::writable(context, crate::seh::CONTEXT_SIZE as u64) {
        return REFUSED;
    }
    if out != 0 && !crate::user::writable(out, core::mem::size_of::<Unwound>() as u64) {
        return REFUSED;
    }
    if crate::process::current().is_none() {
        return REFUSED;
    }
    // Where the caller wants its context pointers, read before `out` is
    // written over.
    let pointers = if out == 0 {
        0
    } else {
        unsafe { (*(out as *const Unwound)).pointers }
    };

    // A lookup, not a step: which entry covers an address, which is what
    // `RtlLookupFunctionEntry` is for. The entry's address is reported
    // because that is what the call hands back - a pointer into the
    // image, which the caller may read.
    if looking_up {
        let Some((image, table, base)) = image_for(pc) else {
            return REFUSED;
        };
        let Some(entry) = entry_for(image, table.clone(), base, pc) else {
            return REFUSED;
        };
        let handler = crate::unwind::handler_and_kind(image, table, base, pc);
        if out != 0 {
            unsafe {
                (out as *mut Unwound).write_unaligned(Unwound {
                    establisher_frame: entry,
                    handler: handler.map_or(0, |(h, _, _)| h),
                    handler_data: handler.map_or(0, |(_, d, _)| d),
                    image_base: base,
                    function_entry: entry,
                    handler_kind: handler.map_or(0, |(_, _, k)| k as u64),
                    pointers,
                });
            }
        }
        return 0;
    }

    let mut reg = [0u64; 16];
    unsafe {
        for (i, v) in reg.iter_mut().enumerate() {
            *v = ((context + CONTEXT_RAX + i as u64 * 8) as *const u64).read_unaligned();
        }
    }
    let frame = crate::unwind::Frame {
        rip: unsafe { ((context + CONTEXT_RIP) as *const u64).read_unaligned() },
        rsp: unsafe { ((context + CONTEXT_RSP) as *const u64).read_unaligned() },
        reg,
    };

    // Which image this frame's function is in, asked per frame rather
    // than once: a program's frames and a library's frames are described
    // by different tables, at offsets relative to different bases.
    let Some((image, table, base)) = image_for(frame.rip) else {
        return REFUSED;
    };

    let entry = entry_for(image, table.clone(), base, frame.rip);
    let (step, handler) = match entry {
        Some(_) => {
            let Some(step) = crate::unwind::step_detail(image, table.clone(), base, &frame) else {
                return REFUSED;
            };
            // A handler applies only in the body: not in the prologue,
            // which has not finished entering the function, and not in
            // an epilogue, which has started leaving it.
            let handler = if step.in_body {
                crate::unwind::handler_and_kind(image, table, base, frame.rip)
            } else {
                None
            };
            (step, handler)
        }
        None => {
            // A leaf.
            if !crate::user::readable(frame.rsp, 8) {
                return REFUSED;
            }
            let mut next = frame;
            next.rip = unsafe { (frame.rsp as *const u64).read_unaligned() };
            next.rsp = frame.rsp + 8;
            if next.rip == 0 {
                return REFUSED;
            }
            let step = crate::unwind::Step {
                next,
                establisher: frame.rsp,
                saved: [0; 16],
                xmm: [0; 16],
                in_body: true,
            };
            (step, None)
        }
    };

    // The XMM registers the frame saved, copied out before anything is
    // written - each of them is a read of the program's stack, and a
    // context half updated is worse than one refused.
    let mut xmm = [[0u64; 2]; 16];
    for (n, &at) in step.xmm.iter().enumerate() {
        if at == 0 {
            continue;
        }
        if !crate::user::readable(at, 16) {
            return REFUSED;
        }
        unsafe {
            xmm[n] = [(at as *const u64).read_unaligned(), ((at + 8) as *const u64).read_unaligned()];
        }
    }

    let next = step.next;
    unsafe {
        for (i, v) in next.reg.iter().enumerate() {
            ((context + CONTEXT_RAX + i as u64 * 8) as *mut u64).write_unaligned(*v);
        }
        ((context + CONTEXT_RIP) as *mut u64).write_unaligned(next.rip);
        ((context + CONTEXT_RSP) as *mut u64).write_unaligned(next.rsp);
        for (n, &at) in step.xmm.iter().enumerate() {
            if at != 0 {
                let to = context + CONTEXT_XMM0 + n as u64 * 16;
                (to as *mut u64).write_unaligned(xmm[n][0]);
                ((to + 8) as *mut u64).write_unaligned(xmm[n][1]);
            }
        }
        // KNONVOLATILE_CONTEXT_POINTERS: sixteen pointers to where the
        // XMM registers were, then sixteen to where the general ones
        // were. Only the ones this frame restored are written, as the
        // real call leaves the rest as the caller set them.
        if pointers != 0 && crate::user::writable(pointers, 256) {
            for n in 0..16 {
                if step.xmm[n] != 0 {
                    ((pointers + n as u64 * 8) as *mut u64).write_unaligned(step.xmm[n]);
                }
                if step.saved[n] != 0 {
                    ((pointers + 128 + n as u64 * 8) as *mut u64).write_unaligned(step.saved[n]);
                }
            }
        }
        if out != 0 {
            (out as *mut Unwound).write_unaligned(Unwound {
                establisher_frame: step.establisher,
                handler: handler.map_or(0, |(h, _, _)| h),
                handler_data: handler.map_or(0, |(_, d, _)| d),
                image_base: base,
                function_entry: entry.unwrap_or(0),
                handler_kind: handler.map_or(0, |(_, _, k)| k as u64),
                pointers,
            });
        }
    }
    0
}

/// Zero, named so the branch above reads as an answer rather than a
/// bare literal among three other outcomes.
fn return_zero() -> u64 {
    0
}

/// Reads from a pipe for a caller that knows nothing of pipes: waits if
/// there is nothing yet, and answers nothing at the end. Whatever is
/// there is an answer, however little of what was asked.
fn read_pipe(handle: usize, ptr: u64, len: u64) -> u64 {
    if len == 0 {
        return 0;
    }
    match pipe_read(handle, ptr, len, true) {
        Ok((n, _)) => n as u64,
        Err(crate::pipe::error::BROKEN_PIPE) => 0,
        Err(_) => u64::MAX,
    }
}

const ERROR_NOACCESS: u32 = 998;

/// The one wait in `pipe_read`, `pipe_write` and the rest: `look` says how
/// things are, or what would have to change. Said to be waited for before
/// it is looked at again, so that a change between the two is a sleep that
/// does not happen rather than one nobody ends.
fn until<T>(mut look: impl FnMut() -> Result<T, Option<crate::thread::Wait>>) -> Option<T> {
    let mut armed = false;
    loop {
        let wait = match look() {
            Ok(done) => {
                if armed {
                    crate::thread::disarm();
                }
                return Some(done);
            }
            Err(w) => w?,
        };
        if crate::thread::leaving() {
            crate::thread::disarm();
            return None;
        }
        if armed {
            crate::thread::sleep_at_most(100);
        }
        crate::thread::arm(wait);
        armed = true;
    }
}

/// Reads from a pipe into a program's memory: how much, and whether that
/// is only part of a message. Without `wait`, `IO_PENDING` for nothing yet,
/// and the program is told when to ask again (`SYS_PIPES` 9).
fn pipe_read(handle: usize, ptr: u64, len: u64, wait: bool) -> Result<(usize, bool), u32> {
    use crate::pipe::error::*;
    if len > 0 && !crate::user::writable(ptr, len) {
        return Err(ERROR_NOACCESS);
    }
    // Into the kernel's own memory first: the wait can be long, and a
    // sibling thread can free or protect the program's buffer meanwhile.
    // The copy out finds that rather than faulting.
    let taken = until(|| match crate::pipe::read(handle, len as usize, !wait) {
        Err((IO_PENDING, on)) if wait => Err(on),
        other => Ok(other),
    });
    let taken = taken.ok_or(BROKEN_PIPE)?.map_err(|(e, _)| e)?;
    if !taken.bytes.is_empty() && !crate::vm::copy_to_user(ptr, &taken.bytes) {
        return Err(ERROR_NOACCESS);
    }
    Ok((taken.bytes.len(), taken.more))
}

/// Writes a program's bytes to a pipe: how many went in, and whether that
/// is all there will be. With `wait` it is all of them.
fn pipe_write(handle: usize, ptr: u64, len: u64, wait: bool) -> Result<(usize, bool), u32> {
    use crate::pipe::error::*;
    const PIECE: usize = 64 * 1024;
    let len = len as usize;
    let whole = crate::pipe::whole(handle)?;
    if whole && len > crate::pipe::MOST_MESSAGE {
        return Err(INVALID_PARAMETER);
    }
    // Taken into the kernel first: a write can wait for room, and the
    // program's buffer may not be there when it wakes. Most are small.
    let mut small = [0u8; 1024];
    let mut large = alloc::vec::Vec::new();
    let piece: &mut [u8] = if len <= small.len() {
        &mut small[..len]
    } else {
        large.resize(if whole { len } else { len.min(PIECE) }, 0);
        &mut large
    };
    let mut done = 0;
    loop {
        let n = (len - done).min(piece.len());
        if n > 0 && !crate::vm::copy_from_user(&mut piece[..n], ptr + done as u64) {
            return Err(ERROR_NOACCESS);
        }
        let mut put = 0;
        let end = until(|| match crate::pipe::write(handle, &piece[put..n], !wait) {
            Err(e) => Ok(Err(e)),
            Ok((k, last, on)) => {
                put += k;
                if last || !wait { Ok(Ok(last)) } else { Err(on) }
            }
        });
        let last = end.ok_or(NO_DATA)??;
        done += put;
        if !last || put < n || done == len {
            return Ok((done, last));
        }
    }
}

/// `SYS_PIPES`. The handle is a pipe's except where it says otherwise.
fn pipe_call(op: u64, handle: u64, a: u64, b: u64, c: u64) -> Result<u64, u32> {
    use crate::pipe::{self, error::*};
    const FLAG: u64 = 1 << 40;
    let name = |at: u64, len: u64| -> Result<alloc::string::String, u32> {
        let mut bytes = alloc::vec![0u8; if len <= 1024 { len as usize } else { return Err(INVALID_PARAMETER) }];
        if !crate::vm::copy_from_user(&mut bytes, at) {
            return Err(ERROR_NOACCESS);
        }
        alloc::string::String::from_utf8(bytes).map_err(|_| INVALID_PARAMETER)
    };
    let put = |at: u64, words: &[u32]| {
        let bytes = unsafe { core::slice::from_raw_parts(words.as_ptr() as *const u8, words.len() * 4) };
        if crate::vm::copy_to_user(at, bytes) { Ok(0) } else { Err(ERROR_NOACCESS) }
    };
    let slot = || pipe_slot(handle).ok_or(INVALID_HANDLE);
    match op {
        // An instance of a named pipe: name and length, and six words of
        // what it is to be. The handle, with FLAG if there were others.
        0 => {
            let mut w = [0u8; 28];
            if !crate::vm::copy_from_user(&mut w, b) {
                return Err(ERROR_NOACCESS);
            }
            let word = |i: usize| u32::from_le_bytes([w[i * 4], w[i * 4 + 1], w[i * 4 + 2], w[i * 4 + 3]]);
            let (h, others) = pipe::create(pipe::Named {
                name: name(handle, a)?,
                inbound: word(0) & 1 != 0,
                outbound: word(0) & 2 != 0,
                first: word(0) & 4 != 0,
                message: word(1) != 0,
                mode: word(2) as u8,
                most: word(3),
                out_room: word(4) as usize,
                in_room: word(5) as usize,
                patience: word(6),
            })?;
            Ok(PIPE_MARK | h as u64 | if others { FLAG } else { 0 })
        }
        // A client's end of one by name; `b` is 1 to read, 2 to write.
        1 => Ok(PIPE_MARK | pipe::join(&name(handle, a)?, b & 1 != 0, b & 2 != 0)? as u64),
        // Whether a server has its client; `a` 1 to wait for it, 2 for
        // asking again.
        2 => {
            let h = slot()?;
            if a != 1 {
                return pipe::connect(h, true, a == 2).map(|_| 0);
            }
            let mut again = false;
            let on = pipe::waits_for_client(h)?;
            until(|| match pipe::connect(h, false, core::mem::replace(&mut again, true)) {
                Err(IO_PENDING) => Err(Some(on)),
                other => Ok(other),
            })
            .ok_or(NO_DATA)?
            .map(|_| 0)
        }
        3 => pipe::disconnect(slot()?).map(|_| 0),
        4 => {
            let about = pipe::about(slot()?)?;
            let words = unsafe {
                core::slice::from_raw_parts(&about as *const pipe::About as *const u32,
                                            core::mem::size_of::<pipe::About>() / 4)
            };
            put(a, words)
        }
        // Peek: into `a`, at most `b`; `c` gets how many were copied, how
        // many there are, and how much of the message is left.
        5 => {
            let (bytes, there, left) = pipe::peek(slot()?, b as usize)?;
            if !bytes.is_empty() && !crate::vm::copy_to_user(a, &bytes) {
                return Err(ERROR_NOACCESS);
            }
            put(c, &[bytes.len() as u32, there as u32, left as u32])
        }
        6 => pipe::set_mode(slot()?, a as u8).map(|_| 0),
        // Read and write: `c` 1 to wait.
        7 => pipe_read(slot()?, a, b, c == 1).map(|(n, more)| n as u64 | if more { FLAG } else { 0 }),
        8 => pipe_write(slot()?, a, b, c == 1).map(|(n, last)| n as u64 | if last { FLAG } else { 0 }),
        // Waits, at most `b` milliseconds, for something this process was
        // told to wait for: how many such there have been, once not `a`.
        9 => Ok(pipe::news(a, b)),
        // Waits for an instance of a name to be free. `b` is how long, one
        // past the largest number of milliseconds meaning what its maker
        // said.
        10 => pipe::wait_free(&name(handle, a)?, u32::try_from(b).ok()).map(|_| 0),
        // Waits for everything written to have been read.
        11 => {
            let h = slot()?;
            until(|| match pipe::drained(h) {
                Ok(Some(on)) => Err(Some(on)),
                Ok(None) => Ok(Ok(0)),
                Err(e) => Ok(Err(e)),
            })
            .unwrap_or(Err(BROKEN_PIPE))
        }
        12 => pipe::set_inherit(slot()?, a != 0).map(|_| 0),
        13 => pipe::sibling(slot()?).map(|h| PIPE_MARK | h as u64).ok_or(FILE_NOT_FOUND),
        14 => if pipe::is_open(slot()?) { Ok(0) } else { Err(INVALID_HANDLE) },
        _ => Err(INVALID_PARAMETER),
    }
}

/// `write_to(handle, ptr, len)` - a write that knows where it is going.
///
/// A pipe can fill, and a writer that finds it full has to wait for the
/// reader. The waiting is here rather than in the program: a program
/// told "nothing written, try again" would spin without yielding, and
/// the reader it is waiting for cannot run while it does.
fn write_to(handle: u64, ptr: u64, len: u64) -> u64 {
    // Clamped for the same reason a read is: a short write is legal and
    // a caller loops, where a refusal is an error it does not.
    const MAX: u64 = 4096;
    if len == 0 {
        return u64::MAX;
    }
    if let Some(h) = pipe_slot(handle) {
        return pipe_write(h, ptr, len, true).map_or(u64::MAX, |(n, _)| n as u64);
    }
    // The sound device takes what it can and says how much: a caller
    // loops.
    if is_audio(handle) {
        let mut bounce = [0u8; MAX as usize];
        let bytes = &mut bounce[..len.min(MAX) as usize];
        if !crate::vm::copy_from_user(bytes, ptr) {
            return u64::MAX;
        }
        // A program writing samples means to be heard: the quiet
        // route the device came up with opens here, once.
        crate::sound::loudspeaker();
        return crate::sound::write(bytes) as u64;
    }
    // Zero, one and two are the console, and so is anything else: a write
    // to a file goes through `append`.
    write(ptr, len.min(MAX))
}

/// The window calls, which are one system call with an operation.
/// A string a program handed over, if the memory is its to read.
/// `SYS_GPU`. A refusal is said in the log - only there, because a
/// program's own output is its own - and returned as REFUSED.
fn gpu_call(op: u64, a: u64, b: u64) -> u64 {
    use crate::gpu::{self, Refusal};
    let Some(me) = crate::process::current().map(|p| p.id) else { return REFUSED };
    let answer: Result<u64, Refusal> = match op {
        0 => gpu::open(me).map(|s| s as u64),
        1 => {
            // Checked before anything is allocated, so a bad pointer
            // costs nothing.
            if b == 0 || !crate::user::writable(b, 16) {
                Err(Refusal::Range)
            } else {
                gpu::memory(me, a).map(|(cpu, card)| {
                    unsafe {
                        (b as *mut u64).write_unaligned(cpu);
                        ((b + 8) as *mut u64).write_unaligned(card);
                    }
                    cpu
                })
            }
        }
        // Bit 0 of `b` set: free now, without the courtesy wait for the
        // program's own fence. Safe either way - see `gpu::free`.
        2 => gpu::free(me, a, b & 1 == 0).map(|_| 0),
        3 => gpu::submit(me, a, b as u32).map(|seq| seq as u64),
        // Several segments as one submission: `a` the records, `b` how
        // many (1 to MAX_SEGMENTS); REFUSED - 1 when the ring stayed full
        // and nothing was submitted. A record is two u64s: the segment's
        // card address, and its length in words with bit 63 set when the
        // card is to fetch it only after everything before it is done.
        13 => {
            let n = b as usize;
            if n == 0 || n > gpu::MAX_SEGMENTS || a == 0 || !crate::user::readable(a, 16 * n as u64) {
                Err(Refusal::Range)
            } else {
                let mut segments = [gpu::Segment { gpu: 0, words: 0, wait: false }; gpu::MAX_SEGMENTS];
                for (i, s) in segments.iter_mut().take(n).enumerate() {
                    let (va, len) = unsafe { (((a + 16 * i as u64) as *const u64).read_unaligned(),
                                              ((a + 16 * i as u64 + 8) as *const u64).read_unaligned()) };
                    let words = len & !(1 << 63);
                    *s = gpu::Segment { gpu: va, words: words.min(u32::MAX as u64) as u32, wait: len >> 63 != 0 };
                    if words > u32::MAX as u64 {
                        s.words = 0;
                    }
                }
                gpu::submit_segments(me, &segments[..n]).map(|seq| seq as u64)
            }
        }
        4 => gpu::wait(me, a as u32, b).map(|_| 0),
        5 => gpu::close(me).map(|_| 0),
        // A window's swapchain into the channel, written at `b`: image
        // 0's card address (u64), pitch, width, height, images (u32s),
        // and the card bytes from one image to the next (u64).
        7 => {
            if b == 0 || !crate::user::writable(b, 32) {
                Err(Refusal::Range)
            } else {
                gpu::map_window(me, a as usize).map(|(va, pitch, w, h, n, stride)| {
                    unsafe {
                        (b as *mut u64).write_unaligned(va);
                        ((b + 8) as *mut u32).write_unaligned(pitch);
                        ((b + 12) as *mut u32).write_unaligned(w);
                        ((b + 16) as *mut u32).write_unaligned(h);
                        ((b + 20) as *mut u32).write_unaligned(n);
                        ((b + 24) as *mut u64).write_unaligned(stride);
                    }
                    0
                })
            }
        }
        // An image of that swapchain to draw into (`b` ms at most).
        8 => gpu::acquire(me, a as usize, b).map(|j| j as u64),
        // Present: `b` is the fence (bits 63:32), FIFO when bit 8 is
        // clear and mailbox when set, and the image (bits 7:0).
        9 => gpu::present(me, a as usize, (b & 0xff) as usize, (b >> 32) as u32,
                          b & 0x100 == 0),
        // The class-engine ids: 3D and copy at `a`, and with `b` not
        // zero compute's after them.
        6 => {
            let bytes = if b != 0 { 12 } else { 8 };
            if a == 0 || !crate::user::writable(a, bytes) {
                Err(Refusal::Range)
            } else {
                gpu::info(me).map(|(gr, ce, compute)| {
                    unsafe {
                        (a as *mut u32).write_unaligned(gr);
                        ((a + 4) as *mut u32).write_unaligned(ce);
                        if b != 0 {
                            ((a + 8) as *mut u32).write_unaligned(compute);
                        }
                    }
                    0
                })
            }
        }
        // Pages of the caller's memory seen again with a PTE kind: `a`
        // the program address, `b` two u64s - bytes, kind. The answer is
        // the new card address.
        10 => {
            if b == 0 || !crate::user::readable(b, 16) {
                Err(Refusal::Range)
            } else {
                let (bytes, kind) = unsafe { ((b as *const u64).read_unaligned(),
                                              ((b + 8) as *const u64).read_unaligned()) };
                gpu::alias(me, a, bytes, kind)
            }
        }
        // And taken back: `a` the card address `alias` gave.
        11 => gpu::unalias(me, a).map(|_| 0),
        // Whether the channel is lost, listening to the firmware for up
        // to `b` ms for the news. 1 lost, 0 not; written at `a`, 32
        // bytes: lost (u32), the RC exception (u32, 0 when not lost),
        // the fault record's type (u32, u32::MAX when there is none),
        // the witness page's words that are not zero (u32), the fault's
        // address (u64), the first such witness word and its offset
        // (u32s). Every refusal of a lost channel is REFUSED like any
        // other; this is how a program tells them apart.
        12 => {
            if a == 0 || !crate::user::writable(a, 32) {
                Err(Refusal::Range)
            } else {
                gpu::status(me, b.min(10_000)).map(|st| {
                    let (kind, va) = st.lost.and_then(|l| l.fault).unwrap_or((u32::MAX, 0));
                    let (first, at) = st.witness_first.unwrap_or((0, 0));
                    unsafe {
                        (a as *mut u32).write_unaligned(st.lost.is_some() as u32);
                        ((a + 4) as *mut u32).write_unaligned(st.lost.map_or(0, |l| l.exception));
                        ((a + 8) as *mut u32).write_unaligned(kind);
                        ((a + 12) as *mut u32).write_unaligned(st.witness_written);
                        ((a + 16) as *mut u64).write_unaligned(va);
                        ((a + 24) as *mut u32).write_unaligned(first);
                        ((a + 28) as *mut u32).write_unaligned(at);
                    }
                    st.lost.is_some() as u64
                })
            }
        }
        // What the SM said about the warp that took the channel down,
        // listening up to `b` ms for the loss as STATUS does; written at
        // `a`, 32 bytes: where it came from (u32: 0 nothing, 1 the
        // firmware's SM error state, 2 the SM's registers), the warp ESR
        // (u32), the PC (u64), the SM (u32, GPC << 16 | TPC << 8 | SM,
        // u32::MAX when only the firmware's SM id is known), the global
        // ESR (u32), and the PC's offset into the code registered with
        // op 15 that holds it and that code's tag (u32s, u32::MAX when
        // none). Returns the first word.
        14 => {
            if a == 0 || !crate::user::writable(a, 32) {
                Err(Refusal::Range)
            } else {
                gpu::sm_fault(me, b.min(10_000)).map(|f| {
                    use crate::smfault::Source;
                    let source = f.map_or(0, |f| match f.report.source {
                        Source::Firmware => 1,
                        Source::Registers => 2,
                    });
                    let (esr, pc, global) = f.map_or((0, 0, 0), |f| (f.report.warp_esr, f.report.pc, f.report.global_esr));
                    let place = f.and_then(|f| f.report.place)
                        .map_or(u32::MAX, |p| (p.gpc as u32) << 16 | (p.tpc as u32) << 8 | p.sm as u32);
                    let (off, tag) = f.and_then(|f| f.place)
                        .map_or((u32::MAX, u32::MAX), |(c, off)| (off.min(u32::MAX as u64 - 1) as u32, c.tag));
                    unsafe {
                        (a as *mut u32).write_unaligned(source);
                        ((a + 4) as *mut u32).write_unaligned(esr);
                        ((a + 8) as *mut u64).write_unaligned(pc);
                        ((a + 16) as *mut u32).write_unaligned(place);
                        ((a + 20) as *mut u32).write_unaligned(global);
                        ((a + 24) as *mut u32).write_unaligned(off);
                        ((a + 28) as *mut u32).write_unaligned(tag);
                    }
                    source as u64
                })
            }
        }
        // Where the program put shader code, so a fault's PC can be
        // named: `a` points at 24 bytes - the card address (u64), bytes,
        // header bytes in front of the first instruction, a tag of the
        // program's own (its name for the shader), the stage (u32s).
        15 => {
            if a == 0 || !crate::user::readable(a, 24) {
                Err(Refusal::Range)
            } else {
                let r = |at: u64| unsafe { ((a + at) as *const u32).read_unaligned() };
                let code = crate::smfault::Code {
                    va: unsafe { (a as *const u64).read_unaligned() },
                    bytes: r(8), header: r(12), tag: r(16), stage: r(20),
                };
                gpu::note_code(me, code).map(|_| 0)
            }
        }
        // How much card memory the program should plan for, in bytes:
        // the driver's heap size (`gpu::heap_bytes`). No channel needed -
        // a program asks before it has a device.
        16 => Ok(gpu::heap_bytes()),
        // The VRAM witness: its physical address and how many of its
        // words are not zero, for GPUSAFE's check that a program's copy
        // engine cannot write the card's memory by physical address.
        17 => match gpu::vram_witness() {
            Some((at, written, words)) => {
                let mut out = [0u8; 16];
                out[..8].copy_from_slice(&at.to_le_bytes());
                out[8..12].copy_from_slice(&written.to_le_bytes());
                out[12..].copy_from_slice(&words.to_le_bytes());
                if crate::vm::copy_to_user(a, &out) { Ok(0) } else { Err(Refusal::Range) }
            }
            None => Err(Refusal::NoMemory),
        },
        // A program's VRAM (VRAM.md, memory type 0), named by card
        // address: 18 takes `a` bytes and answers the card address; 19
        // gives back the allocation at card address `a` (`b` bit 0:
        // without the courtesy wait); 20 sees `b`'s {bytes, kind} of it
        // from card address `a` again with that kind and answers the new
        // address (11 takes it back); 21 writes {heap, this program's,
        // the pool's free} to `a`, or is refused when programs get none.
        18 => gpu::vram_memory(me, a),
        19 => gpu::vram_free(me, a, b & 1 == 0).map(|_| 0),
        20 => {
            let mut args = [0u8; 16];
            if !crate::vm::copy_from_user(&mut args, b) {
                Err(Refusal::Range)
            } else {
                let bytes = u64::from_le_bytes(args[..8].try_into().unwrap_or([0; 8]));
                let kind = u64::from_le_bytes(args[8..].try_into().unwrap_or([0; 8]));
                gpu::vram_alias(me, a, bytes, kind)
            }
        }
        // VRAM the program's processor writes (memory type 2): 22 takes
        // `a` bytes and writes {processor address, card address} to `b`
        // (freed with 19, by card address); 23 answers 1 when BAR1 maps
        // the pool and such memory can be had.
        22 => match gpu::vram_memory_placed(me, a, true) {
            Ok((gpu, cpu)) => {
                let mut out = [0u8; 16];
                out[..8].copy_from_slice(&cpu.to_le_bytes());
                out[8..].copy_from_slice(&gpu.to_le_bytes());
                if crate::vm::copy_to_user(b, &out) {
                    Ok(0)
                } else {
                    let _ = gpu::vram_free(me, gpu, false);
                    Err(Refusal::Range)
                }
            }
            Err(e) => Err(e),
        },
        // Whether compressed render targets are offered: 0 for no, else
        // the size they keep to (bits 31:0), whether colour may use
        // post-L2 compression (bit 32) and which groups of them (from bit
        // 33). Asked once, when a program makes
        // its device.
        24 => Ok(crate::compression::answer()),
        23 => if gpu::bar1_ready() { Ok(1) } else { Err(Refusal::NoMemory) },
        21 => match gpu::vram_info(me) {
            Some((heap, mine, free)) => {
                let mut out = [0u8; 24];
                out[..8].copy_from_slice(&heap.to_le_bytes());
                out[8..16].copy_from_slice(&mine.to_le_bytes());
                out[16..].copy_from_slice(&free.to_le_bytes());
                if crate::vm::copy_to_user(a, &out) { Ok(0) } else { Err(Refusal::Range) }
            }
            None => Err(Refusal::NoMemory),
        },
        _ => Err(Refusal::Range),
    };
    // A channel found lost: its fault record, and for a shader's fault
    // the warp's PC, asked for and said now - no lock is held here - so
    // the log has it whatever the program does next. Once per loss.
    if matches!(answer, Err(Refusal::Lost(_))) {
        gpu::fault_after(me);
    }
    answer.unwrap_or_else(|why| {
        // A segment submission that found the ring full for a second is
        // told so apart (REFUSED - 1), not logged: the card is busy - its
        // method processor may be parked on an event the program has
        // still to set - and the driver asks again.
        if op == 13 && matches!(why, Refusal::Full) {
            return REFUSED - 1;
        }
        // A poll's "not yet" is an answer, not a refusal worth a line;
        // and a lost channel was said once, when it was noticed, so its
        // every refusal after that is not said again.
        if !matches!(why, Refusal::NotYet | Refusal::Lost(_)) {
            crate::log_println!("  gpu: process {} op {}: {}", me, op, why);
        }
        REFUSED
    })
}

fn user_text(at: u64, len: u64) -> Option<alloc::string::String> {
    // Long enough for a library asked for by full path, deep in a game's
    // folder; names alone are far shorter.
    if len == 0 || len > 4096 || !crate::user::readable(at, len) {
        return None;
    }
    let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, len as usize) };
    core::str::from_utf8(bytes).ok().map(alloc::string::String::from)
}

/// Libraries by name, at run time. Zero is "no" throughout: a library
/// not on the disk, a name not exported, memory not the caller's.
fn library_call(what: u64, a: u64, b: u64, c: u64) -> u64 {
    match what {
        0 => match user_text(a, b) {
            Some(name) => crate::user::load_library_now(&name).unwrap_or(0),
            None => 0,
        },
        1 => match user_text(a, b) {
            Some(name) => crate::user::library_named(&name).unwrap_or(0),
            None => 0,
        },
        2 => match user_text(b, c) {
            Some(name) => crate::user::export_address(a, &name).unwrap_or(0),
            None => 0,
        },
        // By ordinal: `GetProcAddress` handed a number where the name
        // would be.
        3 => crate::user::export_by_ordinal(a, b as u32).unwrap_or(0),
        // `SetDllDirectoryW`: a kernel path, or nothing (b = 0) for none.
        5 => {
            if b == 0 {
                crate::dllpath::set_directory(None) as u64
            } else {
                match user_text(a, b) {
                    Some(dir) => crate::dllpath::set_directory(Some(&dir)) as u64,
                    None => 0,
                }
            }
        }
        // `GetDllDirectoryW`: the kernel path into `a` (room `b`), and
        // its length; zero when none is set or it would not fit.
        6 => match crate::dllpath::directory() {
            Some(dir) if dir.len() as u64 <= b && crate::vm::copy_to_user(a, dir.as_bytes()) => dir.len() as u64,
            _ => 0,
        },
        // The process's libraries one at a time, for the module lists
        // (`K32EnumProcessModules` and its neighbours): the `a`th one's
        // base, with its file name written NUL-terminated into `b` (room
        // `c`, cut short to fit). Zero past the last. The program itself
        // is not in the list - the shim knows its own base and name.
        7 => {
            let Some(process) = crate::process::current() else { return 0 };
            let held = process.libraries.lock();
            let Some(lib) = held.get(a as usize) else { return 0 };
            if b != 0 && c > 0 {
                let n = lib.name.len().min(c as usize - 1);
                let mut bytes = alloc::vec::Vec::with_capacity(n + 1);
                bytes.extend_from_slice(&lib.name.as_bytes()[..n]);
                bytes.push(0);
                if !crate::vm::copy_to_user(b, &bytes) {
                    return 0;
                }
            }
            lib.base
        }
        // The file a module was read from, for `GetModuleFileName`: the
        // module whose base is `a` - the program, the shim, or a library -
        // as a rooted kernel path, written NUL-terminated into `b` (room
        // `c`) when it fits. Its length in bytes either way; zero for an
        // address that is no module's base. kernel32 puts the drive on.
        9 => {
            let Some(process) = crate::process::current() else { return 0 };
            let path = if a == crate::user::PE_PROGRAM {
                process.image_path.clone()
            } else if a == crate::user::PE_SHIM {
                alloc::string::String::from("\\KERNEL32.SHM")
            } else {
                match process.libraries.lock().iter().find(|l| l.base == a) {
                    Some(lib) => lib.path.clone(),
                    None => return 0,
                }
            };
            if path.is_empty() {
                return 0;
            }
            if b != 0 && (path.len() as u64) < c {
                let mut bytes = alloc::vec::Vec::with_capacity(path.len() + 1);
                bytes.extend_from_slice(path.as_bytes());
                bytes.push(0);
                if !crate::vm::copy_to_user(b, &bytes) {
                    return 0;
                }
            }
            path.len() as u64
        }
        // What an API set name is to the loader (apiset.rs, `query`):
        // the name at `a` (length `b`); the library's file name, if it is
        // one, written NUL-terminated into the 64 bytes at `c`.
        8 => match user_text(a, b) {
            Some(name) => {
                let lower = name.to_ascii_lowercase();
                let mut lib = alloc::string::String::new();
                let answer = crate::apiset::query(&lower, &mut lib);
                if c != 0 && !lib.is_empty() {
                    let mut bytes = alloc::vec::Vec::from(&lib.as_bytes()[..lib.len().min(63)]);
                    bytes.push(0);
                    if !crate::vm::copy_to_user(c, &bytes) {
                        return 0;
                    }
                }
                answer
            }
            None => 0,
        },
        _ => 0,
    }
}

/// `SYS_SUSPEND`. The thread must be one of the caller's own: a program
/// that could hold another program's threads off their cores could stop
/// any program on the machine.
fn suspend_call(which: u64, more: bool) -> u64 {
    let me = crate::thread::current_handle();
    let thread = if which == u64::MAX { me } else { crate::thread::Handle::from_u64(which) };
    // Whose it is, first, and by the owner that outlives the thread: a
    // thread of another process answers the same whether it is running
    // or finished, so the answer says nothing about it.
    let mine = crate::process::current_ptr();
    if mine.is_null() || crate::thread::owner_of(thread) != mine {
        return REFUSED;
    }
    // A thread of ours that has finished has no count to change, and
    // Windows answers zero for one rather than failing - the handle is
    // still good.
    if crate::thread::finished(thread) {
        return 0;
    }
    match crate::thread::suspend(thread, more) {
        None => 0,
        Some(crate::thread::Suspended::TooMany) => TOO_SUSPENDED,
        Some(crate::thread::Suspended::Was(was)) => {
            // Not back until it has stopped - unless it is this thread,
            // which stops on this call's own way out.
            if more && thread != me {
                crate::thread::wait_until_stopped(thread);
            }
            was as u64
        }
    }
}

/// `SYS_TERMINATE`. Same ownership rule as `suspend`. A thread that has
/// finished has nothing to be told, and its exit code stays its own.
fn terminate_call(which: u64, code: u32) -> u64 {
    let thread = crate::thread::Handle::from_u64(which);
    let mine = crate::process::current_ptr();
    if mine.is_null() || crate::thread::owner_of(thread) != mine {
        return REFUSED;
    }
    if !crate::thread::finished(thread) {
        crate::thread::terminate(thread, code);
    }
    0
}

/// `SYS_CONTEXT`. Same ownership rule as `suspend`, for the same reason
/// and more: these are the registers.
fn context_call(which: u64, write: bool, at: u64) -> u64 {
    let thread = crate::thread::Handle::from_u64(which);
    let mine = crate::process::current_ptr();
    if thread == crate::thread::current_handle() || mine.is_null() {
        return REFUSED;
    }
    // Ownership before anything else, by the owner that outlives the
    // thread (`suspend_call`), so that another process's threads all
    // answer REFUSED, finished or not.
    if crate::thread::owner_of(thread) != mine {
        return REFUSED;
    }
    if crate::thread::finished(thread) {
        return THREAD_GONE;
    }
    let size = crate::context::SIZE as u64;
    if at % 16 != 0 || !crate::user::writable(at, size) {
        return BAD_CONTEXT;
    }
    // Copied in whole first: the parts the flags do not name go back
    // out as they came, which is what Windows does with them.
    let mut ctx = [0u8; crate::context::SIZE];
    if !crate::vm::copy_from_user(&mut ctx, at) {
        return BAD_CONTEXT;
    }
    // The extended state, when the CONTEXT asks for it and there is any
    // (`context.rs`): found through the CONTEXT_EX after the CONTEXT, as
    // `LocateXStateFeature` finds it, and copied in whole too - its
    // header's mask says which components the caller wants read, or is
    // giving. Only a CONTEXT_EX that is one - pointing back at this
    // CONTEXT, its extended state after it and long enough - the same
    // test the shim makes (its `ext_chunk`). Anything else is a CONTEXT
    // that says XSTATE without the extension behind it - a copy of an
    // exception's, taken by `*ContextRecord` - and is treated as the
    // legacy CONTEXT it is, as `RtlRestoreContext` treats it, rather
    // than having 24 stray bytes taken for an address to write to. On a
    // processor with nothing beyond x87 and SSE the flag asks for
    // nothing and is let through, as before.
    let flags = crate::context::flags_of(&ctx);
    let mut ext_at = None;
    if flags & crate::context::XSTATE == crate::context::XSTATE && crate::xstate::extended() != 0 {
        let ex_at = at + size;
        let mut ex = [0u8; crate::context::CONTEXT_EX_SIZE];
        if crate::vm::copy_from_user(&mut ex, ex_at) {
            let word = |i: usize| u32::from_le_bytes(ex[i..i + 4].try_into().unwrap());
            let back = (-(crate::context::SIZE as i32)) as u32;
            let offset = word(16) as i32 as i64;
            let length = word(20) as usize;
            let chunk_at = (ex_at as i64).wrapping_add(offset) as u64;
            let well_formed = word(0) == back && word(8) == back
                && word(12) == crate::context::SIZE as u32
                && offset >= crate::context::CONTEXT_EX_SIZE as i64
                && length >= crate::context::CHUNK_LEN;
            let reachable = if write {
                crate::user::readable(chunk_at, crate::context::CHUNK_LEN as u64)
            } else {
                crate::user::writable(chunk_at, crate::context::CHUNK_LEN as u64)
            };
            if well_formed {
                if !reachable {
                    return BAD_CONTEXT;
                }
                ext_at = Some(chunk_at);
            }
        }
    }
    let mut chunk = [0u8; crate::context::CHUNK_LEN];
    if let Some(chunk_at) = ext_at {
        if !crate::vm::copy_from_user(&mut chunk, chunk_at) {
            return BAD_CONTEXT;
        }
    }
    // The closure says whether it changed the vector registers, so that
    // only a write that did pays for handing them back.
    let mut refused = false;
    let done = crate::thread::with_stopped(thread, |frame, fx| {
        if write {
            match crate::context::apply(&ctx, frame, fx) {
                Some(changed) => {
                    if ext_at.is_some() {
                        crate::context::write_ext(&chunk, fx);
                        true
                    } else {
                        changed
                    }
                }
                None => {
                    refused = true;
                    false
                }
            }
        } else {
            let state = crate::context::State::of(frame, fx);
            crate::context::fill(&mut ctx, flags, &state);
            if ext_at.is_some() {
                crate::context::read_ext(&mut chunk, fx);
            }
            false
        }
    });
    if done.is_none() {
        return THREAD_GONE;
    }
    if refused {
        return BAD_VALUES;
    }
    if !write {
        if !crate::vm::copy_to_user(at, &ctx) {
            return BAD_CONTEXT;
        }
        if let Some(chunk_at) = ext_at {
            if !crate::vm::copy_to_user(chunk_at, &chunk) {
                return BAD_CONTEXT;
            }
        }
    }
    0
}

/// `SYS_ADDRESS`: sleep while a word holds a value, or wake whoever is.
///
/// The read happens after `arm`, not before. A thread releasing a lock
/// writes the word and then wakes; if this read the word first and armed
/// second, a release landing between the two would wake nobody and the
/// waiter would sleep on a lock that was already free - until the
/// backstop, a millisecond later, on every contended acquire.
fn address_wait(size: u64, at: u64, value: u64) -> u64 {
    if size == 0 {
        crate::thread::wake(crate::thread::Wait::Address(at));
        return 0;
    }
    if !matches!(size, 1 | 2 | 4 | 8) || at % size != 0 || !crate::user::readable(at, size) {
        return REFUSED;
    }
    // Through the copy that fails rather than faults: another thread can
    // free the word between the check above and the read. A word the
    // program no longer has reads as whatever it is not waiting for.
    let read = || {
        let mut word = [0u8; 8];
        if !crate::vm::copy_from_user(&mut word[..size as usize], at) {
            return !value;
        }
        u64::from_le_bytes(word)
    };
    let mask = if size == 8 { u64::MAX } else { (1u64 << (size * 8)) - 1 };
    crate::thread::arm(crate::thread::Wait::Address(at));
    // The arm is a store and the read below is a load of a different
    // address, and x86 lets a load pass an earlier store. Without a
    // full fence the word can be read before the wait is visible: a
    // waker on another core writes the word, finds nobody armed, and
    // this thread then sleeps on a value that has already changed. A
    // release ordering on the store does not prevent it; only this does.
    core::sync::atomic::fence(Ordering::SeqCst);
    if read() != value & mask {
        crate::thread::disarm();
        return 1;
    }
    crate::thread::sleep();
    crate::thread::disarm();
    0
}

/// A program's line for the log. Trailing line ends are dropped; the
/// text is shown indented the way the kernel's own lines are.
fn log_line(at: u64, len: u64) -> u64 {
    if len == 0 || len > 1024 || !crate::user::readable(at, len) {
        return 0;
    }
    let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, len as usize) };
    let text = core::str::from_utf8(bytes).unwrap_or("(not text)");
    crate::log_println!("  {}", text.trim_end_matches(['\r', '\n']));
    1
}

fn window_call(what: u64, a: u64, b: u64, c: u64) -> u64 {
    match what {
        // Make one. `a` and `b` are where, `c` packs the size.
        0 => {
            let Some(process) = crate::process::current() else {
                return REFUSED;
            };
            let width = (c & 0xFFFF) as usize;
            let height = (c >> 16) as usize;
            crate::log_println!("  window asked: {}x{} at {},{}", width, height, a, b);
            let Some(handle) =
                crate::window::create(process.id, a as usize, b as usize, width, height)
            else {
                return REFUSED;
            };
            // Mapped straight away rather than on request: a window
            // whose buffer a program has not been given is a window it
            // cannot draw in, and the two acts have no reason to be
            // separate.
            let Some(frames) = crate::window::frames(handle) else {
                return REFUSED;
            };
            match unsafe { crate::user::map_frames(&frames, 0) } {
                Some(at) => {
                    crate::window::note_mapping(handle, at);
                    handle as u64
                }
                None => {
                    crate::window::destroy(handle);
                    REFUSED
                }
            }
        }
        // Where its buffer is. The size comes back too, because a
        // program that asked for one size may have been given another
        // and drawing to the size it asked for would run off the end.
        1 => match crate::window::describe(a as usize) {
            Some((at, _, _, width, height)) => {
                if b != 0 && crate::user::writable(b, 8) {
                    unsafe {
                        (b as *mut u32).write_unaligned(width as u32);
                        ((b + 4) as *mut u32).write_unaligned(height as u32);
                    }
                }
                at
            }
            None => REFUSED,
        },
        2 => {
            // Said on the serial line because a program with a window and
            // no console output is otherwise silent from the outside, and
            // "did it get as far as showing something" is the first
            // question about one.
            crate::log_println!("  window {} {}", a, if b != 0 { "shown" } else { "hidden" });
            crate::window::show(a as usize, b != 0);
            0
        }
        // Which window a buffer address belongs to. `a` is the address;
        // the size comes back through `b` and the window's own buffer
        // start is the answer, so a caller handed a pointer part way in
        // can work out where the top-left is.
        4 => match crate::window::by_buffer(a) {
            Some((start, width, height)) => {
                if b != 0 && crate::user::writable(b, 8) {
                    unsafe {
                        (b as *mut u32).write_unaligned(width as u32);
                        ((b + 4) as *mut u32).write_unaligned(height as u32);
                    }
                }
                start as u64
            }
            None => REFUSED,
        },
        3 => {
            if crate::window::present(a as usize) { 0 } else { REFUSED }
        }
        // Gone for good: hidden, and its surface given back.
        5 => {
            crate::window::release(a as usize);
            0
        }
        // The display: the panel's width and height as the firmware set
        // its mode, its refresh rate in millihertz - zero when nothing
        // has measured it - and the smallest pane the desktop lets a
        // window be dragged to, written as five u32s at `a`. What user32
        // answers every monitor and display question from, so they agree
        // with each other and with the glass.
        7 => {
            let (w, h, mhz) = crate::screen::panel();
            if w == 0 || h == 0 || !crate::user::writable(a, 20) {
                return REFUSED;
            }
            let (min_w, min_h) = crate::commands::PANE_MIN;
            let v = [w as u32, h as u32, mhz, min_w as u32, min_h as u32];
            for (n, x) in v.iter().enumerate() {
                unsafe { ((a + 4 * n as u64) as *mut u32).write_unaligned(*x) };
            }
            0
        }
        // A new size, `b` packing width and height. The window's buffer
        // moves if it has to; the program asks where with op 1.
        6 => {
            if crate::window::resize(a as usize, (b & 0xFFFF) as usize, (b >> 16) as usize) {
                0
            } else {
                REFUSED
            }
        }
        _ => REFUSED,
    }
}

/// `open(name, len)` - a handle, or zero.
///
/// Zero rather than REFUSED, because a handle is a small number and
/// zero is the one value that can never be a valid one. A program
/// checking `if handle == 0` is checking the right thing without
/// having to be told a convention.
fn open(ptr: u64, len: u64) -> u64 {
    match name_from_user(ptr, len) {
        // The sound device, before the filesystem is asked - there is
        // no file of that name and there should not have to be.
        Some(name) if names_audio(&name) => {
            let mut mapper = unsafe {
                crate::memory::page_table(crate::memory::phys_offset())
            };
            let devices = crate::pci::scan();
            if crate::sound::acquire(&devices, &mut mapper) {
                AUDIO_MARK
            } else {
                0
            }
        }
        Some(name) => crate::vfs::open_for_process(&name).unwrap_or(0),
        None => 0,
    }
}

/// `SYS_FOPEN`.
fn fopen(path: u64, len: u64, args: u64) -> u64 {
    let Some(name) = name_from_user(path, len) else { return REFUSED };
    if !crate::user::readable(args, 16) {
        return REFUSED;
    }
    let mut a = [0u32; 4];
    unsafe { core::ptr::copy_nonoverlapping(args as *const u32, a.as_mut_ptr(), 4) };
    match crate::vfs::open_ex(&name, a[0], a[1], a[2], a[3]) {
        Ok((h, existed)) => h | (existed as u64) << 40,
        Err(e) => file_error(e),
    }
}

/// The most one `write_at` or `read_at` moves: what `read` takes.
const FILE_CALL_MOST: u64 = 4 * 1024 * 1024;

/// `SYS_WRITE_AT`.
fn write_at(handle: u64, offset: u64, from: u64, len: u64) -> u64 {
    if len > FILE_CALL_MOST || (len > 0 && !crate::user::readable(from, len)) {
        return file_error(crate::vfs::Error::Invalid);
    }
    // Copied in first: writing the disk waits for it, and the program's
    // buffer may be gone by then.
    let mut data = alloc::vec![0u8; len as usize];
    if len > 0 && !crate::vm::copy_from_user(&mut data, from) {
        return file_error(crate::vfs::Error::Invalid);
    }
    let at = match offset {
        AT_END => crate::vfs::Where::End,
        AT_POSITION => crate::vfs::Where::Position,
        o => crate::vfs::Where::At(o),
    };
    crate::vfs::write_ex(handle, at, &data).map_or_else(file_error, |n| n as u64)
}

/// `SYS_READ_AT`.
fn read_at(handle: u64, offset: u64, into: u64, len: u64) -> u64 {
    if len == 0 {
        return 0;
    }
    if len > FILE_CALL_MOST || !crate::user::writable(into, len) {
        return file_error(crate::vfs::Error::Invalid);
    }
    let mut buf = alloc::vec![0u8; len as usize];
    let at = if offset == AT_POSITION { None } else { Some(offset) };
    match crate::vfs::read_ex(handle, at, &mut buf) {
        Ok(n) if crate::vm::copy_to_user(into, &buf[..n]) => n as u64,
        Ok(_) => file_error(crate::vfs::Error::Invalid),
        Err(e) => file_error(e),
    }
}

/// `read(handle, into, len)` - how many bytes, or REFUSED.
///
/// Zero means the end of the file and not a failure, which is why the
/// two have different values. A short read is not an error either: it
/// means the file ended inside the buffer.
fn read(handle: u64, into: u64, len: u64) -> u64 {
    // Four megabytes a call. It was sixty-four kilobytes when a read was
    // a copy out of a file held whole; reads now come through the block
    // cache and the disk, and a program reading a large file in large
    // pieces should not have to make sixty-four calls for each of them.
    const MAX: u64 = 4 * 1024 * 1024;
    if len == 0 || len > MAX {
        return REFUSED;
    }
    // Writable, not merely mapped. CR0.WP means a read-only page
    // faults under ring 0 just as it would under ring 3 - and that
    // fault halts the machine.
    if !crate::user::writable(into, len) {
        return REFUSED;
    }
    // Into the kernel, then out: reading the disk waits for it, and the
    // program's buffer may be gone by then (`vm::copy_to_user`).
    let mut buf = alloc::vec![0u8; len as usize];
    match crate::vfs::read_ex(handle, None, &mut buf) {
        Ok(n) if crate::vm::copy_to_user(into, &buf[..n]) => n as u64,
        // Opened without read access: the reason, as the calls from 80
        // give it, so ReadFile can say ERROR_ACCESS_DENIED.
        Err(crate::vfs::Error::Denied) => file_error(crate::vfs::Error::Denied),
        _ => REFUSED,
    }
}

/// `SYS_FILEINFO`.
fn file_info(what: u64, path: u64, len: u64, into: u64) -> u64 {
    let Some(name) = name_from_user(path, len) else { return REFUSED };
    match what {
        0 => {
            if !crate::user::writable(into, 48) {
                return REFUSED;
            }
            let mut out = [0u8; 48];
            if let Some(a) = crate::vfs::windows_attr_if_windows(&name) {
                // Read-only as well as whatever Windows says, because on
                // this volume it is.
                let flags = a.directory as u32 | 2;
                out[0..4].copy_from_slice(&(a.attributes | 0x01).to_le_bytes());
                out[4..8].copy_from_slice(&flags.to_le_bytes());
                out[8..16].copy_from_slice(&a.size.to_le_bytes());
                out[16..24].copy_from_slice(&a.created.to_le_bytes());
                out[24..32].copy_from_slice(&a.modified.to_le_bytes());
                out[32..40].copy_from_slice(&a.accessed.to_le_bytes());
                out[40..48].copy_from_slice(&a.changed.to_le_bytes());
            } else {
                let Some((directory, size)) = crate::vfs::stat_size(&name) else { return REFUSED };
                let attributes: u32 = if directory { 0x10 } else { 0x80 };
                out[0..4].copy_from_slice(&attributes.to_le_bytes());
                out[4..8].copy_from_slice(&(directory as u32).to_le_bytes());
                out[8..16].copy_from_slice(&size.to_le_bytes());
            }
            if crate::vm::copy_to_user(into, &out) { 0 } else { REFUSED }
        }
        1 => match crate::vfs::writable(&name) {
            Some(true) => 1,
            Some(false) => 0,
            None => REFUSED,
        },
        _ => REFUSED,
    }
}

/// A name from ring 3, checked before it is believed.
fn name_from_user(ptr: u64, len: u64) -> Option<alloc::string::String> {
    if len == 0 || len > PATH_MAX {
        return None;
    }
    if !crate::user::readable(ptr, len) {
        return None;
    }
    let bytes = unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) };
    if bytes.contains(&0) {
        return None;
    }
    let name = core::str::from_utf8(bytes).ok()?;
    // Separators used to be refused outright. That was right when the
    // filesystem had no directories and wrong once it did: it rejected
    // every path with one in it, including the root - so a program
    // asking to enumerate `\` got nothing back, and `busybox ls`
    // failed with no system call reaching the dispatcher at all. The
    // refusal looked like a loader fault for most of an evening.
    //
    // What that check was actually guarding is still guarded. `walk`
    // skips `.` and empty components but looks `..` up as a name, and
    // a FAT32 directory contains a real `..` entry - so a path with one
    // in it would climb out of wherever it started. There is nowhere
    // above the root to reach yet, and there will be, so it is refused
    // here rather than left to be noticed later.
    if name.split(['/', '\\']).any(|part| part == "..") {
        return None;
    }
    Some(alloc::string::String::from(name))
}

/// Where `user::enter` parks the kernel stack pointer to come back to.
///
/// One word, owned by the process, reached from assembly - so it is
/// handed out as an address rather than as a borrow. Null when nothing
/// is running, which `leave_user` treats as a reason to stop rather
/// than a reason to jump.
/// Where `enter` records the kernel's own position, per thread.
///
/// The process holds one of these too, and it was what this used to
/// return. That is correct while only one thread of a process can be in
/// ring 3 and wrong the moment two can: the second to enter overwrites
/// the first, and the first then leaves ring 3 onto the second's kernel
/// stack.
pub fn return_slot() -> u64 {
    crate::thread::return_slot()
}

/// Abandons the user program and goes back to where the kernel entered
/// it. Not a return from anything - the ring 3 stack is dropped where
/// it lies, because nothing on it is ours and nothing on it matters.
pub unsafe fn leave_user() -> ! {
    // Whatever frame it came in with is not one it will go back by.
    crate::thread::left_user();
    let rsp = match crate::process::current() {
        Some(_) => crate::thread::return_point(),
        None => 0,
    };
    if rsp == 0 {
        // Nowhere to go. Halting says so; jumping to zero would say it
        // as a fault somewhere else entirely.
        crate::serial_println!("  a program tried to leave with nowhere to return to");
        loop {
            crate::lock::wait_a_little();
        }
    }
    unsafe {
        core::arch::asm!(
            "mov rsp, {rsp}",
            "ret",
            rsp = in(reg) rsp,
            options(noreturn),
        )
    }
}

/// Turns the instruction on and tells it where to go.
///
/// Called once for the first core from `init`, and again by every core
/// that comes up afterwards. EFER, STAR and LSTAR are per-core
/// registers: a core that never ran this treats `syscall` as an
/// invalid opcode, and one that ran it against a GDT laid out
/// differently returns to ring 3 through whatever happens to sit at
/// those indices.
pub fn init_for_this_core(
    user_code: x86_64::structures::gdt::SegmentSelector,
    user_data: x86_64::structures::gdt::SegmentSelector,
    code: x86_64::structures::gdt::SegmentSelector,
    data: x86_64::structures::gdt::SegmentSelector,
) {
    unsafe {
        // Without this, `syscall` is an invalid opcode.
        Efer::update(|f| f.insert(EferFlags::SYSTEM_CALL_EXTENSIONS));
    }

    // The crate checks the ordering this way round, which is the same
    // constraint the manual states and the reason both GDTs are built
    // as they are.
    Star::write(user_code, user_data, code, data)
        .expect("the GDT is not laid out the way sysret needs");

    LStar::write(VirtAddr::new(entry as usize as u64));
    mask();
}

/// The first core, before there is any per-core state to read.
pub fn init() {
    let sel = crate::gdt::selectors();
    init_for_this_core(sel.user_code, sel.user_data, sel.code, sel.data);
}

fn mask() {

    // Cleared from RFLAGS on the way in. Interrupts first: the stub
    // runs several instructions on the user's stack pointer before it
    // has one of its own, and an interrupt in that window would push
    // the kernel's state onto a stack ring 3 chose.
    SFMask::write(
        RFlags::INTERRUPT_FLAG
            | RFlags::DIRECTION_FLAG
            | RFlags::TRAP_FLAG
            | RFlags::ALIGNMENT_CHECK
            | RFlags::NESTED_TASK,
    );
}

// ---- the Linux interface ---------------------------------------------

/// Linux x86-64 call numbers, as far as anything here answers them.
///
/// Only the ones that are actually reached. The list grows by running a
/// binary and reading what it asked for, which is why an unknown call
/// says its number rather than failing quietly - an unimplemented call
/// that returns zero looks like a call that worked, and a C runtime will
/// build on the lie for a while before falling over somewhere unrelated.
mod linux_nr {
    pub const READ: u64 = 0;
    pub const WRITE: u64 = 1;
    pub const OPEN: u64 = 2;
    pub const CLOSE: u64 = 3;
    pub const LSEEK: u64 = 8;
    pub const MMAP: u64 = 9;
    pub const MPROTECT: u64 = 10;
    pub const MUNMAP: u64 = 11;
    pub const BRK: u64 = 12;
    pub const IOCTL: u64 = 16;
    pub const WRITEV: u64 = 20;
    pub const GETPID: u64 = 39;
    pub const EXIT: u64 = 60;
    pub const ARCH_PRCTL: u64 = 158;
    pub const SET_TID_ADDRESS: u64 = 218;
    pub const EXIT_GROUP: u64 = 231;
    pub const OPENAT: u64 = 257;
    pub const GETRANDOM: u64 = 318;

    // Sockets, by the numbers Linux gave them. A program built against
    // a C library on Linux reaches the same kernel sockets a Windows
    // program reaches through Winsock, which is the point of putting
    // them below both.
    pub const SOCKET: u64 = 41;
    pub const CONNECT: u64 = 42;
    pub const ACCEPT: u64 = 43;
    pub const SENDTO: u64 = 44;
    pub const RECVFROM: u64 = 45;
    pub const SHUTDOWN: u64 = 48;
    pub const BIND: u64 = 49;
    pub const LISTEN: u64 = 50;
    pub const GETSOCKNAME: u64 = 51;
    pub const GETPEERNAME: u64 = 52;
    pub const SETSOCKOPT: u64 = 54;
    pub const GETSOCKOPT: u64 = 55;

    // Everything below was added by running a real binary and reading
    // what it asked for, which is the only honest way to find out.
    pub const RT_SIGACTION: u64 = 13;
    pub const RT_SIGPROCMASK: u64 = 14;
    pub const POLL: u64 = 7;
    pub const GETUID: u64 = 102;
    pub const GETGID: u64 = 104;
    pub const GETEUID: u64 = 107;
    pub const GETEGID: u64 = 108;
    pub const TKILL: u64 = 200;
    pub const CLOCK_GETTIME: u64 = 228;
    pub const SET_ROBUST_LIST: u64 = 273;
    pub const PRLIMIT64: u64 = 302;
    pub const SIGALTSTACK: u64 = 131;
    pub const MADVISE: u64 = 28;
    pub const READLINK: u64 = 89;
    pub const SCHED_GETAFFINITY: u64 = 204;
    pub const FUTEX: u64 = 202;
}

/// A socket call's answer, as its caller reads it.
/// Whether a program's buffer can be sent from. An empty one can be
/// anywhere: an empty datagram is a datagram.
fn sendable(at: u64, length: u64) -> bool {
    length == 0 || crate::user::readable(at, length)
}

fn receivable(at: u64, length: u64) -> bool {
    length == 0 || crate::user::writable(at, length)
}

fn socket_answer(r: Result<u64, crate::socket::Fault>) -> u64 {
    r.unwrap_or_else(|why| why.code())
}

/// Writes words where a program asked for them. `ok`, or REFUSED when
/// they could not go there.
fn words_out(at: u64, words: &[u32], ok: u64) -> u64 {
    let bytes: alloc::vec::Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    if crate::user::writable(at, bytes.len() as u64) && crate::vm::copy_to_user(at, &bytes) { ok } else { REFUSED }
}

/// Linux reports failure as a negative errno in `rax`, not as a flag.
/// These are the handful this kernel can honestly return.
mod errno {
    pub const EPERM: u64 = -1i64 as u64;
    pub const EBADF: u64 = -9i64 as u64;
    pub const ENOMEM: u64 = -12i64 as u64;
    pub const EINVAL: u64 = -22i64 as u64;
    pub const ENOTTY: u64 = -25i64 as u64;
    pub const ENOSYS: u64 = -38i64 as u64;

    // The ones the socket calls need, by the numbers Linux gives them.
    pub const EAGAIN: u64 = -11i64 as u64;
    pub const EFAULT: u64 = -14i64 as u64;
    pub const EMFILE: u64 = -24i64 as u64;
    pub const EPIPE: u64 = -32i64 as u64;
    pub const EADDRINUSE: u64 = -98i64 as u64;
    pub const ECONNREFUSED: u64 = -111i64 as u64;
    pub const EAFNOSUPPORT: u64 = -97i64 as u64;
    pub const EINTR: u64 = -4i64 as u64;
    pub const EACCES: u64 = -13i64 as u64;
    pub const ENFILE: u64 = -23i64 as u64;
    pub const EMSGSIZE: u64 = -90i64 as u64;
    pub const EOPNOTSUPP: u64 = -95i64 as u64;
    pub const EADDRNOTAVAIL: u64 = -99i64 as u64;
    pub const ENETUNREACH: u64 = -101i64 as u64;
    pub const ECONNABORTED: u64 = -103i64 as u64;
    pub const ECONNRESET: u64 = -104i64 as u64;
    pub const EISCONN: u64 = -106i64 as u64;
    pub const ENOTCONN: u64 = -107i64 as u64;
    pub const ETIMEDOUT: u64 = -110i64 as u64;
    pub const EINPROGRESS: u64 = -115i64 as u64;

    /// What a socket's fault is called here.
    pub fn of(why: crate::socket::Fault) -> u64 {
        use crate::socket::Fault::*;
        match why {
            NotSocket => EBADF,
            WouldBlock => EAGAIN,
            Invalid => EINVAL,
            NotConnected => ENOTCONN,
            Refused => ECONNREFUSED,
            TimedOut => ETIMEDOUT,
            Reset => ECONNRESET,
            Aborted => ECONNABORTED,
            InUse => EADDRINUSE,
            Access => EACCES,
            NoAddress => EADDRNOTAVAIL,
            NoNetwork => ENETUNREACH,
            TooLong => EMSGSIZE,
            Shut => EPIPE,
            Connected => EISCONN,
            Unsupported => EOPNOTSUPP,
            TooMany => EMFILE,
            Interrupted => EINTR,
            NoRoom => ENFILE,
        }
    }
    pub const EPROTONOSUPPORT: u64 = -93i64 as u64;
}

/// `arch_prctl(ARCH_SET_FS, addr)`. Linux keeps thread-local storage
/// behind FS where Windows keeps its thread block behind GS, so a static
/// C runtime sets this before it does anything else and reads through it
/// forever after.
const ARCH_SET_FS: u64 = 0x1002;
const ARCH_GET_FS: u64 = 0x1003;
const IA32_FS_BASE: u32 = 0xC000_0100;

/// The three descriptors a program may assume exist without opening
/// them. Only the two output ones do anything; reading standard input
/// reports end of file, which is true - there is no console input routed
/// to a program yet.
const STDIN: u64 = 0;
const STDOUT: u64 = 1;
const STDERR: u64 = 2;

/// `recv` and its kind in Linux's flags, and the level of the options
/// that are the socket's own.
const MSG_DONTWAIT: u64 = 0x40;
const SOL_SOCKET: u64 = 1;

/// What a receive says to a Linux program: a datagram that did not fit
/// is as long as what fitted.
fn linux_receive(r: Result<usize, crate::socket::Fault>, room: usize) -> u64 {
    r.map_or_else(errno::of, |n| n.min(room) as u64)
}

fn linux(r: &mut Regs) -> u64 {
    use linux_nr as nr;
    match r.rax {
        nr::WRITE => {
            if crate::socket::named(r.rdi).is_some() {
                if !crate::user::readable(r.rsi, r.rdx) {
                    return errno::EFAULT;
                }
                let data = unsafe {
                    core::slice::from_raw_parts(r.rsi as *const u8, r.rdx as usize)
                };
                return crate::socket::send(r.rdi, data, false, false, 0).map_or_else(errno::of, |n| n as u64);
            }
            if r.rdi == STDOUT || r.rdi == STDERR {
                write(r.rsi, r.rdx)
            } else {
                errno::EBADF
            }
        }

        // `writev` rather than `write` is what a C runtime usually
        // reaches for, because one call can emit a format string and its
        // arguments without joining them first.
        nr::WRITEV => {
            if r.rdi != STDOUT && r.rdi != STDERR {
                return errno::EBADF;
            }
            writev(r.rsi, r.rdx)
        }

        nr::READ => {
            if crate::socket::named(r.rdi).is_some() {
                if !crate::user::writable(r.rsi, r.rdx) {
                    return errno::EFAULT;
                }
                let into = unsafe {
                    core::slice::from_raw_parts_mut(r.rsi as *mut u8, r.rdx as usize)
                };
                let room = into.len();
                return linux_receive(crate::socket::recv(r.rdi, into, false, false, 0), room);
            }
            if r.rdi == STDIN {
                unsafe { crate::user::read_console(r.rsi, r.rdx) }
            } else {
                match read(r.rdi, r.rsi, r.rdx) {
                    REFUSED => errno::EBADF,
                    n => n,
                }
            }
        }

        // ---- sockets ----
        //
        // The address is handed over as a `sockaddr_in`: a family, a
        // port in network order, then four bytes. Read rather than
        // trusted - a program may pass a shorter structure or a family
        // this does not speak, and the right answer to both is a
        // refusal rather than reading past the end.
        nr::SOCKET => {
            // AF_INET only. SOCK_STREAM is 1 and SOCK_DGRAM is 2, with
            // flags above them that a modern libc sets.
            if r.rdi != 2 {
                return errno::EAFNOSUPPORT;
            }
            const SOCK_NONBLOCK: u64 = 0o4000;
            let made = match r.rsi & 0xFF {
                kind @ (1 | 2) => crate::socket::open(kind == 1),
                _ => return errno::EPROTONOSUPPORT,
            };
            if let (Ok(h), true) = (made, r.rsi & SOCK_NONBLOCK != 0) {
                let _ = crate::socket::set(h, 1, 1);
            }
            made.unwrap_or_else(errno::of)
        }

        nr::CONNECT => match sockaddr_in(r.rsi, r.rdx) {
            Some(to) => match crate::socket::connect(r.rdi, to, false) {
                Ok(()) => 0,
                // Under way, which only connecting has a name of its own
                // for.
                Err(crate::socket::Fault::WouldBlock) => errno::EINPROGRESS,
                Err(why) => errno::of(why),
            },
            None => errno::EINVAL,
        },

        nr::BIND => match sockaddr_in(r.rsi, r.rdx) {
            Some(at) => crate::socket::bind(r.rdi, at).map_or_else(errno::of, |_| 0),
            None => errno::EINVAL,
        },

        nr::LISTEN => crate::socket::listen(r.rdi, r.rsi as i32).map_or_else(errno::of, |_| 0),
        nr::ACCEPT => crate::socket::accept(r.rdi, false, 0).unwrap_or_else(errno::of),

        // `sendto` and `recvfrom` with no address are `send` and `recv`,
        // which is how a C library spells both.
        nr::SENDTO if !sendable(r.rsi, r.rdx) => errno::EFAULT,
        nr::SENDTO => {
            let data = unsafe {
                core::slice::from_raw_parts(r.rsi as *const u8, r.rdx as usize)
            };
            let nowait = r.r10 & MSG_DONTWAIT != 0;
            match sockaddr_in(r.r8, r.r9) {
                Some(to) => match crate::socket::send_to(r.rdi, Some(to), data) {
                    // A stream has one place it goes to, whatever it is
                    // told here.
                    Err(crate::socket::Fault::Unsupported) => crate::socket::send(r.rdi, data, nowait, false, 0),
                    other => other,
                },
                None => crate::socket::send(r.rdi, data, nowait, false, 0),
            }.map_or_else(errno::of, |n| n as u64)
        }

        nr::RECVFROM if !receivable(r.rsi, r.rdx) => errno::EFAULT,
        nr::RECVFROM => {
            const MSG_PEEK: u64 = 2;
            let into = unsafe {
                core::slice::from_raw_parts_mut(r.rsi as *mut u8, r.rdx as usize)
            };
            let (leave, nowait) = (r.r10 & MSG_PEEK != 0, r.r10 & MSG_DONTWAIT != 0);
            let room = into.len();
            match crate::socket::recv_from(r.rdi, into, leave, nowait, 0) {
                Ok((whole, (ip, port))) => {
                    // Tell them who it came from, if they asked.
                    if r.r8 != 0 && crate::user::writable(r.r8, 16) {
                        write_sockaddr_in(r.r8, ip, port);
                    }
                    whole.min(room) as u64
                }
                Err(crate::socket::Fault::Unsupported) => {
                    linux_receive(crate::socket::recv(r.rdi, into, leave, nowait, 0), room)
                }
                Err(why) => errno::of(why),
            }
        }

        nr::SHUTDOWN => match r.rsi {
            // Theirs count from nought: receiving, sending, both.
            how @ 0..=2 => crate::socket::shut(r.rdi, how + 1).map_or_else(errno::of, |_| 0),
            _ => errno::EINVAL,
        },

        nr::GETPEERNAME | nr::GETSOCKNAME if !crate::user::writable(r.rsi, 16) => errno::EFAULT,
        nr::GETPEERNAME | nr::GETSOCKNAME => match crate::socket::state(r.rdi) {
            Ok(w) => {
                let peer = r.rax == nr::GETPEERNAME;
                if peer && w[2] & crate::socket::stands::PEER == 0 {
                    return errno::ENOTCONN;
                }
                let at = if peer { 10 } else { 8 };
                write_sockaddr_in(r.rsi, w[at].to_be_bytes(), w[at + 1] as u16);
                if crate::user::writable(r.rdx, 4) {
                    unsafe { (r.rdx as *mut u32).write_unaligned(16) };
                }
                0
            }
            Err(why) => errno::of(why),
        },

        // Two that change what other calls do. The rest are accepted and
        // ignored: every one a program sets here is a hint about
        // performance or timeouts, and answering "no such option" makes
        // libraries give up rather than carry on.
        nr::SETSOCKOPT => {
            const SO_REUSEADDR: u64 = 2;
            const SO_BROADCAST: u64 = 6;
            if r.rsi == SOL_SOCKET && crate::user::readable(r.r10, 4) {
                let on = unsafe { (r.r10 as *const u32).read_unaligned() } as u64;
                let _ = match r.rdx {
                    SO_REUSEADDR => crate::socket::set(r.rdi, 2, on),
                    SO_BROADCAST => crate::socket::set(r.rdi, 4, on),
                    _ => Ok(()),
                };
            }
            0
        }
        nr::GETSOCKOPT => {
            const SO_ERROR: u64 = 4;
            let mut value = 0;
            if let (SOL_SOCKET, SO_ERROR, Ok(w)) = (r.rsi, r.rdx, crate::socket::state(r.rdi)) {
                value = match w[5] as u8 {
                    5 => errno::ECONNREFUSED,
                    6 => errno::ETIMEDOUT,
                    7 => errno::ECONNRESET,
                    8 => errno::ECONNABORTED,
                    _ => 0,
                }.wrapping_neg() as u32;
            }
            if crate::user::writable(r.r10, 4) {
                unsafe { (r.r10 as *mut u32).write_unaligned(value) };
            }
            0
        }

        nr::OPEN => match open(r.rdi, name_length(r.rdi)) {
            0 => errno::EPERM,
            h => h,
        },
        // `openat` with AT_FDCWD is how a modern libc spells `open`. The
        // directory argument is ignored because there is one directory.
        nr::OPENAT => match open(r.rsi, name_length(r.rsi)) {
            0 => errno::EPERM,
            h => h,
        },

        nr::CLOSE => {
            if crate::socket::close_handle(r.rdi).is_some() {
                return 0;
            }
            if crate::vfs::close_by(r.rdi) { 0 } else { errno::EBADF }
        }

        nr::LSEEK => crate::vfs::seek_ex(r.rdi, r.rsi as i64, r.rdx as u32)
            .map_or(errno::EINVAL, |n| n as u64),

        // Anonymous memory only, and served out of the same bump heap
        // the native `alloc` uses. A file-backed mapping would need the
        // page tables changed under a running program, which is a real
        // piece of work and not one to fake.
        nr::MMAP => {
            const MAP_ANONYMOUS: u64 = 0x20;
            if r.r10 & MAP_ANONYMOUS == 0 {
                return errno::ENOSYS;
            }
            match crate::user::alloc(r.rsi) {
                0 => errno::ENOMEM,
                at => at,
            }
        }
        // Nothing is ever handed back, so unmapping is a no-op that
        // reports success. Saying otherwise would make a C runtime
        // believe its own teardown failed.
        nr::MUNMAP => 0,
        // Every mapping a program gets is already readable and writable.
        nr::MPROTECT => 0,

        // `brk` is the older way to ask for memory. Reporting the
        // current break unchanged is the documented way to say "no",
        // and every libc worth the name then falls back to `mmap`.
        nr::BRK => crate::user::heap_break(),

        // A C runtime calls this to find out whether its output is a
        // terminal. It is not one, and ENOTTY is how that is said.
        nr::IOCTL => errno::ENOTTY,

        nr::GETPID | nr::SET_TID_ADDRESS => {
            crate::process::current().map_or(1, |p| p.id)
        }

        nr::ARCH_PRCTL => match r.rdi {
            ARCH_SET_FS => {
                if !crate::user::readable(r.rsi, 8) {
                    return errno::EINVAL;
                }
                crate::process::set_fs_base(r.rsi);
                unsafe {
                    x86_64::registers::model_specific::Msr::new(IA32_FS_BASE).write(r.rsi)
                };
                0
            }
            ARCH_GET_FS => {
                let base = crate::process::fs_base();
                if crate::user::writable(r.rsi, 8) {
                    unsafe { (r.rsi as *mut u64).write_volatile(base) };
                    0
                } else {
                    errno::EINVAL
                }
            }
            _ => errno::EINVAL,
        },

        // Not random, and labelled as such. A program that needs real
        // entropy should fail loudly rather than be handed a pattern and
        // told it is random; this exists so that a C runtime's stack
        // guard setup does not stop the program before `main`.
        nr::GETRANDOM => {
            if !crate::user::writable(r.rdi, r.rsi) {
                return errno::EINVAL;
            }
            // The processor's generator where there is one. This was a
            // linear congruential generator seeded from the cycle
            // counter, which is fine for stirring something and not for
            // a key - and a program asking for random bytes may well be
            // asking for a key.
            let into = unsafe {
                core::slice::from_raw_parts_mut(r.rdi as *mut u8, r.rsi as usize)
            };
            if crate::random::fill(into) {
                return r.rsi;
            }
            let mut seed = crate::time::cycles();
            for i in 0..r.rsi {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                unsafe { ((r.rdi + i) as *mut u8).write_volatile((seed >> 33) as u8) };
            }
            r.rsi
        }

        // `exit` and `exit_group` differ only in whether other threads
        // in the process are taken with it, and a program here has one
        // thread, so they are the same call.
        //
        // The same care as the native exit: KERNEL_GS_BASE goes back
        // before anything else can happen, because this path does not
        // leave through the stub whose trailing `swapgs` would do it.
        nr::EXIT | nr::EXIT_GROUP => {
            unsafe {
                x86_64::registers::model_specific::KernelGsBase::write(
                    x86_64::VirtAddr::new(crate::percpu::block_address()),
                );
            }
            record_exit(r.rdi);
            crate::user::stopped();
            unsafe { leave_user() }
        }

        // Signals, which this kernel does not have. Reporting success
        // for installing a handler that will never fire is the right
        // answer: a C runtime registers handlers at startup and a
        // failure there is fatal, while a handler that is never called
        // costs nothing on a machine that never raises anything.
        nr::RT_SIGACTION | nr::RT_SIGPROCMASK | nr::SIGALTSTACK => 0,

        // Asked at startup to find out whether the three standard
        // descriptors are open. Leaving every `revents` zero says they
        // are open and nothing has happened on them, which is both true
        // and what a runtime wants to hear; reporting failure here sends
        // it down a path that ends in `abort`.
        nr::POLL => poll(r.rdi, r.rsi),

        nr::GETUID | nr::GETEUID | nr::GETGID | nr::GETEGID => 0,

        // Who the program is, and what it is allowed. One processor, no
        // limits worth reporting.
        nr::SCHED_GETAFFINITY => {
            if r.rdx != 0 && crate::user::writable(r.rdx, 8) {
                unsafe { (r.rdx as *mut u64).write_volatile(1) };
            }
            8
        }
        nr::PRLIMIT64 | nr::SET_ROBUST_LIST | nr::MADVISE => 0,

        // Nothing contends for anything, so a wait would never be woken
        // and a wake has nobody to reach. Succeeding is the honest
        // answer for a single-threaded program and a lie for any other,
        // which is worth remembering when threads arrive.
        nr::FUTEX => 0,

        nr::CLOCK_GETTIME => clock_gettime(r.rsi),

        nr::READLINK => errno::EINVAL,

        // How a C runtime spells `abort`: install a handler for signal
        // six, unblock it, then send it to itself. There is no signal
        // machinery to deliver it through, so the program is simply
        // over - and saying which signal it was is the difference
        // between "it aborted" and a fault somewhere unrelated.
        nr::TKILL => {
            crate::serial_println!("  the program raised signal {} on itself", r.rsi);
            unsafe {
                x86_64::registers::model_specific::KernelGsBase::write(
                    x86_64::VirtAddr::new(crate::percpu::block_address()),
                );
            }
            record_exit(128 + r.rsi);
            crate::user::stopped();
            unsafe { leave_user() }
        }

        other => {
            crate::serial_println!(
                "  linux call {} not implemented (args {:#x} {:#x} {:#x})",
                other, r.rdi, r.rsi, r.rdx);
            errno::ENOSYS
        }
    }
}

/// Walks an array of `iovec { base, len }` and writes each in turn.
///
/// Bounded at a thousand entries, because the count comes from the
/// program and a loop over a number it chose is a loop it controls.
fn writev(iov: u64, count: u64) -> u64 {
    const IOVEC: u64 = 16;
    if count > 1024 {
        return errno::EINVAL;
    }
    if !crate::user::readable(iov, count * IOVEC) {
        return errno::EINVAL;
    }
    let mut total = 0u64;
    for i in 0..count {
        let at = iov + i * IOVEC;
        let base = unsafe { (at as *const u64).read_volatile() };
        let len = unsafe { ((at + 8) as *const u64).read_volatile() };
        if len == 0 {
            continue;
        }
        let n = write(base, len);
        if n == REFUSED {
            return if total > 0 { total } else { errno::EINVAL };
        }
        total += n;
    }
    total
}

/// How long a NUL-terminated path from a program is, bounded by
/// `PATH_MAX`. It was bounded by 255 bytes, so the second name `rename`
/// takes - and the path `open` takes from a Linux program - was cut
/// there, and a long path became a shorter one that named something
/// else or nothing.
fn name_length(at: u64) -> u64 {
    let mut n = 0u64;
    while n < PATH_MAX {
        if !crate::user::readable(at + n, 1) {
            break;
        }
        if unsafe { ((at + n) as *const u8).read_volatile() } == 0 {
            break;
        }
        n += 1;
    }
    n
}

/// `poll` over a handful of descriptors, answering that nothing has
/// happened on any of them.
///
/// The structure is `pollfd { fd: i32, events: i16, revents: i16 }`, and
/// the field that matters is the last one: a runtime checks it for
/// POLLNVAL to decide whether a descriptor is closed. Zero means open
/// and quiet.
fn poll(fds: u64, count: u64) -> u64 {
    const POLLFD: u64 = 8;
    if count > 64 {
        return errno::EINVAL;
    }
    if count > 0 && !crate::user::writable(fds, count * POLLFD) {
        return errno::EINVAL;
    }
    for i in 0..count {
        unsafe { ((fds + i * POLLFD + 6) as *mut u16).write_volatile(0) };
    }
    0
}

/// `clock_gettime`, from the timestamp counter.
///
/// Monotonic and realtime are the same clock here, which is wrong in the
/// way that matters to a calendar and right in the way that matters to
/// measuring an interval. A machine with no battery-backed clock read
/// yet has nothing better to offer, and inventing a date would be worse.
fn clock_gettime(into: u64) -> u64 {
    if !crate::user::writable(into, 16) {
        return errno::EINVAL;
    }
    let hz = crate::time::hz().max(1);
    let cycles = crate::time::cycles();
    let secs = cycles / hz;
    let nanos = (cycles % hz).saturating_mul(1_000_000_000) / hz;
    unsafe {
        (into as *mut u64).write_volatile(secs);
        ((into + 8) as *mut u64).write_volatile(nanos);
    }
    0
}

/// Reads a `sockaddr_in`: a family, a port in network order, four bytes
/// of address. Anything shorter, or any family but IPv4, is refused
/// rather than read.
fn sockaddr_in(at: u64, length: u64) -> Option<([u8; 4], u16)> {
    if at == 0 || length < 8 || !crate::user::readable(at, 8) {
        return None;
    }
    let family = unsafe { (at as *const u16).read_unaligned() };
    if family != 2 {
        return None;
    }
    let port = u16::from_be(unsafe { ((at + 2) as *const u16).read_unaligned() });
    let ip = unsafe { ((at + 4) as *const [u8; 4]).read_unaligned() };
    Some((ip, port))
}

fn write_sockaddr_in(at: u64, ip: [u8; 4], port: u16) {
    unsafe {
        (at as *mut u16).write_unaligned(2);
        ((at + 2) as *mut u16).write_unaligned(port.to_be());
        ((at + 4) as *mut [u8; 4]).write_unaligned(ip);
        ((at + 8) as *mut u64).write_unaligned(0);
    }
}

/// Reads a NUL-terminated string a program handed over.
///
/// Registry paths are full of backslashes and spaces and are not file
/// names, so this does not go through `name_from_user` - which exists to
/// keep a program from walking out of the filesystem and has rules that
/// have nothing to do with here.
fn text_from_user(ptr: u64, most: usize) -> Option<alloc::string::String> {
    if ptr == 0 {
        return None;
    }
    let mut bytes = alloc::vec::Vec::with_capacity(64);
    for i in 0..most {
        if !crate::user::readable(ptr + i as u64, 1) {
            return None;
        }
        let b = unsafe { ((ptr + i as u64) as *const u8).read_volatile() };
        if b == 0 {
            return core::str::from_utf8(&bytes).ok().map(alloc::string::String::from);
        }
        bytes.push(b);
    }
    None
}

/// The registry, from ring 3.
fn registry_call(operation: u64, request: u64) -> u64 {
    const SIZE: u64 = core::mem::size_of::<RegRequest>() as u64;
    if !crate::user::writable(request, SIZE) {
        return REFUSED;
    }
    let r = unsafe { (request as *mut RegRequest).read_unaligned() };
    let Some(path) = text_from_user(r.path, 1024) else {
        return REFUSED;
    };
    // A name may legitimately be absent: the unnamed value of a key is a
    // real thing and is what `RegQueryValueEx` reads with a null name.
    let name = text_from_user(r.name, 512).unwrap_or_default();

    let write_back = |r: &RegRequest| unsafe {
        (request as *mut RegRequest).write_unaligned(RegRequest {
            path: r.path,
            name: r.name,
            data: r.data,
            name_length: r.name_length,
            length: r.length,
            kind: r.kind,
            index: r.index,
        })
    };

    match operation {
        0 => u64::from(crate::registry::exists(&path)),
        1 => {
            crate::registry::create(&path);
            0
        }
        2 => {
            if crate::registry::remove(&path) { 0 } else { REFUSED }
        }
        3 => {
            let Some((kind, data)) = crate::registry::get(&path, &name) else {
                return REFUSED;
            };
            let mut out = r;
            out.kind = kind;
            out.length = data.len() as u64;
            // A caller may ask with no buffer at all, to find out how
            // much it needs - which is how every program that reads a
            // string from here starts.
            if r.data != 0 && r.length >= data.len() as u64 {
                if !crate::user::writable(r.data, data.len() as u64) {
                    return REFUSED;
                }
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        data.as_ptr(), r.data as *mut u8, data.len());
                }
            }
            write_back(&out);
            0
        }
        4 => {
            if r.data != 0 && !crate::user::readable(r.data, r.length) {
                return REFUSED;
            }
            let data = if r.data == 0 {
                &[][..]
            } else {
                unsafe { core::slice::from_raw_parts(r.data as *const u8, r.length as usize) }
            };
            if crate::registry::set(&path, &name, r.kind, data) { 0 } else { REFUSED }
        }
        5 => {
            if crate::registry::remove_value(&path, &name) { 0 } else { REFUSED }
        }
        6 => {
            let Some(found) = crate::registry::subkey(&path, r.index as usize) else {
                return REFUSED;
            };
            let mut out = r;
            out.name_length = found.len() as u64;
            if r.name != 0 && r.name_length >= found.len() as u64 {
                if !crate::user::writable(r.name, found.len() as u64 + 1) {
                    return REFUSED;
                }
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        found.as_ptr(), r.name as *mut u8, found.len());
                    ((r.name + found.len() as u64) as *mut u8).write_volatile(0);
                }
            }
            write_back(&out);
            0
        }
        7 => {
            let Some((found, kind, data)) = crate::registry::value_at(&path, r.index as usize)
            else {
                return REFUSED;
            };
            let mut out = r;
            out.kind = kind;
            out.name_length = found.len() as u64;
            out.length = data.len() as u64;
            if r.name != 0 && r.name_length >= found.len() as u64 {
                if !crate::user::writable(r.name, found.len() as u64 + 1) {
                    return REFUSED;
                }
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        found.as_ptr(), r.name as *mut u8, found.len());
                    ((r.name + found.len() as u64) as *mut u8).write_volatile(0);
                }
            }
            if r.data != 0 && r.length >= data.len() as u64 {
                if !crate::user::writable(r.data, data.len() as u64) {
                    return REFUSED;
                }
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        data.as_ptr(), r.data as *mut u8, data.len());
                }
            }
            write_back(&out);
            0
        }
        8 => match crate::registry::counts(&path) {
            Some((subkeys, values)) => ((subkeys as u64) << 32) | values as u64,
            None => REFUSED,
        },
        9 => u64::from(crate::registry::save()),
        _ => REFUSED,
    }
}

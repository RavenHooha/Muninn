//! Where a program is stuck.
//!
//! A program that faults says where: the fault report has the
//! instruction, the registers and the call stack. A program that hangs
//! says nothing at all - its window stays black, the machine stays up,
//! and the only evidence is the absence of the next line of output. On
//! the laptop that cost a whole boot: Direct3D's first test program
//! stopped somewhere inside four libraries and nothing recorded where.
//!
//! This is the report for that case, made from outside the program. For
//! every thread the program has: what it is called, whether it has a
//! core or is waiting and for what - the word it is waiting on, the
//! thread it is joining, the clock, the graphics card - and where in the
//! program it is: the system call it is inside, and the call stack above
//! it, each frame named as an offset into the image it is in, read
//! against that image's own unwind tables. The walk and the naming are
//! the fault report's own (`interrupts::print_stack`), so a hang reads
//! the same way a crash does.

use crate::process::Process;
use crate::thread::Wait;

/// How many frames of each thread's stack to show. Enough to get from a
/// wait in the shim up through the library that asked for it and into
/// whatever in the program asked the library.
const FRAMES: usize = 10;

/// What a report found, for a check that wants more than the text.
#[derive(Clone, Copy, Default, Debug)]
pub struct Found {
    pub threads: usize,
    /// Threads seen waiting, now or as the last thing they armed.
    pub waiting: usize,
    /// Threads whose stack walked at least one frame past where they
    /// are.
    pub walked: usize,
    /// Threads inside a system call.
    pub in_calls: usize,
    /// Threads held by a suspend count.
    pub suspended: usize,
}

/// Reports on every thread of `p`, which must be live - held so by
/// `process::with_live`, which is how every caller finds one.
pub fn report(p: &Process) -> Found {
    let mut found = Found::default();
    let threads = crate::thread::threads_of(p);
    crate::serial_println!("  ---- {} (process {}): {} thread(s) ----",
                        p.name(), p.id, threads.len());
    if threads.is_empty() {
        crate::serial_println!("  no thread is running it: it has not started, or has \
                             just ended");
        return found;
    }
    let hz_ms = (crate::time::hz() / 1000).max(1);
    // Its memory, borrowed for the walk: the stacks and the unwind
    // tables are in the program's address space, and this thread is the
    // shell's.
    unsafe {
        crate::user::borrow_space(p as *const Process as *mut Process, || {
            for g in threads.iter() {
                found.threads += 1;
                describe(p, g, hz_ms, &mut found);
            }
        });
    }
    found
}

fn describe(p: &Process, g: &crate::thread::Glimpse, hz_ms: u64, found: &mut Found) {
    let state = match (g.waiting, g.asleep, g.on_core) {
        (Some(w), true, _) => alloc::format!("asleep, waiting for {}", wait(p, w)),
        (Some(w), false, _) => alloc::format!("about to wait for {}", wait(p, w)),
        (None, _, true) => alloc::format!("running on core {}", g.handle.core),
        (None, _, false) => alloc::string::String::from("ready, waiting for its core"),
    };
    crate::serial_println!("");
    crate::serial_println!("  thread {} \"{}\": {}; {} ms on a core in all",
                        g.handle, g.name, state, g.ran_cycles / hz_ms);
    // Said outright: a suspended thread's wait is not what holds it.
    // Monsters & Memories' main thread read "waiting for the clock,
    // which passed 314 ms ago" - it had suspended itself, and the clock
    // was the call's own way out, long since due.
    if g.suspended > 0 {
        found.suspended += 1;
        crate::serial_println!("    suspended, count {}: held off ring 3 until SuspendThread is undone",
                            g.suspended);
    }
    if g.waiting.is_some() {
        found.waiting += 1;
    }
    // What it last asked to wait for, when that is not what it is doing
    // now: a thread that waits on one word in a loop - a lock's spin, a
    // condition variable's - is mostly caught between two waits, and
    // this says what the loop is.
    if let Some(last) = g.last_wait {
        if g.waiting != Some(last) {
            if g.waiting.is_none() {
                found.waiting += 1;
            }
            let ago = crate::time::cycles().saturating_sub(g.last_armed) / hz_ms;
            crate::serial_println!("    last waited for {}, {} ms ago", wait(p, last), ago);
        }
    }

    let frame = match crate::syscall::entered(g.landing_top) {
        Some(crate::syscall::Entered::Call { number, args, frame }) => {
            found.in_calls += 1;
            let name = match p.abi {
                crate::process::Abi::Native => crate::syscall::call_name(number),
                crate::process::Abi::Linux => "a linux call",
            };
            crate::serial_println!("    {}in system call {} ({}), arguments {:#x} {:#x} {:#x}",
                                if g.on_core { "last " } else { "" },
                                name, number, args[0], args[1], args[2]);
            frame
        }
        Some(crate::syscall::Entered::Interrupted { frame }) => {
            crate::serial_println!("    {} in ring 3",
                                if g.on_core { "last interrupted" } else { "interrupted" });
            frame
        }
        None => {
            crate::serial_println!("    has not entered ring 3");
            return;
        }
    };
    if g.on_core {
        // Running: the frame is from the last time it came into the
        // kernel - a timer tick ago for a thread spinning in the program,
        // which for a thread that is stuck is where it is stuck.
        crate::serial_println!("    (as of its last way into the kernel)");
    }
    crate::serial_println!("    call stack");
    let depth = crate::interrupts::print_stack(p, frame, FRAMES);
    if depth > 0 {
        found.walked += 1;
    }
}

/// A wait, said with what it is waiting on.
fn wait(p: &Process, w: Wait) -> alloc::string::String {
    use alloc::format;
    match w {
        Wait::Address(at) => {
            let at = at & crate::thread::WORD_ADDRESS;
            // The word's value now, which is what it is waiting to
            // change from - and where it is, if it is a library's own.
            let value = if crate::user::readable(at & !3, 4) {
                format!(", which holds {:#x}",
                        unsafe { ((at & !3) as *const u32).read_volatile() })
            } else {
                alloc::string::String::new()
            };
            // Without the nearest exported name, which for a word of data
            // names whichever function happens to precede the data.
            let place = p.place(at);
            let place = match place.find(" (nearest name") {
                Some(cut) => alloc::string::String::from(&place[..cut]),
                None => place,
            };
            if place.ends_with("in no image") {
                format!("the word at {:#x} to change{}", at, value)
            } else {
                format!("the word at {:#x} ({}) to change{}", at, place, value)
            }
        }
        Wait::Thread(h) => {
            let name = crate::thread::roster()
                .into_iter()
                .find(|t| t.0 == h.core as usize && t.1 == h.slot as usize)
                .map_or("?", |t| t.2);
            format!("thread {} (\"{}\") to finish", h, name)
        }
        Wait::Until(when) => {
            let now = crate::time::cycles();
            let ms = (crate::time::hz() / 1000).max(1);
            if when >= now {
                format!("the clock, {} ms from now", (when - now) / ms)
            } else {
                format!("the clock, which passed {} ms ago", (now - when) / ms)
            }
        }
        Wait::Net(id) if id >> 48 == 0 => format!("something to happen to socket {}", id),
        Wait::Net(_) => alloc::string::String::from("something to happen to any of its sockets"),
        Wait::Gpu => alloc::string::String::from("the graphics card to release a semaphore"),
        Wait::PipeData(n) => format!("bytes in pipe {} from its {}", n / 2, ["server", "client"][n % 2]),
        Wait::PipeRoom(n) => format!("room in pipe {} for its {}", n / 2, ["server", "client"][n % 2]),
        Wait::Card => alloc::string::String::from("the network card"),
        Wait::PipeNews(0) => alloc::string::String::from("a named pipe to be free"),
        Wait::PipeNews(_) => alloc::string::String::from("its overlapped pipe calls to have something to do"),
        Wait::Object(_) => alloc::string::String::from("something of the kernel's it has a handle to"),
        Wait::Any => alloc::string::String::from("any of several things"),
        Wait::Disk(q) => format!("the disk, queue {}", q),
        Wait::Sound => alloc::string::String::from("the sound chip to finish a period"),
    }
}

/// Reports on a process found by id or name, if there is one. What
/// the shell's `hang` and the autorun's deadline both call.
pub fn report_named(which: &str) -> Option<Found> {
    crate::process::with_live(which, report)
}

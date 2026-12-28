//! A buffer with a reader at one end and a writer at the other.
//!
//! The thing a shell pipeline is made of. `echo one | wc -c` is two
//! programs, and what joins them is this: bytes the first writes, the
//! second reads, with neither holding a file and neither knowing the
//! other exists.
//!
//! A pipe is bounded, which is the whole design. A writer that fills it
//! must wait for the reader, and a reader with nothing to read must wait
//! for the writer - so two programs that produce and consume at
//! different speeds stay in step without either being told to. The
//! waiting here is a yield and a retry rather than a wait queue: a
//! blocked reader gives up the core and asks again, which is the right
//! amount of machinery for a scheduler this size and the wrong amount
//! for one with many blocked readers.
//!
//! The end a descriptor refers to matters. Writing to the read end is a
//! mistake, not a no-op, and reading the write end is the same mistake
//! reversed - both are refused rather than quietly doing nothing, which
//! is how a program that has its ends crossed finds out.

use alloc::vec::Vec;

/// How much a pipe holds before a writer has to wait.
///
/// One page. Large enough that a line at a time never blocks and small
/// enough that a program producing megabytes is forced to let its reader
/// keep up rather than buffering everything in the kernel.
const CAPACITY: usize = 4096;

struct Pipe {
    bytes: Vec<u8>,
    /// Where the reader is, in bytes since the pipe was made. Compared
    /// against `written` rather than wrapped, because the difference is
    /// what is in the pipe and two indices that wrap need a separate
    /// full-or-empty flag to tell those apart.
    read_at: usize,
    written: usize,
    /// How many open handles each end has.
    ///
    /// Handles, not processes, which is the correction that made this
    /// work. Counting per process is wrong because `dup2` gives one end
    /// a second descriptor in the same process - so a child that
    /// redirects a pipe onto its standard output and then closes the
    /// descriptor it redirected *from* has two names for one reference,
    /// and every rule for counting them was wrong in one direction or
    /// the other.
    ///
    /// On Windows `dup` duplicates the handle: the two descriptors hold
    /// different values naming the same pipe, and closing one says
    /// nothing about the other. That is what this models now.
    ///
    /// A reader sees the end of the stream when the pipe is empty *and*
    /// no writing handle remains. A writer that keeps going after the
    /// last reading handle has gone is told so rather than filling a
    /// buffer nobody will drain.
    writers: usize,
    readers: usize,
}

/// One open handle on one end of one pipe.
///
/// A handle is an entry here rather than the pipe's own number, so two
/// of them can name the same end and be closed independently. The
/// handle a program is given is this entry's index.
struct Open {
    pipe: usize,
    writer: bool,
    /// How many processes hold this handle. A child inherits the value,
    /// which is a second holder of the same entry - handle values are
    /// the whole system's here, unlike Windows where each process has
    /// its own table mapping the same number to a different object.
    holders: usize,
}

static OPEN: crate::lock::Mutex<Vec<Option<Open>>> = crate::lock::Mutex::new(Vec::new());

/// Makes an entry naming one end, and counts it on that end.
fn open_handle(pipes: &mut Vec<Option<Pipe>>, pipe: usize, writer: bool) -> Option<usize> {
    let p = pipes.get_mut(pipe)?.as_mut()?;
    if writer {
        p.writers += 1;
    } else {
        p.readers += 1;
    }
    let mut open = OPEN.lock();
    let slot = open.iter().position(|o| o.is_none()).unwrap_or_else(|| {
        open.push(None);
        open.len() - 1
    });
    open[slot] = Some(Open { pipe, writer, holders: 1 });
    Some(slot)
}

/// What a handle names.
pub fn resolve(handle: usize) -> Option<(usize, bool)> {
    let open = OPEN.lock();
    let o = open.get(handle)?.as_ref()?;
    Some((o.pipe, o.writer))
}

/// A second handle on the same end, for `DuplicateHandle` and for the
/// `dup2` that needs it.
pub fn duplicate(handle: usize) -> Option<usize> {
    let (pipe, writer) = resolve(handle)?;
    let mut pipes = PIPES.lock();
    open_handle(&mut pipes, pipe, writer)
}

/// One more process holding a handle it inherited.
pub fn inherit(handle: usize) {
    let mut open = OPEN.lock();
    if let Some(Some(o)) = open.get_mut(handle) {
        o.holders += 1;
    }
}

/// Closes one process's hold on a handle, and the handle with the last
/// of them.
pub fn close_handle(handle: usize) {
    let ended = {
        let mut open = OPEN.lock();
        let Some(slot) = open.get_mut(handle) else { return };
        let Some(o) = slot.as_mut() else { return };
        o.holders -= 1;
        if o.holders > 0 {
            return;
        }
        slot.take().map(|o| (o.pipe, o.writer))
    };
    let Some((pipe, writer)) = ended else { return };

    {
        let mut pipes = PIPES.lock();
        let Some(slot) = pipes.get_mut(pipe) else { return };
        let Some(p) = slot.as_mut() else { return };
        if writer {
            p.writers = p.writers.saturating_sub(1);
        } else {
            p.readers = p.readers.saturating_sub(1);
        }
        if p.writers == 0 && p.readers == 0 {
            *slot = None;
        }
    }
    // Both ends, because closing either changes the answer for whoever
    // waits on the other: a reader needs to be told the writer has gone,
    // and a writer needs to be told nobody will drain it.
    crate::thread::wake(crate::thread::Wait::PipeData(pipe));
    crate::thread::wake(crate::thread::Wait::PipeRoom(pipe));
}

static PIPES: crate::lock::Mutex<Vec<Option<Pipe>>> = crate::lock::Mutex::new(Vec::new());

/// Makes a pipe and returns a handle on each end, read first.
pub fn make() -> Option<(usize, usize)> {
    let mut pipes = PIPES.lock();
    let slot = pipes.iter().position(|p| p.is_none()).unwrap_or_else(|| {
        pipes.push(None);
        pipes.len() - 1
    });
    pipes[slot] = Some(Pipe {
        bytes: alloc::vec![0; CAPACITY],
        read_at: 0,
        written: 0,
        writers: 0,
        readers: 0,
    });
    // A handle on each end, which is what the caller is given and what
    // the counts count. The pipe starts with none and gets two here, so
    // there is no moment where it exists with nobody holding it - which
    // used to need a separate "has anybody claimed this" flag.
    let read_end = open_handle(&mut pipes, slot, false)?;
    let write_end = open_handle(&mut pipes, slot, true)?;
    Some((read_end, write_end))
}

/// What a read found: some bytes, nothing yet, or the end.
pub enum Read {
    Got(usize),
    /// Empty, and a writer still exists - ask again.
    Empty,
    /// Empty, and no writer remains. This is end of file, and a reader
    /// that treats it as "nothing yet" waits forever.
    Done,
    Gone,
}

pub fn read(index: usize, into: &mut [u8]) -> Read {
    let mut pipes = PIPES.lock();
    let Some(Some(pipe)) = pipes.get_mut(index) else {
        return Read::Gone;
    };
    let available = pipe.written - pipe.read_at;
    if available == 0 {
        // Nothing yet if a writing handle is still open, the end if none
        // is.
        return if pipe.writers > 0 { Read::Empty } else { Read::Done };
    }
    let take = available.min(into.len());
    for (i, slot) in into.iter_mut().take(take).enumerate() {
        *slot = pipe.bytes[(pipe.read_at + i) % CAPACITY];
    }
    pipe.read_at += take;
    // Room appeared. Dropped before waking, because a woken writer runs
    // straight into `write` and would spin on this lock.
    drop(pipes);
    crate::thread::wake(crate::thread::Wait::PipeRoom(index));
    Read::Got(take)
}

/// What a write managed: some bytes, no room, or nobody to read them.
pub enum Write {
    Put(usize),
    /// Full, and a reader still exists - ask again.
    Full,
    /// No reader remains. On a real system this raises a signal; here it
    /// is an error the writer gets back, which is the same information
    /// without a signal mechanism to deliver it.
    Broken,
    Gone,
}

pub fn write(index: usize, from: &[u8]) -> Write {
    let mut pipes = PIPES.lock();
    let Some(Some(pipe)) = pipes.get_mut(index) else {
        return Write::Gone;
    };
    if pipe.readers == 0 {
        return Write::Broken;
    }
    let room = CAPACITY - (pipe.written - pipe.read_at);
    if room == 0 {
        return Write::Full;
    }
    let take = room.min(from.len());
    for (i, b) in from.iter().take(take).enumerate() {
        let at = (pipe.written + i) % CAPACITY;
        pipe.bytes[at] = *b;
    }
    pipe.written += take;
    drop(pipes);
    crate::thread::wake(crate::thread::Wait::PipeData(index));
    Write::Put(take)
}

/// How many pipes exist, for the prompt and for a check.
pub fn count() -> usize {
    PIPES.lock().iter().filter(|p| p.is_some()).count()
}

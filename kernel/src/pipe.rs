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
    /// How many holders each end has.
    ///
    /// A count rather than a flag, because a handle is inherited. In a
    /// pipeline both children are handed both ends and each closes the
    /// one it does not need - so the first child to close the read end
    /// would end the pipe for the second, which is the one that was
    /// going to read it. On Windows each process holds its own copy of
    /// the handle and closing one copy is not closing the pipe; here a
    /// handle is one number the whole system shares, so the counting has
    /// to be explicit.
    ///
    /// A reader sees the end of the stream when the pipe is empty *and*
    /// no writer remains. A writer that keeps going after the last
    /// reader has gone is told so rather than filling a buffer nobody
    /// will drain.
    writers: usize,
    readers: usize,
    /// Whether anybody has taken a holder yet.
    ///
    /// A pipe is made before it is named, and the counts start at zero -
    /// so without this the first close of either end would free a pipe
    /// nobody had claimed. It is set the first time a holder is taken
    /// and never cleared.
    claimed: bool,
}

static PIPES: spin::Mutex<Vec<Option<Pipe>>> = spin::Mutex::new(Vec::new());

/// Makes a pipe and returns its index. The two ends are that index with
/// a bit saying which; `syscall` packs them into one word.
pub fn make() -> Option<usize> {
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
        claimed: false,
    });
    Some(slot)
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
        // Nothing yet if a writer still holds the pipe, the end if
        // none does. An unclaimed pipe - made but not yet named by
        // anybody - counts as "nothing yet": its writer is about to
        // exist.
        return if pipe.writers > 0 || !pipe.claimed { Read::Empty } else { Read::Done };
    }
    let take = available.min(into.len());
    for (i, slot) in into.iter_mut().take(take).enumerate() {
        *slot = pipe.bytes[(pipe.read_at + i) % CAPACITY];
    }
    pipe.read_at += take;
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
    if pipe.claimed && pipe.readers == 0 {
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
    Write::Put(take)
}

/// Takes another holder on one end, for a child that inherits it.
pub fn hold(index: usize, writing: bool) {
    let mut pipes = PIPES.lock();
    if let Some(Some(pipe)) = pipes.get_mut(index) {
        if writing {
            pipe.writers += 1;
        } else {
            pipe.readers += 1;
        }
        pipe.claimed = true;
    }
}

/// Drops one holder of one end. The end closes with the last of them,
/// and the pipe goes when both ends have - not when either does, because
/// the bytes already written are still owed to the reader.
pub fn close(index: usize, writing: bool) {
    let mut pipes = PIPES.lock();
    let Some(slot) = pipes.get_mut(index) else {
        return;
    };
    let Some(pipe) = slot.as_mut() else {
        return;
    };
    if writing {
        pipe.writers = pipe.writers.saturating_sub(1);
    } else {
        pipe.readers = pipe.readers.saturating_sub(1);
    }
    if pipe.claimed && pipe.writers == 0 && pipe.readers == 0 {
        *slot = None;
    }
}

/// How many pipes exist, for the prompt and for a check.
pub fn count() -> usize {
    PIPES.lock().iter().filter(|p| p.is_some()).count()
}

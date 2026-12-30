//! The two ways the kernel's memory is kept when nobody has it, without a
//! word of who asks or where more comes from (`heap.rs`). Tested on the
//! build machine by `tools/memcheck`.
//!
//! - `Cells`, for what is small: a stack of free pieces for each size, one
//!   set of stacks for each core. Taking one is a load and a store.
//! - `List`, for what is not: free blocks in the order of their addresses,
//!   each joined with its neighbours when it comes back. Few and large, so
//!   the walk is short.

use core::mem::size_of;
use core::ptr;

// ---- what is not small ----------------------------------------------

/// A free block. Lives inside the free memory it describes, so the list
/// costs nothing of its own.
struct Free {
    size: usize,
    next: *mut Free,
}

pub const MIN: usize = size_of::<Free>();

pub struct List {
    head: *mut Free,
    pub free: usize,
    pub blocks: usize,
    /// The most blocks one request went past.
    pub walked: usize,
}

// The pointers only ever refer to memory the list was given, and every path
// through them is behind a lock.
unsafe impl Send for List {}

pub const fn align_up(v: usize, a: usize) -> usize {
    (v + a - 1) & !(a - 1)
}

impl List {
    pub const fn new() -> Self {
        Self { head: ptr::null_mut(), free: 0, blocks: 0, walked: 0 }
    }

    /// Returns a block to the list, keeping it sorted by address and
    /// merging with either neighbour it touches. Without the merge the
    /// list fragments into unusable dust within minutes.
    ///
    /// # Safety
    /// The memory is nobody's, writable, and aligned for a `Free`.
    pub unsafe fn add(&mut self, addr: usize, size: usize) {
        if size < MIN {
            return;
        }
        self.free += size;
        let mut prev: *mut Free = ptr::null_mut();
        let mut cur = self.head;
        while !cur.is_null() && (cur as usize) < addr {
            prev = cur;
            cur = unsafe { (*cur).next };
        }
        unsafe { self.put_between(prev, addr, size, cur) };
    }

    /// Links a block in where its neighbours are known, joined with those it
    /// touches.
    unsafe fn put_between(&mut self, prev: *mut Free, addr: usize, size: usize, next: *mut Free) {
        unsafe {
            let (mut size, mut after) = (size, next);
            if !next.is_null() && addr + size == next as usize {
                size += (*next).size;
                after = (*next).next;
                self.blocks -= 1;
            }
            if !prev.is_null() && prev as usize + (*prev).size == addr {
                (*prev).size += size;
                (*prev).next = after;
                return;
            }
            let node = addr as *mut Free;
            node.write(Free { size, next: after });
            self.blocks += 1;
            if prev.is_null() {
                self.head = node;
            } else {
                (*prev).next = node;
            }
        }
    }

    /// The first block that has room, at `align`. What it is cut from goes
    /// back where it was, so nothing is looked for twice.
    pub fn take(&mut self, size: usize, align: usize) -> Option<usize> {
        let mut prev: *mut Free = ptr::null_mut();
        let mut cur = self.head;
        let mut steps = 0;
        while !cur.is_null() {
            let base = cur as usize;
            let (avail, next) = unsafe { ((*cur).size, (*cur).next) };
            // A gap too small to be a block would be lost for good, and a
            // block that is refused for one can be all the memory there is:
            // 320 bytes at 64 failed with 128 MiB free, because the one
            // free block began 8 bytes off. So on to the next boundary
            // that leaves enough of a gap to give back.
            let mut start = align_up(base, align);
            if start != base && start - base < MIN {
                start = align_up(base + MIN, align);
            }
            let pad = start - base;
            if pad.checked_add(size).is_some_and(|end| end <= avail) {
                self.free -= avail;
                self.blocks -= 1;
                self.walked = self.walked.max(steps);
                unsafe {
                    if prev.is_null() {
                        self.head = next;
                    } else {
                        (*prev).next = next;
                    }
                    let tail = avail - pad - size;
                    if tail >= MIN {
                        self.free += tail;
                        self.put_between(prev, start + size, tail, next);
                    }
                    if pad >= MIN {
                        self.free += pad;
                        let next = if prev.is_null() { self.head } else { (*prev).next };
                        self.put_between(prev, base, pad, next);
                    }
                }
                return Some(start);
            }
            prev = cur;
            cur = next;
            steps += 1;
        }
        None
    }

    pub fn largest(&self) -> usize {
        let (mut best, mut at) = (0, self.head);
        while !at.is_null() {
            let b = unsafe { &*at };
            best = best.max(b.size);
            at = b.next;
        }
        best
    }

    /// Takes out what whole pieces of `piece` bytes there are within
    /// `among`, up to `most` bytes, and hands each to `gone`.
    pub fn give_up(&mut self, among: core::ops::Range<usize>, piece: usize, most: usize, mut gone: impl FnMut(usize)) -> usize {
        let mut given = 0;
        while given < most {
            // The last block that has one: what came last goes first.
            let mut found = None;
            let (mut prev, mut at) = (ptr::null_mut::<Free>(), self.head);
            while !at.is_null() {
                let (size, next) = unsafe { ((*at).size, (*at).next) };
                let first = align_up((at as usize).max(among.start), piece);
                if first + piece <= (at as usize + size).min(among.end) {
                    found = Some((prev, at as usize, size, next, first));
                }
                prev = at;
                at = next;
            }
            let Some((prev, base, size, next, first)) = found else { break };
            let pieces = (((base + size).min(among.end) - first) / piece).min((most - given).div_ceil(piece));
            let end = first + pieces * piece;
            self.free -= size;
            self.blocks -= 1;
            unsafe {
                if prev.is_null() {
                    self.head = next;
                } else {
                    (*prev).next = next;
                }
                if base + size - end >= MIN {
                    self.free += base + size - end;
                    self.put_between(prev, end, base + size - end, next);
                }
                if first - base >= MIN {
                    self.free += first - base;
                    let next = if prev.is_null() { self.head } else { (*prev).next };
                    self.put_between(prev, base, first - base, next);
                }
            }
            for p in 0..pieces {
                gone(first + p * piece);
            }
            given += pieces * piece;
        }
        given
    }
}

// ---- what is small ---------------------------------------------------

/// Sizes 16, 32 ... 2048.
pub const CLASSES: usize = 8;
pub const SMALLEST: usize = 16;
pub const LARGEST: usize = SMALLEST << (CLASSES - 1);

/// Which class `size` at `align` is in, if it is small. A cell lies at a
/// multiple of its own size, so the alignment is part of the size.
#[inline(always)]
pub const fn class_of(size: usize, align: usize) -> Option<usize> {
    let want = if size > align { size } else { align };
    if want > LARGEST {
        return None;
    }
    if want <= SMALLEST {
        return Some(0);
    }
    Some((usize::BITS - (want - 1).leading_zeros()) as usize - SMALLEST.trailing_zeros() as usize)
}

#[inline(always)]
pub const fn size_of_class(class: usize) -> usize {
    SMALLEST << class
}

/// How many go between a core and the rest at once.
#[inline(always)]
pub const fn batch(class: usize) -> usize {
    if class <= 4 { 32 } else { 8 }
}

#[derive(Clone, Copy)]
struct Stack {
    head: *mut *mut u8,
    count: usize,
}

const NOTHING: Stack = Stack { head: ptr::null_mut(), count: 0 };

/// One core's free cells. Nobody else touches them.
#[repr(align(64))]
pub struct Cells {
    of: [Stack; CLASSES],
    /// Bytes of cells handed out here less those given back here: below
    /// zero on a core that frees what others took.
    pub live: isize,
}

unsafe impl Send for Cells {}

impl Cells {
    pub const fn new() -> Self {
        Self { of: [NOTHING; CLASSES], live: 0 }
    }

    #[inline(always)]
    pub fn pop(&mut self, class: usize) -> Option<*mut u8> {
        let s = &mut self.of[class];
        if s.head.is_null() {
            return None;
        }
        let cell = s.head;
        s.head = unsafe { *cell } as *mut *mut u8;
        s.count -= 1;
        self.live += size_of_class(class) as isize;
        Some(cell as *mut u8)
    }

    /// Whether there are now so many that some should go to the rest.
    ///
    /// # Safety
    /// `cell` is of this class and nobody's.
    #[inline(always)]
    pub unsafe fn push(&mut self, class: usize, cell: *mut u8) -> bool {
        let s = &mut self.of[class];
        unsafe { *(cell as *mut *mut u8) = s.head as *mut u8 };
        s.head = cell as *mut *mut u8;
        s.count += 1;
        self.live -= size_of_class(class) as isize;
        s.count > 2 * batch(class)
    }

    pub fn count(&self, class: usize) -> usize {
        self.of[class].count
    }

    /// Hands a batch over.
    pub fn spill(&mut self, class: usize, to: &mut Shared) {
        for _ in 0..batch(class) {
            let s = &mut self.of[class];
            if s.head.is_null() {
                return;
            }
            let cell = s.head;
            s.head = unsafe { *cell } as *mut *mut u8;
            s.count -= 1;
            unsafe { to.put(class, cell) };
        }
    }

    /// Takes a batch. Whether there was anything to take.
    pub fn fill(&mut self, class: usize, from: &mut Shared) -> bool {
        for n in 0..batch(class) {
            let Some(cell) = from.get(class) else { return n > 0 };
            let s = &mut self.of[class];
            unsafe { *cell = s.head as *mut u8 };
            s.head = cell;
            s.count += 1;
        }
        true
    }
}

/// The cells no core has, and the slab each class is being cut from.
pub struct Shared {
    of: [Stack; CLASSES],
    slab: [(usize, usize); CLASSES],
    /// Bytes of slab there are.
    pub slabs: usize,
}

unsafe impl Send for Shared {}

impl Shared {
    pub const fn new() -> Self {
        Self { of: [NOTHING; CLASSES], slab: [(0, 0); CLASSES], slabs: 0 }
    }

    unsafe fn put(&mut self, class: usize, cell: *mut *mut u8) {
        let s = &mut self.of[class];
        unsafe { *cell = s.head as *mut u8 };
        s.head = cell;
        s.count += 1;
    }

    fn get(&mut self, class: usize) -> Option<*mut *mut u8> {
        let s = &mut self.of[class];
        if !s.head.is_null() {
            let cell = s.head;
            s.head = unsafe { *cell } as *mut *mut u8;
            s.count -= 1;
            return Some(cell);
        }
        // Cut as they are wanted, so that a slab is not written to before
        // anybody needs it.
        let (at, end) = &mut self.slab[class];
        if *at >= *end {
            return None;
        }
        let cell = *at as *mut *mut u8;
        *at += size_of_class(class);
        Some(cell)
    }

    /// A new slab, whose address is a multiple of the largest cell. What is
    /// left of the one before was used up, or it would not be asked for.
    ///
    /// # Safety
    /// The memory is nobody's.
    pub unsafe fn slab(&mut self, class: usize, at: usize, bytes: usize) {
        // Two cores can both have found it empty.
        let (from, end) = self.slab[class];
        let mut cell = from;
        while cell < end {
            unsafe { self.put(class, cell as *mut *mut u8) };
            cell += size_of_class(class);
        }
        self.slab[class] = (at, at + bytes);
        self.slabs += bytes;
    }

    /// Bytes of cells nobody has, here.
    pub fn spare(&self) -> usize {
        (0..CLASSES).map(|c| self.of[c].count * size_of_class(c) + self.slab[c].1 - self.slab[c].0).sum()
    }
}

//! What both network cards' rings are made of.
//!
//! A ring is an array of descriptors the card walks round, each naming a
//! buffer. Both are ordinary memory: on this kind of machine what a device
//! writes is seen by the processor, and the other way round, with nothing
//! to flush.

use x86_64::structures::paging::{Mapper, Size4KiB};

use crate::dma::{self, Caching};

/// One frame's worth, with room to spare.
pub const BUFFER: usize = 2048;

/// Buffers for a ring, in pieces of 64 KiB: a megabyte or two in one piece
/// is more than has to be asked of memory's largest gap.
pub struct Slots {
    pieces: alloc::vec::Vec<dma::Buffer>,
}

const EACH: usize = 32;

impl Slots {
    pub fn new(n: usize, mapper: &mut impl Mapper<Size4KiB>) -> Option<Slots> {
        let pieces = (0..n.div_ceil(EACH))
            .map(|_| dma::alloc(EACH * BUFFER, 4096, Caching::WriteBack, mapper))
            .collect::<Option<_>>()?;
        Some(Slots { pieces })
    }

    /// Where the processor finds buffer `i`.
    pub fn at(&self, i: usize) -> *mut u8 {
        (self.pieces[i / EACH].at + (i % EACH * BUFFER) as u64).as_mut_ptr()
    }

    /// And where the card does.
    pub fn phys(&self, i: usize) -> u64 {
        self.pieces[i / EACH].phys + (i % EACH * BUFFER) as u64
    }
}

/// `n` descriptors in one piece: where they are for us, and for the card.
/// Kept for as long as the machine is on.
pub fn ring<T>(n: usize, mapper: &mut impl Mapper<Size4KiB>) -> Option<(*mut T, u64)> {
    let held = dma::alloc(n * core::mem::size_of::<T>(), 4096, Caching::WriteBack, mapper)?;
    unsafe { core::ptr::write_bytes(held.at.as_mut_ptr::<u8>(), 0, held.len) };
    Some((held.at.as_mut_ptr(), held.phys))
}

/// Waits for the next transmit descriptor to be free: for a few
/// milliseconds, in which a card with a cable in it has sent dozens of
/// frames. One that has not is `stuck`, and is not waited for again until
/// it has moved - the caller has the card and the core to itself.
pub fn room(stuck: &mut bool, free: impl Fn() -> bool) -> bool {
    if !free() && !*stuck {
        let began = crate::time::cycles();
        while !free() && crate::time::ms_since(began) < 5 {
            core::hint::spin_loop();
        }
    }
    *stuck = !free();
    !*stuck
}

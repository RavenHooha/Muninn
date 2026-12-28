//! What a piece of driver code may touch, said in its signature.
//!
//! `nvidia::Card` reads and writes any register there is, so a function
//! given one says nothing about what it does with it: whether it only
//! looks at a temperature or also moves a clock is found by reading it.
//! Here a block of registers is a type, a register belongs to a block
//! and is read-only or not, and a function takes a `Window` on the block
//! it needs:
//!
//! ```text
//! fn temperature(card: Window<Therm, Read>) -> Reading
//! ```
//!
//! That one can read PTHERM and nothing else - a register of another
//! block, or any write, does not compile. And since a window opens on
//! anything that answers reads and writes (`Bus`), the same function runs
//! on the build machine against registers made up for it
//! (tools/needscheck).
//!
//! The idea is the `needs { ... }` clause of Blood, a language of
//! December 2026: a function names the services it uses, the compiler
//! holds it to them, and a test provides others. Rust has no such clause
//! but its types can say it.
//!
//! The rule is only as good as where windows are opened: `Window::open`
//! is for the code that has the card and hands out pieces of it.

use core::marker::PhantomData;

/// Something with 32-bit registers at offsets: the card, or a test's.
pub trait Bus {
    fn get(&self, at: u64) -> u32;
    fn put(&self, at: u64, value: u32);
}

/// A block of registers: its name, and the offsets that are its own.
pub trait Block {
    const NAME: &'static str;
    const FIRST: u64;
    const LAST: u64;
}

/// May be read.
#[derive(Clone, Copy)]
pub struct Read;
/// May be read and written.
#[derive(Clone, Copy)]
pub struct Write;

/// One register of block `B`, which code may `A`.
pub struct Reg<B, A>(u64, PhantomData<(B, A)>);

impl<B, A> Clone for Reg<B, A> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<B, A> Copy for Reg<B, A> {}

impl<B: Block, A> Reg<B, A> {
    /// The register at `at`. Outside the block, or not on a word, a
    /// `const` made with this does not compile.
    pub const fn at(at: u64) -> Self {
        assert!(at >= B::FIRST && at + 3 <= B::LAST && at % 4 == 0, "not a register of this block");
        Reg(at, PhantomData)
    }
    pub const fn offset(self) -> u64 {
        self.0
    }
}

/// Leave to `A` block `B` of whatever `bus` is.
pub struct Window<'a, B, A> {
    bus: &'a dyn Bus,
    kind: PhantomData<(B, A)>,
}

impl<'a, B: Block, A> Window<'a, B, A> {
    pub fn open(bus: &'a dyn Bus) -> Self {
        Window { bus, kind: PhantomData }
    }
    /// Any register of the block, whether it may be written or not.
    pub fn read<R>(&self, reg: Reg<B, R>) -> u32 {
        self.bus.get(reg.0)
    }
}

impl<'a, B: Block> Window<'a, B, Write> {
    /// A register that may be written, through a window that may write.
    pub fn write(&self, reg: Reg<B, Write>, value: u32) {
        self.bus.put(reg.0, value);
    }
    /// The same block, to look at only.
    pub fn reader(&self) -> Window<'a, B, Read> {
        Window { bus: self.bus, kind: PhantomData }
    }
}

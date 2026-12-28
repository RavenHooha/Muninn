//! Drivers that say what they need (kernel/src/needs.rs), run on this
//! computer against registers made up for them - and what they must not
//! be able to do, shown not to compile.
//!
//! The files are the kernel's own, included by path.
//!
//! A register of another block is not PTHERM's to read:
//! ```compile_fail,E0308
//! use needscheck::{needs::*, therm::*};
//! struct Clocks;
//! impl Block for Clocks { const NAME: &'static str = "PCLOCK"; const FIRST: u64 = 0x130000; const LAST: u64 = 0x13ffff; }
//! const SPEED: Reg<Clocks, Read> = Reg::at(0x130000);
//! fn f(card: Window<Therm, Read>) -> u32 { card.read(SPEED) }
//! ```
//! A window that reads does not write:
//! ```compile_fail,E0599
//! use needscheck::{needs::*, therm::*};
//! const R: Reg<Therm, Write> = Reg::at(0x20000);
//! fn f(card: Window<Therm, Read>) { card.write(R, 1) }
//! ```
//! Nor does one that writes, to a register that is only read:
//! ```compile_fail,E0308
//! use needscheck::{needs::*, therm::*};
//! fn f(card: Window<Therm, Write>) { card.write(SENSOR, 1) }
//! ```
//! A register outside its block is not one:
//! ```compile_fail,E0080
//! use needscheck::{needs::*, therm::*};
//! const R: Reg<Therm, Read> = Reg::at(0x22000);
//! fn f(card: Window<Therm, Read>) -> u32 { card.read(R) }
//! ```
//! And the same shapes, allowed, do compile - so the four above fail for
//! the reason they should:
//! ```
//! use needscheck::{needs::*, therm::*};
//! const R: Reg<Therm, Write> = Reg::at(0x20000);
//! fn f(card: Window<Therm, Write>) -> u32 { card.write(R, 1); card.reader().read(R) + card.read(SENSOR) }
//! ```

#[path = "../../../kernel/src/needs.rs"]
pub mod needs;
#[path = "../../../kernel/src/therm.rs"]
pub mod therm;

#[cfg(test)]
mod tests {
    use crate::needs::{Block, Bus, Read, Reg, Window, Write};
    use crate::therm::{temperature, Therm, SENSOR};
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    /// A card with only the registers a test gave it: anything else is
    /// answered as this card answers a read that does not land. Every
    /// access is kept.
    #[derive(Default)]
    struct Fake {
        regs: RefCell<BTreeMap<u64, u32>>,
        reads: RefCell<Vec<u64>>,
        writes: RefCell<Vec<(u64, u32)>>,
    }

    impl Bus for Fake {
        fn get(&self, at: u64) -> u32 {
            self.reads.borrow_mut().push(at);
            self.regs.borrow().get(&at).copied().unwrap_or(0xBADF_5040)
        }
        fn put(&self, at: u64, value: u32) {
            self.writes.borrow_mut().push((at, value));
            self.regs.borrow_mut().insert(at, value);
        }
    }

    fn sensor(v: u32) -> Option<u32> {
        let card = Fake::default();
        card.regs.borrow_mut().insert(SENSOR.offset(), v);
        let r = temperature(Window::open(&card));
        assert_eq!(r.raw, v);
        assert_eq!(*card.reads.borrow(), [0x20460], "one read, of the sensor");
        assert!(card.writes.borrow().is_empty(), "and nothing written");
        r.tenths
    }

    #[test]
    fn the_laptops_own_readings() {
        // From the log of 2026-12-28: the first frame, and HDRPTest's.
        assert_eq!(sensor(0xC000_4ED0), Some(788));
        assert_eq!(sensor(0xC000_5690), Some(865));
        // The form other cards give.
        assert_eq!(sensor(0x2000_3D80), Some(615));
    }

    #[test]
    fn no_reading_is_no_temperature() {
        for v in [0x0000_3D80, 0xBADF_5040, u32::MAX, 0, 0xC000_0000, 0xC001_FFF8] {
            assert_eq!(sensor(v), None, "{v:#x}");
        }
        // A card that answers nothing at all.
        assert_eq!(temperature(Window::open(&Fake::default())).tenths, None);
    }

    #[test]
    fn a_write_lands_where_it_was_sent() {
        const R: Reg<Therm, Write> = Reg::at(0x2_1FFC);
        let card = Fake::default();
        let w = Window::<Therm, Write>::open(&card);
        w.write(R, 7);
        assert_eq!(w.reader().read(R), 7);
        assert_eq!(*card.writes.borrow(), [(0x2_1FFC, 7)]);
        assert_eq!((Therm::NAME, Reg::<Therm, Read>::at(0x2_0000).offset()), ("PTHERM", 0x2_0000));
    }
}

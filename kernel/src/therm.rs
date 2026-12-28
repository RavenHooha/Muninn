//! The card's temperature: PTHERM, looked at and never written.

use crate::needs::{Block, Read, Reg, Window};

pub struct Therm;
impl Block for Therm {
    const NAME: &'static str = "PTHERM";
    const FIRST: u64 = 0x02_0000;
    const LAST: u64 = 0x02_1FFF;
}

/// The card's own sensor. Published for no card of this family: the
/// address and the fields are facts from nouveau's Pascal support, which
/// later cards were found to keep. Bits 16:3 are the temperature in 32nds
/// of a degree - so the whole degrees begin at bit 8 - bit 29 says the
/// sensor has a reading, and bit 30 that the reading is a shadow of it:
/// what this card gives, bits 31 and 30 with no 29 (2026-12-28:
/// 0xc0004ed0 to 0xc0005720, 78.8 degrees rising to hold at 86 or so
/// under load, moving every time).
pub const SENSOR: Reg<Therm, Read> = Reg::at(0x02_0460);

/// What the sensor's register said, and the tenths of a degree Celsius in
/// it: None for a read that did not land, a sensor with nothing to say,
/// or a number no running card has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub raw: u32,
    pub tenths: Option<u32>,
}

pub fn temperature(card: Window<Therm, Read>) -> Reading {
    let raw = card.read(SENSOR);
    // 0xBADF____ is this card's answer for a read that did not land.
    let landed = raw & 0xFFFF_0000 != 0xBADF_0000 && raw != u32::MAX;
    let tenths = (raw & 0x1_FFF8) * 10 / 256;
    let sane = landed && raw & (3 << 29) != 0 && (50..=1250).contains(&tenths);
    Reading { raw, tenths: sane.then_some(tenths) }
}

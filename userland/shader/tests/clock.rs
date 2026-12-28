//! The clock probe: its instructions against NVIDIA's own assembler's,
//! and the whole program run on the model of the card.

mod card;
use card::{dispatch, Card, Time, TIME};
use shader::clock::{megahertz, program, CYCLES, ROUNDS, WORDS};
use shader::encode::{encode, sr, Deps, Instr, Op};
use std::collections::BTreeMap;

/// `mov.u64 %rd, %globaltimer` and `mov.u32 %r, %clock` as ptxas made
/// them for sm_86 (2026-12-28), and nvdisasm printed them: the words,
/// scheduling included.
#[test]
fn cs2r_is_nvidias() {
    let i = |op, delay, yld| encode(&Instr { op, deps: Deps { delay, yld, ..Deps::default() } });
    // CS2R R4, SR_GLOBALTIMERLO
    assert_eq!(i(Op::Cs2r { dst: 4, sr: sr::GLOBAL_TIMER, wide: true }, 2, true), [0x0004_7805, 0, 0x0001_5200, 0x000f_e400]);
    // CS2R.32 R8, SR_CLOCKLO
    assert_eq!(i(Op::Cs2r { dst: 8, sr: sr::CLOCK, wide: false }, 5, false), [0x0008_7805, 0, 0x0000_5000, 0x000f_ca00]);
}

fn run(clock: u64, ns: u64, step: (u64, u64)) -> [u32; WORDS] {
    const AT: u64 = 0x10_0000_1000;
    let mut card = Card {
        cbs: BTreeMap::from([(0, AT.to_le_bytes().to_vec())]),
        memory: vec![(AT, vec![0; 4 * WORDS])],
    };
    TIME.set(Time { clock, ns, per_instruction: step });
    dispatch(&mut card, &program(), [1; 3], [1; 3], 0);
    core::array::from_fn(|k| card.read(AT + 4 * k as u64))
}

#[test]
fn the_program_measures_the_clock() {
    // 15 cycles an instruction at 1.5 GHz: ten nanoseconds each. The
    // timer is read just outside the counter, so a little under.
    let w = run(1000, 0x1_ffff_f000, (15, 10));
    let cycles = w[5] - w[4];
    assert!((CYCLES..CYCLES + 200).contains(&cycles), "{cycles} cycles");
    let (mhz, us) = megahertz(&w).unwrap();
    assert!((1494..=1500).contains(&mhz), "{mhz} MHz");
    assert_eq!(us, 40);
    // The cycle counter's low word wrapping on the way.
    let w = run(u32::MAX as u64 - 20_000, 5, (15, 10));
    assert!((1494..=1500).contains(&megahertz(&w).unwrap().0));
}

#[test]
fn it_ends_when_the_counter_stands_still() {
    let w = run(7, 1000, (0, 10));
    assert_eq!(w[4], w[5]);
    assert_eq!(megahertz(&w), None);
    assert!(ROUNDS < 100_000);
    // Nothing stored yet is not a measurement.
    assert_eq!(megahertz(&[0; WORDS]), None);
}

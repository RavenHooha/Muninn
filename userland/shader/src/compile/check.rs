//! The allocator's work checked against the lives it worked from, on
//! the build machine: nothing here runs on the card, and a register
//! given to two values at once is wrong pixels in a game, far from the
//! cause.
//!
//! A register is shared through the holes in values' lives (`Alloc`'s
//! `asleep`), which is only right if no two values in one register are
//! ever alive together. So, from the finished allocation:
//!
//! - two values given the same register are alive at no common position
//!   - but one: an operation may write its result where an operand it
//!   read for the last time was, and a copy may hand a source's
//!   register to its destination;
//! - a register taken at a position, for a result or as a temporary,
//!   holds no value alive there - but one that begins there, or an
//!   operand that ends there.
//!
//! The lives are `lives`' runs, the same the allocator was given: this
//! checks that it kept to them, not that they are right.

use super::*;

/// Whether `v`'s life may touch another's in the same register at
/// `at`: it is read there for the last time, or written there for the
/// first.
fn ends_at(ir: &[Ir], runs: &[(usize, usize)], v: V, at: usize) -> bool {
    runs.iter().any(|r| r.1 == at) && uses(&ir[at]).contains(&v)
}

fn begins_at(ir: &[Ir], runs: &[(usize, usize)], v: V, at: usize, early: bool) -> bool {
    runs.iter().any(|r| r.0 == at) && (early || defs(&ir[at]).contains(&v))
}

pub(super) fn check_allocation(ir: &[Ir], a: &Alloc) -> Result<(), String> {
    let (last, first, runs) = lives(ir);
    let none: Vec<(usize, usize)> = Vec::new();
    // Each register's values' runs, in order. Not a run that begins
    // after the value's last read - a write nothing reads, which the
    // allocator gives no register (a copy's destination already dead
    // takes no move) - and not a value nothing reads at all.
    let mut held: BTreeMap<u8, Vec<(usize, usize, V)>> = BTreeMap::new();
    for (v, r) in &a.reg {
        let Some(&end) = last.get(v) else { continue };
        for run in runs.get(v).unwrap_or(&none).iter().filter(|run| run.0 <= end) {
            held.entry(*r).or_default().push((run.0, run.1, *v));
        }
    }
    for (r, list) in held.iter_mut() {
        list.sort_unstable();
        // The latest end so far, and whose.
        let mut end: Option<(usize, V)> = None;
        for &(s, e, v) in list.iter() {
            if let Some((last, w)) = end {
                if w != v && s <= last {
                    let wr = runs.get(&w).unwrap_or(&none);
                    let vr = runs.get(&v).unwrap_or(&none);
                    // A value that takes its register where its life
                    // begins, before a copy there writes it.
                    let early = first.get(&v) == Some(&s);
                    if !(s == last && ends_at(ir, wr, w, s) && begins_at(ir, vr, v, s, early)) {
                        return Err(format!("R{r} holds values {w} (to {last}) and {v} (from {s}) at once"));
                    }
                }
            }
            if end.is_none_or(|(last, _)| e >= last) {
                end = Some((e, v));
            }
        }
    }
    for &(at, r) in &a.taken {
        for &(s, e, v) in held.get(&r).map(|l| l.as_slice()).unwrap_or(&[]) {
            if s > at {
                break;
            }
            if e < at {
                continue;
            }
            let vr = runs.get(&v).unwrap_or(&none);
            let early = first.get(&v) == Some(&at);
            if !(ends_at(ir, vr, v, at) || begins_at(ir, vr, v, at, early)) {
                return Err(format!("R{r} is taken at {at} while value {v} is alive in it ({s} to {e})"));
            }
        }
    }
    Ok(())
}

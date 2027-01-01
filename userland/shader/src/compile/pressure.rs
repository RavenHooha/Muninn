//! What holds a shader's registers: where the most values are alive at
//! once, and what they are - for looking at, when a shader takes more
//! registers than it should (tests/corpus.rs prints it for a private
//! corpus). The card runs fewer threads at once the more registers each
//! has, so what is held where the most is held is what to go after.

use super::*;
use core::fmt::Write;

/// An operation's name: its variant, without its operands.
fn name(i: &Ir) -> String {
    let s = format!("{i:?}");
    let end = s.find(|c: char| !c.is_alphanumeric()).unwrap_or(s.len());
    s[..end].into()
}

/// How many values are alive at each position - from `last_uses`, the
/// allocator's own account, holes taken out - and which at `at`.
fn alive(ir: &[Ir]) -> (Vec<i32>, BTreeMap<V, (usize, usize)>, BTreeMap<usize, Vec<(V, usize)>>) {
    let (last, first, holes) = last_uses(ir);
    let mut delta = vec![0i32; ir.len() + 2];
    let mut life: BTreeMap<V, (usize, usize)> = BTreeMap::new();
    for (v, f) in &first {
        let l = last.get(v).copied().unwrap_or(*f).max(*f);
        life.insert(*v, (*f, l));
        delta[*f] += 1;
        delta[l + 1] -= 1;
    }
    for (from, list) in &holes {
        for (_, wake) in list {
            delta[*from] -= 1;
            delta[*wake] += 1;
        }
    }
    let mut n = 0;
    let counts = delta.iter().take(ir.len()).map(|d| { n += d; n }).collect();
    (counts, life, holes)
}

/// The report: the most values alive at once and where, then what is
/// alive there by the operation that made each, then each value - what
/// made it, how long it is held, how many operations read it and in how
/// many blocks.
pub fn pressure(words: &[u32], bind: Bindings<'_>, spec: &[(u32, u64)], opts: Options, listing: bool) -> Result<String, String> {
    let mut out = String::new();
    let c = compile_seen(words, bind, spec, opts, &mut |ir, a| {
        let (counts, life, holes) = alive(ir);
        let Some((peak, most)) = counts.iter().enumerate().max_by_key(|(k, n)| (**n, usize::MAX - k)).map(|(k, n)| (k, *n)) else {
            return;
        };
        let mut preds: BTreeSet<V> = BTreeSet::new();
        let mut maker: BTreeMap<V, usize> = BTreeMap::new();
        let mut readers: BTreeMap<V, Vec<usize>> = BTreeMap::new();
        let mut block = vec![0usize; ir.len()];
        let mut b = 0;
        for (k, i) in ir.iter().enumerate() {
            if matches!(i, Ir::Label(_)) {
                b += 1;
            }
            block[k] = b;
            if let Ir::SetP { dst, .. } | Ir::PLop3 { dst, .. } = i {
                preds.insert(*dst);
            }
            for d in defs(i) {
                maker.entry(d).or_insert(k);
            }
            for u in uses(i) {
                readers.entry(u).or_default().push(k);
            }
        }
        let asleep = |v: V| holes.iter().any(|(from, list)| *from <= peak && list.iter().any(|(x, wake)| *x == v && *wake > peak));
        let held: Vec<V> = life.iter()
            .filter(|(v, (f, l))| *f <= peak && peak <= *l && !preds.contains(v) && !asleep(**v))
            .map(|(v, _)| *v).collect();
        let _ = writeln!(out, "{} operations in {} blocks; {most} values alive at {peak} ({} of them predicates)",
                         ir.len(), b + 1, most as usize - held.len());
        let mut by: BTreeMap<String, u32> = BTreeMap::new();
        for v in &held {
            *by.entry(maker.get(v).map(|k| name(&ir[*k])).unwrap_or_default()).or_insert(0) += 1;
        }
        let mut by: Vec<_> = by.into_iter().collect();
        by.sort_by(|a, b| b.1.cmp(&a.1));
        let _ = writeln!(out, "{}", by.iter().map(|(n, c)| format!("{c} {n}")).collect::<Vec<_>>().join(", "));
        for v in &held {
            let (f, l) = life[v];
            let r = readers.get(v).cloned().unwrap_or_default();
            let blocks: BTreeSet<usize> = r.iter().map(|k| block[*k]).collect();
            let made = maker.get(v).map(|k| format!("{:?}", ir[*k])).unwrap_or_default();
            let _ = writeln!(out, "  v{v}: held {f}..{l}, read {} times in {} blocks (first {:?}, last {:?}): {}",
                             r.len(), blocks.len(), r.first(), r.last(), &made[..made.len().min(150)]);
        }
        // What the allocator itself needed: how many values span the
        // position where it took its highest register, and how many of
        // them were asleep there, in holes of their lives.
        let at = a.highest_at;
        let spanning: Vec<V> = life.iter().filter(|(v, (f, l))| *f <= at && at <= *l && !preds.contains(v))
            .map(|(v, _)| *v).collect();
        let sleeping = spanning.iter().filter(|v| {
            holes.iter().any(|(from, list)| *from <= at && list.iter().any(|(x, wake)| x == *v && *wake > at))
        }).count();
        let _ = writeln!(out, "the allocator took its highest, R{}, at {at}: {} values span that, {sleeping} of them asleep",
                         a.highest, spanning.len());
        if let Some(why) = &a.without_holes {
            let _ = writeln!(out, "the holes were not used: {why}");
        }
        if listing {
            for (k, i) in ir.iter().enumerate() {
                let _ = writeln!(out, "{k:5} [{:3}] {i:?}", counts[k]);
            }
        }
    })?;
    let _ = writeln!(out, "{} registers, {} instructions", c.registers, c.code.len() / 4);
    Ok(out)
}

/// Whether the registers a compile gave out are right by the lives it
/// worked from (compile/check.rs): an error names the register and the
/// values.
pub fn allocation_checked(words: &[u32], bind: Bindings<'_>, spec: &[(u32, u64)], opts: Options) -> Result<(), String> {
    let mut found = Ok(());
    compile_seen(words, bind, spec, opts, &mut |ir, a| found = check::check_allocation(ir, a))?;
    found
}

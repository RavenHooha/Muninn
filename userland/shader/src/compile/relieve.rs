//! Values made again where they are read, for a shader that holds more
//! than the card has registers to give every thread it could run.
//!
//! **Why.** An SM has one file of registers for all its threads - 65536
//! on this generation, by NAK's account (nak/ir.rs `max_warps_per_sm`,
//! MIT) - and runs at most 48 warps of 32 threads. A thread of up to 40
//! registers leaves room for all 48; past that the warps in flight fall
//! as the count rises, eight registers a step: 64 registers is 32
//! warps, 128 is 16, 152 is 12. A shader that waits on memory gets its
//! work done by having other warps to run meanwhile, so a deferred
//! lighting shader that holds 150 values at once runs a quarter of the
//! threads it could. (NAK schedules against these steps - its
//! `next_occupancy_cliff` - by reordering within blocks; what is here
//! is not that, and is Muninn's own.)
//!
//! **What holds them.** Mostly values made early and read late: a light's
//! whole record loaded at the top of its loop and read field by field
//! through two hundred operations of branches, an address worked out
//! once for a block three hundred operations on. Nothing is wrong with
//! the allocator - the values really are alive (compile/pressure.rs
//! shows them).
//!
//! **What this does.** Where the most values are alive at once, each one
//! that can be made again - a pure operation, a constant buffer word, a
//! system register, a load from memory the shader cannot see change -
//! is made again in each block that reads it, just before its first
//! read there, and the original goes when nothing reads it any more.
//! What it is made from is, where it is read: alive there anyway; or
//! made again there too, if that takes few operations (an address from
//! a loop's counter, a bounds check from what is left of the range); or
//! else held that much longer - the address of a light's record, held
//! through the loop in place of the forty words loaded through it.
//! Then the most alive is counted again, and so on until it is low
//! enough, or nothing at the peak can be made again, or a few rounds
//! have not lowered it. The operations kept are those of the lowest
//! peak seen.
//!
//! **Why it computes the same.** Operation `m` is made again at `p`
//! only if
//!
//! - `m` defines values nothing else defines, and is pure or reads
//!   memory that does not change under the shader (`again_able`);
//! - `m` dominates `p`: every path to `p` has run `m`;
//! - each operand of `m` either has one definition, which dominates
//!   `m`, or is a phi - defined only by copies at the ends of blocks
//!   that all lead to one block, which dominates `m`.
//!
//! Then at `p` each operand still holds what it held when `m` last ran:
//! for its definition to run again after that and before `p`, control
//! would have to get from it to `p` without passing `m` - and since the
//! definition (or the block the copies lead to) is reached from the
//! start without `m`, that would be a path to `p` without `m`, which
//! dominance rules out. The same goes for operands made again in turn.
//! One definition alone would not do: a local variable stored once in a
//! loop and read at the loop's top has one, and it does not dominate.
//! The flow graph and its dominators are worked out here from the
//! operations themselves, not taken from how lowering made them.
//!
//! **What it costs.** Operations: each block that reads a value makes
//! it again, and a load again is a load (of a word the thread loaded a
//! moment before: a cache hit, but a load). So only where it lowers
//! the count - values alive at the peak and not alive there afterwards
//! - never into a loop the original was outside of, never more than
//! `CHAIN` operations to make one value at one place, and a round's
//! values together never more than `WORTH` operations added for each
//! register they take off the peak, what they have held in their place
//! counted against them: while a round is dearer than that, the group
//! of values dearest for what it takes off is left out (a group: the
//! values that asked for the same thing to be held stand or fall
//! together). A shader that holds few enough (`ENOUGH`) is not touched
//! at all, and `Options::hold` compiles any shader without this.
//!
//! What it does not do: a value that is not made again is held from its
//! making to its last read, as before - a phi, a texel, anything read
//! in the block that makes it. Nothing is ever kept in memory.

use super::*;

/// Values alive at once that need no relief: with the two registers the
/// hardware keeps and the few the allocator spends on alignment, a
/// thread of 40 registers - the most that still lets an SM run all its
/// 48 warps (65536 / (48 * 32) = 42, in eights).
const ENOUGH: i32 = 34;
/// The most operations making one value again at one place may take.
const CHAIN: usize = 10;
/// The most operations added for each register taken off the peak. A
/// register is worth about its share of the thread's work - one of 150
/// registers is 0.7% more threads in flight - and an operation about
/// its share of the shader's: at a few thousand operations a thread,
/// twenty or more of them cost what one register buys. Half that, since
/// the count of operations here is of the code and not of what runs.
const WORTH: usize = 12;
/// Rounds at most, and how many in a row may fail to lower the peak.
/// (The code may get a quarter longer at most.)
const ROUNDS: usize = 48;
const PATIENCE: usize = 4;

/// The flow graph of the operations: basic blocks (begun by a label,
/// ended by a branch), their dominators, and the loops each is in.
pub(super) struct Flow {
    /// Each position's block.
    pub block: Vec<usize>,
    /// Each block's successors.
    succ: Vec<Vec<usize>>,
    /// The dominator tree walked depth first: when each block is
    /// entered and left. `usize::MAX` for a block nothing reaches.
    enter: Vec<usize>,
    leave: Vec<usize>,
    /// The loops each block is in, by their header blocks, in order.
    loops: Vec<Vec<usize>>,
}

impl Flow {
    pub(super) fn new(ir: &[Ir]) -> Flow {
        let mut block = vec![0usize; ir.len()];
        let mut starts = vec![0usize];
        for k in 1..ir.len() {
            if matches!(ir[k], Ir::Label(_)) || matches!(ir[k - 1], Ir::Bra { .. }) {
                starts.push(k);
            }
            block[k] = starts.len() - 1;
        }
        let n = starts.len();
        let mut of_label: BTreeMap<u32, usize> = BTreeMap::new();
        for (b, s) in starts.iter().enumerate() {
            if let Some(Ir::Label(l)) = ir.get(*s) {
                of_label.insert(*l, b);
            }
        }
        let mut succ: Vec<Vec<usize>> = vec![Vec::new(); n];
        for b in 0..n {
            let end = if b + 1 < n { starts[b + 1] } else { ir.len() };
            let mut falls = true;
            if let Some(Ir::Bra { to, cond }) = ir[..end].last() {
                if let Some(t) = of_label.get(to) {
                    succ[b].push(*t);
                }
                falls = cond.is_some();
            }
            if falls && b + 1 < n && !succ[b].contains(&(b + 1)) {
                succ[b].push(b + 1);
            }
        }
        let mut pred: Vec<Vec<usize>> = vec![Vec::new(); n];
        for b in 0..n {
            for s in &succ[b] {
                pred[*s].push(b);
            }
        }
        // Reverse postorder from the first block, without recursion: a
        // game's shader is hundreds of blocks deep.
        let mut order: Vec<usize> = Vec::with_capacity(n);
        let mut seen = vec![false; n];
        let mut stack: Vec<(usize, usize)> = Vec::new();
        if n > 0 {
            seen[0] = true;
            stack.push((0, 0));
        }
        while let Some((b, k)) = stack.last().copied() {
            if let Some(&s) = succ[b].get(k) {
                stack.last_mut().unwrap().1 += 1;
                if !seen[s] {
                    seen[s] = true;
                    stack.push((s, 0));
                }
            } else {
                order.push(b);
                stack.pop();
            }
        }
        order.reverse();
        let mut rank = vec![usize::MAX; n];
        for (r, b) in order.iter().enumerate() {
            rank[*b] = r;
        }
        // Immediate dominators, by Cooper, Harvey and Kennedy's
        // iteration ("A Simple, Fast Dominance Algorithm", 2001).
        let mut idom = vec![usize::MAX; n];
        if n > 0 {
            idom[0] = 0;
        }
        loop {
            let mut changed = false;
            for &b in order.iter().skip(1) {
                let mut new = usize::MAX;
                for &p in &pred[b] {
                    if idom[p] == usize::MAX {
                        continue;
                    }
                    if new == usize::MAX {
                        new = p;
                        continue;
                    }
                    let (mut x, mut y) = (p, new);
                    while x != y {
                        while rank[x] > rank[y] {
                            x = idom[x];
                        }
                        while rank[y] > rank[x] {
                            y = idom[y];
                        }
                    }
                    new = x;
                }
                if new != idom[b] {
                    idom[b] = new;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let mut kids: Vec<Vec<usize>> = vec![Vec::new(); n];
        for b in 1..n {
            if idom[b] != usize::MAX {
                kids[idom[b]].push(b);
            }
        }
        let mut enter = vec![usize::MAX; n];
        let mut leave = vec![usize::MAX; n];
        let mut clock = 0usize;
        let mut stack: Vec<(usize, usize)> = Vec::new();
        if n > 0 {
            enter[0] = 0;
            stack.push((0, 0));
        }
        while let Some((b, k)) = stack.last().copied() {
            if let Some(&c) = kids[b].get(k) {
                stack.last_mut().unwrap().1 += 1;
                clock += 1;
                enter[c] = clock;
                stack.push((c, 0));
            } else {
                clock += 1;
                leave[b] = clock;
                stack.pop();
            }
        }
        let mut flow = Flow { block, succ, enter, leave, loops: vec![Vec::new(); n] };
        // A loop: a branch back to a block that dominates where it
        // comes from, and every block that reaches the branch without
        // going through that block.
        for b in 0..n {
            for &h in &flow.succ[b].clone() {
                if !flow.dominates(h, b) {
                    continue;
                }
                let mut body = vec![false; n];
                body[h] = true;
                let mut work = vec![b];
                while let Some(x) = work.pop() {
                    if body[x] {
                        continue;
                    }
                    body[x] = true;
                    work.extend(pred[x].iter().copied());
                }
                for x in 0..n {
                    if body[x] && !flow.loops[x].contains(&h) {
                        flow.loops[x].push(h);
                    }
                }
            }
        }
        for l in flow.loops.iter_mut() {
            l.sort_unstable();
        }
        flow
    }

    /// Whether every path to block `b` goes through block `a`.
    fn dominates(&self, a: usize, b: usize) -> bool {
        self.enter[a] != usize::MAX && self.enter[b] != usize::MAX
            && self.enter[a] <= self.enter[b] && self.leave[b] <= self.leave[a]
    }

    /// Whether every path to position `q` has run position `p` first.
    fn before(&self, p: usize, q: usize) -> bool {
        let (a, b) = (self.block[p], self.block[q]);
        if a == b { p < q && self.enter[a] != usize::MAX } else { self.dominates(a, b) }
    }

    /// Whether block `b` is in no loop that block `a` is outside of.
    fn no_deeper(&self, b: usize, a: usize) -> bool {
        self.loops[b].iter().all(|h| self.loops[a].contains(h))
    }
}

/// Whether an operation may be made again somewhere its operands still
/// hold what they held: it is pure, or it reads what cannot change while
/// the shader runs - a constant buffer, a system register of the thread,
/// a uniform buffer read by address (a load `fixed`), or with
/// `all_fixed` any global memory (the shader stores to none). A uniform
/// buffer that is also bound as a storage buffer and stored to through
/// that is taken not to happen, as NIR takes it: its load_ubo may be
/// reordered and eliminated whatever the shader stores. A copy (MOV) is
/// left where it is. A comparison may, though `pure_key`
/// refuses it for value numbering: made again it lives only as long as
/// the load it guards.
fn again_able(i: &Ir, all_fixed: bool) -> bool {
    match i {
        Ir::Mov { .. } => false,
        Ir::Ldg { fixed, .. } => *fixed || all_fixed,
        Ir::S2R { .. } | Ir::SetP { .. } => true,
        _ => is_pure(i),
    }
}

/// What a round knows of the operations.
struct Round<'a> {
    ir: &'a [Ir],
    flow: Flow,
    fixed: bool,
    /// How many operations define each value, and the last that does:
    /// a place for every value, as for the rest here.
    times: Vec<u32>,
    def_at: Vec<usize>,
    /// Where each value is alive, in order (`lives_by_value`).
    runs: Vec<Vec<(usize, usize)>>,
    /// The predicates alive at each position, and which values are
    /// predicates.
    preds: Vec<u8>,
    is_pred: BTreeSet<V>,
    /// Whether each operation may be made again (`sound`), once asked.
    known: BTreeMap<usize, bool>,
    /// Where each value defined more than once is defined, and the
    /// block its definitions lead to (`phi_head`), once asked.
    defs_at: BTreeMap<V, Vec<usize>>,
    heads: BTreeMap<V, Option<usize>>,
}

impl Round<'_> {
    fn alive(&self, v: V, at: usize) -> bool {
        let r = &self.runs[v as usize];
        let k = r.partition_point(|(s, _)| *s <= at);
        k > 0 && r[k - 1].1 >= at
    }

    /// Whether one operation defines `v`.
    fn once(&self, v: V) -> bool {
        self.times[v as usize] == 1
    }

    /// Whether operation `m` can be made again wherever it dominates
    /// (the module comment's second and third conditions are the
    /// caller's and this one's).
    fn sound(&mut self, m: usize) -> bool {
        if let Some(&k) = self.known.get(&m) {
            return k;
        }
        let i = &self.ir[m];
        let made = defs(i);
        let mut ok = again_able(i, self.fixed) && !made.is_empty() && made.iter().all(|d| self.once(*d));
        for u in uses(i) {
            if !ok {
                break;
            }
            ok = match self.times[u as usize] {
                0 => false,
                1 => self.flow.before(self.def_at[u as usize], m),
                _ => self.phi_before(u, m),
            };
        }
        self.known.insert(m, ok);
        ok
    }

    /// Whether `u` is a phi whose block dominates position `m`: every
    /// definition a copy in a block that can only go on to one block,
    /// the same for all, which dominates `m`'s.
    fn phi_before(&mut self, u: V, m: usize) -> bool {
        let head = match self.heads.get(&u) {
            Some(h) => *h,
            None => {
                let h = self.phi_head(u);
                self.heads.insert(u, h);
                h
            }
        };
        head.is_some_and(|h| self.flow.dominates(h, self.flow.block[m]))
    }

    /// The one block every definition of `u` leads to, if each is a
    /// copy in a block that can only go on to that block.
    fn phi_head(&self, u: V) -> Option<usize> {
        let mut head = None;
        for &k in self.defs_at.get(&u)? {
            let Ir::Copy { .. } = self.ir[k] else { return None };
            let [h] = self.flow.succ[self.flow.block[k]].as_slice() else { return None };
            if head.is_some_and(|x| x != *h) {
                return None;
            }
            head = Some(*h);
        }
        head
    }

    /// Operation `m` made again whole just before position `p` of block
    /// `b`: it, and everything it reads that is not alive there, down
    /// to what is - added to `plan`. The count added, or None if that
    /// cannot be done in `room` operations.
    fn whole(&mut self, m: usize, b: usize, p: usize, room: usize, plan: &mut BTreeSet<(usize, usize)>,
             planned: &BTreeSet<(usize, usize)>) -> Option<usize> {
        if planned.contains(&(b, m)) || plan.contains(&(b, m)) {
            return Some(0);
        }
        if room == 0 || !self.may(m, b, p) {
            return None;
        }
        plan.insert((b, m));
        let mut n = 1;
        for u in uses(&self.ir[m]) {
            if self.alive(u, p) {
                continue;
            }
            if !self.once(u) {
                return None;
            }
            n += self.whole(self.def_at[u as usize], b, p, room - n, plan, planned)?;
        }
        Some(n)
    }

    /// Whether `m` may be made again at position `p` of block `b` at
    /// all: it is sound, it dominates `p`, `b` is in no loop it is
    /// outside of, and for a comparison there is a predicate to spare -
    /// of seven, two are kept back.
    fn may(&mut self, m: usize, b: usize, p: usize) -> bool {
        self.sound(m) && self.flow.before(m, p) && self.flow.no_deeper(b, self.flow.block[m])
            && !(matches!(self.ir[m], Ir::SetP { .. }) && self.preds[p] >= 5)
    }

    /// Operation `m` made again just before position `p` of block `b`,
    /// and for each thing it reads that is not alive there: made again
    /// whole, if that fits in what is left of `CHAIN`; else held that
    /// much longer - noted in `held` - which a predicate cannot be, so
    /// its comparison is made again the same way. The count added to
    /// `plan`, or None.
    #[allow(clippy::too_many_arguments)]
    fn chain(&mut self, m: usize, b: usize, p: usize, room: usize, plan: &mut BTreeSet<(usize, usize)>,
             planned: &BTreeSet<(usize, usize)>, held: &mut BTreeSet<V>) -> Option<usize> {
        if planned.contains(&(b, m)) || plan.contains(&(b, m)) {
            return Some(0);
        }
        if room == 0 || !self.may(m, b, p) {
            return None;
        }
        plan.insert((b, m));
        let mut n = 1;
        for u in uses(&self.ir[m]) {
            if self.alive(u, p) {
                continue;
            }
            let once = self.once(u);
            if once {
                let mut trial = plan.clone();
                if let Some(k) = self.whole(self.def_at[u as usize], b, p, room - n, &mut trial, planned) {
                    *plan = trial;
                    n += k;
                    continue;
                }
            }
            if self.is_pred.contains(&u) {
                if !once {
                    return None;
                }
                n += self.chain(self.def_at[u as usize], b, p, room - n, plan, planned, held)?;
            } else {
                held.insert(u);
            }
        }
        Some(n)
    }
}

/// The registers a copy does not need, taken off `delta` (the change in
/// the values alive, position by position). A value whose life ends in
/// a copy and the copy's destination are one register, not two, when
/// the allocator can put them in one (`Alloc::run`, `Alloc::take`): the
/// destination's life begins there and it takes the source's register
/// over; or the destination is a phi asleep for the whole of the
/// source's life, and the source is made in the phi's register.
/// Counted as two, a block that ends by handing twenty-seven loaded
/// words to phis looked like the shader's peak, and the rounds went to
/// work there instead of where the registers run out.
fn handed_on(ir: &[Ir], runs: &[Vec<(usize, usize)>], times: &[u32], delta: &mut [i32]) {
    for (k, i) in ir.iter().enumerate() {
        let Ir::Copy { moves } = i else { continue };
        let mut handed: Vec<V> = Vec::new();
        for (d, s) in moves {
            let Val::V(x) = s else { continue };
            let (theirs, mine) = (&runs[*d as usize], &runs[*x as usize]);
            if mine.last().is_none_or(|r| r.1 != k) || d == x || handed.contains(x) || moves.iter().any(|m| m.0 == *x) {
                continue;
            }
            let begins = theirs.first().is_some_and(|r| r.0 == k);
            // Asleep throughout: no run of the destination's touches
            // one of the source's before the copy.
            let asleep = times[*x as usize] == 1
                && !theirs.iter().any(|t| mine.iter().any(|m| t.0 <= m.1 && m.0 <= t.1 && !(t.0 == k && m.1 == k)));
            if begins || asleep {
                handed.push(*x);
                delta[k] -= 1;
                delta[k + 1] += 1;
            }
        }
    }
}

/// A value alive at the peak that could be made again: the operation
/// that makes it, how many of its values are alive there, and the
/// blocks to make it again in, each with its first read.
struct Candidate {
    m: usize,
    gain: usize,
    sites: Vec<(usize, usize)>,
}

/// One round: what is alive where the most is, made again where it is
/// read. How many are alive there, and the operations with those values
/// made again - or None when the shader holds few enough, or nothing
/// there can be.
#[inline(never)]
fn round(ir: &[Ir], fixed: bool) -> (i32, Option<Vec<Ir>>) {
    let (_, _, runs) = lives_by_value(ir);
    let values = runs.len();
    let mut delta = vec![0i32; ir.len() + 1];
    let mut pred_delta = vec![0i32; ir.len() + 1];
    let mut is_pred: BTreeSet<V> = BTreeSet::new();
    let mut times = vec![0u32; values];
    let mut def_at = vec![0usize; values];
    let mut readers: Vec<Vec<usize>> = vec![Vec::new(); values];
    let mut defs_at: BTreeMap<V, Vec<usize>> = BTreeMap::new();
    for (k, i) in ir.iter().enumerate() {
        if let Ir::SetP { dst, .. } | Ir::PLop3 { dst, .. } = i {
            is_pred.insert(*dst);
        }
        for d in defs(i) {
            times[d as usize] += 1;
            def_at[d as usize] = k;
        }
        for u in uses(i) {
            readers[u as usize].push(k);
        }
    }
    for (k, i) in ir.iter().enumerate() {
        for d in defs(i) {
            if times[d as usize] > 1 {
                defs_at.entry(d).or_default().push(k);
            }
        }
    }
    let mut top = values.saturating_sub(1) as V;
    for (v, rs) in runs.iter().enumerate() {
        let d = if is_pred.contains(&(v as V)) { &mut pred_delta } else { &mut delta };
        for (s, e) in rs {
            d[*s] += 1;
            d[*e + 1] -= 1;
        }
    }
    handed_on(ir, &runs, &times, &mut delta);
    let (mut n, mut peak, mut most) = (0, 0, 0);
    for (k, d) in delta.iter().enumerate() {
        n += d;
        if n > most {
            (peak, most) = (k, n);
        }
    }
    if most <= ENOUGH {
        return (most, None);
    }
    let mut p = 0;
    let preds: Vec<u8> = pred_delta.iter().map(|d| { p += d; p.clamp(0, 255) as u8 }).collect();
    let mut r = Round {
        ir, flow: Flow::new(ir), fixed, times, def_at, runs, preds, is_pred, known: BTreeMap::new(), defs_at,
        heads: BTreeMap::new(),
    };

    // The operations whose values are alive at the peak, and for each
    // the blocks that read them: the first read there, and the last.
    let mut makers: BTreeMap<usize, usize> = BTreeMap::new();
    for v in 0..values as V {
        if r.once(v) && !r.is_pred.contains(&v) && r.alive(v, peak) {
            *makers.entry(r.def_at[v as usize]).or_insert(0) += 1;
        }
    }
    let mut candidates: Vec<Candidate> = Vec::new();
    'maker: for (&m, &gain) in &makers {
        if !r.sound(m) {
            continue;
        }
        let home = r.flow.block[m];
        let mut sites: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
        for d in defs(&ir[m]) {
            for &k in &readers[d as usize] {
                if !r.flow.before(m, k) {
                    continue 'maker;
                }
                let s = sites.entry(r.flow.block[k]).or_insert((k, k));
                *s = (s.0.min(k), s.1.max(k));
            }
        }
        // In its own block the original serves, unless the peak lies
        // between it and its first read there: then it is made at that
        // read instead, like anywhere else.
        if let Some(&(first, last)) = sites.get(&home) {
            if !(m < peak && peak < first) {
                if peak <= last {
                    continue;
                }
                sites.remove(&home);
            }
        }
        // Made again in a block, it is alive from its first read there
        // to its last: no use if the peak is between them.
        if sites.is_empty() || sites.values().any(|&(first, last)| first <= peak && peak <= last) {
            continue;
        }
        let sites: Vec<(usize, usize)> = sites.iter().map(|(b, (first, _))| (*b, *first)).collect();
        // Alone: if it cannot be made again by itself it cannot among
        // others, which only spare it what they make too.
        let (mut plan, mut held) = (BTreeSet::new(), BTreeSet::new());
        if sites.iter().all(|&(b, first)| r.chain(m, b, first, CHAIN, &mut plan, &BTreeSet::new(), &mut held).is_some()) {
            candidates.push(Candidate { m, gain, sites });
        }
    }

    // The candidates taken together, since they share what they are
    // made from: what they add in operations against what they take
    // off the peak - less what must now be held there for them. While
    // that is too dear, the dearest are left out and the rest tried
    // again.
    let (tops, planned) = loop {
        if candidates.is_empty() {
            return (most, None);
        }
        // (block, operation): made again at the block's first read of it.
        let mut tops: BTreeSet<(usize, usize)> = BTreeSet::new();
        // The same, and what those need made again before them.
        let mut planned: BTreeSet<(usize, usize)> = BTreeSet::new();
        // What is held longer, and (for what was not alive at the peak
        // and now is) the candidates that asked for it.
        let mut bought: BTreeMap<V, Vec<usize>> = BTreeMap::new();
        let mut costs: Vec<usize> = Vec::new();
        for (c, cand) in candidates.iter().enumerate() {
            let (mut plan, mut held) = (BTreeSet::new(), BTreeSet::new());
            let mut cost = 0;
            for &(b, first) in &cand.sites {
                cost += r.chain(cand.m, b, first, CHAIN, &mut plan, &planned, &mut held).unwrap_or(0);
            }
            costs.push(cost);
            tops.extend(cand.sites.iter().map(|(b, _)| (*b, cand.m)));
            planned.extend(plan);
            for u in held {
                let starts = r.runs[u as usize].first().map_or(usize::MAX, |x| x.0);
                if !r.alive(u, peak) && starts <= peak {
                    bought.entry(u).or_default().push(c);
                }
            }
        }
        // Candidates that asked for the same thing to be held stand or
        // fall together: each group's gain, less what it has held.
        let mut group: Vec<usize> = (0..candidates.len()).collect();
        fn find(g: &mut [usize], mut x: usize) -> usize {
            while g[x] != x {
                g[x] = g[g[x]];
                x = g[x];
            }
            x
        }
        for askers in bought.values() {
            for w in askers.windows(2) {
                let (a, b) = (find(&mut group, w[0]), find(&mut group, w[1]));
                group[a] = b;
            }
        }
        let mut net: BTreeMap<usize, (i64, usize)> = BTreeMap::new();
        for c in 0..candidates.len() {
            let g = find(&mut group, c);
            let e = net.entry(g).or_insert((0, 0));
            e.0 += candidates[c].gain as i64;
            e.1 += costs[c];
        }
        for askers in bought.values() {
            let g = find(&mut group, askers[0]);
            net.get_mut(&g).unwrap().0 -= 1;
        }
        let gain: i64 = net.values().map(|x| x.0).sum();
        let cost: usize = net.values().map(|x| x.1).sum();
        // A group that takes nothing off the peak goes first; then, if
        // the whole is still too dear, the group dearest for what it
        // takes off.
        let mut out: Vec<usize> = net.iter().filter(|(_, x)| x.0 < 1).map(|(g, _)| *g).collect();
        if out.is_empty() {
            if cost as i64 <= WORTH as i64 * gain {
                break (tops, planned);
            }
            let worst = net.iter().max_by(|a, b| (a.1.1 as i64 * b.1.0).cmp(&(b.1.1 as i64 * a.1.0))).map(|(g, _)| *g);
            out.extend(worst);
        }
        let mut c = 0;
        candidates.retain(|_| {
            c += 1;
            !out.contains(&find(&mut group, c - 1))
        });
    };

    let mut out: Vec<Ir> = Vec::with_capacity(ir.len() + planned.len());
    // (block, operation) -> the values it made again there.
    let mut made: BTreeMap<(usize, usize), Vec<V>> = BTreeMap::new();
    struct Making<'a> {
        ir: &'a [Ir],
        flow: &'a Flow,
        times: &'a [u32],
        def_at: &'a [usize],
        planned: &'a BTreeSet<(usize, usize)>,
    }
    fn again(g: &Making<'_>, m: usize, here: usize, made: &mut BTreeMap<(usize, usize), Vec<V>>, top: &mut V,
             out: &mut Vec<Ir>) -> Vec<V> {
        if let Some(f) = made.get(&(here, m)) {
            return f.clone();
        }
        let mut c = g.ir[m].clone();
        // What it reads that is to be made again here, first; the rest
        // it reads as it is.
        let mut map: BTreeMap<V, V> = BTreeMap::new();
        for u in uses(&c) {
            if g.times[u as usize] != 1 {
                continue;
            }
            let mu = g.def_at[u as usize];
            if g.planned.contains(&(here, mu)) && g.flow.before(mu, m) {
                let fresh = again(g, mu, here, made, top, out);
                for (o, n) in defs(&g.ir[mu]).iter().zip(fresh.iter()) {
                    map.insert(*o, *n);
                }
            }
        }
        rename_uses(&mut c, &|x| map.get(&x).copied().unwrap_or(x));
        let fresh: Vec<V> = defs(&c).iter().map(|_| { *top += 1; *top }).collect();
        rename_defs(&mut c, &fresh);
        out.push(c);
        // A comparison is made for the one operation that asked: kept
        // for the next it would hold a predicate between them.
        if !matches!(g.ir[m], Ir::SetP { .. }) {
            made.insert((here, m), fresh.clone());
        }
        fresh
    }
    let g = Making { ir, flow: &r.flow, times: &r.times, def_at: &r.def_at, planned: &planned };
    for (k, i) in ir.iter().enumerate() {
        let here = r.flow.block[k];
        let mut map: BTreeMap<V, V> = BTreeMap::new();
        for u in uses(i) {
            if !r.once(u) {
                continue;
            }
            let m = r.def_at[u as usize];
            if tops.contains(&(here, m)) && r.flow.before(m, k) {
                let fresh = again(&g, m, here, &mut made, &mut top, &mut out);
                for (o, n) in defs(&ir[m]).iter().zip(fresh.iter()) {
                    map.insert(*o, *n);
                }
            }
        }
        let mut i = i.clone();
        if !map.is_empty() {
            rename_uses(&mut i, &|x| map.get(&x).copied().unwrap_or(x));
        }
        out.push(i);
    }
    drop_dead(&mut out);
    (most, Some(out))
}

/// The operations with what is held at their peaks made again where it
/// is read, round after round (the module comment). `fixed`: the shader
/// stores to no global memory, so none it loads can change under it.
/// None if nothing was done.
///
/// A round can leave the peak where it was - another place as high - or
/// raise it, by what it had held: the operations kept are those of the
/// lowest peak seen, and a few rounds that do not lower it end the
/// trying.
///
/// Never inlined, nor `round`: their frames added to the compiling
/// function's made it bigger than a page, and the stack probe that
/// calls for is not in the driver's DLL (__chkstk, unresolved at link).
#[inline(never)]
pub(super) fn relieve(ir: &[Ir], fixed: bool) -> Option<Vec<Ir>> {
    let mut best: Option<(i32, Vec<Ir>)> = None;
    let mut next: Option<Vec<Ir>> = None;
    let mut lowest = i32::MAX;
    let mut stale = 0;
    for _ in 0..ROUNDS {
        let cur = next.as_deref().unwrap_or(ir);
        let (most, made) = round(cur, fixed);
        if most < lowest {
            lowest = most;
            stale = 0;
            if let Some(n) = next.take() {
                best = Some((most, n));
            }
        } else {
            stale += 1;
        }
        let Some(made) = made else { break };
        if stale >= PATIENCE || made.len() > ir.len() + ir.len() / 4 {
            break;
        }
        next = Some(made);
    }
    best.map(|b| b.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::run::run;

    /// The most values alive at once.
    fn peak(ir: &[Ir]) -> i32 {
        let (_, _, runs) = lives_by_value(ir);
        let mut delta = vec![0i32; ir.len() + 1];
        for rs in &runs {
            for (s, e) in rs {
                delta[*s] += 1;
                delta[*e + 1] -= 1;
            }
        }
        let mut n = 0;
        delta.iter().map(|d| { n += d; n }).max().unwrap_or(0)
    }

    /// Threads through both lists must do the same.
    fn same(a: &[Ir], b: &[Ir]) {
        for seed in 0..64 {
            let (x, y) = (run(a, seed, 2000, &mut vec![false; a.len()]), run(b, seed, 2000, &mut vec![false; b.len()]));
            assert_eq!(x, y, "thread {seed}");
            assert!(x.effects > 0);
        }
    }

    /// Forty words of a buffer's record, each loaded under its bounds
    /// check from an address worked out from value 1, then `body`, then
    /// every word added up and stored: the words are 100 to 139, the
    /// address 10 and 11, what is left of the range 13. `leaf` makes
    /// value 1.
    fn record(leaf: Ir, body: Vec<Ir>) -> Vec<Ir> {
        let mut ir = vec![
            Ir::Label(1),
            leaf,
            Ir::Ldc { dst: vec![2, 3], cb: 1, offset: 0, mem: Mem::B64, index: None },
            Ir::Ldc { dst: vec![4], cb: 1, offset: 8, mem: Mem::B32, index: None },
            Ir::IMad { dst: 5, a: Val::V(1), b: Val::Imm(64), c: Val::Imm(0) },
            Ir::IMnMx { dst: 6, a: Val::V(5), b: Val::V(4), max: false, signed: false },
            Ir::IMadWide { dst: [10, 11], a: 6, b: Val::Imm(1), c: [2, 3] },
            Ir::IMad { dst: 13, a: Val::V(6), b: Val::Imm(u32::MAX), c: Val::V(4) },
        ];
        for k in 0..40u32 {
            ir.push(Ir::SetP { dst: 200 + k, a: Val::V(13), b: Val::Imm(4 * k + 3), cmp: Cmp::I(ICmp::Gt, false) });
            ir.push(Ir::Ldg { dst: vec![100 + k], addr: [10, 11], offset: 4 * k as i32, pred: Some((200 + k, false)),
                              fixed: false });
        }
        ir.extend(body);
        ir.push(Ir::Label(90));
        ir.push(Ir::Mov { dst: 300, src: Val::Imm(0) });
        for k in 0..40u32 {
            ir.push(Ir::IMad { dst: 301 + k, a: Val::V(300 + k), b: Val::Imm(3), c: Val::V(100 + k) });
        }
        ir.push(Ir::Ast { addr: 0x80, vals: vec![Val::V(340)], vtx: None });
        ir
    }

    fn loads(ir: &[Ir]) -> usize {
        ir.iter().filter(|i| matches!(i, Ir::Ldg { .. })).count()
    }

    /// A record loaded whole and read a block later: the loads are made
    /// again where they are read, each with its check, from the address
    /// - which is held instead of the forty words.
    #[test]
    fn loads_read_a_block_later_are_made_there() {
        let ir = record(Ir::S2R { dst: 1, sr: 0x21 }, vec![]);
        let relieved = relieve(&ir, true).expect("forty words held across a label");
        assert!(peak(&relieved) < peak(&ir) - 30, "{} alive, {} before", peak(&relieved), peak(&ir));
        assert_eq!(loads(&relieved), 40);
        // Every load but the last now follows its own check, past the
        // label (the last was made where the most were alive, and is
        // alive there wherever it is read).
        let label = relieved.iter().position(|i| matches!(i, Ir::Label(90))).unwrap();
        assert_eq!(loads(&relieved[..label]), 1);
        for w in relieved.windows(2) {
            if let Ir::Ldg { pred: Some((p, _)), .. } = &w[1] {
                assert!(matches!(&w[0], Ir::SetP { dst, .. } if dst == p), "{:?}", w);
            }
        }
        same(&ir, &relieved);
    }

    /// The same shader with a store to global memory in it: what it
    /// loads may change under it, and nothing is made again - unless
    /// the loads are of a uniform buffer, which no store reaches.
    #[test]
    fn loads_stay_where_memory_may_change() {
        let mut ir = record(Ir::S2R { dst: 1, sr: 0x21 }, vec![]);
        assert!(relieve(&ir, false).is_none_or(|r| {
            let label = r.iter().position(|i| matches!(i, Ir::Label(90))).unwrap();
            r[label..].iter().all(|i| !matches!(i, Ir::Ldg { .. }))
        }));
        for i in ir.iter_mut() {
            if let Ir::Ldg { fixed, .. } = i {
                *fixed = true;
            }
        }
        let relieved = relieve(&ir, false).expect("forty words of a uniform buffer held across a label");
        let label = relieved.iter().position(|i| matches!(i, Ir::Label(90))).unwrap();
        assert_eq!(loads(&relieved[label..]), 39);
        same(&ir, &relieved);
    }

    /// The loads inside a loop that counts value 1 up, read in the same
    /// turn of the loop after a branch: made again there from the
    /// counter - a phi, whose block dominates them.
    #[test]
    fn loads_in_a_loop_are_made_again_from_its_counter() {
        // record()'s label 1 is the loop's top; value 1 is set before it
        // and at the loop's end.
        let mut ir = vec![Ir::Copy { moves: vec![(1, Val::Imm(0))] }];
        let mut body = record(Ir::Nop, vec![
            Ir::SetP { dst: 250, a: Val::V(100), b: Val::Imm(2), cmp: Cmp::I(ICmp::Gt, false) },
            Ir::Bra { to: 90, cond: Some((250, false)) },
            Ir::Label(80),
            Ir::Ast { addr: 0x90, vals: vec![Val::V(101)], vtx: None },
        ]);
        body.extend([
            Ir::IMad { dst: 350, a: Val::V(1), b: Val::Imm(1), c: Val::Imm(1) },
            Ir::SetP { dst: 351, a: Val::V(350), b: Val::Imm(3), cmp: Cmp::I(ICmp::Lt, false) },
            Ir::Copy { moves: vec![(1, Val::V(350))] },
            Ir::Bra { to: 1, cond: Some((351, false)) },
            Ir::Label(95),
            Ir::Ast { addr: 0xa0, vals: vec![Val::V(340)], vtx: None },
        ]);
        ir.extend(body);
        // The copy at the loop's end is in a block that can go two ways
        // as written; give it one of its own, as lowering does.
        let at = ir.iter().rposition(|i| matches!(i, Ir::Copy { .. })).unwrap();
        let copy = ir.remove(at);
        let bra = ir.iter().rposition(|i| matches!(i, Ir::Bra { to: 1, .. })).unwrap();
        ir[bra] = Ir::Bra { to: 95, cond: Some((351, true)) };
        ir.insert(bra + 1, copy);
        ir.insert(bra + 2, Ir::Bra { to: 1, cond: None });
        let relieved = relieve(&ir, true).expect("forty words held across the loop's branch");
        assert!(peak(&relieved) < peak(&ir) - 25, "{} alive, {} before", peak(&relieved), peak(&ir));
        same(&ir, &relieved);
    }

    /// A value whose one definition does not dominate what reads it - a
    /// variable stored at a loop's end and read at its top - is not
    /// something to make anything again from: here the address comes
    /// from value 1, stored once, after the loads, in a loop. Worked out
    /// again past the store it would be the next record's. So the loads
    /// are made again from the address itself, held, and the address is
    /// not.
    #[test]
    fn nothing_is_made_again_from_a_value_that_does_not_dominate() {
        let mut ir = record(Ir::Nop, vec![
            Ir::Copy { moves: vec![(1, Val::V(100))] },
        ]);
        ir.extend([
            Ir::SetP { dst: 351, a: Val::V(340), b: Val::Imm(7), cmp: Cmp::I(ICmp::Lt, false) },
            Ir::Bra { to: 1, cond: Some((351, false)) },
        ]);
        let relieved = relieve(&ir, true).expect("forty words held across a label");
        let from_1 = |ir: &[Ir]| ir.iter().filter(|i| uses(i).contains(&1)).count();
        assert_eq!((from_1(&ir), from_1(&relieved)), (1, 1), "something made again from value 1");
        let label = relieved.iter().position(|i| matches!(i, Ir::Label(90))).unwrap();
        assert_eq!(loads(&relieved[label..]), 39);
        same(&ir, &relieved);
        // And the harm it would do is one the threads see: the loads
        // and their address moved past the store by hand.
        // (The first word stays, for the store to read; the rest, with
        // the address worked out anew, go past the label.)
        let mut wrong = ir.clone();
        let store = wrong.iter().position(|i| matches!(i, Ir::Copy { .. })).unwrap();
        let moved: Vec<Ir> = wrong.drain(10..store).collect();
        let address: Vec<Ir> = wrong[4..8].to_vec();
        let label = wrong.iter().position(|i| matches!(i, Ir::Label(90))).unwrap();
        wrong.splice(label + 1..label + 1, address.into_iter().chain(moved));
        assert_eq!((wrong.len(), loads(&wrong[label..])), (ir.len() + 4, 39));
        let differ = (0..64).filter(|seed| {
            run(&ir, *seed, 2000, &mut vec![false; ir.len()]) != run(&wrong, *seed, 2000, &mut vec![false; wrong.len()])
        }).count();
        assert!(differ > 8, "{differ} of 64 threads told the two apart");
    }

    /// A value made outside a loop is not made again inside it, however
    /// many registers that would spare: it would be made every turn.
    #[test]
    fn nothing_is_made_again_in_a_loop_it_was_outside() {
        let mut ir = record(Ir::S2R { dst: 1, sr: 0x21 }, vec![]);
        // Everything from label 90 on is a loop of its own.
        ir.extend([
            Ir::SetP { dst: 351, a: Val::V(340), b: Val::Imm(7), cmp: Cmp::I(ICmp::Lt, false) },
            Ir::Bra { to: 90, cond: Some((351, false)) },
        ]);
        if let Some(relieved) = relieve(&ir, true) {
            let label = relieved.iter().position(|i| matches!(i, Ir::Label(90))).unwrap();
            assert!(relieved[label..].iter().all(|i| !matches!(i, Ir::Ldg { .. })), "a load made again inside the loop");
        }
    }

    /// The flow graph: a loop's blocks know their loop, what is before
    /// and after it does not, and dominance is by paths, not by order.
    #[test]
    fn blocks_loops_and_dominators() {
        let p = |v: V| Some((v, false));
        let ir = vec![
            Ir::Mov { dst: 1, src: Val::Imm(0) },                       // block 0
            Ir::SetP { dst: 2, a: Val::V(1), b: Val::Imm(0), cmp: Cmp::I(ICmp::Eq, false) },
            Ir::Label(10),                                              // block 1: the loop's top
            Ir::Bra { to: 30, cond: p(2) },
            Ir::Nop,                                                    // block 2: one arm
            Ir::Bra { to: 40, cond: None },
            Ir::Label(30),                                              // block 3: the other
            Ir::Nop,
            Ir::Label(40),                                              // block 4: they meet
            Ir::Bra { to: 10, cond: p(2) },
            Ir::Nop,                                                    // block 5: after
        ];
        let f = Flow::new(&ir);
        assert_eq!(f.block, vec![0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5]);
        assert!(f.dominates(1, 4) && f.dominates(1, 5) && f.dominates(0, 5));
        assert!(!f.dominates(2, 4) && !f.dominates(3, 4) && !f.dominates(4, 1));
        assert!(f.before(1, 7) && f.before(2, 10) && !f.before(4, 8) && !f.before(7, 7));
        assert_eq!(f.loops, vec![vec![], vec![1], vec![1], vec![1], vec![1], vec![]]);
        assert!(f.no_deeper(5, 2) && !f.no_deeper(2, 5) && f.no_deeper(3, 2));
    }
}

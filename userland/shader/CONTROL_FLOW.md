# Control flow in Muninn's shader compiler — design

Status: built 2026-12-22, changed by two design reviews and a pre-boot
review. What was built differs from the proposal below:

- an `if` gets BMOV.CLEAR/BSSY/BSYNC only when its merge has more than one
  predecessor and nothing leaves the construct except by its merge (NAK's
  block_is_merge rule) - a barrier on an `if` whose arm breaks out of a loop
  would deadlock; loops always get one, armed before a label of their own
  that entries jump to, the back edge going to the header after it;
- BSSY targets a NOP after the BSYNC, as NAK's does;
- conditional edges into blocks with phis are split, so each edge's copies
  run only on it; phi values are made before any block is lowered;
- liveness is real (backward dataflow over the blocks); a value lives from
  where it is first defined or first live-in to where it is last used or
  last live-out; values with several definitions (phis, variables stored
  under control flow) take their register where their life begins;
- predicates stay in the block that made them, with SM80's 13-cycle
  predicate latency; a boolean used in another block is carried as a
  register holding 1 or 0 (a SEL where it was made) and turned back into a
  predicate there by ISETP.NE (added 2026-12-24); every block's first
  instruction waits on all scoreboards; stalls over 15 become NOPs;
- `if (c) demote` is one predicated KILL (NAK's demote_if), and the header
  says KILLS_PIXELS.

Added 2026-12-23, for DXVK's presenter (dxvk_present_frag):

- **Calls with control flow** are inlined block by block: `function` lowers
  the callee's blocks with the same structured walk as the entry point's,
  in place of the call. Each inlining gives the callee's blocks labels of
  their own (a function can be inlined twice); every return copies the
  value into values of the call's own and branches to a label after the
  callee's code (falling into it from the last block lowered); the
  callee's barriers are numbered after those the constructs around the
  call hold, plus one. Recursion is refused. A return inside a construct
  makes it not "contained", so it gets no barrier: a thread that returns
  never reaches the merge to wait there. Instead, a call whose returns
  went through a branch on a predicate is wrapped in a barrier of its
  own (that "plus one": BMOV.CLEAR/BSSY before the callee's code, BSYNC
  where the returns meet), so the code after the call runs with the
  threads together again - the single merge at the end of the body that
  NIR's lowering of returns gives NAK. A return inside a loop is
  refused, so every thread reaches it. Before each inlining, every id
  the callee defines is forgotten, and an id lives in exactly one of
  the value, predicate and predicate-vector maps.
- **Switch** on a value the compiler knows (DXVK's colour spaces are
  specialization constants) is a branch to the case it picks; on a value
  known only at run time (added 2026-12-24) a compare and predicated
  branch per case literal, then the default - NIR's if-ladder in one
  piece - the merge getting a barrier by the if's rule, an edge into a
  target with phis taking its copies on a path of its own. `OpUnreachable` ends a block (DXVK's merge
  after a switch whose every case returns).
- **Booleans**: a vector comparison is one FSETP/ISETP a component;
  and/or/equality of two predicates is a PLOP3 (NAK's lop2), `all`/`any`
  a chain of them; `OpSelect` on a predicate is SEL (NAK's choice for any
  32-bit select). A boolean stored to a local is remembered as its
  predicates and only read back in the block that stored it. A boolean
  phi is a register holding 1 or 0 (a SEL on each edge), turned back into
  a predicate by one ISETP where its block starts - simpler than
  predicate copies, at a SEL and an ISETP.
- **Locals** can be written and read a part at a time (an access chain of
  constant indices); an output can be read back. With control flow, a
  load in the block that stored the local is the stored value itself, so
  a constant stored stays a constant there.
- **Clean-up after lowering**: code left with no branch (all decided) loses
  its labels and is renamed single-assignment; then a copy is removed
  when it and its readers share one basic block (readers after it) and
  its source, defined once, is not defined again in between - "defined
  once" alone is not enough, since in a loop that one definition runs
  every time round. Copies into values nothing reads go too. Lowering
  makes many - every load of a local, a call's arguments and its return
  are copies. Values read but never written anywhere (a part of a local
  no path writes) get a zero at the very start, not where the first
  write is: round a loop that would wipe earlier iterations' writes.

The proposal, kept for the record:

## What has to compile

DXVK's pixel shader for `tools/dxvkdump/lit.hlsl` (capture-2026-12-22/lit.fs.spv;
`python3 -I tools/dxvkdump/spvdis.py` reads it):

- a helper function `dp3_f32(a, b)` (straight-line, `OpReturnValue`), called twice;
- `if (c.a < 0.5) demote;` — `OpSelectionMerge` + `OpBranchConditional` around
  `OpDemoteToHelperInvocation`;
- `for (k = 0; k < fog_steps; k++) lit = lerp(...)` — `OpLoopMerge`, a header with
  four `OpPhi`s (three floats, one int), a break on `SLessThanEqual` of a
  constant-buffer int (uniform), `IAdd`, a back edge;
- `OpBitcast`, `OpIAdd`, `OpSLessThanEqual`, `OpFOrdLessThan`.

Today the compiler is one straight-line block: SPIR-V body → `Ir` list → linear
register allocation (a value's register freed after its last use) → schedule
(delays + six scoreboards) → encode.

## Proposed design

### 1. Calls: inline

Parse every `OpFunction`. At `OpFunctionCall`, bind `OpFunctionParameter` ids to
the argument values and lower the callee's body in place; `OpReturnValue` gives
the call's value. Callees with control flow inline the same way once (2) exists;
recursion is refused.

### 2. The IR gets blocks

`Ir` gains:

- `Label(b)` — start of block `b`;
- `Bra { to: b, cond: Option<(P, bool)> }` — branch, optionally on predicate `P`
  (negated or not);
- `SetP { dst: P, cmp, a, b, float: bool }` — FSETP / ISETP into a predicate;
- `Kill { cond: Option<(P, bool)> }` — demote;
- `IAdd { dst, a, b }` — IADD3 with RZ third source;
- `Sel { dst, cond, a, b }` — SEL (for `OpSelect`, later);
- `BSsy { bar, to: b }` / `BSync { bar }` — reconvergence.

SPIR-V booleans live in predicate registers P0..P6, allocated like GPRs.

### 3. Lowering structured control flow

Blocks are lowered in SPIR-V order (which dominates: every block after its
dominator, the merge after the construct).

- **Phis → copies.** Each `OpPhi` result becomes one virtual value with several
  definitions: every predecessor ends with copies (`Mov`) of its incoming values
  into the phis' values, as a parallel copy, before its branch. The value is
  then live across the whole construct (see 4).
- **Selection** (`OpSelectionMerge m` + `OpBranchConditional c t f`):
  `BSsy B, m` ; `Bra f if !c` ; *t* … `Bra m` ; *f* … ; `Label m` ; `BSync B`.
  Special case first: a selection whose taken side is only
  `OpDemoteToHelperInvocation` and falls to the merge becomes `Kill if c`
  (NAK's `demote_if`), no branch.
- **Loop** (`OpLoopMerge m cont` on header `h`): `BSsy B, m` before `h`;
  breaks are `Bra m` (conditional); the back edge is `Bra h`; `Label m` then
  `BSync B`. Uniform-condition loops still get the barrier (correct, a few
  cycles dearer; uniformity analysis later).
- Every divergent construct gets a BSSY/BSYNC pair — no uniformity analysis
  in the first cut. Barrier registers B0..B15 by nesting depth.
- `OpDemoteToHelperInvocation` outside the special case: `Kill`. Header bit
  KILLS_PIXELS set when any `Kill` is emitted.

### 4. Register allocation across blocks

Still one linear pass over the block-ordered IR, with live intervals instead of
"last use":

- a value's interval runs from its first definition to its last use in
  linear order;
- if a value is used inside a loop and defined before it, or is a phi value
  of a loop header, its interval is extended to the loop's last block (the
  back edge reads it again);
- predicates get their own pool (P0..P6) with the same rule.

Registers are freed at the end of a value's interval. Values defined in both
arms of a selection (phi copies) share one register because they are one value.

### 5. Scheduling across blocks

Conservative first: block boundaries drain everything.

- The instruction before a `Label` and every `Bra` wait for all outstanding
  scoreboards and carry enough stall that every fixed-latency result is
  ready (so the target can read anything at once);
- at a `Label` the scheduler starts empty (nothing pending, nothing busy).
- BSSY/BSYNC/BRA/KILL/EXIT are scheduled as NAK classes them
  (`sm80_instr_latencies.rs`).

### 6. Encoding and branch offsets

BRA, BSSY, BSYNC, FSETP, ISETP, IADD3, SEL, KILL from NAK's `sm70_encode.rs`
(MIT). Branch and BSSY targets are relative offsets, so encoding is two
passes: lay out (every instruction is 16 bytes), then fill offsets.

## Tests

- `tests/dxvk.rs`: lit.fs compiles; its shape checked (one KILL predicated by
  an FSETP, one loop with BSSY/BSYNC, a backward BRA).
- Oracle tests for each new encoding against NAK-encoded words where NAK's
  source pins them.
- On the card: a test program running lit.hlsl's DXVK shaders, with a
  readback proof (alpha-tested texels discarded, fog steps applied).

## Questions for review

1. Is BSSY/BSYNC around every selection and loop correct on SM86 — including a
   loop whose breaks are the only way out, and nesting — and is anything else
   needed (WARPSYNC, BREAK, a different barrier for loops)?
2. Is "drain at every block boundary" enough to make cross-block scheduling
   correct, given NAK's calc_instr_deps works across blocks?
3. Is phi → copies at predecessor ends, with interval extension over loops,
   a correct register allocation for structured SPIR-V (critical edges,
   loop-carried values, the order of parallel copies)?
4. Does KILL on SM86 need anything else (`uses_kill` → SPH KILLS_PIXELS; is
   anything required after a KILL — EXIT of the killed lanes, helper
   semantics for later implicit-LOD samples)?
5. Anything in the DXVK capture this misses.

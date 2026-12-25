//! The shared memory check: a diagnostic, on when a compile asks for it
//! (`Options::shared_check`), for a compute shader the card stops with
//! warp error 0xe, "address out of range", at a shared memory access
//! whose index comes from data the build machine never sees.
//!
//! Before every shared memory access (LDS, STS, ATOMS) the compiled code
//! works out the byte address the hardware will use - the register plus
//! the 24-bit offset the instruction carries - and compares it, with the
//! access's size, against the workgroup's shared memory as the QMD gives
//! it (`ComputeInfo::shared_bytes` rounded up to `SHARED_GRANULE`). A
//! thread whose access would run past the end writes a record of it to a
//! buffer of the driver's and waits at MEMBAR.SYS until the record has
//! landed - the channel may not outlive the next instruction - and then
//! makes the access exactly as before. Nothing is clamped and nothing
//! skipped: the hardware faults where it always did, and the record says
//! with what. A diagnostic that made the fault go away would only have
//! moved it.
//!
//! The record is written with plain stores and a later one overwrites an
//! earlier: no atomic decides which thread's record survives. Every
//! buffer here is system memory seen by the card, and a global atomic on
//! it has never run on this card - a check whose own instruction might
//! fault differently would be measuring itself. So the record is two
//! 16-byte stores, each one thread's, and the second carries a key made
//! from the first: two threads' halves mixed is seen as that, not read
//! as one thread's.
//!
//! Each shared memory access is a site, numbered in the order the code
//! holds them; `Compiled::shared_sites` gives each site's instruction,
//! so a record's site is an instruction in the disassembly. An access
//! whose address is a constant in range cannot fault and gets no check,
//! but keeps its number.

use super::*;
use crate::encode::{sr, Mem, Scope};

/// Where the push constants' constant buffer holds the check's words for
/// a dispatch: the record buffer's card address (two words), then a tag
/// the driver chooses (its dump number for the pipeline), then a spare
/// word. Past the 512 bytes a grid's slot 0 already holds (push
/// constants, group counts at `NUM_WORKGROUPS_AT`, dynamic offsets from
/// 272), so the driver's slot 0 for a grid is 16 bytes longer.
pub const SHARED_CHECK_AT: u16 = 512;
/// The bytes of those words.
pub const SHARED_CHECK_BYTES: u32 = 16;
/// The shared memory a workgroup is given is its size rounded up to
/// this, as the QMD's SHARED_MEMORY_SIZE counts it (nvpush's grid_qmd);
/// the check's limit is that rounded size.
pub const SHARED_GRANULE: u32 = 256;
/// The record's words, 32 bytes at the start of the driver's buffer:
///
/// - 0: `SHARED_RECORD_MAGIC` in the high half, the site in the low
/// - 1: the byte address the access was for
/// - 2: the invocation's flat index in the workgroup (x + X (y + Y z))
///   in the high half, the access's size in bytes in the low
/// - 3: the tag from the constant buffer (`SHARED_CHECK_AT + 8`)
/// - 4: the workgroup's id, y in the high half and x in the low (a
///   group count is at most 65535 here, maxComputeWorkGroupCount)
/// - 5: the workgroup's z
/// - 6: the shared bytes the access was checked against
/// - 7: words 1, 2 and 4 XORed: the key that says the two halves are
///   one thread's
///
/// Words 0-3 are one 16-byte store and 4-7 another.
pub const SHARED_RECORD_WORDS: usize = 8;
/// "SH": a record is there.
pub const SHARED_RECORD_MAGIC: u32 = 0x5348_0000;

/// The shared memory a check compares against: the size rounded up as
/// the QMD rounds it.
pub fn shared_limit(shared_bytes: u32) -> u32 {
    shared_bytes.next_multiple_of(SHARED_GRANULE)
}

/// A record read back, as `SHARED_RECORD_WORDS` describes it. `group`
/// and `limit` are None when the key says the second half is another
/// thread's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedRecord {
    pub site: u32,
    pub address: u32,
    pub size: u32,
    pub thread: u32,
    pub tag: u32,
    pub group: Option<[u32; 3]>,
    pub limit: Option<u32>,
}

/// The record in the buffer's first words, if one was written.
pub fn read_shared_record(w: &[u32; SHARED_RECORD_WORDS]) -> Option<SharedRecord> {
    if w[0] & 0xffff_0000 != SHARED_RECORD_MAGIC {
        return None;
    }
    let intact = w[1] ^ w[2] ^ w[4] == w[7];
    Some(SharedRecord {
        site: w[0] & 0xffff,
        address: w[1],
        size: w[2] & 0xffff,
        thread: w[2] >> 16,
        tag: w[3],
        group: intact.then_some([w[4] & 0xffff, w[4] >> 16, w[5]]),
        limit: intact.then_some(w[6]),
    })
}

/// The most sites a record can name (the site is the low half of word 0).
const MOST_SITES: u32 = 0x1_0000;

/// Every shared memory access in `ir` given its check: the record
/// buffer's address and the tag read from constant buffer `cb`, the
/// limit `limit` bytes, the workgroup `local`. Returns how many sites
/// there are. Run on the finished IR, after the passes that rename and
/// drop values, so each site is an access the code will hold.
pub(super) fn instrument(ir: &mut Vec<Ir>, cb: u8, limit: u32, local: [u32; 3]) -> u32 {
    // Values past every one the IR names: straight_line_ssa numbers its
    // own past the lowering's count, so that count is not enough.
    let mut next = ir.iter().flat_map(|i| defs(i).into_iter().chain(uses(i))).max().unwrap_or(0);
    let mut out = Vec::with_capacity(ir.len());
    let mut site = 0u32;
    for i in core::mem::take(ir) {
        let access = match &i {
            Ir::Lds { dst, addr, offset } => Some((*addr, *offset, 4 * dst.len() as u32)),
            Ir::Sts { addr, offset, vals } => Some((*addr, *offset, 4 * vals.len() as u32)),
            Ir::AtomS { addr, offset, .. } => Some((*addr, *offset, 4)),
            _ => None,
        };
        if let Some((addr, offset, size)) = access {
            if site < MOST_SITES {
                check(&mut out, &mut next, site, addr, offset, size, cb, limit, local);
            }
            site += 1;
        }
        out.push(i);
    }
    *ir = out;
    site
}

/// One access's check, before it: `out` gains the comparison and the
/// record, written only where the access would run past `limit`.
#[allow(clippy::too_many_arguments)]
fn check(out: &mut Vec<Ir>, next: &mut V, site: u32, addr: Option<V>, offset: i32, size: u32, cb: u8, limit: u32,
         local: [u32; 3]) {
    // The offset as the instruction holds it: 24 bits, sign-extended
    // (encode.rs writes `offset & 0xff_ffff`), so the address checked is
    // the address the hardware forms.
    let off = (offset << 8) >> 8;
    let start = match addr {
        Some(a) if off == 0 => a,
        Some(a) => {
            let d = fresh(next);
            out.push(Ir::IMad { dst: d, a: Val::V(a), b: Val::Imm(1), c: Val::Imm(off as u32) });
            d
        }
        None => {
            // A constant address: in range it cannot fault, and is left.
            if off >= 0 && off as u64 + size as u64 <= limit as u64 {
                return;
            }
            let d = fresh(next);
            out.push(Ir::Mov { dst: d, src: Val::Imm(off as u32) });
            d
        }
    };
    // start + size > limit, unsigned, without the sum wrapping: start >
    // limit - size; an access bigger than the whole of shared memory is
    // past it wherever it is (start >= 0 holds for every start).
    let p = fresh(next);
    out.push(match limit.checked_sub(size) {
        Some(last) => Ir::SetP { dst: p, a: Val::V(start), b: Val::Imm(last), cmp: Cmp::I(ICmp::Gt, false) },
        None => Ir::SetP { dst: p, a: Val::V(start), b: Val::Imm(0), cmp: Cmp::I(ICmp::Ge, false) },
    });
    let guard = Some((p, false));
    let (lo, hi, tag) = (fresh(next), fresh(next), fresh(next));
    out.push(Ir::Ldc { dst: vec![lo, hi], cb, offset: SHARED_CHECK_AT, mem: Mem::B64, index: None });
    out.push(Ir::Ldc { dst: vec![tag], cb, offset: SHARED_CHECK_AT + 8, mem: Mem::B32, index: None });
    // The flat invocation index, as LocalInvocationIndex is worked out
    // (compile/memory.rs): x + X (y + Y z), leaving out what a size of
    // one makes zero.
    let mut thread = s2r(out, next, sr::TID_X);
    if local[1] > 1 || local[2] > 1 {
        let mut yz = s2r(out, next, sr::TID_Y);
        if local[2] > 1 {
            let z = s2r(out, next, sr::TID_Z);
            let d = fresh(next);
            out.push(Ir::IMad { dst: d, a: Val::V(z), b: Val::Imm(local[1]), c: Val::V(yz) });
            yz = d;
        }
        let d = fresh(next);
        out.push(Ir::IMad { dst: d, a: Val::V(yz), b: Val::Imm(local[0]), c: Val::V(thread) });
        thread = d;
    }
    let gx = s2r(out, next, sr::CTAID_X);
    let gy = s2r(out, next, sr::CTAID_Y);
    let gz = s2r(out, next, sr::CTAID_Z);
    let packed = fresh(next);
    out.push(Ir::IMad { dst: packed, a: Val::V(thread), b: Val::Imm(1 << 16), c: Val::Imm(size) });
    let groups = fresh(next);
    out.push(Ir::IMad { dst: groups, a: Val::V(gy), b: Val::Imm(1 << 16), c: Val::V(gx) });
    let key = fresh(next);
    out.push(Ir::Lop3 { dst: key, a: start, b: Val::V(packed), c: Val::V(groups), lut: 0x96 });
    out.push(Ir::Stg {
        addr: [lo, hi], offset: 0,
        vals: vec![Val::Imm(SHARED_RECORD_MAGIC | site), Val::V(start), Val::V(packed), Val::V(tag)],
        pred: guard,
    });
    out.push(Ir::Stg {
        addr: [lo, hi], offset: 16,
        vals: vec![Val::V(groups), Val::V(gz), Val::Imm(limit), Val::V(key)],
        pred: guard,
    });
    out.push(Ir::MemBar { scope: Scope::Sys, pred: guard });
}

/// A value no other has.
fn fresh(next: &mut V) -> V {
    *next += 1;
    *next
}

/// A system register into a fresh value.
fn s2r(out: &mut Vec<Ir>, next: &mut V, r: u8) -> V {
    let d = fresh(next);
    out.push(Ir::S2R { dst: d, sr: r });
    d
}

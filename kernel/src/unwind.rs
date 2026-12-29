//! Walking an x86-64 Windows stack.
//!
//! There is no frame pointer convention on this architecture. A compiler
//! may use `rbp` as one, or use it as an ordinary register, or keep the
//! frame in `rsp` alone and move it around inside the function - all
//! three are correct and all three are common in one binary. So a stack
//! cannot be walked by following saved frame pointers, and the usual
//! trick of reading `[rbp]` in a loop produces a chain of plausible
//! nonsense.
//!
//! What it is walked by instead is a table the compiler emits: for every
//! function, where it begins, where it ends, and the list of things its
//! prologue did to the stack. Undo those in reverse and the stack is as
//! the caller left it, with the return address on top.
//!
//! This is not a debugging convenience. It is the same table a throw
//! unwinds through, so an exception cannot be delivered without it -
//! which is why this exists before anything that throws.
//!
//! What is here: every unwind operation the format defines, chained
//! entries, and the leaf case. What is not: the language-specific
//! handler - this finds frames, it does not run anything in them. That
//! is the next layer and it is where exceptions live.

/// One entry of the function table: a half-open range of the image and
/// where to find out what its prologue did.
#[derive(Clone, Copy, Debug)]
pub struct Function {
    pub begin: u32,
    pub end: u32,
    pub info: u32,
}

/// The processor state a walk carries. Only what unwinding can change.
#[derive(Clone, Copy)]
pub struct Frame {
    pub rip: u64,
    pub rsp: u64,
    /// The sixteen general registers, in the processor's own numbering -
    /// rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi, then r8 to r15. The
    /// unwind codes name registers by that number, so keeping them in
    /// an array indexed the same way means no table to get wrong.
    pub reg: [u64; 16],
}

/// Reads eight bytes from the running process, or nothing if they are
/// not there to read.
///
/// Every read a walk makes is of memory a program controls, at an
/// address that came out of that same memory. A stack that has been
/// scribbled on gives addresses that are not mapped, and reading one
/// would fault the kernel inside the handler that was reporting the
/// program's fault - which turns a legible report into a triple fault.
fn read_user(at: u64) -> Option<u64> {
    if !crate::user::readable(at, 8) {
        return None;
    }
    Some(unsafe { (at as *const u64).read_unaligned() })
}

fn read_u8(image: &[u8], at: usize) -> Option<u8> {
    image.get(at).copied()
}

fn read_u16(image: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([read_u8(image, at)?, read_u8(image, at + 1)?]))
}

fn read_u32(image: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes([
        read_u8(image, at)?,
        read_u8(image, at + 1)?,
        read_u8(image, at + 2)?,
        read_u8(image, at + 3)?,
    ]))
}

/// Finds the function covering an address, by binary search.
///
/// The table is sorted by address, which the format requires and which
/// is what makes this cheap enough to do per frame. A linear scan would
/// also work and would be a hundred thousand comparisons for a large
/// program, per frame, inside a fault handler.
pub fn function_for(image: &[u8], table: core::ops::Range<usize>, rva: u32) -> Option<Function> {
    let count = (table.end - table.start) / 12;
    let mut low = 0usize;
    let mut high = count;
    while low < high {
        let middle = (low + high) / 2;
        let at = table.start + middle * 12;
        let begin = read_u32(image, at)?;
        let end = read_u32(image, at + 4)?;
        if rva < begin {
            high = middle;
        } else if rva >= end {
            low = middle + 1;
        } else {
            return Some(Function {
                begin,
                end,
                info: read_u32(image, at + 8)?,
            });
        }
    }
    None
}

const UWOP_PUSH_NONVOL: u8 = 0;
const UWOP_ALLOC_LARGE: u8 = 1;
const UWOP_ALLOC_SMALL: u8 = 2;
const UWOP_SET_FPREG: u8 = 3;
const UWOP_SAVE_NONVOL: u8 = 4;
const UWOP_SAVE_NONVOL_FAR: u8 = 5;
const UWOP_EPILOG: u8 = 6;
const UWOP_SPARE: u8 = 7;
const UWOP_SAVE_XMM128: u8 = 8;
const UWOP_SAVE_XMM128_FAR: u8 = 9;
const UWOP_PUSH_MACHFRAME: u8 = 10;

const UNW_FLAG_CHAININFO: u8 = 0x4;

/// Takes one frame off the stack.
///
/// Returns the caller's frame, or nothing when there is no more stack to
/// walk - which is the honest answer for a thread's outermost function
/// as well as for a stack that has been destroyed.
///
/// `image` is the program's bytes as they are on disk and `base` is
/// where it was mapped, because the table holds addresses relative to
/// the image and the stack holds absolute ones.
pub fn step(
    image: &[u8],
    table: core::ops::Range<usize>,
    base: u64,
    frame: &Frame,
) -> Option<Frame> {
    step_detail(image, table, base, frame).map(|s| s.next)
}

/// Everything one step learns, for the callers that need more than the
/// caller's registers: `RtlVirtualUnwind` and the exception dispatcher.
#[derive(Clone, Copy)]
pub struct Step {
    pub next: Frame,
    /// The frame's establisher frame, which is what a language handler
    /// is told its frame is and what a funclet is handed in `rdx`. The
    /// stack pointer of the function's body for one that keeps its
    /// frame in `rsp`; for one with a frame register, that register less
    /// the offset its unwind information names - which differs from
    /// `rsp` as soon as the function has called `alloca`.
    pub establisher: u64,
    /// Where each general register was read back from, in the
    /// processor's numbering, or zero if this frame did not save it.
    /// `RtlVirtualUnwind` hands these back as its context pointers.
    pub saved: [u64; 16],
    /// Where each XMM register was read back from, or zero. XMM6 to
    /// XMM15 belong to the caller, and a function that uses one saves it
    /// in its prologue with `UWOP_SAVE_XMM128`.
    pub xmm: [u64; 16],
    /// The address was in the function's body: past its prologue and not
    /// in an epilogue. Only then has the function a handler that applies
    /// (the x64 unwind procedure: in a prologue control "has not entered
    /// the function", in an epilogue it "is leaving" it).
    pub in_body: bool,
}

/// How many slots an unwind code takes, needed whether or not it is
/// applied. Version 2 information starts its list with `UWOP_EPILOG`
/// entries of one slot each; version 1 never uses that number, and the
/// earliest documents gave it and 7 to two- and three-slot XMM saves.
fn slots_of(op: u8, op_info: usize, version: u8) -> usize {
    match op {
        UWOP_ALLOC_LARGE => {
            if op_info == 0 {
                2
            } else {
                3
            }
        }
        UWOP_SAVE_NONVOL | UWOP_SAVE_XMM128 => 2,
        UWOP_SAVE_NONVOL_FAR | UWOP_SAVE_XMM128_FAR => 3,
        UWOP_EPILOG => {
            if version == 2 {
                1
            } else {
                2
            }
        }
        UWOP_SPARE => 3,
        _ => 1,
    }
}

/// Whether the prologue's `UWOP_SET_FPREG` has run by `into` bytes into
/// the function - which decides whether the frame register means
/// anything yet.
fn frame_register_set(image: &[u8], info_at: usize, count: usize, version: u8, into: u32) -> Option<bool> {
    let mut i = 0usize;
    while i < count {
        let at = info_at + 4 + i * 2;
        let code_offset = read_u8(image, at)? as u32;
        let packed = read_u8(image, at + 1)?;
        let (op, op_info) = (packed & 0xF, (packed >> 4) as usize);
        if op == UWOP_SET_FPREG && code_offset <= into {
            return Some(true);
        }
        i += slots_of(op, op_info, version);
    }
    Some(false)
}

pub fn step_detail(
    image: &[u8],
    table: core::ops::Range<usize>,
    base: u64,
    frame: &Frame,
) -> Option<Step> {
    let rva = u32::try_from(frame.rip.checked_sub(base)?).ok()?;
    let first = function_for(image, table.clone(), rva)?;

    // The first entry - the one covering the address - decides where in
    // the function the address is, and so what the frame register means.
    let info_at = first.info as usize;
    let version_flags = read_u8(image, info_at)?;
    let version = version_flags & 0x7;
    if version != 1 && version != 2 {
        // A version this does not understand. Stopping is better than
        // applying codes whose meaning may have changed.
        return None;
    }
    let prolog = read_u8(image, info_at + 1)? as u32;
    let count = read_u8(image, info_at + 2)? as usize;
    let frame_info = read_u8(image, info_at + 3)?;
    let frame_register = (frame_info & 0xF) as usize;
    let frame_offset = (frame_info >> 4) as u64 * 16;
    let into = rva - first.begin;
    let in_prologue = into < prolog;

    let establisher = if frame_register == 0 {
        frame.rsp
    } else if !in_prologue || frame_register_set(image, info_at, count, version, into)? {
        frame.reg[frame_register].checked_sub(frame_offset)?
    } else {
        frame.rsp
    };

    if !in_prologue {
        if let Some(step) = epilogue(image, base, first, frame, frame_register, establisher) {
            return Some(step);
        }
    }

    let mut next = *frame;
    let mut saved = [0u64; 16];
    let mut xmm = [0u64; 16];
    // What a save's offset is from. Before anything has moved the stack
    // pointer back up, that is the frame's base - the establisher frame,
    // which for a function with a frame register is not `rsp` once it
    // has called `alloca`. After, it is wherever the codes have put the
    // stack pointer, which is the base of the part of the prologue they
    // have reached.
    let mut save_base = establisher;

    // A chained entry says "this part of the function unwinds like that
    // other part, after you have done these codes". Following the chain
    // is not optional: a function whose body was moved away from its
    // prologue - which the optimiser does - has its real prologue in the
    // entry at the end of the chain.
    let mut function = first;
    let mut hops = 0;
    loop {
        let info_at = function.info as usize;
        let version_flags = read_u8(image, info_at)?;
        let version = version_flags & 0x7;
        if version != 1 && version != 2 {
            return None;
        }
        let count = read_u8(image, info_at + 2)? as usize;
        let frame_info = read_u8(image, info_at + 3)?;
        let frame_register = (frame_info & 0xF) as usize;
        let frame_offset = (frame_info >> 4) as u64 * 16;

        let mut i = 0usize;
        while i < count {
            let at = info_at + 4 + i * 2;
            let code_offset = read_u8(image, at)? as u32;
            let packed = read_u8(image, at + 1)?;
            let op = packed & 0xF;
            let op_info = (packed >> 4) as usize;
            let slots = slots_of(op, op_info, version);

            // Skipped if the processor had not reached that part of the
            // prologue yet. Only the first entry's prologue can be part
            // way through: an address covered by a chained entry is past
            // the prologue of every entry the chain leads to, wherever
            // in the image that entry happens to lie - and treating it
            // as in that prologue, because it lay before it, undid none
            // of the pushes.
            if hops == 0 && in_prologue && into < code_offset {
                i += slots;
                continue;
            }

            match op {
                UWOP_PUSH_NONVOL => {
                    saved[op_info] = next.rsp;
                    next.reg[op_info] = read_user(next.rsp)?;
                    next.rsp = next.rsp.checked_add(8)?;
                    save_base = next.rsp;
                }
                UWOP_ALLOC_LARGE => {
                    let size = if op_info == 0 {
                        read_u16(image, at + 2)? as u64 * 8
                    } else {
                        read_u32(image, at + 2)? as u64
                    };
                    next.rsp = next.rsp.checked_add(size)?;
                    save_base = next.rsp;
                }
                UWOP_ALLOC_SMALL => {
                    next.rsp = next.rsp.checked_add((op_info as u64 + 1) * 8)?;
                    save_base = next.rsp;
                }
                UWOP_SET_FPREG => {
                    // The frame register holds where the stack pointer
                    // was, less a fixed offset. Undoing it is how a
                    // function that moves `rsp` around inside itself is
                    // walked at all.
                    next.rsp = next.reg[frame_register].checked_sub(frame_offset)?;
                    save_base = next.rsp;
                }
                UWOP_SAVE_NONVOL => {
                    let at = save_base.checked_add(read_u16(image, at + 2)? as u64 * 8)?;
                    saved[op_info] = at;
                    next.reg[op_info] = read_user(at)?;
                }
                UWOP_SAVE_NONVOL_FAR => {
                    let at = save_base.checked_add(read_u32(image, at + 2)? as u64)?;
                    saved[op_info] = at;
                    next.reg[op_info] = read_user(at)?;
                }
                UWOP_SAVE_XMM128 => {
                    let at = save_base.checked_add(read_u16(image, at + 2)? as u64 * 16)?;
                    read_user(at)?;
                    xmm[op_info] = at;
                }
                UWOP_SAVE_XMM128_FAR => {
                    let at = save_base.checked_add(read_u32(image, at + 2)? as u64)?;
                    read_user(at)?;
                    xmm[op_info] = at;
                }
                // Where the epilogues are, which the code stream says as
                // well; and the two retired numbers.
                UWOP_EPILOG | UWOP_SPARE => {}
                UWOP_PUSH_MACHFRAME => {
                    // An interrupt or exception frame the processor
                    // pushed: error code (sometimes), rip, cs, rflags,
                    // rsp, ss. The return address and the stack pointer
                    // come straight out of it, and this is the only
                    // operation that ends a walk rather than continuing
                    // it.
                    let at = next.rsp + if op_info != 0 { 8 } else { 0 };
                    next.rip = read_user(at)?;
                    next.rsp = read_user(at + 24)?;
                    return Some(Step { next, establisher, saved, xmm, in_body: !in_prologue });
                }
                _ => return None,
            }
            i += slots;
        }

        if version_flags >> 3 & UNW_FLAG_CHAININFO == 0 {
            break;
        }
        // The chained entry sits after the codes, rounded up to an even
        // number of slots.
        let after = info_at + 4 + (count + 1) / 2 * 4;
        function = Function {
            begin: read_u32(image, after)?,
            end: read_u32(image, after + 4)?,
            info: read_u32(image, after + 8)?,
        };
        hops += 1;
        if hops > 8 {
            // A chain that long is a loop in the table rather than a
            // real one.
            return None;
        }
    }

    // What is left on top of the stack is the return address.
    next.rip = read_user(next.rsp)?;
    next.rsp = next.rsp.checked_add(8)?;
    // A walk that is not going anywhere is one whose stack pointer did
    // not move outward - not one that came back to the same address.
    // A recursive function's caller *is* the same address, one frame
    // further out, and treating that as a loop ended every walk through
    // recursion: a C++ throw four calls deep in a recursive function was
    // reported as caught by nobody.
    if next.rip == 0 || next.rsp <= frame.rsp {
        return None;
    }
    Some(Step { next, establisher, saved, xmm, in_body: !in_prologue })
}

/// An address in an epilogue, unwound by finishing the epilogue.
///
/// The x64 unwind procedure: if the code from the address on matches the
/// trailing part of a legitimate epilogue, control is leaving the
/// function, no handler applies, and the rest of the epilogue is
/// simulated instead of the unwind codes - which describe the prologue,
/// and part of what they undo has already been undone. The forms are the
/// documented ones: optionally `add rsp, constant` or `lea rsp,
/// constant[frame register]`, then pops, then a `ret` or a `jmp` (one
/// leaving the function, or through memory addressed with ModRM mod 00;
/// also through a register, which tail calls compile to).
///
/// Nothing if the code is not an epilogue, or the stack cannot be read.
fn epilogue(
    image: &[u8],
    base: u64,
    first: Function,
    frame: &Frame,
    frame_register: usize,
    establisher: u64,
) -> Option<Step> {
    let start = u32::try_from(frame.rip - base).ok()? as usize;
    let byte = |at: usize| read_u8(image, at);
    let mut at = start;
    let mut rsp = frame.rsp;

    // The stack adjustment, if the address is before it.
    match (byte(at)?, byte(at + 1)?, byte(at + 2)?) {
        (0x48, 0x83, 0xC4) => {
            rsp = rsp.wrapping_add(byte(at + 3)? as i8 as i64 as u64);
            at += 4;
        }
        (0x48, 0x81, 0xC4) => {
            rsp = rsp.wrapping_add(read_u32(image, at + 3)? as i32 as i64 as u64);
            at += 7;
        }
        (rex @ (0x48 | 0x49), 0x8D, modrm) if modrm & 0x38 == 0x20 && modrm & 7 != 4 => {
            let register = (modrm & 7) as usize + if rex == 0x49 { 8 } else { 0 };
            if frame_register == 0 || register != frame_register {
                return None;
            }
            let (displacement, length) = match modrm >> 6 {
                1 => (byte(at + 3)? as i8 as i64, 4),
                2 => (read_u32(image, at + 3)? as i32 as i64, 7),
                _ => return None,
            };
            rsp = frame.reg[register].wrapping_add(displacement as u64);
            at += length;
        }
        _ => {}
    }

    // The pops, which are where the callee-saved registers come back.
    let mut pops = [0usize; 16];
    let mut count = 0;
    loop {
        let (register, length) = match (byte(at)?, byte(at + 1)?) {
            (b @ 0x58..=0x5F, _) => ((b - 0x58) as usize, 1),
            (0x41, b @ 0x58..=0x5F) => ((b - 0x58) as usize + 8, 2),
            _ => break,
        };
        if register == 4 || count == pops.len() {
            return None;
        }
        pops[count] = register;
        count += 1;
        at += length;
    }

    // And the way out.
    let leaves = |target: i64| -> bool {
        // A jump is an epilogue's only if it leaves the function - every
        // part of it, so a split function's jump from one part to
        // another is not taken for a tail call.
        let Ok(target) = u32::try_from(target) else { return true };
        let mut part = Some(first);
        for _ in 0..8 {
            let Some(f) = part else { break };
            if (f.begin..f.end).contains(&target) {
                return false;
            }
            part = chained(image, f);
        }
        true
    };
    let ends = match byte(at)? {
        0xC3 => true,
        0xF3 => byte(at + 1)? == 0xC3,
        0xE9 => leaves(at as i64 + 5 + read_u32(image, at + 1)? as i32 as i64),
        0xEB => leaves(at as i64 + 2 + byte(at + 1)? as i8 as i64),
        b => {
            // `jmp` through memory or a register, with or without a REX
            // prefix.
            let (opcode, modrm) = if (0x40..=0x4F).contains(&b) {
                (byte(at + 1)?, byte(at + 2)?)
            } else {
                (b, byte(at + 1)?)
            };
            opcode == 0xFF && modrm & 0x38 == 0x20 && matches!(modrm >> 6, 0 | 3)
        }
    };
    if !ends {
        return None;
    }

    let mut next = *frame;
    let mut saved = [0u64; 16];
    for &register in &pops[..count] {
        saved[register] = rsp;
        next.reg[register] = read_user(rsp)?;
        rsp = rsp.checked_add(8)?;
    }
    next.rip = read_user(rsp)?;
    next.rsp = rsp.checked_add(8)?;
    if next.rip == 0 || next.rsp <= frame.rsp {
        return None;
    }
    Some(Step { next, establisher, saved, xmm: [0; 16], in_body: false })
}

/// The entry a chained entry leads to, if it is one.
fn chained(image: &[u8], function: Function) -> Option<Function> {
    let info_at = function.info as usize;
    let version_flags = read_u8(image, info_at)?;
    if version_flags >> 3 & UNW_FLAG_CHAININFO == 0 {
        return None;
    }
    let count = read_u8(image, info_at + 2)? as usize;
    let after = info_at + 4 + (count + 1) / 2 * 4;
    Some(Function {
        begin: read_u32(image, after)?,
        end: read_u32(image, after + 4)?,
        info: read_u32(image, after + 8)?,
    })
}

/// Walks as far as it can and hands each return address to a visitor.
///
/// Stops at the first frame it cannot explain rather than guessing, and
/// says how many it managed - a walk that ends early is still worth
/// printing, and one that claims a frame it invented is not.
pub fn walk(
    image: &[u8],
    functions_rva: u32,
    functions_size: u32,
    base: u64,
    start: Frame,
    limit: usize,
    mut visit: impl FnMut(usize, &Frame),
) -> usize {
    if functions_size < 12 {
        return 0;
    }
    let table = functions_rva as usize..(functions_rva + functions_size) as usize;
    let mut frame = start;
    let mut depth = 0usize;
    visit(depth, &frame);
    while depth < limit {
        match step(image, table.clone(), base, &frame) {
            Some(next) => {
                frame = next;
                depth += 1;
                visit(depth, &frame);
            }
            None => break,
        }
    }
    depth
}

/// How a frame of a walk across images was found, which is how much to
/// believe it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Found {
    /// Where the walk started: the registers themselves.
    Start,
    /// Undone from its function's own unwind codes. Exact.
    Unwound,
    /// The innermost function had no entry in a table that covers its
    /// image, which the format says means a leaf: nothing pushed, the
    /// return address on top of the stack. Exact, by the format's rule.
    Leaf,
    /// The program was somewhere no image is: it called through a pointer
    /// that was null or wrong. The call pushed its return address and
    /// nothing has moved since, so that is on top of the stack.
    Called,
    /// Found by reading up the stack from a frame that had no table at
    /// all - the kernel32 shim's, which is compiled without one - for a
    /// word that returns into an image that has one, just after a call
    /// that can be read as going into the stretch being crossed: through
    /// an import slot that holds an address there, or to a thunk that
    /// jumps through one. That is what a program's call into the shim
    /// looks like, so this is very likely the caller; a stale return
    /// address from an earlier call into the shim would look the same.
    /// The registers the skipped frames saved are not restored.
    Crossed,
    /// The same, but no call before any word up the stack could be read
    /// as going into the shim - a call through a register, say - so this
    /// is merely the first word that returns just after a call. Not
    /// proven.
    Scanned,
}

/// An image a walk can read: its bytes, where its function table is in
/// them, and where it is mapped.
pub type Image<'a> = (&'a [u8], core::ops::Range<usize>, u64);

/// How far up the stack a scan reads for a return address before it
/// gives up. The shim's frames are small, and the way down from a
/// program to the system call at the bottom of a wait is a few of them.
const SCAN_WORDS: u64 = 512;

/// Walks a stack that crosses images, each frame read against the table
/// of whichever image its address is in.
///
/// `image_of` answers which image an address is in, if it has a table.
/// A frame in no image with a table - the shim's - is stepped over by
/// scanning, once per stretch, and the frames that follow say so. A walk
/// that stops is still a walk; this stops rather than invent a frame it
/// cannot justify either way.
///
/// `crossing` says whether an address is in the table-less stretch - the
/// shim - which is how a call found up the stack is confirmed as a call
/// into it.
pub fn walk_images<'a>(
    image_of: impl Fn(u64) -> Option<Image<'a>>,
    crossing: impl Fn(u64) -> bool,
    start: Frame,
    limit: usize,
    mut visit: impl FnMut(usize, &Frame, Found),
) -> usize {
    let mut frame = start;
    let mut depth = 0usize;
    visit(depth, &frame, Found::Start);
    while depth < limit {
        let next = match image_of(frame.rip) {
            Some((image, table, base)) => {
                let rva = frame.rip.wrapping_sub(base) as u32;
                if function_for(image, table.clone(), rva).is_some() {
                    step(image, table, base, &frame).map(|f| (f, Found::Unwound))
                } else if depth == 0 {
                    // A leaf: only the innermost frame can be one. Any
                    // frame above it is a return address, which is in a
                    // function that made a call and so has a prologue.
                    let mut next = frame;
                    next.rip = read_user(frame.rsp).unwrap_or(0);
                    next.rsp = frame.rsp + 8;
                    (next.rip != 0).then_some((next, Found::Leaf))
                } else {
                    None
                }
            }
            None if depth == 0 && !crossing(frame.rip) => {
                called(&image_of, &frame).or_else(|| scan(&image_of, &crossing, &frame))
            }
            None => scan(&image_of, &crossing, &frame),
        };
        match next {
            Some((next, how)) => {
                frame = next;
                depth += 1;
                visit(depth, &frame, how);
            }
            None => break,
        }
    }
    depth
}

/// Whoever called an address that is in no image, if the word on top of
/// the stack is a return address into one.
fn called<'a>(image_of: &impl Fn(u64) -> Option<Image<'a>>, frame: &Frame) -> Option<(Frame, Found)> {
    let word = read_user(frame.rsp)?;
    let (image, table, base) = image_of(word)?;
    let rva = word.wrapping_sub(base) as u32;
    if function_for(image, table, rva).is_none() || !follows_a_call(image, rva as usize) {
        return None;
    }
    let mut next = *frame;
    next.rip = word;
    next.rsp = frame.rsp + 8;
    Some((next, Found::Called))
}

/// The first word up the stack from `frame` that returns into an image
/// with a table just after a call into the stretch being crossed
/// (`Found::Crossed`); failing that, the first that returns just after
/// any call (`Found::Scanned`).
///
/// The confirmed kind is preferred because the unconfirmed kind is often
/// wrong in a particular way: the stack below a program's call into the
/// shim was used before by the program's own deeper calls, and their
/// return addresses are still there, nearer than the real one.
fn scan<'a>(
    image_of: &impl Fn(u64) -> Option<Image<'a>>,
    crossing: &impl Fn(u64) -> bool,
    frame: &Frame,
) -> Option<(Frame, Found)> {
    let mut first: Option<Frame> = None;
    for i in 0..SCAN_WORDS {
        let Some(at) = frame.rsp.checked_add(i * 8) else { break };
        let Some(word) = read_user(at) else { break };
        let Some((image, table, base)) = image_of(word) else { continue };
        let rva = word.wrapping_sub(base) as u32;
        if function_for(image, table, rva).is_none() {
            continue;
        }
        if !follows_a_call(image, rva as usize) {
            continue;
        }
        let mut next = *frame;
        next.rip = word;
        next.rsp = at + 8;
        if calls_into(image, base, rva as usize, crossing) {
            return Some((next, Found::Crossed));
        }
        first.get_or_insert(next);
    }
    first.map(|f| (f, Found::Scanned))
}

/// Whether the call that returns to `rva` can be read as going into the
/// stretch `crossing` describes: `call [rip+disp32]` through a slot that
/// holds an address there, which is how a program calls an import, or a
/// direct call to a `jmp [rip+disp32]` thunk through such a slot, or a
/// direct call straight there. The slots are the image's own words, so
/// this reads nothing but the image.
fn calls_into(image: &[u8], base: u64, rva: usize, crossing: &impl Fn(u64) -> bool) -> bool {
    let word = |i: usize| -> Option<u64> {
        image.get(i..i.checked_add(8)?).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
    };
    let disp = |i: usize| -> Option<i64> {
        image.get(i..i.checked_add(4)?).map(|b| i32::from_le_bytes(b.try_into().unwrap()) as i64)
    };
    // The slot a rip-relative operand ending at `end` names, and what it holds.
    let through = |disp_at: usize, end: usize| -> Option<u64> {
        let slot = usize::try_from(end as i64 + disp(disp_at)?).ok()?;
        word(slot)
    };
    // call [rip+disp32]: FF 15, then the displacement.
    if rva >= 6 && image.get(rva - 6) == Some(&0xFF) && image.get(rva - 5) == Some(&0x15) {
        if let Some(target) = through(rva - 4, rva) {
            if crossing(target) {
                return true;
            }
        }
    }
    // call rel32: E8, then the displacement - straight there, or to a
    // thunk that jumps on through a slot (with or without a REX prefix).
    if rva >= 5 && image.get(rva - 5) == Some(&0xE8) {
        let Some(rel) = disp(rva - 4) else { return false };
        let Ok(to) = usize::try_from(rva as i64 + rel) else { return false };
        if crossing(base.wrapping_add(to as u64)) {
            return true;
        }
        let op = if image.get(to) == Some(&0x48) { to + 1 } else { to };
        if image.get(op) == Some(&0xFF) && image.get(op + 1) == Some(&0x25) {
            if let Some(target) = through(op + 2, op + 6) {
                return crossing(target);
            }
        }
    }
    false
}

/// Whether the bytes just before `rva` decode as a call that would
/// return there.
///
/// Two shapes cover what compilers emit: `E8` and a 32-bit
/// displacement, and `FF /2` - an indirect call, through a register or
/// through memory. The second is decoded far enough to know its length,
/// which is what makes the check worth anything: a word that merely
/// points into code a few bytes after an `FF` is not a return address.
fn follows_a_call(image: &[u8], rva: usize) -> bool {
    let byte = |back: usize| rva.checked_sub(back).and_then(|i| image.get(i).copied());
    if byte(5) == Some(0xE8) {
        return true;
    }
    for back in 2..=8usize {
        let Some(opcode_at) = rva.checked_sub(back) else { continue };
        if image.get(opcode_at) != Some(&0xFF) {
            continue;
        }
        let Some(&modrm) = image.get(opcode_at + 1) else { continue };
        if (modrm >> 3) & 7 != 2 {
            continue;
        }
        let (mode, rm) = (modrm >> 6, modrm & 7);
        let sib = mode != 3 && rm == 4;
        let mut length = 2 + sib as usize;
        length += match mode {
            0 if rm == 5 => 4,
            0 if sib => match image.get(opcode_at + 2) {
                Some(s) if s & 7 == 5 => 4,
                _ => 0,
            },
            1 => 1,
            2 => 4,
            _ => 0,
        };
        // A REX prefix, if there is one, sits before the opcode and
        // changes nothing about where the call ends.
        if length == back {
            return true;
        }
    }
    false
}

/// The language handler for the function covering an address, and where
/// its own data starts.
///
/// A function's unwind information may name a handler - that is what
/// `__try` compiles to - and the bytes after the chained-entry slot are
/// that handler's to interpret. The two come together because they are
/// read from the same place and are meaningless apart.
///
/// Returns absolute addresses, because the caller is going to call one.
pub fn handler_for(
    image: &[u8],
    table: core::ops::Range<usize>,
    base: u64,
    rip: u64,
) -> Option<(u64, u64)> {
    handler_and_kind(image, table, base, rip).map(|(h, d, _)| (h, d))
}

/// The handler bit for the search pass (`UNW_FLAG_EHANDLER`)...
pub const UNW_FLAG_EHANDLER: u8 = 0x1;
/// ...and for the unwind pass (`UNW_FLAG_UHANDLER`). A function may have
/// either or both, and a handler is asked only in the passes its
/// function said it wants - `RtlVirtualUnwind` returns it only for the
/// kind it is asked for.
pub const UNW_FLAG_UHANDLER: u8 = 0x2;

/// `handler_for`, with which passes the handler is for.
pub fn handler_and_kind(
    image: &[u8],
    table: core::ops::Range<usize>,
    base: u64,
    rip: u64,
) -> Option<(u64, u64, u8)> {
    let rva = u32::try_from(rip.checked_sub(base)?).ok()?;
    let mut function = function_for(image, table, rva)?;
    // Down the chain, because a chained entry has no handler of its own:
    // the flags that matter are the ones on the entry at the end.
    for _ in 0..8 {
        let info_at = function.info as usize;
        let version_flags = read_u8(image, info_at)?;
        let flags = version_flags >> 3;
        let count = read_u8(image, info_at + 2)? as usize;
        if flags & UNW_FLAG_CHAININFO != 0 {
            let after = info_at + 4 + (count + 1) / 2 * 4;
            function = Function {
                begin: read_u32(image, after)?,
                end: read_u32(image, after + 4)?,
                info: read_u32(image, after + 8)?,
            };
            continue;
        }
        let kind = flags & (UNW_FLAG_EHANDLER | UNW_FLAG_UHANDLER);
        if kind == 0 {
            return None;
        }
        // The handler's address, then the bytes it owns.
        let at = info_at + 4 + (count + 1) / 2 * 4;
        let handler_rva = read_u32(image, at)?;
        return Some((base + handler_rva as u64, base + (at + 4) as u64, kind));
    }
    None
}

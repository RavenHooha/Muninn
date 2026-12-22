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
    let rva = frame.rip.checked_sub(base)? as u32;
    let mut function = function_for(image, table.clone(), rva)?;
    let mut next = *frame;

    // A chained entry says "this part of the function unwinds like that
    // other part, after you have done these codes". Following the chain
    // is not optional: a function whose body was moved away from its
    // prologue - which the optimiser does - has its real prologue in the
    // entry at the end of the chain.
    let mut hops = 0;
    loop {
        let info_at = function.info as usize;
        let version_flags = read_u8(image, info_at)?;
        if version_flags & 0x7 != 1 && version_flags & 0x7 != 2 {
            // A version this does not understand. Stopping is better
            // than applying codes whose meaning may have changed.
            return None;
        }
        let prolog = read_u8(image, info_at + 1)?;
        let count = read_u8(image, info_at + 2)? as usize;
        let frame_info = read_u8(image, info_at + 3)?;
        let frame_register = (frame_info & 0xF) as usize;
        let frame_offset = (frame_info >> 4) as u64 * 16;

        // How far into the function the fault happened. Codes whose
        // offset is beyond that have not run yet, so undoing them would
        // undo something that never happened - which is the difference
        // between a correct walk and one that is wrong only for a fault
        // inside a prologue.
        let into = rva.saturating_sub(function.begin);
        let in_prologue = into < prolog as u32;

        let mut i = 0usize;
        while i < count {
            let at = info_at + 4 + i * 2;
            let code_offset = read_u8(image, at)?;
            let packed = read_u8(image, at + 1)?;
            let op = packed & 0xF;
            let op_info = (packed >> 4) as usize;

            // How many slots this operation occupies, needed whether or
            // not it is applied.
            let slots = match op {
                UWOP_ALLOC_LARGE => {
                    if op_info == 0 {
                        2
                    } else {
                        3
                    }
                }
                UWOP_SAVE_NONVOL | UWOP_SAVE_XMM128 => 2,
                UWOP_SAVE_NONVOL_FAR | UWOP_SAVE_XMM128_FAR | UWOP_EPILOG | UWOP_SPARE => 3,
                _ => 1,
            };

            // Skipped if the processor had not reached that part of the
            // prologue yet.
            if in_prologue && into < code_offset as u32 {
                i += slots;
                continue;
            }

            match op {
                UWOP_PUSH_NONVOL => {
                    next.reg[op_info] = read_user(next.rsp)?;
                    next.rsp = next.rsp.checked_add(8)?;
                }
                UWOP_ALLOC_LARGE => {
                    let size = if op_info == 0 {
                        read_u16(image, at + 2)? as u64 * 8
                    } else {
                        read_u32(image, at + 2)? as u64
                    };
                    next.rsp = next.rsp.checked_add(size)?;
                }
                UWOP_ALLOC_SMALL => {
                    next.rsp = next.rsp.checked_add((op_info as u64 + 1) * 8)?;
                }
                UWOP_SET_FPREG => {
                    // The frame register holds where the stack pointer
                    // was, less a fixed offset. Undoing it is how a
                    // function that moves `rsp` around inside itself is
                    // walked at all.
                    next.rsp = next.reg[frame_register].checked_sub(frame_offset)?;
                }
                UWOP_SAVE_NONVOL => {
                    let offset = read_u16(image, at + 2)? as u64 * 8;
                    next.reg[op_info] = read_user(next.rsp.checked_add(offset)?)?;
                }
                UWOP_SAVE_NONVOL_FAR => {
                    let offset = read_u32(image, at + 2)? as u64;
                    next.reg[op_info] = read_user(next.rsp.checked_add(offset)?)?;
                }
                // The vector registers are saved and restored and
                // nothing here reads them, so their offsets are stepped
                // over rather than applied.
                UWOP_SAVE_XMM128 | UWOP_SAVE_XMM128_FAR | UWOP_EPILOG | UWOP_SPARE => {}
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
                    return Some(next);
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
    Some(next)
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
    /// Found by reading up the stack from a frame that had no table at
    /// all - the kernel32 shim's, which is compiled without one - for
    /// the first word that returns into an image that has one, just
    /// after a call instruction. Very likely right and not proven: the
    /// registers the skipped frames saved are not restored, so frames
    /// after this one that rely on a frame register may be off.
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
pub fn walk_images<'a>(
    image_of: impl Fn(u64) -> Option<Image<'a>>,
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
            None => scan(&image_of, &frame).map(|f| (f, Found::Scanned)),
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

/// The first word up the stack from `frame` that is a return address
/// into an image with a table: inside one of its functions, and just
/// after something that decodes as a call.
fn scan<'a>(image_of: &impl Fn(u64) -> Option<Image<'a>>, frame: &Frame) -> Option<Frame> {
    for i in 0..SCAN_WORDS {
        let at = frame.rsp.checked_add(i * 8)?;
        let Some(word) = read_user(at) else { return None };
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
        return Some(next);
    }
    None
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
    const UNW_FLAG_EHANDLER: u8 = 0x1;
    const UNW_FLAG_UHANDLER: u8 = 0x2;

    let rva = rip.checked_sub(base)? as u32;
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
        if flags & (UNW_FLAG_EHANDLER | UNW_FLAG_UHANDLER) == 0 {
            return None;
        }
        // The handler's address, then the bytes it owns.
        let at = info_at + 4 + (count + 1) / 2 * 4;
        let handler_rva = read_u32(image, at)?;
        return Some((base + handler_rva as u64, base + (at + 4) as u64));
    }
    None
}

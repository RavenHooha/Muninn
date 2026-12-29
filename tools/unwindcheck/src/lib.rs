//! The x64 unwinder in `kernel/src/unwind.rs`, tested on this computer.
//!
//! Built as it is, the way `pathcheck` builds the path rules: the kernel
//! has no test harness of its own, and a copy made for testing would
//! drift from the code that runs. The images are built here by hand -
//! a function table, unwind information and a few instructions - and the
//! stacks are this process's own memory, so every case says exactly
//! what the documented x64 unwind procedure gives for it.
//!
//!     cargo test -p unwindcheck

#[path = "../../../kernel/src/unwind.rs"]
#[allow(dead_code)]
pub mod unwind;

/// What the unwinder asks of the kernel: whether it may read a program's
/// memory. Here the "program" is this process.
pub mod user {
    pub fn readable(_at: u64, _len: u64) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::unwind::*;

    const RBX: usize = 3;
    const RBP: usize = 5;
    const RSI: usize = 6;
    const RDI: usize = 7;

    const PUSH: u8 = 0;
    const ALLOC_LARGE: u8 = 1;
    const ALLOC_SMALL: u8 = 2;
    const SET_FPREG: u8 = 3;
    const SAVE_NONVOL: u8 = 4;
    const SAVE_NONVOL_FAR: u8 = 5;
    const EPILOG: u8 = 6;
    const SAVE_XMM128: u8 = 8;

    /// An image under construction: bytes, and the function table at the
    /// front of them.
    struct Image {
        bytes: Vec<u8>,
        functions: Vec<(u32, u32, u32)>,
    }

    /// The image starts with room for this many table entries.
    const TABLE: usize = 16;

    impl Image {
        fn new() -> Image {
            Image { bytes: vec![0xCC; 0x4000], functions: Vec::new() }
        }

        /// Unwind information at `at`: version, flags, prologue size,
        /// frame register and its offset in sixteens, the codes as slots,
        /// and an optional chained entry after them.
        fn info(&mut self, at: usize, version: u8, flags: u8, prolog: u8, frame: (u8, u8), codes: &[u16],
                chain: Option<(u32, u32, u32)>) {
            let b = &mut self.bytes;
            b[at] = version | flags << 3;
            b[at + 1] = prolog;
            b[at + 2] = codes.len() as u8;
            b[at + 3] = frame.0 | frame.1 << 4;
            for (i, c) in codes.iter().enumerate() {
                b[at + 4 + i * 2..at + 6 + i * 2].copy_from_slice(&c.to_le_bytes());
            }
            if let Some((begin, end, info)) = chain {
                let after = at + 4 + (codes.len() + 1) / 2 * 4;
                b[after..after + 4].copy_from_slice(&begin.to_le_bytes());
                b[after + 4..after + 8].copy_from_slice(&end.to_le_bytes());
                b[after + 8..after + 12].copy_from_slice(&info.to_le_bytes());
            }
        }

        fn function(&mut self, begin: u32, end: u32, info: u32) {
            self.functions.push((begin, end, info));
            self.functions.sort();
            for (i, (b, e, u)) in self.functions.iter().enumerate() {
                let at = i * 12;
                self.bytes[at..at + 4].copy_from_slice(&b.to_le_bytes());
                self.bytes[at + 4..at + 8].copy_from_slice(&e.to_le_bytes());
                self.bytes[at + 8..at + 12].copy_from_slice(&u.to_le_bytes());
            }
        }

        fn code(&mut self, at: usize, bytes: &[u8]) {
            self.bytes[at..at + bytes.len()].copy_from_slice(bytes);
        }

        fn table(&self) -> core::ops::Range<usize> {
            0..self.functions.len() * 12
        }

        fn step(&self, rva: u32, rsp: u64, reg: [u64; 16]) -> Option<Step> {
            let mut reg = reg;
            reg[4] = rsp;
            let frame = Frame { rip: BASE + rva as u64, rsp, reg };
            step_detail(&self.bytes, self.table(), BASE, &frame)
        }
    }

    const BASE: u64 = 0x1_8000_0000;
    const _: () = assert!(TABLE * 12 <= 0x100);

    /// One unwind code slot.
    fn op(offset: u8, op: u8, info: u8) -> u16 {
        offset as u16 | (op as u16) << 8 | (info as u16) << 12
    }

    /// A stack: words, with its address.
    struct Stack(Vec<u64>);
    impl Stack {
        fn new(words: &[u64]) -> Stack {
            Stack(words.to_vec())
        }
        fn at(&self, word: usize) -> u64 {
            self.0.as_ptr() as u64 + word as u64 * 8
        }
    }

    const RET: u64 = 0x1_4000_1234;

    /// push rbx / sub rsp, 0x20, the shape of most functions.
    fn simple() -> Image {
        let mut im = Image::new();
        im.info(0x400, 1, 0, 5, (0, 0), &[op(5, ALLOC_SMALL, 3), op(1, PUSH, RBX as u8)], None);
        im.function(0x1000, 0x1040, 0x400);
        // 0x1000: push rbx; sub rsp,0x20; ... 0x1030: add rsp,0x20; pop rbx; ret
        im.code(0x1000, &[0x53, 0x48, 0x83, 0xEC, 0x20]);
        im.code(0x1030, &[0x48, 0x83, 0xC4, 0x20, 0x5B, 0xC3]);
        im
    }

    #[test]
    fn a_body_unwinds_through_its_codes() {
        let im = simple();
        let s = Stack::new(&[0, 0, 0, 0, 0xB0B, RET, 0]);
        let st = im.step(0x1010, s.at(0), [0; 16]).unwrap();
        assert_eq!(st.next.rip, RET);
        assert_eq!(st.next.rsp, s.at(6));
        assert_eq!(st.next.reg[RBX], 0xB0B);
        assert_eq!(st.saved[RBX], s.at(4));
        assert_eq!(st.establisher, s.at(0));
        assert!(st.in_body);
    }

    #[test]
    fn a_prologue_undoes_only_what_ran() {
        let im = simple();
        // After `push rbx`, before `sub rsp`.
        let s = Stack::new(&[0xB0B, RET, 0]);
        let st = im.step(0x1001, s.at(0), [0; 16]).unwrap();
        assert_eq!(st.next.rip, RET);
        assert_eq!(st.next.reg[RBX], 0xB0B);
        assert!(!st.in_body);
    }

    #[test]
    fn an_epilogue_is_finished_rather_than_unwound() {
        let im = simple();
        // At `add rsp, 0x20`: the same as the body.
        let s = Stack::new(&[0, 0, 0, 0, 0xB0B, RET, 0]);
        let st = im.step(0x1030, s.at(0), [0; 16]).unwrap();
        assert_eq!((st.next.rip, st.next.rsp, st.next.reg[RBX]), (RET, s.at(6), 0xB0B));
        assert!(!st.in_body, "no handler applies in an epilogue");
        // At `pop rbx`: the allocation is already gone, and the codes
        // would undo it a second time.
        let s = Stack::new(&[0xB0B, RET, 0]);
        let st = im.step(0x1034, s.at(0), [0; 16]).unwrap();
        assert_eq!((st.next.rip, st.next.rsp, st.next.reg[RBX]), (RET, s.at(2), 0xB0B));
        // At `ret`.
        let s = Stack::new(&[RET, 0]);
        let st = im.step(0x1035, s.at(0), [7; 16]).unwrap();
        assert_eq!((st.next.rip, st.next.rsp, st.next.reg[RBX]), (RET, s.at(1), 7));
    }

    #[test]
    fn a_tail_call_ends_an_epilogue_and_a_jump_inside_does_not() {
        let mut im = simple();
        // add rsp,0x20; pop rbx; jmp +0x100 (out of the function)
        im.code(0x1030, &[0x48, 0x83, 0xC4, 0x20, 0x5B, 0xE9, 0x00, 0x01, 0x00, 0x00]);
        let s = Stack::new(&[0, 0, 0, 0, 0xB0B, RET, 0]);
        let st = im.step(0x1030, s.at(0), [0; 16]).unwrap();
        assert!(!st.in_body);
        assert_eq!((st.next.rip, st.next.reg[RBX]), (RET, 0xB0B));
        // ... jmp -0x20, back into the function: not an epilogue, so the
        // codes apply - and they undo the allocation the `add` has not.
        im.code(0x1030, &[0x48, 0x83, 0xC4, 0x20, 0x5B, 0xE9, 0xE0, 0xFF, 0xFF, 0xFF]);
        let st = im.step(0x1030, s.at(0), [0; 16]).unwrap();
        assert!(st.in_body);
        assert_eq!((st.next.rip, st.next.reg[RBX]), (RET, 0xB0B));
        // jmp qword ptr [rip+x], with REX.W.
        im.code(0x1030, &[0x48, 0x83, 0xC4, 0x20, 0x5B, 0x48, 0xFF, 0x25, 0, 0, 0, 0]);
        assert!(!im.step(0x1030, s.at(0), [0; 16]).unwrap().in_body);
        // jmp qword ptr [rax+8]: ModRM mod 01, which an epilogue may not use.
        im.code(0x1030, &[0x48, 0x83, 0xC4, 0x20, 0x5B, 0xFF, 0x60, 0x08]);
        assert!(im.step(0x1030, s.at(0), [0; 16]).unwrap().in_body);
    }

    /// push rbp / sub rsp,0x40 / lea rbp,[rsp+0x20] / mov [rbp+0x30],rsi
    /// / movaps [rbp+0x10],xmm6, and then an `alloca` that moves `rsp`
    /// far below where the frame register says the frame is.
    #[test]
    fn a_frame_register_names_the_establisher_frame() {
        let mut im = Image::new();
        im.info(0x400, 1, 0, 13, (RBP as u8, 2), &[
            op(13, SAVE_XMM128, 6), 1,
            op(13, SAVE_NONVOL, RSI as u8), 0x50 / 8,
            op(9, SET_FPREG, 0),
            op(5, ALLOC_SMALL, 7),
            op(1, PUSH, RBP as u8),
        ], None);
        im.function(0x1000, 0x1100, 0x400);
        // The frame: 0x40 bytes of allocation (base at word 32), the
        // saved rbp, the return address; and 0x100 bytes of alloca below.
        let mut words = vec![0u64; 32 + 8 + 2 + 1];
        let base = 32;
        words[base + 0x50 / 8] = 0x5151; // rsi, at base + 0x50 (inside the caller's home area)
        words[base + 8] = 0xBB; // saved rbp, just above the 0x40 bytes
        words[base + 9] = RET;
        let s = Stack::new(&words);
        let mut reg = [0u64; 16];
        reg[RBP] = s.at(base) + 0x20;
        let st = im.step(0x1080, s.at(0), reg).unwrap();
        assert_eq!(st.establisher, s.at(base), "frame register less its offset, not rsp");
        assert_eq!(st.next.rip, RET);
        assert_eq!(st.next.rsp, s.at(base + 10));
        assert_eq!(st.next.reg[RBP], 0xBB);
        assert_eq!(st.next.reg[RSI], 0x5151, "saved relative to the frame, not to rsp");
        assert_eq!(st.xmm[6], s.at(base) + 0x10);
        assert!(st.in_body);
        // In the prologue before the frame register is set, the frame is
        // the stack pointer.
        let mut words = vec![0u64; 8 + 2];
        words[9] = RET;
        let s = Stack::new(&words);
        let st = im.step(0x1005, s.at(0), [0; 16]).unwrap();
        assert_eq!(st.establisher, s.at(0));
        assert_eq!(st.next.rip, RET);
    }

    #[test]
    fn a_chained_part_before_its_parent_is_past_the_parent_s_prologue() {
        let mut im = Image::new();
        // The parent: push rbx; sub rsp,0x20 at 0x2000.
        im.info(0x400, 1, 0, 5, (0, 0), &[op(5, ALLOC_SMALL, 3), op(1, PUSH, RBX as u8)], None);
        im.function(0x2000, 0x2040, 0x400);
        // A part moved away, lying before it, that unwinds like it.
        im.info(0x500, 1, 4, 0, (0, 0), &[], Some((0x2000, 0x2040, 0x400)));
        im.function(0x1000, 0x1020, 0x500);
        let s = Stack::new(&[0, 0, 0, 0, 0xB0B, RET, 0]);
        let st = im.step(0x1010, s.at(0), [0; 16]).unwrap();
        assert_eq!((st.next.rip, st.next.rsp, st.next.reg[RBX]), (RET, s.at(6), 0xB0B));
    }

    #[test]
    fn version_two_epilogue_codes_take_one_slot() {
        let mut im = Image::new();
        // What the Microsoft compiler emits: two epilogue descriptors,
        // then push rsi, push rdi.
        im.info(0x400, 2, 0, 2, (0, 0), &[op(3, EPILOG, 1), op(0, EPILOG, 0), op(2, PUSH, RSI as u8), op(1, PUSH, RDI as u8)], None);
        im.function(0x1000, 0x1010, 0x400);
        im.code(0x1000, &[0x57, 0x56, 0x90, 0x90, 0x5E, 0x5F, 0xC3]);
        let s = Stack::new(&[0x51, 0xD1, RET, 0]);
        let st = im.step(0x1002, s.at(0), [0; 16]).unwrap();
        assert_eq!((st.next.rip, st.next.reg[RSI], st.next.reg[RDI]), (RET, 0x51, 0xD1));
    }

    #[test]
    fn large_allocations_and_far_saves() {
        let mut im = Image::new();
        // sub rsp, 0x1000 (scaled), then a far save of rbx at 0x1008.
        im.info(0x400, 1, 0, 20, (0, 0), &[
            op(20, SAVE_NONVOL_FAR, RBX as u8), 0x1008, 0,
            op(12, ALLOC_LARGE, 0), 0x1000 / 8,
        ], None);
        im.function(0x1000, 0x1040, 0x400);
        let mut words = vec![0u64; 0x1000 / 8 + 3];
        words[0x1008 / 8] = 0xB0B;
        words[0x1000 / 8] = RET;
        let s = Stack::new(&words);
        let st = im.step(0x1020, s.at(0), [0; 16]).unwrap();
        assert_eq!((st.next.rip, st.next.reg[RBX]), (RET, 0xB0B));
        // And the unscaled 32-bit form.
        let mut im = Image::new();
        im.info(0x400, 1, 0, 7, (0, 0), &[op(7, ALLOC_LARGE, 1), 0x1000, 0], None);
        im.function(0x1000, 0x1040, 0x400);
        let st = im.step(0x1020, s.at(0), [0; 16]).unwrap();
        assert_eq!(st.next.rip, RET);
        assert_eq!(st.next.rsp, s.at(0x1000 / 8 + 1));
    }

    /// The shim has no table, so a walk out of it reads up the stack.
    /// The stack below a call into the shim held the program's earlier,
    /// deeper calls, and their return addresses are still there, nearer
    /// than the real one: the walk must take the word whose call went
    /// into the shim - through an import slot, or a thunk - over a
    /// nearer one whose call went somewhere else.
    #[test]
    fn a_scan_out_of_the_shim_takes_the_call_that_went_into_it() {
        const SHIM: u64 = 0x8_0000_0000;
        // One function, push rbx / sub rsp,0x20, long enough to hold
        // the three calls below.
        let mut im = Image::new();
        im.info(0x400, 1, 0, 5, (0, 0), &[op(5, ALLOC_SMALL, 3), op(1, PUSH, RBX as u8)], None);
        im.function(0x1000, 0x1100, 0x400);
        im.code(0x1000, &[0x53, 0x48, 0x83, 0xEC, 0x20]);
        // 0x1050: call 0x1200 (somewhere in the program) - returns to 0x1055.
        im.code(0x1050, &[0xE8, 0xAB, 0x01, 0x00, 0x00]);
        // 0x1080: call [rip+disp] through the slot at 0x3000 - returns to 0x1086.
        let disp = (0x3000i32 - 0x1086).to_le_bytes();
        im.code(0x1080, &[0xFF, 0x15, disp[0], disp[1], disp[2], disp[3]]);
        im.code(0x3000, &(SHIM + 0x1234).to_le_bytes());
        // 0x10A0: call 0x10C0, a thunk: jmp [rip+disp] through 0x3008.
        im.code(0x10A0, &[0xE8, 0x1B, 0x00, 0x00, 0x00]);
        let disp = (0x3008i32 - 0x10C6).to_le_bytes();
        im.code(0x10C0, &[0xFF, 0x25, disp[0], disp[1], disp[2], disp[3]]);
        im.code(0x3008, &(SHIM + 0x5678).to_le_bytes());

        let from = |rip: u64, words: &[u64]| {
            // Zeros above, as far as a scan reads, so that it never runs
            // on into whatever this process has next in memory.
            let mut all = words.to_vec();
            all.resize(1024, 0);
            let s = Stack::new(&all);
            let mut seen = Vec::new();
            walk_images(
                |at| (BASE..BASE + im.bytes.len() as u64).contains(&at)
                    .then(|| (&im.bytes[..], im.table(), BASE)),
                |at| (SHIM..SHIM + 0x10_0000).contains(&at),
                Frame { rip, rsp: s.at(0), reg: [0; 16] },
                1,
                |n, f, how| if n == 1 { seen.push((f.rip, f.rsp - s.at(0), how)) },
            );
            seen
        };
        let walk = |words: &[u64]| from(SHIM + 0x10, words);
        // Through the import slot, past a nearer stale return.
        let got = walk(&[7, BASE + 0x1055, 9, BASE + 0x1086, 0, 0, 0, 0, 0, RET]);
        assert_eq!(got, vec![(BASE + 0x1086, 4 * 8, Found::Crossed)]);
        // Through the thunk.
        let got = walk(&[BASE + 0x1055, BASE + 0x10A5, 0, 0, 0, 0, 0, RET]);
        assert_eq!(got, vec![(BASE + 0x10A5, 2 * 8, Found::Crossed)]);
        // Nothing went into the shim: the first plausible word, said so.
        let got = walk(&[7, BASE + 0x1055, 0, 0, 0, 0, 0, RET]);
        assert_eq!(got, vec![(BASE + 0x1055, 2 * 8, Found::Scanned)]);
        // A call through a null pointer: whoever is on top of the stack
        // made it, whatever is found further up.
        let got = from(0, &[BASE + 0x1055, 9, BASE + 0x1086, 0, 0, 0, 0, RET]);
        assert_eq!(got, vec![(BASE + 0x1055, 8, Found::Called)]);
        // And a jump there leaves nobody on top, so it is looked for.
        let got = from(0, &[7, BASE + 0x1055, 0, 0, 0, 0, 0, RET]);
        assert_eq!(got, vec![(BASE + 0x1055, 2 * 8, Found::Scanned)]);
    }
}

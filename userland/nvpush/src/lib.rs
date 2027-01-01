//! What goes down an NVIDIA channel, for the kernel and for programs.
//!
//! The method encodings and the streams built from them - a host
//! semaphore, the 3D engine's clear, triangle, quads, compute launch,
//! texture headers - and the two shaders the triangle runs. Pure
//! encoding: no I/O, no addresses of its own, nothing that knows which
//! side of the system call it is on.
//!
//! It lived inside the kernel while the kernel was the only thing that
//! drew. Once a program could open a channel of its own, the program
//! needed the same words, and two copies of the card's command format
//! is one more than this project can keep honest. So it is its own
//! crate: the kernel's desktop and a program's driver build from the
//! same source, and a fix to one is a fix to both.

#![no_std]

extern crate alloc;

pub mod blend;
pub mod depth;
pub mod image;
pub mod report;
pub mod shaders;
pub mod state;

/// The pushbuffer: what actually goes down the channel.
///
/// Everything in here is encoding, no I/O - the format of a method
/// header, of a GPFIFO entry, and of the one method sequence this
/// driver knows how to say: *write this value to this address and tell
/// me when you have*. All of it from `clc56f.h` at 535.183.01, read
/// rather than remembered, because this class carries **two** semaphore
/// method families with opposite encodings - `SEMAPHORED`'s RELEASE is
/// 0x2 and its WFI field reads EN=0/DIS=1, while `SEM_EXECUTE`'s
/// RELEASE is 0x1 and its WFI field reads DIS=0/EN=1. Two research
/// agents each brought back one family as "the" encoding, and only
/// their disagreement sent anyone to the header. This driver uses the
/// `SEM_ADDR_LO..SEM_EXECUTE` family at 0x5c-0x6c.
pub mod gpfifo {
    /// A method header: `SEC_OP_INC_METHOD` in bits 31:29, the count
    /// of data words in 28:16, the subchannel in 15:13, and the method
    /// address **divided by four** in 11:0. Incrementing, so `count`
    /// consecutive methods take `count` data words after this one.
    pub fn header(method: u32, count: u32, subchannel: u32) -> u32 {
        (1 << 29) | (count << 16) | (subchannel << 13) | (method >> 2)
    }

    /// The same with `SEC_OP_ONE_INC` (5): the first data word to
    /// `method`, every later one to the method after it.
    pub fn header_once(method: u32, count: u32, subchannel: u32) -> u32 {
        (5 << 29) | (count << 16) | (subchannel << 13) | (method >> 2)
    }

    /// The host semaphore methods. Host methods: the PBDMA itself
    /// executes them, no engine involved, which is what makes a
    /// semaphore release the first thing worth submitting - it tests
    /// the whole road (ring, fetch, method decode, address
    /// translation, memory write) with no engine on the far end to be
    /// wrong about.
    pub const SEM_ADDR_LO: u32 = 0x5c;
    pub const SEM_ADDR_HI: u32 = 0x60;
    pub const SEM_PAYLOAD_LO: u32 = 0x64;
    pub const SEM_PAYLOAD_HI: u32 = 0x68;
    pub const SEM_EXECUTE: u32 = 0x6c;
    /// `SET_REFERENCE`, a host method: the host does not take it, nor
    /// anything after it, until the engine on its subchannel is idle.
    /// That is the one thing an engine's own WAIT_FOR_IDLE does not do -
    /// that stalls the engine, while the host goes on handing methods to
    /// the other engines - and NVK sends it on the 3D subchannel for its
    /// host wait before Hopper (`NVK_BARRIER_HOST_WFI_FLUSH_SYSMEM`).
    pub const SET_REFERENCE: u32 = 0x50;

    /// The host held until the engine on `subchannel` is idle.
    pub fn wait_for_engine(subchannel: u32) -> [u32; 2] {
        [header(SET_REFERENCE, 1, subchannel), 0]
    }

    /// `SEM_EXECUTE` for a plain 32-bit release: OPERATION_RELEASE is
    /// **0x1** in bits 2:0 (not the 0x2 of the other family), WFI
    /// disabled (0 in bit 20 - there is no engine work to wait for),
    /// 32-bit payload (0 in bit 24), no timestamp (0 in bit 25).
    pub const EXECUTE_RELEASE: u32 = 0x1;

    /// The five data words of a release, in method order. The address
    /// is split low/high with the low word's bottom two bits clear -
    /// the field is 31:2 - and the high field is eight bits, which
    /// also says how big an address the hardware will take: 40 bits.
    pub fn release(semaphore_va: u64, payload: u32) -> [u32; 6] {
        [
            header(SEM_ADDR_LO, 5, 0),
            (semaphore_va & 0xffff_fffc) as u32,
            ((semaphore_va >> 32) & 0xff) as u32,
            payload,
            0,
            EXECUTE_RELEASE,
        ]
    }

    /// `SEM_EXECUTE_RELEASE_TIMESTAMP` (25:25) = EN: the release is
    /// sixteen bytes, the payload and then the card's clock in
    /// nanoseconds as the second 64-bit half (clc56f.h).
    pub const EXECUTE_RELEASE_TIMESTAMP: u32 = 1 << 25;

    /// A release that also says when: at the moment the channel's
    /// method processor reaches it, not waiting for the engines.
    /// `semaphore_va` is sixteen bytes, sixteen-byte aligned.
    pub fn release_timed(semaphore_va: u64, payload: u32) -> [u32; 6] {
        let mut w = release(semaphore_va, payload);
        w[5] |= EXECUTE_RELEASE_TIMESTAMP;
        w
    }

    /// A GPFIFO entry: 64 bits naming a pushbuffer segment.
    ///
    /// The low word is the segment's address, bits 31:2, with bit 0 as
    /// FETCH_UNCONDITIONAL = 0. The high word is address bits 39:32 in
    /// 7:0, the length **in words** in 30:10, LEVEL_MAIN = 0 in bit 9
    /// and SYNC_PROCEED = 0 in bit 31.
    pub fn entry(pushbuffer_va: u64, words: u32) -> (u32, u32) {
        ((pushbuffer_va & 0xffff_fffc) as u32,
         (((pushbuffer_va >> 32) & 0xff) as u32) | (words << 10))
    }

    /// `GP_ENTRY1_SYNC` (31:31) = WAIT: the PBDMA fetches this segment
    /// only once it has finished processing every method before it -
    /// what nouveau calls NO_PREFETCH and NVK sets on a push that reads
    /// words the work before it wrote (an indirect draw's arguments).
    pub const GP_ENTRY1_SYNC_WAIT: u32 = 1 << 31;

    /// The same entry with SYNC_WAIT: words in this segment may have
    /// been written by the methods before it.
    pub fn entry_wait(pushbuffer_va: u64, words: u32) -> (u32, u32) {
        let (lo, hi) = entry(pushbuffer_va, words);
        (lo, hi | GP_ENTRY1_SYNC_WAIT)
    }

    /// The graphics engine's proof of life: `SET_OBJECT` on
    /// subchannel 0 - the 3D engine's fixed slot - then the four
    /// report-semaphore methods at 0x1b00. D is OPERATION_RELEASE with
    /// PIPELINE_LOCATION_ALL in bits 15:12 and STRUCTURE_SIZE_ONE_WORD
    /// at bit 28: order the release behind everything in the pipe, and
    /// write just the payload word. The exact GR analog of the copy
    /// engine's LAUNCH of nothing.
    pub const GR_SUBCHANNEL: u32 = 0;
    pub const GR_REPORT_SEMAPHORE_A: u32 = 0x1b00;
    pub const GR_REPORT_D_RELEASE_ONE_WORD: u32 = 0x1000_f000;

    /// The same release with AWAKEN at bit 20: the report also raises
    /// the engine's non-stalling interrupt, so a sleeping waiter is
    /// woken instead of a spinning one noticing.
    pub const GR_REPORT_D_RELEASE_AWAKEN: u32 =
        GR_REPORT_D_RELEASE_ONE_WORD | (1 << 20);

    pub fn gr_release(class_engine_id: u32, semaphore_va: u64,
                      payload: u32) -> [u32; 7] {
        [
            header(SET_OBJECT, 1, GR_SUBCHANNEL),
            class_engine_id,
            header(GR_REPORT_SEMAPHORE_A, 4, GR_SUBCHANNEL),
            ((semaphore_va >> 32) & 0xff) as u32,
            (semaphore_va & 0xffff_ffff) as u32,
            payload,
            GR_REPORT_D_RELEASE_ONE_WORD,
        ]
    }

    // ---- the clear ------------------------------------------------------
    //
    // The first work with a visible result: point a render target at
    // memory, bound it with the surface clip, and ask the ROP to fill
    // it with a colour. Every method and field below is from
    // `clc797.h` (the 535 tree, MIT); the two facts that are not in
    // any header - WIDTH is the row pitch in **bytes** under
    // LAYOUT_PITCH, and the clear values are **f32s** - are from
    // Mesa, where an integer where a float belongs clears to black
    // and a pixel width where bytes belong skews every row.

    /// `NVC797_SET_COLOR_CLEAR_VALUE(0)` - four f32s, R G B A.
    pub const GR_SET_COLOR_CLEAR_VALUE: u32 = 0x0d80;
    /// `NVC797_SET_SURFACE_CLIP_HORIZONTAL` / `_VERTICAL` - x | w<<16,
    /// then y | h<<16. This, not the scissor, is what bounds a
    /// CLEAR_SURFACE when the control word below is zero.
    pub const GR_SET_SURFACE_CLIP: u32 = 0x0ff4;
    /// `NVC797_SET_CLEAR_SURFACE_CONTROL` - zero: no stencil mask, no
    /// clear rect, no scissor, no viewport clip. The surface clip
    /// alone bounds the clear.
    pub const GR_SET_CLEAR_SURFACE_CONTROL: u32 = 0x10f8;
    /// `NVC797_SET_CT_SELECT` - how many colour targets, in bits 3:0.
    pub const GR_SET_CT_SELECT: u32 = 0x121c;
    /// `NVC797_SET_COLOR_TARGET_A(0)` - nine consecutive methods:
    /// address upper (7:0) and lower, WIDTH, HEIGHT, FORMAT, MEMORY,
    /// THIRD_DIMENSION, ARRAY_PITCH, LAYER.
    pub const GR_SET_COLOR_TARGET: u32 = 0x0800;
    /// `NVC797_SET_ZT_SELECT` - zero depth targets.
    pub const GR_SET_ZT_SELECT: u32 = 0x1538;
    /// `NVC797_SET_ANTI_ALIAS` - SAMPLES_MODE_1X1 is zero, MODE_2X2 two
    /// (`depth::anti_alias_mode`).
    pub const GR_SET_ANTI_ALIAS: u32 = 0x15d0;
    /// `NVC797_SET_RENDER_ENABLE_OVERRIDE` - MODE_ALWAYS_RENDER, so no
    /// unknown render-enable state in the golden image can veto the
    /// clear silently.
    pub const GR_SET_RENDER_ENABLE_OVERRIDE: u32 = 0x1944;
    pub const GR_OVERRIDE_ALWAYS: u32 = 1;
    /// `NVC797_CLEAR_SURFACE`.
    pub const GR_CLEAR_SURFACE: u32 = 0x19d0;
    /// R, G, B and A enables - bits 2 through 5. MRT_SELECT zero
    /// names colour target 0.
    pub const GR_CLEAR_RGBA: u32 = 0x3c;
    /// `_FORMAT_V_A8R8G8B8` - the one that matches a BGRX-in-memory
    /// scanout. Its R/B-swapped twin paints the wrong colour, which
    /// reads as a half-failure and wastes a boot.
    pub const GR_FORMAT_A8R8G8B8: u32 = 0xcf;
    /// `_FORMAT_V_A8B8G8R8`: R, G, B, A bytes in memory - Vulkan's
    /// R8G8B8A8_UNORM.
    pub const GR_FORMAT_A8B8G8R8: u32 = 0xd5;
    /// `_MEMORY_LAYOUT_PITCH` at bit 12. Everything else in the
    /// MEMORY word stays zero for a linear target.
    pub const GR_LAYOUT_PITCH: u32 = 1 << 12;

    /// A pitch-linear render target. `pitch` is bytes per row, and
    /// both it and `va` must be 128-byte aligned - the reference
    /// drivers use 256 and so does this one.
    #[derive(Clone, Copy, PartialEq, Debug)]
    pub struct ClearTarget {
        pub va: u64,
        pub pitch: u32,
        pub height: u32,
    }

    /// The thirty-seven words that clear a rectangle of a target.
    ///
    /// State first - every known silent-failure mode gets an explicit
    /// write - then CLEAR_SURFACE, then the report semaphore, whose
    /// end-of-pipe ordering means its payload lands only after the
    /// clear retired. `clip` is x, y, width, height in pixels;
    /// `rgba` is the four clear values as f32 bit patterns.
    pub fn gr_clear(class_engine_id: u32, target: &ClearTarget,
                    clip: (u32, u32, u32, u32), rgba: [u32; 4],
                    semaphore_va: u64, payload: u32) -> [u32; 37] {
        gr_clear_as(class_engine_id, target, GR_FORMAT_A8R8G8B8, clip, rgba, semaphore_va, payload)
    }

    /// `NVC797_LINE_LENGTH_IN`, then LINE_COUNT, OFFSET_OUT_UPPER and
    /// OFFSET_OUT: the 3D engine's inline-to-memory transfer, and its
    /// `LAUNCH_DMA` with `LOAD_INLINE_DATA` right behind.
    pub const GR_LINE_LENGTH_IN: u32 = 0x0180;
    pub const GR_LAUNCH_DMA: u32 = 0x01b0;
    /// LAUNCH_DMA: a pitch destination (bit 0), COMPLETION_TYPE
    /// FLUSH_ONLY (1 in 5:4) - NVK's vkCmdUpdateBuffer.
    pub const GR_LAUNCH_DMA_PITCH_FLUSH: u32 = 1 | (1 << 4);

    /// Words written to memory by the 3D engine itself, in stream order
    /// with its draws: the words follow the launch under one
    /// increment-once header, the first to LAUNCH_DMA and the rest to
    /// LOAD_INLINE_DATA (NVK's vkCmdUpdateBuffer). Cut into launches of
    /// at most 1024 words, well inside a header's count.
    pub fn gr_inline_write(class_engine_id: u32, dst_va: u64,
                           data: &[u32]) -> ::alloc::vec::Vec<u32> {
        let mut w = ::alloc::vec::Vec::with_capacity(data.len() + 16);
        w.extend_from_slice(&[header(SET_OBJECT, 1, GR_SUBCHANNEL), class_engine_id,
                              header(GR_SET_RENDER_ENABLE_OVERRIDE, 1, GR_SUBCHANNEL),
                              GR_OVERRIDE_ALWAYS]);
        for (k, chunk) in data.chunks(1024).enumerate() {
            let va = dst_va + k as u64 * 4096;
            w.extend_from_slice(&[header(GR_LINE_LENGTH_IN, 4, GR_SUBCHANNEL),
                                  chunk.len() as u32 * 4, 1, (va >> 32) as u32, va as u32,
                                  header_once(GR_LAUNCH_DMA, 1 + chunk.len() as u32, GR_SUBCHANNEL),
                                  GR_LAUNCH_DMA_PITCH_FLUSH]);
            w.extend_from_slice(chunk);
        }
        w
    }

    /// The same clear of a target in another colour format
    /// (`GR_FORMAT_*`): the clear values are the components R, G, B, A,
    /// whatever order the format keeps them in memory.
    pub fn gr_clear_as(class_engine_id: u32, target: &ClearTarget, format: u32,
                       clip: (u32, u32, u32, u32), rgba: [u32; 4],
                       semaphore_va: u64, payload: u32) -> [u32; 37] {
        let (x, y, w, h) = clip;
        [
            header(SET_OBJECT, 1, GR_SUBCHANNEL),
            class_engine_id,
            header(GR_SET_COLOR_CLEAR_VALUE, 4, GR_SUBCHANNEL),
            rgba[0],
            rgba[1],
            rgba[2],
            rgba[3],
            header(GR_SET_SURFACE_CLIP, 2, GR_SUBCHANNEL),
            (x & 0xffff) | (w << 16),
            (y & 0xffff) | (h << 16),
            header(GR_SET_CLEAR_SURFACE_CONTROL, 1, GR_SUBCHANNEL),
            0,
            header(GR_SET_CT_SELECT, 1, GR_SUBCHANNEL),
            1,
            header(GR_SET_COLOR_TARGET, 9, GR_SUBCHANNEL),
            ((target.va >> 32) & 0xff) as u32,
            (target.va & 0xffff_ffff) as u32,
            target.pitch,
            target.height,
            format,
            GR_LAYOUT_PITCH,
            1, // THIRD_DIMENSION: one layer. Zero layers is a no-op.
            0, // ARRAY_PITCH: irrelevant with one layer.
            0, // LAYER: the zeroth.
            header(GR_SET_ZT_SELECT, 1, GR_SUBCHANNEL),
            0,
            header(GR_SET_ANTI_ALIAS, 1, GR_SUBCHANNEL),
            0,
            header(GR_SET_RENDER_ENABLE_OVERRIDE, 1, GR_SUBCHANNEL),
            GR_OVERRIDE_ALWAYS,
            header(GR_CLEAR_SURFACE, 1, GR_SUBCHANNEL),
            GR_CLEAR_RGBA,
            header(GR_REPORT_SEMAPHORE_A, 4, GR_SUBCHANNEL),
            ((semaphore_va >> 32) & 0xff) as u32,
            (semaphore_va & 0xffff_ffff) as u32,
            payload,
            GR_REPORT_D_RELEASE_ONE_WORD,
        ]
    }

    /// The same clear whose report also interrupts: word 36 - the
    /// REPORT_SEMAPHORE_D - gains AWAKEN, nothing else moves. Kept as
    /// a delegate so the two cannot drift apart.
    pub fn gr_clear_awaken(class_engine_id: u32, target: &ClearTarget,
                           clip: (u32, u32, u32, u32), rgba: [u32; 4],
                           semaphore_va: u64, payload: u32) -> [u32; 37] {
        let mut words = gr_clear(class_engine_id, target, clip, rgba,
                                 semaphore_va, payload);
        words[36] = GR_REPORT_D_RELEASE_AWAKEN;
        words
    }

    /// Where the two ring pointers live inside USERD. `GPGet` the
    /// hardware's, read-only to us; `GPPut` ours. Both are entry
    /// indices, not byte offsets.
    pub const GP_GET: usize = 0x88;
    pub const GP_PUT: usize = 0x8c;

    // ---- the copy engine's own release ---------------------------------
    //
    // The host semaphore proved the road; this proves an *engine*
    // drives on it. The methods are the copy engine class's own -
    // `clc7b5.h` - sent on the engine's subchannel, and the release is
    // a LAUNCH_DMA that transfers nothing: DATA_TRANSFER_TYPE_NONE
    // with SEMAPHORE_TYPE_RELEASE_ONE_WORD_SEMAPHORE, which makes the
    // engine's whole job "write this word here and flush".

    /// Host method 0: name the class an engine's subchannel speaks.
    /// The data is not the class number - it is the `classEngineID`
    /// the firmware computes for the object, asked for through
    /// `NV906F_CTRL_GET_CLASS_ENGINEID` on the channel, which is
    /// exactly what the vendor's own push library does before it
    /// speaks to any engine.
    pub const SET_OBJECT: u32 = 0x0000;

    /// The fixed subchannel for the copy engine. Since Kepler the
    /// subchannel-to-engine routing is a convention of the hardware:
    /// graphics on 0, compute on 1, the copy engine on 4, software on
    /// 5 through 7.
    pub const COPY_SUBCHANNEL: u32 = 4;

    /// `NVC7B5_SET_SEMAPHORE_A` - address bits 48:32 in a 17-bit field.
    pub const CE_SEMAPHORE_A: u32 = 0x240;
    /// `.._B` - address bits 31:0. `.._PAYLOAD` follows at 0x248.
    pub const CE_SEMAPHORE_B: u32 = 0x244;
    /// `NVC7B5_LAUNCH_DMA`.
    pub const CE_LAUNCH: u32 = 0x300;

    /// LAUNCH_DMA for a bare release: transfer type NONE (1:0 = 0),
    /// FLUSH_ENABLE at bit 2, SEMAPHORE_TYPE at 4:3 = 1 for a one-word
    /// release, interrupt NONE.
    pub const CE_LAUNCH_RELEASE: u32 = (1 << 2) | (1 << 3);

    /// A host semaphore acquire: the channel's method processor
    /// stops at this word until the memory reads exactly the
    /// payload. The one ordering tool a single channel needs when
    /// two engines share it - the copy below must not start until
    /// the draw above has retired, and the draw's own report
    /// semaphore is the fence.
    pub const EXECUTE_ACQUIRE: u32 = 0x0;

    pub fn acquire(semaphore_va: u64, payload: u32) -> [u32; 6] {
        [
            header(SEM_ADDR_LO, 5, 0),
            (semaphore_va & 0xffff_fffc) as u32,
            ((semaphore_va >> 32) & 0xff) as u32,
            payload,
            0,
            EXECUTE_ACQUIRE,
        ]
    }

    /// `SEM_EXECUTE_ACQUIRE_SWITCH_TSG` (12:12) = EN: while the acquire
    /// is not met the channel may be switched out, so a long wait does
    /// not hold the engine from everyone else (NVK's event wait sets
    /// the same in the older SEMAPHORED family).
    pub const EXECUTE_ACQUIRE_SWITCH_TSG: u32 = 1 << 12;

    /// An acquire that lets the channel be switched out while it waits:
    /// a VkEvent's wait, which may be for a set the host makes later.
    pub fn acquire_switch(semaphore_va: u64, payload: u32) -> [u32; 6] {
        let mut w = acquire(semaphore_va, payload);
        w[5] |= EXECUTE_ACQUIRE_SWITCH_TSG;
        w
    }

    /// The copy engine's real work: a pitch-linear surface copied to
    /// another, line by line. `OFFSET_IN_UPPER` through `LINE_COUNT`
    /// are eight consecutive methods; the launch word asks for a
    /// non-pipelined multi-line transfer between two pitch layouts in
    /// virtual addresses, flushed, with a one-word semaphore release
    /// to say when the frame has truly moved.
    pub const CE_OFFSET_IN_UPPER: u32 = 0x400;
    pub const CE_LAUNCH_BLIT: u32 = 2 | (1 << 2) | (1 << 3) | (1 << 7)
        | (1 << 8) | (1 << 9);

    /// The same launch with INTERRUPT_TYPE at 6:5 = NON_BLOCKING(2):
    /// the copy's completion also raises the engine's non-stalling
    /// interrupt.
    pub const CE_LAUNCH_BLIT_AWAKEN: u32 = CE_LAUNCH_BLIT | (2 << 5);

    pub fn ce_blit(class_engine_id: u32, src_va: u64, dst_va: u64,
                   pitch: u32, lines: u32, semaphore_va: u64,
                   payload: u32) -> [u32; 17] {
        ce_blit_rect(class_engine_id, src_va, dst_va, pitch, pitch, lines,
                     semaphore_va, payload)
    }

    /// The same copy, of a rectangle: `line_bytes` of each of `lines`
    /// rows, both surfaces at `pitch`. A window a quarter of the screen
    /// costs a quarter of the copy - the LINE_LENGTH_IN word was always
    /// the pitch before, which copied the whole width every time.
    pub fn ce_blit_rect(class_engine_id: u32, src_va: u64, dst_va: u64,
                        pitch: u32, line_bytes: u32, lines: u32,
                        semaphore_va: u64, payload: u32) -> [u32; 17] {
        ce_copy_rect(class_engine_id, src_va, pitch, dst_va, pitch,
                     line_bytes, lines, semaphore_va, payload)
    }

    /// The general rectangle copy: each surface at its own pitch -
    /// a buffer's tightly packed rows into an image's padded ones.
    #[allow(clippy::too_many_arguments)]
    pub fn ce_copy_rect(class_engine_id: u32, src_va: u64, src_pitch: u32,
                        dst_va: u64, dst_pitch: u32, line_bytes: u32,
                        lines: u32, semaphore_va: u64,
                        payload: u32) -> [u32; 17] {
        [
            header(SET_OBJECT, 1, COPY_SUBCHANNEL),
            class_engine_id,
            header(CE_OFFSET_IN_UPPER, 8, COPY_SUBCHANNEL),
            (src_va >> 32) as u32 & 0xff,
            src_va as u32,
            (dst_va >> 32) as u32 & 0xff,
            dst_va as u32,
            src_pitch,
            dst_pitch,
            line_bytes,
            lines,
            header(CE_SEMAPHORE_A, 3, COPY_SUBCHANNEL),
            ((semaphore_va >> 32) & 0x1_ffff) as u32,
            (semaphore_va & 0xffff_ffff) as u32,
            payload,
            header(CE_LAUNCH, 1, COPY_SUBCHANNEL),
            CE_LAUNCH_BLIT,
        ]
    }

    /// `NVC7B5_SET_REMAP_CONST_A`, then `_CONST_B` and
    /// `SET_REMAP_COMPONENTS` behind it.
    pub const CE_SET_REMAP_CONST_A: u32 = 0x700;
    /// REMAP_COMPONENTS: DST_X from CONST_A (4 in 2:0), Y, Z and W not
    /// written (6 each), four-byte components (3 in 17:16), one source
    /// and one destination component (0 in 21:20 and 25:24).
    pub const CE_REMAP_CONST_A_WORDS: u32 = 4 | (6 << 4) | (6 << 8) | (6 << 12) | (3 << 16);
    /// LAUNCH_DMA's REMAP_ENABLE, bit 10: with it, line lengths count
    /// components rather than bytes.
    pub const CE_LAUNCH_REMAP: u32 = 1 << 10;

    /// Fill: `words` 32-bit words of each of `lines` rows at `pitch`
    /// set to `value`, by the copy engine writing its remap constant -
    /// the source is never read. A semaphore release when done, as
    /// for a copy.
    #[allow(clippy::too_many_arguments)]
    pub fn ce_fill_rect(class_engine_id: u32, dst_va: u64, pitch: u32, words: u32,
                        lines: u32, value: u32, semaphore_va: u64,
                        payload: u32) -> [u32; 21] {
        [
            header(SET_OBJECT, 1, COPY_SUBCHANNEL),
            class_engine_id,
            header(CE_SET_REMAP_CONST_A, 3, COPY_SUBCHANNEL),
            value,
            0,
            CE_REMAP_CONST_A_WORDS,
            header(CE_OFFSET_IN_UPPER, 8, COPY_SUBCHANNEL),
            (dst_va >> 32) as u32 & 0xff,
            dst_va as u32,
            (dst_va >> 32) as u32 & 0xff,
            dst_va as u32,
            pitch,
            pitch,
            words,
            lines,
            header(CE_SEMAPHORE_A, 3, COPY_SUBCHANNEL),
            ((semaphore_va >> 32) & 0x1_ffff) as u32,
            (semaphore_va & 0xffff_ffff) as u32,
            payload,
            header(CE_LAUNCH, 1, COPY_SUBCHANNEL),
            CE_LAUNCH_BLIT | CE_LAUNCH_REMAP,
        ]
    }

    /// The same blit whose completion also interrupts: word 16 - the
    /// launch - gains NON_BLOCKING, nothing else moves.
    pub fn ce_blit_awaken(class_engine_id: u32, src_va: u64, dst_va: u64,
                          pitch: u32, lines: u32, semaphore_va: u64,
                          payload: u32) -> [u32; 17] {
        let mut words = ce_blit(class_engine_id, src_va, dst_va, pitch,
                                lines, semaphore_va, payload);
        words[16] = CE_LAUNCH_BLIT_AWAKEN;
        words
    }

    /// The eight words that ask the copy engine itself to write a
    /// word: name the class, say where and what, and launch a transfer
    /// of nothing whose side effect is the write.
    pub fn engine_release(class_engine_id: u32, semaphore_va: u64,
                          payload: u32) -> [u32; 8] {
        [
            header(SET_OBJECT, 1, COPY_SUBCHANNEL),
            class_engine_id,
            header(CE_SEMAPHORE_A, 3, COPY_SUBCHANNEL),
            ((semaphore_va >> 32) & 0x1_ffff) as u32,
            (semaphore_va & 0xffff_ffff) as u32,
            payload,
            header(CE_LAUNCH, 1, COPY_SUBCHANNEL),
            CE_LAUNCH_RELEASE,
        ]
    }

    // ---- the draw --------------------------------------------------------
    //
    // One triangle: the state a bare golden context cannot be assumed
    // to carry, a render target, a viewport, two shaders, one vertex
    // stream, and the draw methods themselves. Every address and field
    // below was read out of `clc797.h`; the packed words are computed
    // by hand from the fields and pinned in the suite. The *choice* of
    // which state to send - and which of the reference driver's ~300
    // canned methods to leave to the golden image - follows NVK's
    // one-time init, pruned to what a single non-indexed,
    // non-instanced, depthless triangle can observe.
    pub mod draw {
        use super::{header, header_once, ClearTarget, GR_SUBCHANNEL, SET_OBJECT,
                    GR_REPORT_SEMAPHORE_A, GR_REPORT_D_RELEASE_ONE_WORD,
                    GR_SET_CT_SELECT, GR_SET_COLOR_TARGET, GR_SET_ZT_SELECT,
                    GR_SET_ANTI_ALIAS, GR_SET_SURFACE_CLIP,
                    GR_SET_RENDER_ENABLE_OVERRIDE, GR_OVERRIDE_ALWAYS,
                    GR_FORMAT_A8R8G8B8, GR_LAYOUT_PITCH};

        /// `CHECK_SPH_VERSION` - current 15:0, oldest 31:16; the
        /// reference driver sends 3 and 3 on every generation.
        pub const CHECK_SPH_VERSION: u32 = 0x16a8;
        pub const SPH_VERSION: u32 = 0x0003_0003;
        /// `SET_RENDER_ENABLE_C` - MODE in 2:0, TRUE = 1.
        pub const SET_RENDER_ENABLE_C: u32 = 0x1558;
        /// `SET_WINDOW_ORIGIN` - UPPER_LEFT with FLIP_Y false is zero.
        pub const SET_WINDOW_ORIGIN: u32 = 0x13ac;
        /// `SET_WINDOW_OFFSET_X`, `_Y` right behind it.
        pub const SET_WINDOW_OFFSET_X: u32 = 0x0df8;
        /// `SET_VIEWPORT_PIXEL` - CENTER_AT_HALF_INTEGERS is zero.
        pub const SET_VIEWPORT_PIXEL: u32 = 0x1924;
        /// `SET_VIEWPORT_SCALE_OFFSET` - ENABLE_TRUE.
        pub const SET_VIEWPORT_SCALE_OFFSET: u32 = 0x192c;
        /// `SET_VIEWPORT_CLIP_CONTROL` - the reference word: pixel
        /// min-z and max-z CLAMP (bits 3 and 4), every other field at
        /// its zero encoding (wzero clip, scale-256 guardbands).
        pub const SET_VIEWPORT_CLIP_CONTROL: u32 = 0x193c;
        pub const VIEWPORT_CLIP_CONTROL: u32 = 0x18;
        /// `SET_PRIMITIVE_TOPOLOGY_CONTROL` - topology comes from the
        /// separate state method, not the draw word.
        pub const SET_PRIMITIVE_TOPOLOGY_CONTROL: u32 = 0x1948;
        /// `SET_CT_MRT_ENABLE`.
        pub const SET_CT_MRT_ENABLE: u32 = 0x0fac;
        /// `SET_ANTI_ALIAS_ENABLE` - true even at one sample; the
        /// reference driver calls that out as deliberate.
        pub const SET_ANTI_ALIAS_ENABLE: u32 = 0x1534;
        /// `SET_SHADER_LOCAL_MEMORY_WINDOW`, the 0xff<<24 the
        /// reference driver has carried since Fermi.
        pub const SET_SHADER_LOCAL_MEMORY_WINDOW: u32 = 0x077c;
        pub const LOCAL_MEMORY_WINDOW: u32 = 0xff << 24;
        /// `SET_ATTRIBUTE_DEFAULT` - specular, generic and fixed-fnc
        /// texture default to (0,0,0,1): bits 1, 2 and 3.
        pub const SET_ATTRIBUTE_DEFAULT: u32 = 0x1610;
        pub const ATTRIBUTE_DEFAULT: u32 = 0x0e;
        /// `SET_VERTEX_STREAM_SUBSTITUTE_A`/`_B` - where a disabled
        /// stream reads from. Pointed at a zeroed, mapped page.
        pub const SET_VERTEX_STREAM_SUBSTITUTE_A: u32 = 0x0f84;
        /// `SET_SCISSOR_ENABLE(i)`, sixteen of them, stride 16.
        pub const SET_SCISSOR_ENABLE: u32 = 0x0e00;
        pub const SCISSOR_STRIDE: u32 = 16;
        /// `SET_VIEWPORT_SCALE_X(0)` - X, Y, Z then OFFSET_X, Y, Z,
        /// six consecutive f32 methods.
        pub const SET_VIEWPORT_SCALE_X: u32 = 0x0a00;
        /// The stride of `SET_VIEWPORT_SCALE_X(j)` (32) and of
        /// `SET_VIEWPORT_CLIP_HORIZONTAL(j)` (16), clc797.h.
        pub const VIEWPORT_STRIDE: u32 = 32;
        pub const VIEWPORT_CLIP_STRIDE: u32 = 16;
        /// The most viewports a draw has (maxViewports).
        pub const VIEWPORTS: usize = 16;
        /// `SET_VIEWPORT_CLIP_HORIZONTAL(0)` - then VERTICAL, MIN_Z,
        /// MAX_Z, four consecutive.
        pub const SET_VIEWPORT_CLIP_HORIZONTAL: u32 = 0x0c00;

        /// The four `SET_VIEWPORT_CLIP_*` words for a Vulkan viewport
        /// `[x, y, width, height, min_depth, max_depth]`: the rectangle
        /// from the smaller edge to the larger, and the depth range low
        /// to high. A negative height is a flipped viewport (Vulkan 1.1,
        /// and what DXVK gives every Direct3D draw, y at the bottom):
        /// its scale is negative, but the clip is still the rectangle it
        /// covers. Taken as `height as u32` a negative height became 0,
        /// a clip with no rows, and every triangle was clipped away.
        /// NVK computes it the same way (min/max of y and y + height).
        pub fn viewport_clip(v: [f32; 6]) -> [u32; 4] {
            let [x, y, w, h, near, far] = v;
            let floor = |f: f32| -> u32 { if f <= 0.0 { 0 } else { (f as u32).min(0xffff) } };
            let ceil = |f: f32| -> u32 {
                if f <= 0.0 { return 0 }
                let t = f as u32;
                (if (t as f32) < f { t + 1 } else { t }).min(0xffff)
            };
            let (x0, x1) = if w < 0.0 { (x + w, x) } else { (x, x + w) };
            let (y0, y1) = if h < 0.0 { (y + h, y) } else { (y, y + h) };
            let (left, right) = (floor(x0), ceil(x1));
            let (top, bottom) = (floor(y0), ceil(y1));
            let (lo, hi) = if far < near { (far, near) } else { (near, far) };
            [left | (right.saturating_sub(left) << 16),
             top | (bottom.saturating_sub(top) << 16),
             lo.to_bits(), hi.to_bits()]
        }
        /// `SET_VERTEX_ATTRIBUTE_A(i)`, stride 4 - one INC burst
        /// covers all sixteen.
        pub const SET_VERTEX_ATTRIBUTE_A: u32 = 0x1160;
        pub const ATTRIBUTES: usize = 16;
        /// stream 0, source ACTIVE, offset 0, R32_G32_B32 (2 in
        /// 26:21), NUM_FLOAT (7 in 29:27).
        pub const ATTRIBUTE_VEC3_FLOAT: u32 = (2 << 21) | (7 << 27);
        /// source INACTIVE (bit 6), R32_G32_B32_A32 (1), NUM_FLOAT -
        /// the shape the reference driver gives every unused slot, and
        /// the default-vector word above gives it (0,0,0,1) to read.
        pub const ATTRIBUTE_INACTIVE: u32 = (1 << 6) | (1 << 21) | (7 << 27);
        /// `SET_VERTEX_STREAM_A_FORMAT(j)`, stride 16; LOCATION_A and
        /// LOCATION_B right behind each. stride in 11:0, ENABLE bit 12.
        pub const SET_VERTEX_STREAM_A_FORMAT: u32 = 0x1c00;
        pub const STREAM_STRIDE: u32 = 16;
        pub const STREAMS: usize = 32;
        pub const STREAM_VEC3: u32 = 12 | (1 << 12);
        /// `SET_VERTEX_STREAM_SIZE_A(j)`, stride 8 - hi then lo.
        pub const SET_VERTEX_STREAM_SIZE_A: u32 = 0x0600;
        /// `SET_VERTEX_STREAM_INSTANCE_A(i)`, stride 4 - zero is
        /// per-vertex.
        pub const SET_VERTEX_STREAM_INSTANCE_A: u32 = 0x1880;
        /// `SET_VERTEX_STREAM_A_FREQUENCY(j)`, stride 16 - the
        /// reference stream sets 1 explicitly for the live stream.
        pub const SET_VERTEX_STREAM_A_FREQUENCY: u32 = 0x1c0c;
        /// `SET_PIPELINE_SHADER(j)`, stride 64. ENABLE bit 0, TYPE in
        /// 7:4: VERTEX is 1 and PIXEL is 5, and the reference driver
        /// uses the type as the slot index too.
        pub const SET_PIPELINE_SHADER: u32 = 0x2000;
        pub const PIPELINE_STRIDE: u32 = 64;
        pub const VERTEX_SLOT: u32 = 1;
        pub const PIXEL_SLOT: u32 = 5;
        /// `SET_PIPELINE_REGISTER_COUNT(j)` at +0xc, then BINDING,
        /// PROGRAM_ADDRESS_A, PROGRAM_ADDRESS_B, PREFETCH - five
        /// consecutive methods from +0xc to +0x1c.
        pub const PIPELINE_REGISTER_COUNT_AT: u32 = 0x200c;
        /// The bind groups the reference driver assigns.
        pub const VERTEX_BINDING: u32 = 0;
        pub const PIXEL_BINDING: u32 = 4;
        /// The geometry stage: SET_PIPELINE_SHADER type 4 at slot 4 (NVK
        /// maps index to type), bind group 3 (nvk_pipeline_bind_group).
        pub const GEOMETRY_SLOT: u32 = 4;
        pub const GEOMETRY_BINDING: u32 = 3;
        /// `SET_RT_LAYER`: V (15:0), and CONTROL (16) - 0 V selects the
        /// layer, 1 the last stage before the rasterizer does
        /// (GEOMETRY_SHADER_SELECTS_LAYER, which NVK sets when that
        /// stage writes the layer, a vertex shader included).
        pub const SET_RT_LAYER: u32 = 0x15cc;
        pub const RT_LAYER_FROM_SHADER: u32 = 1 << 16;
        /// `SET_PRIMITIVE_TOPOLOGY` - V_TRIANGLELIST is 4.
        pub const SET_PRIMITIVE_TOPOLOGY: u32 = 0x1970;
        pub const TRIANGLELIST: u32 = 4;
        /// `SET_DRAW_CONTROL_A` - topology TRIANGLES (4 in 3:0),
        /// everything FIRST/NORMAL, INSTANCE_ITERATE_ENABLE bit 9.
        /// `_B` behind it is the instance count.
        pub const SET_DRAW_CONTROL_A: u32 = 0x0260;
        pub const DRAW_CONTROL_TRIANGLES: u32 = 4 | (1 << 9);
        /// `DRAW_VERTEX_ARRAY_BEGIN_END_A` - first vertex; `_B` is the
        /// count, and writing it is what starts the draw.
        pub const DRAW_VERTEX_ARRAY_BEGIN_END_A: u32 = 0x0270;
        /// `DRAW_INDEX_BUFFER_BEGIN_END_A` - first index; `_B` the
        /// count. Right behind SET_DRAW_CONTROL_A/_B, so NVK writes
        /// all four in one burst (nvk_mme_build_draw_indexed_loop).
        pub const DRAW_INDEX_BUFFER_BEGIN_END_A: u32 = 0x0268;
        /// `SET_INDEX_BUFFER_A`/`_B` - the index buffer's address, high
        /// then low; `SET_INDEX_BUFFER_SIZE_A`/`_B` its size in bytes
        /// (Turing on), and `SET_INDEX_BUFFER_E` the index size: one
        /// byte 0, two 1, four 2.
        pub const SET_INDEX_BUFFER_A: u32 = 0x17c8;
        pub const SET_INDEX_BUFFER_SIZE_A: u32 = 0x0238;
        pub const SET_INDEX_BUFFER_E: u32 = 0x17d8;
        pub const INDEX_SIZE_ONE_BYTE: u32 = 0;
        pub const INDEX_SIZE_TWO_BYTES: u32 = 1;
        pub const INDEX_SIZE_FOUR_BYTES: u32 = 2;
        /// `SET_GLOBAL_BASE_VERTEX_INDEX` - added to every index before
        /// the fetch - and `SET_GLOBAL_BASE_INSTANCE_INDEX` behind it;
        /// `SET_VERTEX_ID_BASE`, the base the vertex ID counts from.
        /// NVK sets the first two to the draw's vertex offset
        /// (nvk_mme_build_set_draw_params).
        pub const SET_GLOBAL_BASE_VERTEX_INDEX: u32 = 0x1434;
        pub const SET_VERTEX_ID_BASE: u32 = 0x1118;
        /// `SET_DA_PRIMITIVE_RESTART` - enable - and `_INDEX` behind it.
        pub const SET_DA_PRIMITIVE_RESTART: u32 = 0x1644;
        /// `OGL_SET_CULL` - enable - then `OGL_SET_FRONT_FACE` (CW
        /// 0x900, CCW 0x901) and `OGL_SET_CULL_FACE` (FRONT 0x404, BACK
        /// 0x405, both 0x408). With the window origin upper left, as
        /// here, NVK passes Vulkan's front face straight through
        /// (vk_to_nv9097_front_face).
        pub const OGL_SET_CULL: u32 = 0x1918;
        /// `SET_API_MANDATED_EARLY_Z` (clc797.h): bit 0 ENABLE.
        pub const SET_API_MANDATED_EARLY_Z: u32 = 0x0210;
        pub const FRONT_FACE_CW: u32 = 0x900;
        pub const FRONT_FACE_CCW: u32 = 0x901;
        pub const CULL_FRONT: u32 = 0x404;
        pub const CULL_BACK: u32 = 0x405;
        pub const CULL_FRONT_AND_BACK: u32 = 0x408;

        /// The texture plumbing, from clc797.h.
        pub const SET_TEX_SAMPLER_POOL_A: u32 = 0x155c;
        pub const SET_TEX_HEADER_POOL_A: u32 = 0x1574;
        pub const INVALIDATE_SAMPLER_CACHE_NO_WFI: u32 = 0x1424;
        pub const INVALIDATE_TEXTURE_HEADER_CACHE_NO_WFI: u32 = 0x1428;
        /// The texture data cache, all lines, after the engine has
        /// gone idle (clc797.h): what a copy wrote is what a sample
        /// then reads.
        pub const INVALIDATE_TEXTURE_DATA_CACHE: u32 = 0x1338;
        pub const INVALIDATE_TEXTURE_DATA_CACHE_NO_WFI: u32 = 0x1288;
        pub const WAIT_FOR_IDLE: u32 = 0x0110;
        /// The shader caches, without waiting; bit 12 the constant
        /// cache, so a descriptor rewritten between submissions is
        /// read fresh (clc797.h).
        pub const INVALIDATE_SHADER_CACHES_NO_WFI: u32 = 0x0da4;
        pub const INVALIDATE_CONSTANT: u32 = 1 << 12;
        /// Bit 0, the instruction cache, with the constant cache: every
        /// program's code lands at the same card addresses in its own
        /// space, and a compute grid's code sits where the next
        /// program's vertex shader header goes. A D3D11 program run
        /// after a compute program faulted with 'Illegal Instruction
        /// Encoding' (2026-12-23); graphics never dropped the instruction
        /// cache - only a QMD did. Now each command buffer starts by
        /// dropping it.
        ///
        /// And bit 4, GLOBAL_DATA: shaders that write no buffer load
        /// through the SM's L1 (LDG.E.CONSTANT), so what the processor
        /// rewrote between submissions must not be met in a line kept
        /// from the last one (2026-12-27).
        pub const INVALIDATE_INSTRUCTION_AND_CONSTANT: u32 = 1 | (1 << 4) | (1 << 12);
        /// `INVALIDATE_SHADER_CACHES` (0x021c, clc797.h), which waits for
        /// the engine to idle first, with DATA (4) and FLUSH_DATA (2):
        /// what the shaders stored - storage buffers, storage images,
        /// texel buffers - written out of the SMs' L1 and the lines
        /// dropped, so a later draw or grid reads it (NVK's
        /// NVK_BARRIER_FLUSH_SHADER_DATA, for SHADER_STORAGE_WRITE).
        pub const INVALIDATE_SHADER_CACHES: u32 = 0x021c;
        pub const FLUSH_SHADER_DATA: u32 = (1 << 4) | (1 << 2);
        pub const SET_SAMPLER_BINDING: u32 = 0x1234;
        pub const SET_CONSTANT_BUFFER_SELECTOR_A: u32 = 0x2380;
        /// Words written into the selected constant buffer from the
        /// command stream itself, in order with the draws around them:
        /// the offset, then data, each word advancing it (clc797.h).
        pub const LOAD_CONSTANT_BUFFER_OFFSET: u32 = 0x238c;
        pub const LOAD_CONSTANT_BUFFER: u32 = 0x2390;
        /// `BIND_GROUP_CONSTANT_BUFFER(g)`, stride 32: VALID bit 0,
        /// SHADER_SLOT in 8:4. Group 4 is the pixel stage.
        pub const BIND_GROUP_CONSTANT_BUFFER: u32 = 0x2410;
        pub const BIND_GROUP_STRIDE: u32 = 32;
        /// A vec2 of floats: R32_G32 is 4 in 26:21, NUM_FLOAT 7.
        pub const ATTRIBUTE_VEC2_FLOAT: u32 = (4 << 21) | (7 << 27);
        /// The blend: per-target enables at 0x1360, the equation at
        /// 0x1340 - op, colour source and dest coefficients, alpha
        /// op and alpha source consecutive, alpha dest apart at
        /// 0x1358. OGL encodings: FUNC_ADD 0x8006, ONE 0x4001,
        /// SRC_ALPHA 0x4302, ONE_MINUS_SRC_ALPHA 0x4303.
        pub const SET_BLEND: u32 = 0x1360;
        pub const SET_BLEND_COLOR_OP: u32 = 0x1340;
        pub const SET_BLEND_ALPHA_DEST_COEFF: u32 = 0x1358;
        pub const BLEND_ADD: u32 = 0x8006;
        pub const BLEND_ONE: u32 = 0x4001;
        pub const BLEND_SRC_ALPHA: u32 = 0x4302;
        pub const BLEND_ONE_MINUS_SRC_ALPHA: u32 = 0x4303;
        /// The blend constant: four consecutive methods, red first,
        /// each a float. A weight the draw carries rather than one
        /// the pixels carry, which is how a whole opaque surface is
        /// made to show what is behind it.
        pub const SET_BLEND_CONST_RED: u32 = 0x131c;
        pub const BLEND_CONSTANT_ALPHA: u32 = 0xC003;
        pub const BLEND_ONE_MINUS_CONSTANT_ALPHA: u32 = 0xC004;

        /// How a draw meets what the target already holds.
        #[derive(Clone, Copy, PartialEq)]
        pub enum Blend {
            /// Opaque. The blend unit is explicitly disabled.
            Off,
            /// Source-over by the drawn pixel's own alpha - for a
            /// texture that carries a mask, like a glyph or a cursor.
            Alpha,
            /// Source-over by a constant weight, so an opaque surface
            /// shows what is behind it. The float is the weight.
            Constant(f32),
            /// Source-over by the drawn pixel's own alpha, for colours
            /// that were multiplied by it already: the colour is added
            /// whole and what is behind it kept by what the alpha
            /// leaves. How Windows blends a window that is see-through
            /// in places - a menu's rounded corners, a shadow - and the
            /// form such a window's pixels are in.
            Premultiplied,
        }

        impl Blend {
            fn emit(self, m: &mut impl FnMut(u32, &[u32])) {
                m(SET_BLEND, &[(self != Blend::Off) as u32]);
                match self {
                    Blend::Off => {}
                    Blend::Alpha => {
                        m(SET_BLEND_COLOR_OP,
                          &[BLEND_ADD, BLEND_SRC_ALPHA,
                            BLEND_ONE_MINUS_SRC_ALPHA, BLEND_ADD,
                            BLEND_ONE]);
                        m(SET_BLEND_ALPHA_DEST_COEFF,
                          &[BLEND_ONE_MINUS_SRC_ALPHA]);
                    }
                    Blend::Constant(a) => {
                        m(SET_BLEND_CONST_RED,
                          &[a.to_bits(), a.to_bits(), a.to_bits(),
                            a.to_bits()]);
                        m(SET_BLEND_COLOR_OP,
                          &[BLEND_ADD, BLEND_CONSTANT_ALPHA,
                            BLEND_ONE_MINUS_CONSTANT_ALPHA, BLEND_ADD,
                            BLEND_ONE]);
                        m(SET_BLEND_ALPHA_DEST_COEFF,
                          &[BLEND_ONE_MINUS_CONSTANT_ALPHA]);
                    }
                    Blend::Premultiplied => {
                        m(SET_BLEND_COLOR_OP,
                          &[BLEND_ADD, BLEND_ONE,
                            BLEND_ONE_MINUS_SRC_ALPHA, BLEND_ADD,
                            BLEND_ONE]);
                        m(SET_BLEND_ALPHA_DEST_COEFF,
                          &[BLEND_ONE_MINUS_SRC_ALPHA]);
                    }
                }
            }
        }

        /// Everything one textured quad needs named, over and above
        /// what the triangle taught us.
        #[derive(Clone, Copy)]
        pub struct TexturedQuad {
            pub class_engine: u32,
            pub target: ClearTarget,
            pub width: u32,
            pub height: u32,
            pub zero_va: u64,
            /// Six vertices of (x, y, u, v), stride 16.
            pub vertex_buffer_va: u64,
            pub vs_va: u64,
            pub vs_registers: u32,
            pub vs_prefetch: u32,
            pub fs_va: u64,
            pub fs_registers: u32,
            pub fs_prefetch: u32,
            /// The pools, 32 bytes per entry, and how many entries.
            pub tic_pool_va: u64,
            pub tsc_pool_va: u64,
            /// The 256-byte buffer whose first word is the texture
            /// handle - tic index | tsc index << 20 - bound at the
            /// slot the shader's own cbuf map names.
            pub descriptor_va: u64,
            pub descriptor_slot: u32,
            /// The pools' MAXIMUM_INDEX: highest valid entry.
            pub tic_limit: u32,
            /// How the drawn pixels meet what the target holds.
            pub blend: Blend,
            /// How many vertices to draw - six for one quad, more
            /// for a batch of them sharing this texture and state.
            /// Batching is why the chrome of five panes costs one
            /// draw rather than fifteen.
            pub vertices: u32,
            pub semaphore_va: u64,
            pub payload: u32,
            /// The only part of the target it may touch (x, y, width,
            /// height); None, all of it.
            pub scissor: Option<[u32; 4]>,
        }

        /// The textured quad's stream. The same movements as the
        /// triangle's, plus the texture: pools named and their caches
        /// invalidated, the descriptor buffer bound to the pixel
        /// stage, a second vertex attribute, six vertices.
        pub fn textured(t: &TexturedQuad) -> ::alloc::vec::Vec<u32> {
            let mut w: ::alloc::vec::Vec<u32> =
                ::alloc::vec::Vec::with_capacity(256);
            let mut m = |method: u32, data: &[u32]| {
                w.push(header(method, data.len() as u32, GR_SUBCHANNEL));
                w.extend_from_slice(data);
            };

            // ---- the ground, as the triangle laid it -----------------
            m(SET_OBJECT, &[t.class_engine]);
            m(CHECK_SPH_VERSION, &[SPH_VERSION]);
            m(SET_RENDER_ENABLE_C, &[1]);
            m(GR_SET_RENDER_ENABLE_OVERRIDE, &[GR_OVERRIDE_ALWAYS]);
            m(SET_WINDOW_ORIGIN, &[0]);
            m(SET_WINDOW_OFFSET_X, &[0, 0]);
            m(SET_VIEWPORT_PIXEL, &[0]);
            m(SET_VIEWPORT_SCALE_OFFSET, &[1]);
            m(SET_VIEWPORT_CLIP_CONTROL, &[VIEWPORT_CLIP_CONTROL]);
            m(SET_PRIMITIVE_TOPOLOGY_CONTROL, &[1]);
            m(SET_CT_MRT_ENABLE, &[1]);
            m(SET_ANTI_ALIAS_ENABLE, &[1]);
            m(GR_SET_ANTI_ALIAS, &[0]);
            m(SET_SHADER_LOCAL_MEMORY_WINDOW, &[LOCAL_MEMORY_WINDOW]);
            m(SET_ATTRIBUTE_DEFAULT, &[ATTRIBUTE_DEFAULT]);
            m(SET_VERTEX_STREAM_SUBSTITUTE_A,
              &[(t.zero_va >> 32) as u32, t.zero_va as u32]);
            for i in 0..16u32 {
                m(SET_SCISSOR_ENABLE + i * SCISSOR_STRIDE, &[0]);
            }
            if let Some([x, y, sw, sh]) = t.scissor {
                m(SET_SCISSOR_ENABLE, &[1, x | (x + sw) << 16, y | (y + sh) << 16]);
            }
            for s in 1..STREAMS as u32 {
                m(SET_VERTEX_STREAM_A_FORMAT + s * STREAM_STRIDE, &[0]);
            }

            // ---- the texture -----------------------------------------
            m(SET_TEX_HEADER_POOL_A,
              &[(t.tic_pool_va >> 32) as u32, t.tic_pool_va as u32,
                t.tic_limit]);
            m(SET_TEX_SAMPLER_POOL_A,
              &[(t.tsc_pool_va >> 32) as u32, t.tsc_pool_va as u32, 0]);
            m(INVALIDATE_TEXTURE_HEADER_CACHE_NO_WFI, &[0]);
            m(INVALIDATE_SAMPLER_CACHE_NO_WFI, &[0]);
            m(SET_SAMPLER_BINDING, &[0]);
            m(SET_CONSTANT_BUFFER_SELECTOR_A,
              &[256,
                (t.descriptor_va >> 32) as u32,
                t.descriptor_va as u32]);
            m(BIND_GROUP_CONSTANT_BUFFER
              + PIXEL_BINDING * BIND_GROUP_STRIDE,
              &[1 | (t.descriptor_slot << 4)]);

            // ---- the blend -------------------------------------------
            t.blend.emit(&mut m);

            // ---- the target ------------------------------------------
            m(GR_SET_SURFACE_CLIP,
              &[t.width << 16, t.height << 16]);
            m(GR_SET_CT_SELECT, &[1]);
            m(GR_SET_COLOR_TARGET,
              &[(t.target.va >> 32) as u32 & 0xff,
                t.target.va as u32,
                t.target.pitch,
                t.target.height,
                GR_FORMAT_A8R8G8B8,
                GR_LAYOUT_PITCH,
                1, 0, 0]);
            m(GR_SET_ZT_SELECT, &[0]);

            // ---- the viewport ----------------------------------------
            let half_w = (t.width as f32) / 2.0;
            let half_h = (t.height as f32) / 2.0;
            m(SET_VIEWPORT_SCALE_X,
              &[half_w.to_bits(), half_h.to_bits(), 1.0f32.to_bits(),
                half_w.to_bits(), half_h.to_bits(), 0.0f32.to_bits()]);
            m(SET_VIEWPORT_CLIP_HORIZONTAL,
              &[t.width << 16, t.height << 16,
                0.0f32.to_bits(), 1.0f32.to_bits()]);

            // ---- the shaders -----------------------------------------
            for slot in [2u32, 3, 4] {
                m(SET_PIPELINE_SHADER + slot * PIPELINE_STRIDE,
                  &[slot << 4]);
            }
            for (slot, binding, va, registers, prefetch) in [
                (VERTEX_SLOT, VERTEX_BINDING, t.vs_va, t.vs_registers,
                 t.vs_prefetch),
                (PIXEL_SLOT, PIXEL_BINDING, t.fs_va, t.fs_registers,
                 t.fs_prefetch),
            ] {
                m(SET_PIPELINE_SHADER + slot * PIPELINE_STRIDE,
                  &[1 | (slot << 4)]);
                m(PIPELINE_REGISTER_COUNT_AT + slot * PIPELINE_STRIDE,
                  &[registers, binding,
                    (va >> 32) as u32 & 0xff, va as u32, prefetch]);
            }

            // ---- the vertices: position and coordinate ---------------
            let mut attributes = [ATTRIBUTE_INACTIVE; ATTRIBUTES];
            attributes[0] = ATTRIBUTE_VEC2_FLOAT;
            attributes[1] = (8 << 7) | ATTRIBUTE_VEC2_FLOAT;
            m(SET_VERTEX_ATTRIBUTE_A, &attributes);
            m(SET_VERTEX_STREAM_A_FORMAT,
              &[16 | (1 << 12),
                (t.vertex_buffer_va >> 32) as u32,
                t.vertex_buffer_va as u32]);
            m(SET_VERTEX_STREAM_SIZE_A, &[0, t.vertices * 16]);
            m(SET_VERTEX_STREAM_INSTANCE_A, &[0]);
            m(SET_VERTEX_STREAM_A_FREQUENCY, &[1]);

            // ---- the vertices, and the signature ---------------------
            m(SET_PRIMITIVE_TOPOLOGY, &[TRIANGLELIST]);
            m(SET_DRAW_CONTROL_A, &[DRAW_CONTROL_TRIANGLES, 1]);
            m(DRAW_VERTEX_ARRAY_BEGIN_END_A, &[0, t.vertices]);
            m(GR_REPORT_SEMAPHORE_A,
              &[(t.semaphore_va >> 32) as u32 & 0xff,
                t.semaphore_va as u32,
                t.payload,
                GR_REPORT_D_RELEASE_ONE_WORD]);
            w
        }

        /// A flat-coloured quad: position and colour per vertex,
        /// interpolated across the face. The wallpaper and every
        /// piece of window chrome is one of these.
        pub struct ColouredQuad {
            pub class_engine: u32,
            pub target: ClearTarget,
            pub width: u32,
            pub height: u32,
            pub zero_va: u64,
            /// Six vertices of (x, y, r, g, b), stride 20.
            pub vertex_buffer_va: u64,
            pub vs_va: u64,
            pub vs_registers: u32,
            pub vs_prefetch: u32,
            pub fs_va: u64,
            pub fs_registers: u32,
            pub fs_prefetch: u32,
            pub blend: Blend,
            /// How many vertices to draw - six for one quad, more for
            /// a batch sharing this state.
            pub vertices: u32,
            pub semaphore_va: u64,
            pub payload: u32,
            /// The only part of the target it may touch (x, y, width,
            /// height); None, all of it.
            pub scissor: Option<[u32; 4]>,
        }

        /// The coloured quad's stream: the textured quad's shape
        /// with no texture to name - a vec3 of colour where the
        /// coordinate was, stride 20.
        pub fn coloured(t: &ColouredQuad) -> ::alloc::vec::Vec<u32> {
            let mut w: ::alloc::vec::Vec<u32> =
                ::alloc::vec::Vec::with_capacity(256);
            let mut m = |method: u32, data: &[u32]| {
                w.push(header(method, data.len() as u32, GR_SUBCHANNEL));
                w.extend_from_slice(data);
            };

            m(SET_OBJECT, &[t.class_engine]);
            m(CHECK_SPH_VERSION, &[SPH_VERSION]);
            m(SET_RENDER_ENABLE_C, &[1]);
            m(GR_SET_RENDER_ENABLE_OVERRIDE, &[GR_OVERRIDE_ALWAYS]);
            m(SET_WINDOW_ORIGIN, &[0]);
            m(SET_WINDOW_OFFSET_X, &[0, 0]);
            m(SET_VIEWPORT_PIXEL, &[0]);
            m(SET_VIEWPORT_SCALE_OFFSET, &[1]);
            m(SET_VIEWPORT_CLIP_CONTROL, &[VIEWPORT_CLIP_CONTROL]);
            m(SET_PRIMITIVE_TOPOLOGY_CONTROL, &[1]);
            m(SET_CT_MRT_ENABLE, &[1]);
            m(SET_ANTI_ALIAS_ENABLE, &[1]);
            m(GR_SET_ANTI_ALIAS, &[0]);
            m(SET_SHADER_LOCAL_MEMORY_WINDOW, &[LOCAL_MEMORY_WINDOW]);
            m(SET_ATTRIBUTE_DEFAULT, &[ATTRIBUTE_DEFAULT]);
            m(SET_VERTEX_STREAM_SUBSTITUTE_A,
              &[(t.zero_va >> 32) as u32, t.zero_va as u32]);
            for i in 0..16u32 {
                m(SET_SCISSOR_ENABLE + i * SCISSOR_STRIDE, &[0]);
            }
            if let Some([x, y, sw, sh]) = t.scissor {
                m(SET_SCISSOR_ENABLE, &[1, x | (x + sw) << 16, y | (y + sh) << 16]);
            }
            for s in 1..STREAMS as u32 {
                m(SET_VERTEX_STREAM_A_FORMAT + s * STREAM_STRIDE, &[0]);
            }

t.blend.emit(&mut m);
            m(GR_SET_SURFACE_CLIP,
              &[t.width << 16, t.height << 16]);
            m(GR_SET_CT_SELECT, &[1]);
            m(GR_SET_COLOR_TARGET,
              &[(t.target.va >> 32) as u32 & 0xff,
                t.target.va as u32,
                t.target.pitch,
                t.target.height,
                GR_FORMAT_A8R8G8B8,
                GR_LAYOUT_PITCH,
                1, 0, 0]);
            m(GR_SET_ZT_SELECT, &[0]);

            let half_w = (t.width as f32) / 2.0;
            let half_h = (t.height as f32) / 2.0;
            m(SET_VIEWPORT_SCALE_X,
              &[half_w.to_bits(), half_h.to_bits(), 1.0f32.to_bits(),
                half_w.to_bits(), half_h.to_bits(), 0.0f32.to_bits()]);
            m(SET_VIEWPORT_CLIP_HORIZONTAL,
              &[t.width << 16, t.height << 16,
                0.0f32.to_bits(), 1.0f32.to_bits()]);

            for slot in [2u32, 3, 4] {
                m(SET_PIPELINE_SHADER + slot * PIPELINE_STRIDE,
                  &[slot << 4]);
            }
            for (slot, binding, va, registers, prefetch) in [
                (VERTEX_SLOT, VERTEX_BINDING, t.vs_va, t.vs_registers,
                 t.vs_prefetch),
                (PIXEL_SLOT, PIXEL_BINDING, t.fs_va, t.fs_registers,
                 t.fs_prefetch),
            ] {
                m(SET_PIPELINE_SHADER + slot * PIPELINE_STRIDE,
                  &[1 | (slot << 4)]);
                m(PIPELINE_REGISTER_COUNT_AT + slot * PIPELINE_STRIDE,
                  &[registers, binding,
                    (va >> 32) as u32 & 0xff, va as u32, prefetch]);
            }

            // Position vec2 at 0, colour vec3 at 8 - R32_G32_B32's
            // width code is 2.
            let mut attributes = [ATTRIBUTE_INACTIVE; ATTRIBUTES];
            attributes[0] = ATTRIBUTE_VEC2_FLOAT;
            attributes[1] = (8 << 7) | (2 << 21) | (7 << 27);
            m(SET_VERTEX_ATTRIBUTE_A, &attributes);
            m(SET_VERTEX_STREAM_A_FORMAT,
              &[20 | (1 << 12),
                (t.vertex_buffer_va >> 32) as u32,
                t.vertex_buffer_va as u32]);
            m(SET_VERTEX_STREAM_SIZE_A, &[0, t.vertices * 20]);
            m(SET_VERTEX_STREAM_INSTANCE_A, &[0]);
            m(SET_VERTEX_STREAM_A_FREQUENCY, &[1]);

            m(SET_PRIMITIVE_TOPOLOGY, &[TRIANGLELIST]);
            m(SET_DRAW_CONTROL_A, &[DRAW_CONTROL_TRIANGLES, 1]);
            m(DRAW_VERTEX_ARRAY_BEGIN_END_A, &[0, t.vertices]);
            m(GR_REPORT_SEMAPHORE_A,
              &[(t.semaphore_va >> 32) as u32 & 0xff,
                t.semaphore_va as u32,
                t.payload,
                GR_REPORT_D_RELEASE_ONE_WORD]);
            w
        }

        /// Everything one triangle needs named.
        pub struct Triangle {
            pub class_engine: u32,
            pub target: ClearTarget,
            /// Viewport and clip, in pixels. The target's own size for
            /// an offscreen draw; the panel's for the visible one.
            pub width: u32,
            pub height: u32,
            /// A zeroed, mapped page for the stream substitute.
            pub zero_va: u64,
            pub vertex_buffer_va: u64,
            pub vertex_bytes: u32,
            /// Where each shader's 128-byte header sits; the code
            /// follows it. Register counts and prefetch sizes come
            /// from the compiled shaders.
            pub vs_va: u64,
            pub vs_registers: u32,
            pub vs_prefetch: u32,
            pub fs_va: u64,
            pub fs_registers: u32,
            pub fs_prefetch: u32,
            pub semaphore_va: u64,
            pub payload: u32,
        }

        /// The whole stream, in five movements: ground state, target,
        /// viewport, shaders and vertices, then the draw and the
        /// semaphore ordered behind it.
        /// One draw, described the way a pipeline and a draw call
        /// describe it: the target and viewport, the vertex stream's
        /// stride and the attributes read from it (encoded with
        /// `attribute`, `ATTRIBUTE_INACTIVE` for the rest), the two
        /// shaders, the topology, which vertices, and the semaphore
        /// released behind it. `Triangle` is the boot's fixed case of it.
        pub struct Draw<'a> {
            pub class_engine: u32,
            /// The colour targets and the zeta target (`depth::Targets`):
            /// each colour target's surface, format, MEMORY word -
            /// GR_LAYOUT_PITCH for a pitch-linear one, its `pitch` bytes a
            /// row, or a block-linear one's block size, its `pitch` its
            /// width in texels - and layers; a zeta target binds beside
            /// block-linear colour targets only (see `depth`).
            pub targets: super::super::depth::Targets,
            /// How the pixels meet the colour targets: blending, write
            /// masks, the logic op, alpha to coverage, the sample mask,
            /// and where the targets' samples are in a pixel.
            pub blend: super::super::blend::Blend,
            /// The targets' size in pixels: the surface clip.
            pub width: u32,
            pub height: u32,
            /// x, y, width, height, minimum and maximum depth.
            pub viewport: [f32; 6],
            /// The depth and stencil tests, bias, clamp and clip.
            pub depth: super::super::depth::Depth,
            /// The scissor rectangle (x, y, width, height); None, off.
            pub scissor: Option<[u32; 4]>,
            /// Viewports 1 to 15 with their scissors, for a shader that
            /// writes VIEWPORT_INDEX: each slot programmed as the first.
            pub more_viewports: &'a [([f32; 6], Option<[u32; 4]>)],
            pub zero_va: u64,
            /// The vertex streams, by binding number; stream 0 is always
            /// set (as nothing when the list is empty), the rest only
            /// when given.
            pub streams: &'a [Stream],
            pub attributes: [u32; ATTRIBUTES],
            pub vs_va: u64,
            pub vs_registers: u32,
            pub vs_prefetch: u32,
            pub fs_va: u64,
            pub fs_registers: u32,
            pub fs_prefetch: u32,
            /// The geometry shader, if there is one: where its code is,
            /// its registers, its prefetch.
            pub gs: Option<(u64, u32, u32)>,
            /// The last stage before the rasterizer writes the layer:
            /// SET_RT_LAYER takes it from the shader.
            pub layer_from_shader: bool,
            /// SET_PRIMITIVE_TOPOLOGY's value and SET_DRAW_CONTROL_A's
            /// topology field, which number the same shapes differently.
            pub topology: u32,
            pub draw_topology: u32,
            pub first_vertex: u32,
            pub vertex_count: u32,
            /// How many instances, and the first one's index.
            pub instances: (u32, u32),
            /// An indexed draw: the index buffer and which indices -
            /// `first_vertex` and `vertex_count` are then unused.
            pub index: Option<Index>,
            /// Primitive restart: an all-ones index of the index size
            /// starts a new strip.
            pub restart: bool,
            /// The pixel shader runs after the depth and stencil tests,
            /// whatever it does (SPIR-V's EarlyFragmentTests, D3D's
            /// [earlydepthstencil]): SET_API_MANDATED_EARLY_Z, which NVK
            /// sets from the shader per pipeline. Without it a pixel
            /// shader that stores to memory is run before the tests.
            pub early_z: bool,
            /// Culling: which faces (CULL_*, None for none) and which
            /// winding is the front (FRONT_FACE_*).
            pub cull: Option<u32>,
            pub front_face: u32,
            pub semaphore_va: u64,
            pub payload: u32,
            /// The texture pools and the descriptor sets, when the
            /// shaders sample.
            pub textures: Option<Textures>,
        }

        /// One vertex stream: where, how many bytes may be read, the
        /// stride, and the instance divisor (zero: per vertex).
        #[derive(Clone, Copy, Default, PartialEq, Debug)]
        pub struct Stream {
            pub va: u64,
            pub bytes: u32,
            pub stride: u32,
            pub divisor: u32,
        }

        /// An index buffer and the indices a draw takes from it.
        #[derive(Clone, Copy, PartialEq, Debug)]
        pub struct Index {
            pub va: u64,
            pub bytes: u32,
            /// INDEX_SIZE_*.
            pub size: u32,
            pub first: u32,
            pub count: u32,
            /// Added to every index (Vulkan's vertexOffset).
            pub base_vertex: i32,
        }

        /// Push constants: `data` written at byte `offset` of the 256
        /// bytes at `va`, by the 3D engine in stream order - so each draw
        /// sees the values pushed before it, however many draws one
        /// command buffer holds.
        pub fn push_constants(class_engine: u32, va: u64, offset: u32,
                              data: &[u32]) -> ::alloc::vec::Vec<u32> {
            load_constants(class_engine, va, PUSH_BYTES, offset, data)
        }

        /// `data` written at byte `offset` of the constant buffer of
        /// `bytes` at `va`, in stream order. `bytes` has to be what the
        /// buffer is bound with: see `draw_params`.
        pub fn load_constants(class_engine: u32, va: u64, bytes: u32, offset: u32,
                              data: &[u32]) -> ::alloc::vec::Vec<u32> {
            let mut w = ::alloc::vec::Vec::with_capacity(8 + data.len() + data.len() / 16);
            w.extend_from_slice(&[
                header(SET_OBJECT, 1, GR_SUBCHANNEL),
                class_engine,
                header(SET_CONSTANT_BUFFER_SELECTOR_A, 3, GR_SUBCHANNEL),
                bytes,
                (va >> 32) as u32,
                va as u32,
            ]);
            // NVK's form: one header, the offset to LOAD_CONSTANT_BUFFER_
            // OFFSET and every data word after it to LOAD_CONSTANT_BUFFER(0).
            w.push(header_once(LOAD_CONSTANT_BUFFER_OFFSET, 1 + data.len() as u32, GR_SUBCHANNEL));
            w.push(offset);
            w.extend_from_slice(data);
            w
        }

        /// The constant buffer slot the vertex shader reads its draw
        /// parameters from: base vertex, base instance, draw index -
        /// NVK's root-table draw words, on a slot of their own here (0
        /// is push constants, 1-4 the sets, 5-15 uniform buffers).
        pub const DRAW_PARAMS_SLOT: u32 = 16;
        /// Its bytes: what it is bound with, and so loaded with.
        pub const DRAW_PARAMS_BYTES: u32 = 256;

        /// A draw's parameters into the constant buffer at `va` (its
        /// 256 bytes), bound to the vertex stage's DRAW_PARAMS_SLOT:
        /// written in stream order like push constants, so each draw
        /// reads its own.
        ///
        /// Loaded through the selector it is bound with, 256 bytes. It
        /// was loaded through push constants' 512 and bound at 256, and
        /// on the card a draw behind another then changed the parameters
        /// the one before it was still to read: VKSYNC lost exactly the
        /// two indirect draws (loaded and bound at 256) that a direct
        /// draw (loaded at 512) followed, and none that anything else did
        /// (2026-12-28). A load keeps the old values for the draws before
        /// it only in the buffer the card takes it for the same one as.
        pub fn draw_params(class_engine: u32, va: u64, data: &[u32; 3]) -> ::alloc::vec::Vec<u32> {
            let mut w = load_constants(class_engine, va, DRAW_PARAMS_BYTES, 0, data);
            w.push(header(BIND_GROUP_CONSTANT_BUFFER + VERTEX_BINDING * BIND_GROUP_STRIDE, 1, GR_SUBCHANNEL));
            w.push(1 | (DRAW_PARAMS_SLOT << 4));
            w
        }

        /// Words that make the 3D engine drop its cached texels once it
        /// is idle - for after something else wrote what it samples.
        /// The engine is named first: the subchannel may never have
        /// been bound on this channel yet.
        /// The same caches dropped without waiting for the engine: for
        /// the start of a submission, where what changed was written by
        /// the processor before it, not by work still running.
        pub fn invalidate_caches_no_wfi(class_engine: u32) -> [u32; 6] {
            [
                header(SET_OBJECT, 1, GR_SUBCHANNEL),
                class_engine,
                header(INVALIDATE_TEXTURE_DATA_CACHE_NO_WFI, 1, GR_SUBCHANNEL),
                0,
                header(INVALIDATE_SHADER_CACHES_NO_WFI, 1, GR_SUBCHANNEL),
                INVALIDATE_INSTRUCTION_AND_CONSTANT,
            ]
        }

        /// What a barrier on the 3D engine does, as a dependency's masks
        /// ask (vulkan cmd.rs `barrier`).
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct Barrier {
            /// The engine idle first.
            pub wait: bool,
            /// Shader stores flushed out of the SMs' L1, their lines
            /// dropped (INVALIDATE_SHADER_CACHES, which waits for idle).
            pub flush_data: bool,
            /// Cached texels dropped.
            pub texels: bool,
            /// The constant (and instruction, and global data) caches
            /// dropped.
            pub constants: bool,
        }

        impl Barrier {
            /// All of it: the widest barrier, what every barrier did.
            pub const ALL: Barrier = Barrier { wait: true, flush_data: true, texels: true, constants: true };
        }

        /// A barrier's words: one wait at most - the flushing invalidate
        /// when there is data to flush, WAIT_FOR_IDLE otherwise - and the
        /// cache drops after it without waiting again.
        pub fn barrier_words(class_engine: u32, b: Barrier) -> alloc::vec::Vec<u32> {
            let mut w = alloc::vec![header(SET_OBJECT, 1, GR_SUBCHANNEL), class_engine];
            if b.flush_data {
                w.extend_from_slice(&[header(INVALIDATE_SHADER_CACHES, 1, GR_SUBCHANNEL), FLUSH_SHADER_DATA]);
            } else if b.wait {
                w.extend_from_slice(&[header(WAIT_FOR_IDLE, 1, GR_SUBCHANNEL), 0]);
            }
            if b.texels {
                w.extend_from_slice(&[header(INVALIDATE_TEXTURE_DATA_CACHE_NO_WFI, 1, GR_SUBCHANNEL), 0]);
            }
            if b.constants {
                w.extend_from_slice(&[header(INVALIDATE_SHADER_CACHES_NO_WFI, 1, GR_SUBCHANNEL),
                                      INVALIDATE_INSTRUCTION_AND_CONSTANT]);
            }
            w
        }

        /// A barrier on the 3D engine: shader stores flushed and their
        /// lines dropped (waiting for idle), then cached texels dropped,
        /// then the instruction and constant caches.
        pub fn invalidate_texture_data(class_engine: u32) -> [u32; 8] {
            [
                header(SET_OBJECT, 1, GR_SUBCHANNEL),
                class_engine,
                header(INVALIDATE_SHADER_CACHES, 1, GR_SUBCHANNEL),
                FLUSH_SHADER_DATA,
                header(INVALIDATE_TEXTURE_DATA_CACHE, 1, GR_SUBCHANNEL),
                0,
                header(INVALIDATE_SHADER_CACHES_NO_WFI, 1, GR_SUBCHANNEL),
                INVALIDATE_INSTRUCTION_AND_CONSTANT,
            ]
        }

        /// Descriptor sets bound as constant buffers: set `s` at slot
        /// `1 + s` of both stages' groups, the slot a compiled shader's
        /// texture handles are read from.
        pub const SETS: usize = 4;
        /// Slot 0's bytes: the 256 of push constants, then words the
        /// driver keeps there - a compute dispatch's group counts at
        /// 256, dynamic storage buffers' offsets from `DYNAMIC_AT`.
        pub const PUSH_BYTES: u32 = 512;
        pub const DYNAMIC_AT: u32 = 272;
        pub const DYNAMIC_WORDS: usize = 60;
        /// Uniform buffers, each a constant buffer of its own: buffer
        /// `k` at slot `BUFFER_SLOT + k`, up to slot 15 - the highest
        /// NVK ever binds; the class has eighteen, the last two unproven.
        pub const BUFFER_SLOT: u32 = 1 + SETS as u32;
        pub const BUFFERS: usize = 16 - BUFFER_SLOT as usize;

        #[derive(Clone, Copy, PartialEq, Debug)]
        pub struct Textures {
            /// The pools, 32 bytes an entry, and their highest index.
            pub tic_va: u64,
            pub tic_limit: u32,
            pub tsc_va: u64,
            pub tsc_limit: u32,
            /// (card address, bytes) of each bound set; zero bytes, none.
            pub sets: [(u64, u32); SETS],
            /// (card address, bytes) of each uniform buffer; zero, none.
            pub buffers: [(u64, u32); BUFFERS],
            /// The push constants' bytes (`PUSH_BYTES`), bound at slot
            /// 0; zero, none.
            pub push: u64,
            /// Uniform buffers (bit k: buffer k) whose descriptor is null:
            /// bound as invalid, so the shader reads zeros rather than
            /// whatever an earlier draw left in the slot.
            pub null_buffers: u16,
        }

        /// `NVC797_SET_VERTEX_ATTRIBUTE_A` for an active attribute on
        /// stream 0: its byte offset in the vertex (bits 20:7), its
        /// component widths (26:21) and numerical type (29:27), values
        /// from `clc797.h`.
        pub const fn attribute(offset: u32, widths: u32, numerical: u32) -> u32 {
            (offset << 7) | (widths << 21) | (numerical << 27)
        }
        /// The same on stream `stream` (STREAM, bits 4:0).
        pub const fn attribute_on(stream: u32, offset: u32, widths: u32, numerical: u32) -> u32 {
            stream | attribute(offset, widths, numerical)
        }
        /// The same with the first and third components changed places
        /// (SWAP_R_AND_B, bit 31): how a B8G8R8A8 or A2R10G10B10 attribute
        /// is read out of the widths that name it red first.
        pub const ATTRIBUTE_SWAP_R_AND_B: u32 = 1 << 31;
        /// COMPONENT_BIT_WIDTHS, every value the class has but X8B8G8R8,
        /// G8R8 and A8, which no Vulkan vertex format is.
        pub const WIDTHS_R32_G32_B32_A32: u32 = 0x01;
        pub const WIDTHS_R32_G32_B32: u32 = 0x02;
        pub const WIDTHS_R16_G16_B16_A16: u32 = 0x03;
        pub const WIDTHS_R32_G32: u32 = 0x04;
        pub const WIDTHS_R16_G16_B16: u32 = 0x05;
        pub const WIDTHS_R8_G8_B8_A8: u32 = 0x0a;
        pub const WIDTHS_R16_G16: u32 = 0x0f;
        pub const WIDTHS_R32: u32 = 0x12;
        pub const WIDTHS_R8_G8_B8: u32 = 0x13;
        pub const WIDTHS_R8_G8: u32 = 0x18;
        pub const WIDTHS_R16: u32 = 0x1b;
        pub const WIDTHS_R8: u32 = 0x1d;
        pub const WIDTHS_A8B8G8R8: u32 = 0x2f;
        pub const WIDTHS_A2B10G10R10: u32 = 0x30;
        pub const WIDTHS_B10G11R11: u32 = 0x31;
        /// NUMERICAL_TYPE: what the fetch makes of the bits - a
        /// normalised or a scaled one arrives in the shader as a float,
        /// an integer one as the integer, sign- or zero-extended.
        pub const NUM_SNORM: u32 = 0x01;
        pub const NUM_UNORM: u32 = 0x02;
        pub const NUM_SINT: u32 = 0x03;
        pub const NUM_UINT: u32 = 0x04;
        pub const NUM_USCALED: u32 = 0x05;
        pub const NUM_SSCALED: u32 = 0x06;
        pub const NUM_FLOAT: u32 = 0x07;
        /// SET_PRIMITIVE_TOPOLOGY and SET_DRAW_CONTROL_A's topology, by
        /// shape: points, lines, line strip, triangles, strip, fan.
        pub const TOPOLOGY_POINTS: (u32, u32) = (1, 0);
        pub const TOPOLOGY_LINES: (u32, u32) = (2, 1);
        pub const TOPOLOGY_LINE_STRIP: (u32, u32) = (3, 3);
        pub const TOPOLOGY_TRIANGLES: (u32, u32) = (4, 4);
        pub const TOPOLOGY_TRIANGLE_STRIP: (u32, u32) = (5, 5);
        pub const TOPOLOGY_TRIANGLE_FAN: (u32, u32) = (6, 6);
        /// The adjacency shapes, a geometry shader's inputs: the same
        /// numbers in both (cl9097.h's LINELIST_ADJCY 0xa ..
        /// TRIANGLESTRIP_ADJCY 0xd, BEGIN_OP likewise).
        pub const TOPOLOGY_LINES_ADJACENCY: (u32, u32) = (0xa, 0xa);
        pub const TOPOLOGY_LINE_STRIP_ADJACENCY: (u32, u32) = (0xb, 0xb);
        pub const TOPOLOGY_TRIANGLES_ADJACENCY: (u32, u32) = (0xc, 0xc);
        pub const TOPOLOGY_TRIANGLE_STRIP_ADJACENCY: (u32, u32) = (0xd, 0xd);
        /// SET_DRAW_CONTROL_A's INSTANCE_ITERATE, bit 9.
        pub const INSTANCE_ITERATE: u32 = 1 << 9;
        /// SET_VERTEX_STREAM_A_FORMAT's ENABLE, bit 12, beside the
        /// stride in 11:0.
        pub(crate) const STREAM_ENABLE: u32 = 1 << 12;

        /// The boot's triangle: the general draw with three vertices of
        /// one vec3, the target's whole extent, depth zero to one.
        pub fn stream(t: &Triangle) -> ::alloc::vec::Vec<u32> {
            let mut attributes = [ATTRIBUTE_INACTIVE; ATTRIBUTES];
            attributes[0] = ATTRIBUTE_VEC3_FLOAT;
            words(&Draw {
                class_engine: t.class_engine,
                targets: super::super::depth::Targets::new(
                    ClearTarget { va: t.target.va, pitch: t.target.pitch, height: t.target.height },
                    GR_FORMAT_A8R8G8B8, GR_LAYOUT_PITCH, None),
                blend: super::super::blend::Blend::OPAQUE,
                width: t.width,
                height: t.height,
                viewport: [0.0, 0.0, t.width as f32, t.height as f32, 0.0, 1.0],
                depth: super::super::depth::Depth::OFF,
                scissor: None,
                more_viewports: &[],
                zero_va: t.zero_va,
                streams: &[Stream {
                    va: t.vertex_buffer_va, bytes: t.vertex_bytes,
                    stride: STREAM_VEC3 & 0xfff, divisor: 0,
                }],
                attributes,
                vs_va: t.vs_va,
                vs_registers: t.vs_registers,
                vs_prefetch: t.vs_prefetch,
                fs_va: t.fs_va,
                fs_registers: t.fs_registers,
                fs_prefetch: t.fs_prefetch,
                gs: None,
                layer_from_shader: false,
                topology: TRIANGLELIST,
                draw_topology: DRAW_CONTROL_TRIANGLES & 0xf,
                first_vertex: 0,
                vertex_count: 3,
                instances: (1, 0),
                index: None,
                restart: false,
                early_z: false,
                cull: None,
                front_face: FRONT_FACE_CCW,
                semaphore_va: t.semaphore_va,
                payload: t.payload,
                textures: None,
            }, false, true)
        }

        /// The bind groups a draw's constant buffers go to: the vertex
        /// and pixel stages', and the geometry stage's when it has one.
        pub fn bind_groups(geometry: bool) -> &'static [u32] {
            if geometry {
                &[VERTEX_BINDING, GEOMETRY_BINDING, PIXEL_BINDING]
            } else {
                &[VERTEX_BINDING, PIXEL_BINDING]
            }
        }

        /// The state a draw call sets beyond the pipeline's: the vertex
        /// and instance bases, primitive restart, the scissor and the
        /// index buffer. All in one block just before the draw, which is
        /// also how the boot triangle's stream is proven unchanged apart
        /// from it (see the test below).
        pub fn draw_call_state(t: &Draw) -> ::alloc::vec::Vec<u32> {
            let mut w = ::alloc::vec::Vec::with_capacity(24);
            let mut m = |method: u32, data: &[u32]| {
                w.push(header(method, data.len() as u32, GR_SUBCHANNEL));
                w.extend_from_slice(data);
            };
            // The vertex ID is SET_VERTEX_ID_BASE plus the vertex's place
            // in the draw from zero: a vertex array's base is its first
            // vertex, an indexed draw's its vertex offset (state.rs says
            // how the card showed it).
            let base = t.index.map(|i| i.base_vertex as u32).unwrap_or(0);
            let id_base = t.index.map(|i| i.base_vertex as u32).unwrap_or(t.first_vertex);
            m(SET_VERTEX_ID_BASE, &[id_base]);
            m(SET_GLOBAL_BASE_VERTEX_INDEX, &[base, t.instances.1]);
            let all_ones = match t.index.map(|i| i.size) {
                Some(INDEX_SIZE_ONE_BYTE) => 0xff,
                Some(INDEX_SIZE_TWO_BYTES) => 0xffff,
                _ => u32::MAX,
            };
            m(SET_DA_PRIMITIVE_RESTART, &[t.restart as u32, all_ones]);
            m(SET_API_MANDATED_EARLY_Z, &[t.early_z as u32]);
            m(SET_RT_LAYER, &[if t.layer_from_shader { RT_LAYER_FROM_SHADER } else { 0 }]);
            m(OGL_SET_CULL, &[t.cull.is_some() as u32, t.front_face, t.cull.unwrap_or(CULL_BACK)]);
            if let Some([x, y, sw, sh]) = t.scissor {
                m(SET_SCISSOR_ENABLE,
                  &[1, x | (x + sw).min(0xffff) << 16, y | (y + sh).min(0xffff) << 16]);
            }
            for (i, (_, sc)) in t.more_viewports.iter().take(VIEWPORTS - 1).enumerate() {
                let at = SET_SCISSOR_ENABLE + (i as u32 + 1) * SCISSOR_STRIDE;
                match *sc {
                    Some([x, y, sw, sh]) => m(at, &[1, x | (x + sw).min(0xffff) << 16, y | (y + sh).min(0xffff) << 16]),
                    None => m(at, &[0]),
                }
            }
            if let Some(ix) = &t.index {
                m(SET_INDEX_BUFFER_A, &[(ix.va >> 32) as u32, ix.va as u32]);
                m(SET_INDEX_BUFFER_SIZE_A, &[0, ix.bytes]);
                m(SET_INDEX_BUFFER_E, &[ix.size]);
            }
            // The depth and stencil state, whole: it also sets the clip
            // control the ground wrote, for this draw's clamp and clip.
            t.depth.emit(&mut m);
            w
        }

        /// The whole stream for one draw, in five movements: ground
        /// state, target, viewport, shaders and vertices, then the draw
        /// and the semaphore ordered behind it.
        pub fn draw_stream(t: &Draw) -> ::alloc::vec::Vec<u32> {
            words(t, true, true)
        }

        /// The stream without its trigger and the semaphore behind it:
        /// what an indirect draw sends before the fragment that carries
        /// its arguments (`report::indirect_fragment`).
        pub fn draw_stream_state(t: &Draw) -> ::alloc::vec::Vec<u32> {
            words(t, true, false)
        }

        /// The stream, with or without the draw call's state block. The
        /// boot's triangle goes without it: drawn on a channel nothing
        /// has drawn on, the registers hold their reset values - base
        /// zero, one instance, no restart, no culling - which is what the
        /// block would write, and the kernel's own check of that stream
        /// counts its words.
        fn words(t: &Draw, call_state: bool, trigger: bool) -> ::alloc::vec::Vec<u32> {
            let mut w: ::alloc::vec::Vec<u32> =
                ::alloc::vec::Vec::with_capacity(256);
            let mut m = |method: u32, data: &[u32]| {
                w.push(header(method, data.len() as u32, GR_SUBCHANNEL));
                w.extend_from_slice(data);
            };

            // ---- the ground ------------------------------------------
            m(SET_OBJECT, &[t.class_engine]);
            m(CHECK_SPH_VERSION, &[SPH_VERSION]);
            m(SET_RENDER_ENABLE_C, &[1]);
            m(GR_SET_RENDER_ENABLE_OVERRIDE, &[GR_OVERRIDE_ALWAYS]);
            m(SET_WINDOW_ORIGIN, &[0]);
            m(SET_WINDOW_OFFSET_X, &[0, 0]);
            m(SET_VIEWPORT_PIXEL, &[0]);
            m(SET_VIEWPORT_SCALE_OFFSET, &[1]);
            m(SET_VIEWPORT_CLIP_CONTROL, &[VIEWPORT_CLIP_CONTROL]);
            m(SET_PRIMITIVE_TOPOLOGY_CONTROL, &[1]);
            m(SET_CT_MRT_ENABLE, &[1]);
            m(SET_ANTI_ALIAS_ENABLE, &[1]);
            // The targets' sample layout: 1X1, zero, for the boot's
            // triangle and every target of one sample.
            m(GR_SET_ANTI_ALIAS, &[t.targets.anti_alias()]);
            m(SET_SHADER_LOCAL_MEMORY_WINDOW, &[LOCAL_MEMORY_WINDOW]);
            m(SET_ATTRIBUTE_DEFAULT, &[ATTRIBUTE_DEFAULT]);
            m(SET_VERTEX_STREAM_SUBSTITUTE_A,
              &[(t.zero_va >> 32) as u32, t.zero_va as u32]);
            for i in 0..16u32 {
                m(SET_SCISSOR_ENABLE + i * SCISSOR_STRIDE, &[0]);
            }
            for s in 1..STREAMS as u32 {
                m(SET_VERTEX_STREAM_A_FORMAT + s * STREAM_STRIDE, &[0]);
            }

            // ---- the textures ----------------------------------------
            //
            // The pools named and their caches dropped - a header or a
            // sampler written since the last draw is read fresh - and
            // each set's memory bound where the shaders look for it.
            if let Some(x) = &t.textures {
                m(SET_TEX_HEADER_POOL_A,
                  &[(x.tic_va >> 32) as u32, x.tic_va as u32, x.tic_limit]);
                m(SET_TEX_SAMPLER_POOL_A,
                  &[(x.tsc_va >> 32) as u32, x.tsc_va as u32, x.tsc_limit]);
                m(INVALIDATE_TEXTURE_HEADER_CACHE_NO_WFI, &[0]);
                m(INVALIDATE_SAMPLER_CACHE_NO_WFI, &[0]);
                m(SET_SAMPLER_BINDING, &[0]);
                let push = [(x.push, if x.push != 0 { PUSH_BYTES } else { 0 })];
                let slots = push.iter().map(|b| (0u32, b))
                    .chain(x.sets.iter().enumerate().map(|(s, b)| (1 + s as u32, b)))
                    .chain(x.buffers.iter().enumerate()
                        .map(|(k, b)| (BUFFER_SLOT + k as u32, b)));
                let groups = bind_groups(t.gs.is_some());
                for k in 0..BUFFERS as u32 {
                    if x.null_buffers & (1 << k) != 0 {
                        for group in groups {
                            m(BIND_GROUP_CONSTANT_BUFFER + group * BIND_GROUP_STRIDE,
                              &[(BUFFER_SLOT + k) << 4]);
                        }
                    }
                }
                for (slot, (va, bytes)) in slots {
                    if *bytes == 0 {
                        continue;
                    }
                    m(SET_CONSTANT_BUFFER_SELECTOR_A,
                      &[*bytes, (*va >> 32) as u32, *va as u32]);
                    for group in groups {
                        m(BIND_GROUP_CONSTANT_BUFFER + group * BIND_GROUP_STRIDE,
                          &[1 | (slot << 4)]);
                    }
                }
            }

            // ---- the target ------------------------------------------
            m(SET_BLEND, &[0]);
            m(GR_SET_SURFACE_CLIP,
              &[t.width << 16, t.height << 16]);
            // The colour target and the zeta target, the same words the
            // shadow's target group sends.
            t.targets.emit(&mut m);

            // ---- the viewport ----------------------------------------
            let all = core::iter::once(t.viewport)
                .chain(t.more_viewports.iter().take(VIEWPORTS - 1).map(|e| e.0));
            for (i, v) in all.enumerate() {
                let [vx, vy, vw, vh, near, far] = v;
                let (half_w, half_h) = (vw / 2.0, vh / 2.0);
                m(SET_VIEWPORT_SCALE_X + i as u32 * VIEWPORT_STRIDE,
                  &[half_w.to_bits(), half_h.to_bits(), (far - near).to_bits(),
                    (vx + half_w).to_bits(), (vy + half_h).to_bits(),
                    near.to_bits()]);
                m(SET_VIEWPORT_CLIP_HORIZONTAL + i as u32 * VIEWPORT_CLIP_STRIDE, &viewport_clip(v));
            }

            // ---- the shaders -----------------------------------------
            //
            // The three stages between vertex and pixel, explicitly
            // off - the reference stream disables them rather than
            // trusting any context's defaults, and so does this one.
            // The word is the type in bits 7:4 with enable clear.
            for slot in [2u32, 3, 4] {
                m(SET_PIPELINE_SHADER + slot * PIPELINE_STRIDE,
                  &[slot << 4]);
            }
            for (slot, binding, va, registers, prefetch) in [
                (VERTEX_SLOT, VERTEX_BINDING, t.vs_va, t.vs_registers,
                 t.vs_prefetch),
                (PIXEL_SLOT, PIXEL_BINDING, t.fs_va, t.fs_registers,
                 t.fs_prefetch),
            ] {
                m(SET_PIPELINE_SHADER + slot * PIPELINE_STRIDE,
                  &[1 | (slot << 4)]);
                m(PIPELINE_REGISTER_COUNT_AT + slot * PIPELINE_STRIDE,
                  &[registers, binding,
                    (va >> 32) as u32 & 0xff, va as u32, prefetch]);
            }
            // A geometry shader: its slot enabled after the three were
            // turned off above, so a draw without one sends what it
            // always did.
            if let Some((va, registers, prefetch)) = t.gs {
                m(SET_PIPELINE_SHADER + GEOMETRY_SLOT * PIPELINE_STRIDE,
                  &[1 | (GEOMETRY_SLOT << 4)]);
                m(PIPELINE_REGISTER_COUNT_AT + GEOMETRY_SLOT * PIPELINE_STRIDE,
                  &[registers, GEOMETRY_BINDING,
                    (va >> 32) as u32 & 0xff, va as u32, prefetch]);
            }

            // ---- the vertices ----------------------------------------
            m(SET_VERTEX_ATTRIBUTE_A, &t.attributes);
            // Stream 0 always - as nothing at all when there are no
            // streams, no attribute then reading it - the others only
            // when given; the ground state above disabled them.
            let none = [Stream::default()];
            let streams = if t.streams.is_empty() { &none[..] } else { &t.streams[..] };
            for (s, st) in streams.iter().enumerate().take(STREAMS) {
                let s = s as u32;
                m(SET_VERTEX_STREAM_A_FORMAT + s * STREAM_STRIDE,
                  &[(st.stride & 0xfff) | STREAM_ENABLE,
                    (st.va >> 32) as u32,
                    st.va as u32]);
                m(SET_VERTEX_STREAM_SIZE_A + s * 8, &[0, st.bytes]);
                m(SET_VERTEX_STREAM_INSTANCE_A + s * 4, &[(st.divisor != 0) as u32]);
                m(SET_VERTEX_STREAM_A_FREQUENCY + s * STREAM_STRIDE, &[st.divisor.max(1)]);
            }

            // ---- what a draw call adds -------------------------------
            if call_state {
                w.extend_from_slice(&draw_call_state(t));
                // How the pixels meet the targets: the boot's triangle,
                // with its reset values (blending off, every component),
                // goes without it like the rest of the call's state.
                w.extend_from_slice(&super::super::blend::words(&t.blend, t.targets.count, t.targets.samples));
            }

            // ---- the draw, and the word that proves it retired -------
            if !trigger {
                w.extend_from_slice(&[header(SET_PRIMITIVE_TOPOLOGY, 1, GR_SUBCHANNEL), t.topology]);
                return w;
            }
            let mut m = |method: u32, data: &[u32]| {
                w.push(header(method, data.len() as u32, GR_SUBCHANNEL));
                w.extend_from_slice(data);
            };
            m(SET_PRIMITIVE_TOPOLOGY, &[t.topology]);
            let control = t.draw_topology | INSTANCE_ITERATE;
            match &t.index {
                Some(ix) => m(SET_DRAW_CONTROL_A, &[control, t.instances.0, ix.first, ix.count]),
                None => {
                    m(SET_DRAW_CONTROL_A, &[control, t.instances.0]);
                    m(DRAW_VERTEX_ARRAY_BEGIN_END_A, &[t.first_vertex, t.vertex_count]);
                }
            }
            m(GR_REPORT_SEMAPHORE_A,
              &[(t.semaphore_va >> 32) as u32 & 0xff,
                t.semaphore_va as u32,
                t.payload,
                GR_REPORT_D_RELEASE_ONE_WORD]);
            w
        }

        /// The stream as it was before `Draw` - kept only to prove the
        /// refactor changed no word of the boot's triangle.
        #[cfg(test)]
        fn old_stream(t: &Triangle) -> ::alloc::vec::Vec<u32> {
            let mut w: ::alloc::vec::Vec<u32> =
                ::alloc::vec::Vec::with_capacity(192);
            let mut m = |method: u32, data: &[u32]| {
                w.push(header(method, data.len() as u32, GR_SUBCHANNEL));
                w.extend_from_slice(data);
            };

            // ---- the ground ------------------------------------------
            m(SET_OBJECT, &[t.class_engine]);
            m(CHECK_SPH_VERSION, &[SPH_VERSION]);
            m(SET_RENDER_ENABLE_C, &[1]);
            m(GR_SET_RENDER_ENABLE_OVERRIDE, &[GR_OVERRIDE_ALWAYS]);
            m(SET_WINDOW_ORIGIN, &[0]);
            m(SET_WINDOW_OFFSET_X, &[0, 0]);
            m(SET_VIEWPORT_PIXEL, &[0]);
            m(SET_VIEWPORT_SCALE_OFFSET, &[1]);
            m(SET_VIEWPORT_CLIP_CONTROL, &[VIEWPORT_CLIP_CONTROL]);
            m(SET_PRIMITIVE_TOPOLOGY_CONTROL, &[1]);
            m(SET_CT_MRT_ENABLE, &[1]);
            m(SET_ANTI_ALIAS_ENABLE, &[1]);
            m(GR_SET_ANTI_ALIAS, &[0]);
            m(SET_SHADER_LOCAL_MEMORY_WINDOW, &[LOCAL_MEMORY_WINDOW]);
            m(SET_ATTRIBUTE_DEFAULT, &[ATTRIBUTE_DEFAULT]);
            m(SET_VERTEX_STREAM_SUBSTITUTE_A,
              &[(t.zero_va >> 32) as u32, t.zero_va as u32]);
            for i in 0..16u32 {
                m(SET_SCISSOR_ENABLE + i * SCISSOR_STRIDE, &[0]);
            }
            for s in 1..STREAMS as u32 {
                m(SET_VERTEX_STREAM_A_FORMAT + s * STREAM_STRIDE, &[0]);
            }

            // ---- the target ------------------------------------------
            m(SET_BLEND, &[0]);
            m(GR_SET_SURFACE_CLIP,
              &[t.width << 16, t.height << 16]);
            m(GR_SET_CT_SELECT, &[1]);
            m(GR_SET_COLOR_TARGET,
              &[(t.target.va >> 32) as u32 & 0xff,
                t.target.va as u32,
                t.target.pitch,
                t.target.height,
                GR_FORMAT_A8R8G8B8,
                GR_LAYOUT_PITCH,
                1, 0, 0]);
            m(GR_SET_ZT_SELECT, &[0]);

            // ---- the viewport ----------------------------------------
            let half_w = (t.width as f32) / 2.0;
            let half_h = (t.height as f32) / 2.0;
            m(SET_VIEWPORT_SCALE_X,
              &[half_w.to_bits(), half_h.to_bits(), 1.0f32.to_bits(),
                half_w.to_bits(), half_h.to_bits(), 0.0f32.to_bits()]);
            m(SET_VIEWPORT_CLIP_HORIZONTAL,
              &[t.width << 16, t.height << 16,
                0.0f32.to_bits(), 1.0f32.to_bits()]);

            // ---- the shaders -----------------------------------------
            //
            // The three stages between vertex and pixel, explicitly
            // off - the reference stream disables them rather than
            // trusting any context's defaults, and so does this one.
            // The word is the type in bits 7:4 with enable clear.
            for slot in [2u32, 3, 4] {
                m(SET_PIPELINE_SHADER + slot * PIPELINE_STRIDE,
                  &[slot << 4]);
            }
            for (slot, binding, va, registers, prefetch) in [
                (VERTEX_SLOT, VERTEX_BINDING, t.vs_va, t.vs_registers,
                 t.vs_prefetch),
                (PIXEL_SLOT, PIXEL_BINDING, t.fs_va, t.fs_registers,
                 t.fs_prefetch),
            ] {
                m(SET_PIPELINE_SHADER + slot * PIPELINE_STRIDE,
                  &[1 | (slot << 4)]);
                m(PIPELINE_REGISTER_COUNT_AT + slot * PIPELINE_STRIDE,
                  &[registers, binding,
                    (va >> 32) as u32 & 0xff, va as u32, prefetch]);
            }

            // ---- the vertices ----------------------------------------
            let mut attributes = [ATTRIBUTE_INACTIVE; ATTRIBUTES];
            attributes[0] = ATTRIBUTE_VEC3_FLOAT;
            m(SET_VERTEX_ATTRIBUTE_A, &attributes);
            m(SET_VERTEX_STREAM_A_FORMAT,
              &[STREAM_VEC3,
                (t.vertex_buffer_va >> 32) as u32,
                t.vertex_buffer_va as u32]);
            m(SET_VERTEX_STREAM_SIZE_A, &[0, t.vertex_bytes]);
            m(SET_VERTEX_STREAM_INSTANCE_A, &[0]);
            m(SET_VERTEX_STREAM_A_FREQUENCY, &[1]);

            // ---- the draw, and the word that proves it retired -------
            m(SET_PRIMITIVE_TOPOLOGY, &[TRIANGLELIST]);
            m(SET_DRAW_CONTROL_A, &[DRAW_CONTROL_TRIANGLES, 1]);
            m(DRAW_VERTEX_ARRAY_BEGIN_END_A, &[0, 3]);
            m(GR_REPORT_SEMAPHORE_A,
              &[(t.semaphore_va >> 32) as u32 & 0xff,
                t.semaphore_va as u32,
                t.payload,
                GR_REPORT_D_RELEASE_ONE_WORD]);
            w
        }

        #[cfg(test)]
        mod same {
            extern crate std;
            use super::*;

            /// A general draw is the boot triangle's stream with the
            /// draw call's state in front of SET_PRIMITIVE_TOPOLOGY - its
            /// words, here at their reset values - and nothing else.
            #[test]
            fn a_draw_is_the_triangle_with_its_call_state() {
                let mut attributes = [ATTRIBUTE_INACTIVE; ATTRIBUTES];
                attributes[0] = ATTRIBUTE_VEC3_FLOAT;
                let d = Draw {
                    class_engine: 0xc797,
                    targets: crate::depth::Targets::new(ClearTarget { va: 0x40_0000_1000, pitch: 1024, height: 256 }, GR_FORMAT_A8R8G8B8, GR_LAYOUT_PITCH, None),
                    blend: crate::blend::Blend::OPAQUE,
                    width: 256, height: 256, viewport: [0.0, 0.0, 256.0, 256.0, 0.0, 1.0],
                    depth: crate::depth::Depth::OFF, scissor: None, more_viewports: &[], zero_va: 0x20_0000_0d00,
                    streams: &[Stream { va: 0x20_0000_0c00, bytes: 36, stride: 12, divisor: 0 }],
                    attributes, vs_va: 0x60_0000_0000, vs_registers: 24, vs_prefetch: 1,
                    fs_va: 0x60_0000_0100, fs_registers: 24, fs_prefetch: 1, gs: None, layer_from_shader: false,
                    topology: TRIANGLELIST, draw_topology: DRAW_CONTROL_TRIANGLES & 0xf,
                    first_vertex: 0, vertex_count: 3, instances: (1, 0), index: None,
                    restart: false, early_z: false, cull: None, front_face: FRONT_FACE_CCW,
                    semaphore_va: 0x20_0000_0850, payload: 7, textures: None,
                };
                let block = draw_call_state(&d);
                let mut want = std::vec![
                    header(SET_VERTEX_ID_BASE, 1, GR_SUBCHANNEL), 0,
                    header(SET_GLOBAL_BASE_VERTEX_INDEX, 2, GR_SUBCHANNEL), 0, 0,
                    header(SET_DA_PRIMITIVE_RESTART, 2, GR_SUBCHANNEL), 0, u32::MAX,
                    header(SET_API_MANDATED_EARLY_Z, 1, GR_SUBCHANNEL), 0,
                    // The layer from V (zero), not the shader.
                    header(SET_RT_LAYER, 1, GR_SUBCHANNEL), 0,
                    header(OGL_SET_CULL, 3, GR_SUBCHANNEL), 0, FRONT_FACE_CCW, CULL_BACK,
                ];
                want.extend(crate::depth::words(|m| crate::depth::Depth::OFF.emit(m)));
                std::assert_eq!(block, want);
                // Then how the pixels meet the target: opaque, every
                // component, one target.
                let mut block = block;
                block.extend(crate::blend::words(&crate::blend::Blend::OPAQUE, 1, 1));
                let mut without = words(&d, false, true);
                let at = without.iter()
                    .position(|x| *x == header(SET_PRIMITIVE_TOPOLOGY, 1, GR_SUBCHANNEL))
                    .unwrap();
                without.splice(at..at, block);
                std::assert_eq!(draw_stream(&d), without);
            }

            /// A barrier's words, as much as its dependency asks: the widest
            /// waits once (the flushing invalidate) and drops texels and
            /// constants without waiting again; a plain wait is
            /// WAIT_FOR_IDLE alone; texels alone wait for nothing.
            #[test]
            fn a_barrier_sends_what_it_needs_and_waits_once() {
                let all = barrier_words(0xc797, Barrier::ALL);
                std::assert_eq!(all, std::vec![
                    header(SET_OBJECT, 1, GR_SUBCHANNEL), 0xc797,
                    header(INVALIDATE_SHADER_CACHES, 1, GR_SUBCHANNEL), FLUSH_SHADER_DATA,
                    header(INVALIDATE_TEXTURE_DATA_CACHE_NO_WFI, 1, GR_SUBCHANNEL), 0,
                    header(INVALIDATE_SHADER_CACHES_NO_WFI, 1, GR_SUBCHANNEL), INVALIDATE_INSTRUCTION_AND_CONSTANT,
                ]);
                let wait = barrier_words(0xc797, Barrier { wait: true, ..Default::default() });
                std::assert_eq!(&wait[2..], &[header(WAIT_FOR_IDLE, 1, GR_SUBCHANNEL), 0]);
                let texels = barrier_words(0xc797, Barrier { texels: true, ..Default::default() });
                std::assert_eq!(&texels[2..], &[header(INVALIDATE_TEXTURE_DATA_CACHE_NO_WFI, 1, GR_SUBCHANNEL), 0]);
            }

            /// A second viewport and scissor, for a shader that writes
            /// VIEWPORT_INDEX: SET_VIEWPORT_SCALE_X(1) at 0x0a20 and
            /// SET_VIEWPORT_CLIP_HORIZONTAL(1) at 0x0c10 as the first
            /// viewport's, SET_SCISSOR_ENABLE(1) at 0x0e10 as its scissor
            /// - both paths, the plain stream and the shadow's.
            #[test]
            fn a_second_viewport_is_programmed_as_the_first() {
                let more = [([64.0f32, 32.0, 128.0, 96.0, 0.25, 0.75], Some([70u32, 40, 20, 10]))];
                let d = Draw {
                    class_engine: 0xc797,
                    targets: crate::depth::Targets::new(ClearTarget { va: 0x40_0000_1000, pitch: 1024, height: 256 }, super::super::GR_FORMAT_A8B8G8R8, GR_LAYOUT_PITCH, None),
                    blend: crate::blend::Blend::OPAQUE,
                    width: 256, height: 256, viewport: [0.0, 0.0, 256.0, 256.0, 0.0, 1.0],
                    depth: crate::depth::Depth::OFF, scissor: None, more_viewports: &more,
                    zero_va: 0, streams: &[], attributes: [ATTRIBUTE_INACTIVE; ATTRIBUTES],
                    vs_va: 0, vs_registers: 24, vs_prefetch: 1, fs_va: 0, fs_registers: 24,
                    fs_prefetch: 1, gs: None, layer_from_shader: false, topology: TRIANGLELIST, draw_topology: 4, first_vertex: 0,
                    vertex_count: 3, instances: (1, 0), index: None,
                    restart: false, early_z: true, cull: None, front_face: FRONT_FACE_CCW,
                    semaphore_va: 0, payload: 0, textures: None,
                };
                let want_scale = [64.0f32.to_bits(), 48.0f32.to_bits(), 0.5f32.to_bits(),
                                  128.0f32.to_bits(), 80.0f32.to_bits(), 0.25f32.to_bits()];
                let want_clip = viewport_clip(more[0].0);
                let want_scissor = [1, 70 | 90 << 16, 40 | 50 << 16];
                let mut shadowed = std::vec::Vec::new();
                let mut shadow = crate::state::Shadow::boxed();
                crate::state::Recorder { shadow: &mut shadow, out: &mut shadowed }.draw(&d);
                for s in [draw_stream(&d), shadowed] {
                    let at = |method: u32, n: u32| -> usize {
                        s.iter().position(|x| *x == header(method, n, GR_SUBCHANNEL))
                            .expect("method missing") + 1
                    };
                    let i = at(SET_VIEWPORT_SCALE_X + VIEWPORT_STRIDE, 6);
                    std::assert_eq!(&s[i..i + 6], &want_scale);
                    let i = at(SET_VIEWPORT_CLIP_HORIZONTAL + VIEWPORT_CLIP_STRIDE, 4);
                    std::assert_eq!(&s[i..i + 4], &want_clip);
                    let i = at(SET_SCISSOR_ENABLE + SCISSOR_STRIDE, 3);
                    std::assert_eq!(&s[i..i + 3], &want_scissor);
                }
            }

            /// An indexed, instanced, scissored, culled draw: the index
            /// buffer named, then SET_DRAW_CONTROL_A, the instance count,
            /// the first index and the count in one burst (NVK's Turing-on
            /// sequence), and no vertex-array draw.
            #[test]
            fn an_indexed_draw_names_its_index_buffer() {
                let d = Draw {
                    class_engine: 0xc797,
                    targets: crate::depth::Targets::new(ClearTarget { va: 0x40_0000_1000, pitch: 1024, height: 256 }, super::super::GR_FORMAT_A8B8G8R8, GR_LAYOUT_PITCH, None),
                    blend: crate::blend::Blend::OPAQUE,
                    width: 256, height: 256, viewport: [0.0, 0.0, 256.0, 256.0, 0.0, 1.0],
                    depth: crate::depth::Depth::OFF, scissor: Some([8, 16, 100, 50]), more_viewports: &[],
                    zero_va: 0, streams: &[], attributes: [ATTRIBUTE_INACTIVE; ATTRIBUTES],
                    vs_va: 0, vs_registers: 24, vs_prefetch: 1, fs_va: 0, fs_registers: 24,
                    fs_prefetch: 1, gs: None, layer_from_shader: false, topology: TRIANGLELIST, draw_topology: 4, first_vertex: 0,
                    vertex_count: 0, instances: (3, 2),
                    index: Some(Index { va: 0x12_3456_7800, bytes: 600, size: INDEX_SIZE_TWO_BYTES,
                                        first: 5, count: 30, base_vertex: -4 }),
                    restart: true, early_z: true, cull: Some(CULL_BACK), front_face: FRONT_FACE_CW,
                    semaphore_va: 0, payload: 0, textures: None,
                };
                let s = draw_stream(&d);
                let at = |method: u32, n: u32| -> usize {
                    s.iter().position(|x| *x == header(method, n, GR_SUBCHANNEL))
                        .expect("method missing") + 1
                };
                let i = at(SET_INDEX_BUFFER_A, 2);
                std::assert_eq!(&s[i..i + 2], &[0x12, 0x3456_7800]);
                let i = at(SET_INDEX_BUFFER_SIZE_A, 2);
                std::assert_eq!(&s[i..i + 2], &[0, 600]);
                let i = at(SET_INDEX_BUFFER_E, 1);
                std::assert_eq!(s[i], INDEX_SIZE_TWO_BYTES);
                let i = at(SET_DA_PRIMITIVE_RESTART, 2);
                std::assert_eq!(&s[i..i + 2], &[1, 0xffff]);
                let i = at(SET_API_MANDATED_EARLY_Z, 1);
                std::assert_eq!(s[i], 1);
                let i = at(SET_GLOBAL_BASE_VERTEX_INDEX, 2);
                std::assert_eq!(&s[i..i + 2], &[(-4i32) as u32, 2]);
                let i = at(SET_SCISSOR_ENABLE, 3);
                std::assert_eq!(&s[i..i + 3], &[1, 8 | 108 << 16, 16 | 66 << 16]);
                let i = at(OGL_SET_CULL, 3);
                std::assert_eq!(&s[i..i + 3], &[1, FRONT_FACE_CW, CULL_BACK]);
                let i = at(SET_DRAW_CONTROL_A, 4);
                std::assert_eq!(&s[i..i + 4], &[4 | INSTANCE_ITERATE, 3, 5, 30]);
                std::assert!(!s.contains(&header(DRAW_VERTEX_ARRAY_BEGIN_END_A, 2, GR_SUBCHANNEL)));
                let i = at(GR_SET_COLOR_TARGET, 9);
                std::assert_eq!(s[i + 4], super::super::GR_FORMAT_A8B8G8R8);
            }

            /// The inline write: the launch and its data under one
            /// increment-once header, 1024 words a launch.
            #[test]
            fn an_inline_write_is_cut_into_launches() {
                use super::super::{gr_inline_write, header_once, GR_LAUNCH_DMA,
                                   GR_LAUNCH_DMA_PITCH_FLUSH, GR_LINE_LENGTH_IN};
                let data: std::vec::Vec<u32> = (0..1500).collect();
                let w = gr_inline_write(0xc797, 0x10_0000_0000, &data);
                std::assert_eq!(&w[4..11], &[header(GR_LINE_LENGTH_IN, 4, GR_SUBCHANNEL), 4096, 1,
                                             0x10, 0, header_once(GR_LAUNCH_DMA, 1025, GR_SUBCHANNEL),
                                             GR_LAUNCH_DMA_PITCH_FLUSH]);
                std::assert_eq!(w[11], 0);
                let second = 11 + 1024;
                std::assert_eq!(&w[second..second + 7], &[header(GR_LINE_LENGTH_IN, 4, GR_SUBCHANNEL),
                                                          476 * 4, 1, 0x10, 4096,
                                                          header_once(GR_LAUNCH_DMA, 477, GR_SUBCHANNEL),
                                                          GR_LAUNCH_DMA_PITCH_FLUSH]);
                std::assert_eq!(w.len(), second + 7 + 476);
                std::assert_eq!(*w.last().unwrap(), 1499);
            }

            #[test]
            fn the_triangle_is_word_for_word_what_it_was() {
                for (w, h) in [(256u32, 256u32), (2560, 1440), (640, 480)] {
                    let t = Triangle {
                        class_engine: 0xc797,
                        target: ClearTarget { va: 0x40_0000_1000, pitch: w * 4, height: h },
                        width: w, height: h,
                        zero_va: 0x20_0000_0d00,
                        vertex_buffer_va: 0x20_0000_0c00,
                        vertex_bytes: 36,
                        vs_va: 0x60_0000_0000, vs_registers: 24, vs_prefetch: 1,
                        fs_va: 0x60_0000_0100, fs_registers: 24, fs_prefetch: 1,
                        semaphore_va: 0x20_0000_0850, payload: 0xd4a3_0001,
                    };
                    // Since 2026-12-28 a target says whether it is
                    // compressed (depth.rs); nothing else has changed.
                    let mut new = stream(&t).to_vec();
                    let said = header(crate::depth::SET_COLOR_COMPRESSION, 1, GR_SUBCHANNEL);
                    let i = new.iter().position(|x| *x == said).expect("the word");
                    std::assert_eq!(new.drain(i..i + 2).nth(1), Some(0));
                    std::assert_eq!(new, old_stream(&t).to_vec(), "{}x{}", w, h);
                }
            }
        }
    }

    // ---- the compute dispatch --------------------------------------------
    //
    // The one engine block that has never run this kernel's work: the
    // streaming multiprocessors. Compute rides the same channel and the
    // same promoted context as graphics - there is no cheaper road in -
    // but has no shader header and no pipeline state. One 256-byte
    // descriptor, the QMD, names everything: the grid, the code, the
    // registers, and a completion semaphore the grid releases itself.
    // Methods from `clc7c0.h`, QMD fields from `clc7c0qmd.h` (both the
    // 535 tree, MIT), the choice of fields from NAK's own V03_00 fill.
    pub mod compute {
        use super::{header, SET_OBJECT};

        /// Compute's fixed subchannel since Kepler.
        pub const SUBCHANNEL: u32 = 1;
        /// `NVC7C0_INVALIDATE_SKED_CACHES` - hygiene before a launch.
        pub const INVALIDATE_SKED_CACHES: u32 = 0x0298;
        /// `SET_SHADER_SHARED_MEMORY_WINDOW_A/_B` - upper then lower.
        /// The windows are fixed virtual addresses the reference
        /// driver parks at the top of the 32-bit space.
        pub const SET_SHARED_MEMORY_WINDOW_A: u32 = 0x02a0;
        pub const SHARED_WINDOW: u32 = 0xfe00_0000;
        /// `SET_SHADER_LOCAL_MEMORY_WINDOW_A/_B`, likewise.
        pub const SET_LOCAL_MEMORY_WINDOW_A: u32 = 0x07b0;
        pub const LOCAL_WINDOW: u32 = 0xff00_0000;
        /// `SEND_PCAS_A` - the QMD's virtual address, shifted right 8.
        pub const SEND_PCAS_A: u32 = 0x02b4;
        /// `SEND_SIGNALING_PCAS2_B` - INVALIDATE_COPY_SCHEDULE is 3:
        /// take the QMD, own a copy, run it.
        pub const SEND_SIGNALING_PCAS2_B: u32 = 0x02c0;
        pub const INVALIDATE_COPY_SCHEDULE: u32 = 3;

        /// The 256-byte QMD, version 3.0, as sixty-four little-endian
        /// words. Every position below is `MW(hi:lo)` from
        /// `clc7c0qmd.h` turned into (word = lo/32, bit = lo%32), and
        /// the values are NAK's for a 1x1x1 grid of one thread with no
        /// shared memory, no barriers, no constant buffers:
        ///
        /// - word 4 bit 6: SM_GLOBAL_CACHING_ENABLE (MW 134)
        /// - word 11 bit 26: API_VISIBLE_CALL_LIMIT = NO_CHECK (MW 378)
        /// - words 12/13/14: CTA_RASTER_WIDTH/HEIGHT/DEPTH = 1
        /// - word 17: SHARED_MEMORY_SIZE 0 (17:0), MIN_SM_CONFIG 1 at
        ///   bit 18 (MW 567:562), MAX_SM_CONFIG 26 at bit 25
        ///   (MW 574:569) - 0 KiB floor and the GA10x 100 KiB ceiling,
        ///   both in the hardware's (KiB/4)+1 encoding
        /// - word 18: QMD_MAJOR_VERSION 3 at bit 4, minor 0 at bit 0,
        ///   CTA_THREAD_DIMENSION0 = 1 at bit 16 (MW 607:592)
        /// - word 19: DIMENSION1 = 1 (15:0), DIMENSION2 = 1 (31:16)
        /// - word 20: REGISTER_COUNT_V at bit 8 (MW 656:648),
        ///   TARGET_SM_CONFIG 1 at bit 17 (MW 662:657)
        /// - words 24-26: RELEASE0 - address lower, upper(7:0) with
        ///   MEMBAR_TYPE FE_SYSMEMBAR at bit 19, ENABLE at bit 23 and
        ///   STRUCTURE_SIZE ONE_WORD at bit 30, then the payload -
        ///   the grid orders its stores and signs out
        /// - words 48/49: PROGRAM_ADDRESS lower/upper - absolute
        ///   virtual, no shift
        pub fn qmd(code_va: u64, registers: u32, semaphore_va: u64,
                   payload: u32) -> [u32; 64] {
            let mut q = [0u32; 64];
            q[4] = 1 << 6;
            q[11] = 1 << 26;
            q[12] = 1;
            q[13] = 1;
            q[14] = 1;
            q[17] = (1 << 18) | (26 << 25);
            q[18] = (3 << 4) | (1 << 16);
            q[19] = 1 | (1 << 16);
            q[20] = (registers << 8) | (1 << 17);
            q[24] = semaphore_va as u32;
            q[25] = ((semaphore_va >> 32) as u32 & 0xff)
                | (1 << 19) | (1 << 23) | (1 << 30);
            q[26] = payload;
            q[48] = code_va as u32;
            q[49] = (code_va >> 32) as u32 & 0x1ffff;
            q
        }

        /// The first shader: five SM86 instructions, hand-assembled
        /// with NAK's encoder as the format reference. Store one word
        /// at an absolute address and exit. The fourth word of each is
        /// the scheduling control - stall 15, wait on nothing - the
        /// conservative hand-assembler's values. Padded with zeros to
        /// the 128-byte alignment the hardware wants around code.
        pub fn kernel(target_va: u64, value: u32) -> [u32; 32] {
            let mut k = [0u32; 32];
            let instructions: [[u32; 4]; 5] = [
                // MOV R0, lo(target)
                [0x0000_7802, target_va as u32, 0x0000_0f00, 0x000f_de00],
                // MOV R1, hi(target)
                [0x0001_7802, (target_va >> 32) as u32, 0x0000_0f00,
                 0x000f_de00],
                // MOV R2, value
                [0x0002_7802, value, 0x0000_0f00, 0x000f_de00],
                // ST.E.STRONG.SYS [R0.64], R2
                [0x0000_7986, 0x0000_0002, 0x0c11_493f, 0x000f_de00],
                // EXIT
                [0x0000_794d, 0x0000_0000, 0x0380_0000, 0x000f_de00],
            ];
            for (n, i) in instructions.iter().enumerate() {
                k[n * 4..n * 4 + 4].copy_from_slice(i);
            }
            k
        }

        /// The fourteen words that launch it: name the class on
        /// subchannel 1, park the memory windows where the reference
        /// driver parks them, invalidate the scheduler's caches, and
        /// hand over the QMD.
        pub fn dispatch(class_engine: u32, qmd_va: u64) -> [u32; 14] {
            [
                header(SET_OBJECT, 1, SUBCHANNEL),
                class_engine,
                header(SET_SHARED_MEMORY_WINDOW_A, 2, SUBCHANNEL),
                0,
                SHARED_WINDOW,
                header(SET_LOCAL_MEMORY_WINDOW_A, 2, SUBCHANNEL),
                0,
                LOCAL_WINDOW,
                header(INVALIDATE_SKED_CACHES, 1, SUBCHANNEL),
                0,
                header(SEND_PCAS_A, 1, SUBCHANNEL),
                (qmd_va >> 8) as u32,
                header(SEND_SIGNALING_PCAS2_B, 1, SUBCHANNEL),
                INVALIDATE_COPY_SCHEDULE,
            ]
        }

        /// What a dispatch's QMD says: the code and its registers, the
        /// grid and the workgroup, the shared memory a workgroup takes,
        /// whether it waits at barriers, and the constant buffers bound
        /// at slots 0-7 ((card address, bytes); zero bytes, none).
        #[derive(Clone, Copy, PartialEq, Debug)]
        pub struct Grid {
            pub code_va: u64,
            pub registers: u32,
            pub groups: [u32; 3],
            pub local: [u32; 3],
            pub shared_bytes: u32,
            pub barriers: bool,
            pub cbs: [(u64, u32); 8],
        }

        /// The shared memory configurations a GA10x SM can take, in KiB
        /// (NVK's ampere_shared_mem for SM 8.6: 0, 8, 16, 32, 64, 100).
        const SMEM_KB: [u32; 6] = [0, 8, 16, 32, 64, 100];
        /// Warps an SM holds at most (SM 8.6: 1536 threads).
        const MAX_WARPS_PER_SM: u32 = 48;

        /// NAK's gv100_pick_smem_size_kb: the smallest configuration
        /// that holds `size` bytes for as many workgroups as fit, then
        /// the hardware's (KiB / 4) + 1.
        fn smem_config(size: u32, workgroups: u32) -> u32 {
            let highest = SMEM_KB[SMEM_KB.len() - 1];
            let workgroups = workgroups.min(highest * 1024 / size.max(1)).max(1);
            let kb = SMEM_KB.iter().copied().find(|kb| kb * 1024 >= size * workgroups).unwrap_or(highest);
            kb / 4 + 1
        }

        /// The QMD (version 3.0) for a grid, as sixty-four words. The
        /// positions are `clc7c0qmd.h`'s MW(hi:lo) as (word lo/32, bit
        /// lo%32); the choice of fields NAK's fill_qmd with Qmd3_0:
        ///
        /// - word 4 bit 6: SM_GLOBAL_CACHING_ENABLE (MW 134)
        /// - word 5 bits 26-31: INVALIDATE_TEXTURE_HEADER_CACHE (186),
        ///   _SAMPLER (187), _TEXTURE_DATA (188), _SHADER_DATA (189),
        ///   _INSTRUCTION (190), _SHADER_CONSTANT (191) - every cache a
        ///   grid reads, dropped as it starts: constant buffers here are
        ///   per dispatch and their memory is reused
        /// - word 11 bit 26: API_VISIBLE_CALL_LIMIT = NO_CHECK (378);
        ///   SAMPLER_INDEX (382) 0, independently
        /// - words 12, 13, 14: CTA_RASTER_WIDTH (415:384), HEIGHT
        ///   (431:416), DEPTH (463:448) - the group counts
        /// - word 17: SHARED_MEMORY_SIZE (561:544, in 256-byte steps),
        ///   MIN_SM_CONFIG_SHARED_MEM_SIZE (567:562), MAX (574:569)
        /// - word 18: QMD_VERSION 0 (579:576), QMD_MAJOR_VERSION 3
        ///   (583:580), CTA_THREAD_DIMENSION0 (607:592)
        /// - word 19: CTA_THREAD_DIMENSION1 (623:608), 2 (639:624)
        /// - word 20: CONSTANT_BUFFER_VALID(i) (640 + i),
        ///   REGISTER_COUNT_V (656:648), TARGET_SM_CONFIG (662:657)
        /// - word 23: BARRIER_COUNT (767:763), one when it waits
        /// - words 32 + 2i, 33 + 2i: CONSTANT_BUFFER_ADDR_LOWER(i)
        ///   (1055+64i:1024+64i), ADDR_UPPER (1072+64i:1056+64i),
        ///   INVALIDATE(i) (1074+64i), SIZE_SHIFTED4 (1087+64i:1075+64i)
        /// - words 48, 49: PROGRAM_ADDRESS_LOWER (1567:1536), UPPER
        ///   (1584:1568) - absolute, no header in front
        pub fn grid_qmd(g: &Grid) -> [u32; 64] {
            let mut q = [0u32; 64];
            q[4] = 1 << 6;
            q[5] = 0x3f << 26;
            q[11] = 1 << 26;
            q[12] = g.groups[0];
            q[13] = g.groups[1] & 0xffff;
            q[14] = g.groups[2] & 0xffff;
            let shared = g.shared_bytes.next_multiple_of(256);
            let threads = g.local[0] * g.local[1] * g.local[2];
            let per_sm = MAX_WARPS_PER_SM / threads.div_ceil(32).max(1);
            let (min, target, max) = (smem_config(shared, 1), smem_config(shared, per_sm),
                                      SMEM_KB[SMEM_KB.len() - 1] / 4 + 1);
            q[17] = (shared & 0x3_ffff) | (min << 18) | (max << 25);
            q[18] = (3 << 4) | ((g.local[0] & 0xffff) << 16);
            q[19] = (g.local[1] & 0xffff) | ((g.local[2] & 0xffff) << 16);
            q[20] = ((g.registers & 0x1ff) << 8) | (target << 17);
            q[23] = (g.barriers as u32) << 27;
            for (i, &(va, bytes)) in g.cbs.iter().enumerate() {
                if bytes == 0 {
                    continue;
                }
                q[20] |= 1 << i;
                q[32 + 2 * i] = va as u32;
                q[33 + 2 * i] = ((va >> 32) as u32 & 0x1_ffff) | (1 << 18)
                    | ((bytes.next_multiple_of(16) >> 4) << 19);
            }
            q[48] = g.code_va as u32;
            q[49] = (g.code_va >> 32) as u32 & 0x1_ffff;
            q
        }

        /// `SET_TEX_HEADER_POOL_A` and `SET_TEX_SAMPLER_POOL_A`
        /// (clc7c0.h: the 3D class's numbers): the pools a grid's
        /// texture instructions index, as the 3D engine's.
        pub const SET_TEX_HEADER_POOL_A: u32 = 0x1574;
        pub const SET_TEX_SAMPLER_POOL_A: u32 = 0x155c;

        /// The words that launch a grid whose QMD is at `qmd_va`: the
        /// texture pools named if given (tic address, highest index,
        /// tsc address, highest index), then `dispatch`'s fourteen - the
        /// class on subchannel 1, the memory windows where NVK parks
        /// them, the scheduler's caches dropped, the QMD handed over:
        /// the firmware-era launch.
        pub fn launch(class_engine: u32, qmd_va: u64, pools: Option<(u64, u32, u64, u32)>) -> ::alloc::vec::Vec<u32> {
            let mut w = ::alloc::vec::Vec::with_capacity(24);
            let d = dispatch(class_engine, qmd_va);
            w.extend_from_slice(&d[..2]);
            if let Some((tic, tic_limit, tsc, tsc_limit)) = pools {
                w.extend_from_slice(&[
                    header(SET_TEX_HEADER_POOL_A, 3, SUBCHANNEL), (tic >> 32) as u32, tic as u32, tic_limit,
                    header(SET_TEX_SAMPLER_POOL_A, 3, SUBCHANNEL), (tsc >> 32) as u32, tsc as u32, tsc_limit,
                ]);
            }
            w.extend_from_slice(&d[2..]);
            w
        }

        /// `INVALIDATE_SHADER_CACHES` (0x021c, clc7c0.h; the same in
        /// clc797.h) with DATA (4), FLUSH_DATA (2) and CONSTANT (12):
        /// the grid's writes out of L1 and every cached constant dropped,
        /// after the engine idles - and `WAIT_FOR_IDLE` (0x0110).
        pub const INVALIDATE_SHADER_CACHES: u32 = 0x021c;
        pub const SHADER_CACHES_DATA_FLUSH_CONSTANT: u32 = (1 << 4) | (1 << 2) | (1 << 12);
        pub const WAIT_FOR_IDLE: u32 = 0x0110;

        /// What a barrier asks of compute: every grid finished and its
        /// writes where the next reader sees them.
        pub fn barrier(class_engine: u32) -> [u32; 6] {
            [
                header(SET_OBJECT, 1, SUBCHANNEL),
                class_engine,
                header(WAIT_FOR_IDLE, 1, SUBCHANNEL),
                0,
                header(INVALIDATE_SHADER_CACHES, 1, SUBCHANNEL),
                SHADER_CACHES_DATA_FLUSH_CONSTANT,
            ]
        }

        #[cfg(test)]
        mod grid_tests {
            use super::*;

            /// MW(hi:lo) of a QMD, read back: clc7c0qmd.h's numbering.
            fn mw(q: &[u32; 64], hi: usize, lo: usize) -> u64 {
                let mut v = 0u64;
                for (i, bit) in (lo..=hi).enumerate() {
                    v |= (((q[bit / 32] >> (bit % 32)) & 1) as u64) << i;
                }
                v
            }

            const NONE: [(u64, u32); 8] = [(0, 0); 8];

            /// One thread, no shared memory, no constant buffers: the
            /// QMD the card ran on 2026-12-20 (`qmd`), but for the
            /// release semaphore that one carried (words 24-26) and the
            /// cache invalidations a grid here asks for (word 5).
            #[test]
            fn one_thread_is_the_qmd_the_card_ran() {
                let ran = qmd(0x70_0000_0000, 16, 0, 0);
                let mut ours = grid_qmd(&Grid {
                    code_va: 0x70_0000_0000, registers: 16, groups: [1, 1, 1], local: [1, 1, 1],
                    shared_bytes: 0, barriers: false, cbs: NONE,
                });
                assert_eq!(ours[5], 0x3f << 26);
                ours[5] = 0;
                let mut ran = ran;
                ran[24] = 0;
                ran[25] = 0;
                ran[26] = 0;
                assert_eq!(ours, ran);
            }

            /// Every field a grid sets, read back at its MW() position.
            #[test]
            fn a_grid_reads_back_field_by_field() {
                let mut cbs = NONE;
                cbs[0] = (0x10_0000_0400, 512);
                cbs[3] = (0x1_2345_6700, 100);
                let q = grid_qmd(&Grid {
                    code_va: 0x10_8000_0100, registers: 32, groups: [4, 2, 3], local: [64, 2, 1],
                    shared_bytes: 300, barriers: true, cbs,
                });
                assert_eq!(mw(&q, 134, 134), 1); // SM_GLOBAL_CACHING_ENABLE
                for bit in 186..=191 {
                    assert_eq!(mw(&q, bit, bit), 1, "invalidate bit {bit}");
                }
                assert_eq!(mw(&q, 378, 378), 1); // API_VISIBLE_CALL_LIMIT NO_CHECK
                assert_eq!(mw(&q, 382, 382), 0); // SAMPLER_INDEX INDEPENDENTLY
                assert_eq!((mw(&q, 415, 384), mw(&q, 431, 416), mw(&q, 463, 448)), (4, 2, 3));
                // 300 bytes in 256-byte steps; 128 threads are 4 warps,
                // 12 workgroups an SM: 512 * 12 = 6 KiB, the 8 KiB
                // configuration both ways (8/4 + 1 = 3); the ceiling 100
                // KiB (26).
                assert_eq!(mw(&q, 561, 544), 512);
                assert_eq!((mw(&q, 567, 562), mw(&q, 662, 657), mw(&q, 574, 569)), (3, 3, 26));
                assert_eq!((mw(&q, 579, 576), mw(&q, 583, 580)), (0, 3));
                assert_eq!((mw(&q, 607, 592), mw(&q, 623, 608), mw(&q, 639, 624)), (64, 2, 1));
                assert_eq!(mw(&q, 656, 648), 32);
                assert_eq!(mw(&q, 767, 763), 1);
                for i in 0..8 {
                    let valid = mw(&q, 640 + i, 640 + i);
                    let lo = mw(&q, 1055 + 64 * i, 1024 + 64 * i);
                    let hi = mw(&q, 1072 + 64 * i, 1056 + 64 * i);
                    let invalidate = mw(&q, 1074 + 64 * i, 1074 + 64 * i);
                    let size = mw(&q, 1087 + 64 * i, 1075 + 64 * i);
                    let want = match i {
                        0 => (1, 0x400, 0x10, 1, 512 >> 4),
                        3 => (1, 0x2345_6700, 0x1, 1, 112 >> 4),
                        _ => (0, 0, 0, 0, 0),
                    };
                    assert_eq!((valid, lo, hi, invalidate, size), want, "constant buffer {i}");
                }
                assert_eq!((mw(&q, 1567, 1536), mw(&q, 1584, 1568)), (0x8000_0100, 0x10));
                // Nothing else: no release semaphores, no local memory.
                assert_eq!((mw(&q, 831, 768), mw(&q, 1623, 1600)), (0, 0));
            }

            #[test]
            fn shared_memory_picks_the_configuration_nak_would() {
                // 48 KiB for one 1024-thread workgroup: one fits, 64 KiB.
                assert_eq!(smem_config(48 * 1024, 1), 64 / 4 + 1);
                // 20 KiB, sixteen of them wanted: 320 KiB is more than
                // 100 holds, so five - 100 KiB.
                assert_eq!(smem_config(20 * 1024, 16), 100 / 4 + 1);
                assert_eq!(smem_config(0, 48), 1);
            }

            #[test]
            fn the_launch_is_the_firmware_era_dispatch() {
                assert_eq!(launch(0xc7c0, 0x70_0000_0100, None)[..], dispatch(0xc7c0, 0x70_0000_0100)[..]);
                let l = launch(0xc7c0, 0x70_0000_0100, Some((0x10_0000_2000, 4095, 0x10_0001_0000, 4095)));
                assert_eq!(l.len(), 22);
                assert_eq!(&l[2..10], &[header(0x1574, 3, 1), 0x10, 0x2000, 4095, header(0x155c, 3, 1), 0x10, 0x1_0000, 4095]);
                assert_eq!(&l[10..], &dispatch(0xc7c0, 0x70_0000_0100)[2..]);
                let b = barrier(0x1_c7c0);
                assert_eq!(b[1], 0x1_c7c0);
                assert_eq!(b[3], 0);
                assert_eq!(b[5], 0x1014);
            }
        }
    }

    /// The texture descriptors the sampler hardware reads.
    ///
    /// Two 32-byte blocks: the TIC describes an image, the TSC a way of
    /// sampling it. Both live in pools the 3D class is pointed at, and a
    /// shader names them by index - for the quad, index zero in each.
    /// Every field from the Maxwell+ texture header layout as Mesa's nil
    /// packs it (MIT); pitch-linear sampling is legal for 2D-no-mipmap
    /// with base and pitch 32-byte aligned.
    pub mod tex {
        /// A 2D pitch-linear A8B8G8R8-components (R8G8B8A8 memory) image,
        /// identity swizzle, one level, normalized coordinates.
        pub fn tic_2d_linear(va: u64, width: u32, height: u32,
                             pitch: u32) -> [u32; 8] {
            tic_2d_sources(va, width, height, pitch, [2, 3, 4, 5])
        }

        /// The same image with each of X, Y, Z, W taken from any
        /// source: IN_ZERO 0, IN_R 2, IN_G 3, IN_B 4, IN_A 5,
        /// IN_ONE_FLOAT 7 (clb097tex.h), in bits 21:19, 24:22, 27:25,
        /// 30:28 over the A8B8G8R8, all-UNORM component layout.
        pub fn tic_2d_sources(va: u64, width: u32, height: u32,
                              pitch: u32, src: [u32; 4]) -> [u32; 8] {
            let dw0 = 0x0002_4908 | (src[0] << 19) | (src[1] << 22)
                | (src[2] << 25) | (src[3] << 28);
            tic_2d(va, width, height, pitch, dw0)
        }

        /// The same image with the red and blue sources exchanged, for
        /// surfaces whose bytes run B,G,R,A - which is what an A8R8G8B8
        /// render target or scanout is in memory. Sampling one with the
        /// identity TIC shows red things blue.
        pub fn tic_2d_linear_bgra(va: u64, width: u32, height: u32,
                                  pitch: u32) -> [u32; 8] {
            // sources X,Y,Z,W = IN_B(4), IN_G(3), IN_R(2), IN_A(5).
            tic_2d_sources(va, width, height, pitch, [4, 3, 2, 5])
        }

        fn tic_2d(va: u64, width: u32, height: u32, pitch: u32,
                  dw0: u32) -> [u32; 8] {
            debug_assert!(va % 32 == 0 && pitch % 32 == 0);
            [
                // component sizes A8B8G8R8(8), four UNORM(2) types, the
                // four sources in bits 21:19, 24:22, 27:25, 30:28.
                dw0,
                // address bits 31:5, in dword bits 31:5.
                va as u32 & 0xffff_ffe0,
                // address bits 47:32, and HEADER_VERSION SELECT_PITCH(2)
                // in bits 23:21.
                ((va >> 32) as u32 & 0xffff) | (2 << 21),
                // pitch in 32-byte units, and the three LOD-quality bits
                // the reference driver always sets.
                (pitch >> 5) | (0b111 << 16),
                // width-1, TWO_D_NO_MIPMAP(7) in 26:23, border source
                // from the sampler (7) in 31:29.
                (width - 1) | (7 << 23) | (7u32 << 29),
                // height-1, depth-1 zero, NORMALIZED_COORDS at bit 31.
                (height - 1) | (1 << 31),
                // anisotropy spread functions, the reference constants.
                0x0300_0000,
                0,
            ]
        }

        /// Nearest-neighbour, clamp-to-edge, no mips.
        pub fn tsc_nearest_clamp() -> [u32; 8] {
            tsc(&Sampler {
                address: [ADDRESS_CLAMP_TO_EDGE; 3],
                ..Sampler::default()
            })
        }

        /// TEXSAMP0 address modes (clb097tex.h).
        pub const ADDRESS_WRAP: u32 = 0;
        pub const ADDRESS_MIRROR: u32 = 1;
        pub const ADDRESS_CLAMP_TO_EDGE: u32 = 2;
        pub const ADDRESS_BORDER: u32 = 3;
        pub const ADDRESS_MIRROR_ONCE_CLAMP_TO_EDGE: u32 = 5;

        /// A way of sampling, in the terms a sampler is made of.
        #[derive(Clone, Copy, PartialEq, Debug)]
        pub struct Sampler {
            pub mag_linear: bool,
            pub min_linear: bool,
            pub mip_linear: bool,
            /// U, V, P: the ADDRESS_ values.
            pub address: [u32; 3],
            pub lod_bias: f32,
            pub min_lod: f32,
            pub max_lod: f32,
            /// The border colour's R, G, B, A as the shader would read
            /// them: float bits, or integers for an integer format.
            pub border: [u32; 4],
            /// A depth comparison: VkCompareOp, which is the hardware's
            /// ZC_ numbering (NEVER 0 .. ALWAYS 7).
            pub compare: Option<u32>,
            /// Anisotropic filtering up to this ratio, when on.
            pub anisotropy: Option<f32>,
            /// Coordinates in texels rather than 0..1.
            pub unnormalized: bool,
            /// Cube maps filtered across their seams (Vulkan's default;
            /// off only for VK_EXT_non_seamless_cube_map).
            pub seamless: bool,
        }

        impl Default for Sampler {
            fn default() -> Sampler {
                Sampler {
                    mag_linear: false, min_linear: false, mip_linear: false,
                    address: [ADDRESS_WRAP; 3], lod_bias: 0.0, min_lod: 0.0, max_lod: 0.0,
                    border: [0; 4], compare: None, anisotropy: None, unnormalized: false,
                    seamless: true,
                }
            }
        }

        /// A level of detail as the header's unsigned 4.8 fixed point,
        /// rounded (NVK's util_bitpack_ufixed_clamp).
        fn lod(v: f32) -> u32 {
            crate::image::ufixed(v, 12)
        }

        /// MAX_ANISOTROPY for a ratio: 16 and 12 by name, below that the
        /// ratio halved (2 -> 1 ANISO_2_TO_1, 4 -> 2, 8 -> 4) - NVK's
        /// vk_to_9097_max_anisotropy.
        fn max_anisotropy(r: f32) -> u32 {
            if r >= 16.0 {
                7
            } else if r >= 12.0 {
                6
            } else {
                (r.max(0.0) as u32) >> 1
            }
        }

        /// TRILIN_OPT for a ratio, as NVK (after nouveau) picks it.
        fn trilin_opt(r: f32) -> u32 {
            if r >= 12.0 { 0 } else if r >= 4.0 { 6 } else if r >= 2.0 { 4 } else { 0 }
        }

        /// The sampler's eight words, fields from clb097tex.h's
        /// TEXSAMP0..7, every one set the way NVK's
        /// nvk_sampler_get_header sets it: sRGB conversion on and the
        /// font filter sizes two (word 0), seamless cube filtering
        /// AUTO_SPAN_SEAM (word 1), the border colour also as sRGB bytes
        /// for an sRGB view to read.
        pub fn tsc(x: &Sampler) -> [u32; 8] {
            let filter = |linear: bool| if linear { 2 } else { 1 };
            // Signed 5.8 fixed point, rounded half away from zero.
            let b = x.lod_bias.clamp(-16.0, 15.996) * 256.0;
            let bias = ((if b < 0.0 { b - 0.5 } else { b + 0.5 }) as i32 as u32) & 0x1fff;
            let mut w0 = x.address[0] | (x.address[1] << 3) | (x.address[2] << 6)
                | (1 << 13) | (1 << 14) | (1 << 17);
            if let Some(op) = x.compare {
                w0 |= (1 << 9) | ((op & 7) << 10);
            }
            let min = match (x.min_linear, x.anisotropy) {
                (true, Some(_)) => 3,
                (linear, _) => filter(linear),
            };
            if let Some(r) = x.anisotropy {
                w0 |= max_anisotropy(r) << 20;
            }
            let w1 = filter(x.mag_linear) | (min << 4)
                | ((if x.mip_linear { 3 } else { 2 }) << 6)
                | ((if x.seamless { 2 } else { 0 }) << 8)
                | (bias << 12) | ((x.unnormalized as u32) << 25)
                | (trilin_opt(x.anisotropy.unwrap_or(0.0)) << 26);
            // The border as sRGB bytes: the standard colours are 0 or 1
            // in every component, which are 0 and 255 either way.
            let srgb = |c: u32| if f32::from_bits(c) >= 1.0 { 0xffu32 } else { 0 };
            [
                w0,
                w1,
                lod(x.min_lod) | (lod(x.max_lod) << 12) | (srgb(x.border[0]) << 24),
                (srgb(x.border[1]) << 12) | (srgb(x.border[2]) << 20),
                x.border[0], x.border[1], x.border[2], x.border[3],
            ]
        }

        #[cfg(test)]
        mod same {
            extern crate std;
            use super::*;

            #[test]
            fn the_headers_are_word_for_word_what_they_were() {
                std::assert_eq!(tic_2d_linear(0x1000, 4, 4, 256)[0], 0x58d2_4908);
                std::assert_eq!(tic_2d_linear_bgra(0x1000, 4, 4, 256)[0], 0x54e2_4908);
            }

            #[test]
            fn the_general_sampler_makes_the_nearest_one_word_for_word() {
                std::assert_eq!(tsc_nearest_clamp(),
                                [0x0002_6092, 0x0000_0291, 0, 0, 0, 0, 0, 0]);
            }
        }
    }
}

#[cfg(test)]
mod viewport_clip_tests {
    extern crate std;
    use crate::gpfifo::draw::viewport_clip;

    #[test]
    fn a_flipped_viewport_clips_to_the_rectangle_it_covers() {
        // DXVK's 640x480 Direct3D viewport: y at the bottom, height negative.
        let flipped = viewport_clip([0.0, 480.0, 640.0, -480.0, 0.0, 1.0]);
        let plain = viewport_clip([0.0, 0.0, 640.0, 480.0, 0.0, 1.0]);
        std::assert_eq!(flipped, plain);
        std::assert_eq!(plain[0], 640 << 16);
        std::assert_eq!(plain[1], 480 << 16);
    }

    #[test]
    fn a_fractional_viewport_is_covered_and_depth_is_ordered() {
        let c = viewport_clip([10.5, 20.25, 100.0, 50.5, 1.0, 0.0]);
        std::assert_eq!(c[0], 10 | (101 << 16)); // 10 .. 110.5 -> 10 .. 111
        std::assert_eq!(c[1], 20 | (51 << 16)); // 20.25 .. 70.75 -> 20 .. 71
        std::assert_eq!((f32::from_bits(c[2]), f32::from_bits(c[3])), (0.0, 1.0));
    }
}

//! The shader program header: 128 bytes the hardware reads ahead of a
//! vertex or pixel shader's code.
//!
//! Field positions from NVIDIA's `open-gpu-doc`, `classes/3d/clc797sph.h`
//! and `cla097sph.h` (MIT, Copyright (c) 2020 NVIDIA CORPORATION) - the
//! SPHV4 layout Turing and Ampere read. Bits 24 and 25, which those
//! headers leave unnamed, are as NAK sets them (Mesa,
//! `src/nouveau/compiler/nak/sph.rs`, MIT, Copyright © 2022 Collabora).

/// What kind of shader the header describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Vertex,
    Fragment,
    /// A compute shader: no header at all - the QMD a dispatch builds
    /// stands in for it.
    Compute,
}

/// How a pixel shader receives one input component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelImap {
    Unused = 0,
    Constant = 1,
    Perspective = 2,
    ScreenLinear = 3,
}

pub struct Header {
    pub words: [u32; 32],
    stage: Stage,
}

impl Header {
    fn set(&mut self, lo: usize, width: usize, value: u32) {
        for i in 0..width {
            let bit = lo + i;
            let (w, b) = (bit / 32, bit % 32);
            if (value >> i) & 1 == 1 {
                self.words[w] |= 1 << b;
            } else {
                self.words[w] &= !(1 << b);
            }
        }
    }

    /// A header for `stage`, SPHV4, SASS version 1 - what every shader
    /// for this card starts as.
    pub fn new(stage: Stage) -> Header {
        let mut h = Header { words: [0; 32], stage };
        // SPH_TYPE 4:0 - 1 vertex/tessellation/geometry, 2 pixel.
        h.set(0, 5, if stage == Stage::Fragment { 2 } else { 1 });
        // VERSION 9:5.
        h.set(5, 5, 4);
        // SHADER_TYPE 13:10 - 1 vertex, 5 pixel.
        h.set(10, 4, if stage == Stage::Fragment { 5 } else { 1 });
        // SASS_VERSION 20:17.
        h.set(17, 4, 1);
        if stage == Stage::Fragment {
            // MRT_ENABLE 14: Vulkan names every output's location, so
            // colour 0 is never broadcast to the others.
            h.set(14, 1, 1);
        } else {
            // ISBE space sharing, bit 25, as NAK sets it for vertex
            // shaders.
            h.set(25, 1, 1);
        }
        h
    }

    /// Attribute words a vertex shader reads: bit n is a[0x80 + 4n].
    pub fn set_vertex_inputs(&mut self, mask: u128) {
        assert!(self.stage == Stage::Vertex);
        // IMAP_GENERIC_VECTOR, bits 319:192.
        for i in 0..4 {
            self.set(192 + i * 32, 32, (mask >> (i * 32)) as u32);
        }
    }

    /// Generic attribute words a vertex shader writes: bit n is
    /// a[0x80 + 4n].
    pub fn set_vertex_outputs(&mut self, mask: u128) {
        assert!(self.stage == Stage::Vertex);
        // OMAP_GENERIC_VECTOR, bits 559:432.
        for i in 0..4 {
            self.set(432 + i * 32, 32, (mask >> (i * 32)) as u32);
        }
    }

    /// The position the vertex shader writes, x y z w (OMAP_POSITION,
    /// bits 431:428).
    pub fn set_writes_position(&mut self, components: u8) {
        assert!(self.stage == Stage::Vertex);
        self.set(428, 4, components as u32);
    }

    /// The first and last attribute words the vertex shader stores to,
    /// as addresses over four - position's a[0x70] is 28 (STORE_REQ_START
    /// 147:140, STORE_REQ_END 159:152).
    pub fn set_store_range(&mut self, start: u8, end: u8) {
        self.set(140, 8, start as u32);
        self.set(152, 8, end as u32);
    }

    /// System values a shader reads, the AB word (IMAP_SYSTEM_VALUES_AB,
    /// bits 191:160).
    pub fn set_system_values_in_ab(&mut self, value: u32) {
        self.set(160, 32, value);
    }

    /// System values a vertex shader reads from 0x2c0 up, the C word
    /// (IMAP_SYSTEM_VALUES_C for VTG stages, bits 351:336): bit 14 the
    /// instance id (0x2f8), bit 15 the vertex id (0x2fc).
    pub fn set_system_values_in_c(&mut self, value: u16) {
        assert!(self.stage == Stage::Vertex);
        self.set(336, 16, value as u32);
    }

    /// How a pixel shader receives generic input component `index` (two
    /// bits each from bit 192).
    pub fn set_pixel_input(&mut self, index: usize, imap: PixelImap) {
        assert!(self.stage == Stage::Fragment && index < 128);
        self.set(192 + index * 2, 2, imap as u32);
    }

    /// A pixel shader that kills (demotes) threads: SPH KILLS_PIXELS,
    /// word 0 bit 15 (NAK's set_kills_pixels).
    pub fn set_kills_pixels(&mut self) {
        assert!(self.stage == Stage::Fragment);
        self.set(15, 1, 1);
    }

    /// A shader that reads or writes memory by address or by surface -
    /// storage buffers, storage images, texel buffers' surface access
    /// (DOES_LOAD_OR_STORE, word 0 bit 26), and one that writes it
    /// (DOES_GLOBAL_STORE, bit 16): cla097sph.h's SPHV3T1 fields, which
    /// NAK sets from the same facts (uses_global_mem, writes_global_mem).
    pub fn set_memory(&mut self, loads_or_stores: bool, stores: bool) {
        self.set(26, 1, loads_or_stores as u32);
        self.set(16, 1, stores as u32);
    }

    /// Colour components a pixel shader writes, four bits a target
    /// (OMAP_TARGET, bits 607:576).
    pub fn set_pixel_outputs(&mut self, mask: u32) {
        assert!(self.stage == Stage::Fragment);
        self.set(576, 32, mask);
    }
}

//! How a draw's pixels meet its colour targets: blending, write masks,
//! the logic op, alpha to coverage and the sample mask.
//!
//! The encoding is NVK's (Mesa, MIT): its context init sets the fixed
//! words below once (`nvk_push_draw_state_init`), and its colour-blend
//! flush sends the rest from Vulkan's state (`nvk_flush_cb_state`): per
//! target SET_BLEND(i) and the seven SET_BLEND_PER_TARGET_* words - the
//! equation for colour and for alpha, separately - the write masks
//! through SET_CT_WRITE(i) (its NVK_MME_SET_WRITE_MASK macro, done here
//! in the stream), the blend constant, and the logic op. Method
//! addresses and fields are NVIDIA's class header for this card,
//! clc797.h (MIT), checked by name in the tests below.
//!
//! What it means, in Vulkan's terms, for target i: when blending, the
//! colour written is `op(src * srcFactor, dst * dstFactor)` for red,
//! green and blue, and the same with the alpha factors and op for alpha
//! (min and max ignore the factors). Each factor is Vulkan's
//! VkBlendFactor, SRC1 ones naming the pixel shader's second colour of
//! location 0 (target 1's output, which the compiler puts there). Only
//! the components the write mask names are written, blended or not.
//!
//! There is no SET_INDEPENDENT_BLEND on this class: what makes the
//! targets independent is SET_BLEND_STATE_PER_TARGET, after which the
//! per-target methods are the ones read and the single-target
//! SET_BLEND_COLOR_OP family is not.

use crate::gpfifo::GR_SUBCHANNEL;

/// Colour targets a draw can bind (SET_CT_SELECT's eight, NVK_MAX_RTS).
pub const MAX_TARGETS: usize = 8;

/// `SET_BLEND(i)`: target i's blend enable, bit 0; stride 4.
pub const SET_BLEND: u32 = 0x1360;
/// `SET_BLEND_STATE_PER_TARGET`: the per-target blend methods are used.
pub const SET_BLEND_STATE_PER_TARGET: u32 = 0x12e4;
/// `SET_BLEND_SEPARATE_FOR_ALPHA` (the single-target form; NVK sets it).
pub const SET_BLEND_SEPARATE_FOR_ALPHA: u32 = 0x133c;
/// `SET_BLEND_PER_TARGET_SEPARATE_FOR_ALPHA(j)`, then COLOR_OP,
/// COLOR_SOURCE_COEFF, COLOR_DEST_COEFF, ALPHA_OP, ALPHA_SOURCE_COEFF,
/// ALPHA_DEST_COEFF: seven consecutive methods, stride 32 per target.
pub const SET_BLEND_PER_TARGET: u32 = 0x1e00;
pub const PER_TARGET_STRIDE: u32 = 32;
/// `SET_BLEND_CONST_RED`, GREEN, BLUE, ALPHA: four f32s.
pub const SET_BLEND_CONST_RED: u32 = 0x131c;
/// `SET_CT_WRITE(i)`: R bit 0, G 4, B 8, A 12; stride 4.
pub const SET_CT_WRITE: u32 = 0x1a00;
/// `SET_SINGLE_CT_WRITE_CONTROL`: CT_WRITE(0) for every target.
pub const SET_SINGLE_CT_WRITE_CONTROL: u32 = 0x0f90;
/// `SET_SINGLE_ROP_CONTROL`, off (NVK).
pub const SET_SINGLE_ROP_CONTROL: u32 = 0x135c;
/// `SET_BLEND_PER_FORMAT_ENABLE`: SNORM8_UNORM16_SNORM16 (bit 4) - those
/// formats blend too (NVK).
pub const SET_BLEND_PER_FORMAT_ENABLE: u32 = 0x1140;
pub const BLEND_SNORM8_UNORM16_SNORM16: u32 = 1 << 4;
/// `SET_BLEND_OPT_CONTROL`: ALLOW_FLOAT_PIXEL_KILLS (NVK).
pub const SET_BLEND_OPT_CONTROL: u32 = 0x0fdc;
/// `SET_BLEND_FLOAT_OPTION`: ZERO_TIMES_ANYTHING_IS_ZERO (NVK).
pub const SET_BLEND_FLOAT_OPTION: u32 = 0x19c0;
/// `SET_COLOR_CLAMP`: on (NVK) - a fixed-point target's colour is
/// clamped to its range before it is blended, as Vulkan says.
pub const SET_COLOR_CLAMP: u32 = 0x2600;
/// `SET_LOGIC_OP` (enable) and `SET_LOGIC_OP_FUNC` right behind it.
pub const SET_LOGIC_OP: u32 = 0x19c4;
/// `SET_ANTI_ALIAS_ALPHA_CONTROL`: ALPHA_TO_COVERAGE bit 0,
/// ALPHA_TO_ONE bit 4.
pub const SET_ANTI_ALIAS_ALPHA_CONTROL: u32 = 0x153c;
/// `SET_ALPHA_TO_COVERAGE_OVERRIDE`: QUALIFY_BY_ANTI_ALIAS_ENABLE (bit
/// 0), not by the shader's sample mask output (NVK's init).
pub const SET_ALPHA_TO_COVERAGE_OVERRIDE: u32 = 0x16b4;
/// `SET_SAMPLE_MASK_X0_Y0`, X1_Y0, X0_Y1, X1_Y1: the sample mask for
/// each pixel of a 2x2 quad, sixteen bits each (NVK sends Vulkan's
/// mask to all four).
pub const SET_SAMPLE_MASK_X0_Y0: u32 = 0x0fbc;

/// A VkBlendOp (ADD 0 .. MAX 4) as the class's OGL encoding (NVK's
/// vk_to_nv9097_blend_op): FUNC_ADD 0x8006, FUNC_SUBTRACT 0x800a,
/// FUNC_REVERSE_SUBTRACT 0x800b, MIN 0x8007, MAX 0x8008.
pub const fn op(vk: u32) -> u32 {
    match vk {
        1 => 0x800a,
        2 => 0x800b,
        3 => 0x8007,
        4 => 0x8008,
        _ => 0x8006,
    }
}

/// A VkBlendFactor (ZERO 0 .. ONE_MINUS_SRC1_ALPHA 18) as the class's
/// OGL encoding (NVK's vk_to_nv9097_blend_factor).
pub const fn factor(vk: u32) -> u32 {
    match vk {
        0 => 0x4000,  // ZERO
        1 => 0x4001,  // ONE
        2 => 0x4300,  // SRC_COLOR
        3 => 0x4301,  // ONE_MINUS_SRC_COLOR
        4 => 0x4306,  // DST_COLOR
        5 => 0x4307,  // ONE_MINUS_DST_COLOR
        6 => 0x4302,  // SRC_ALPHA
        7 => 0x4303,  // ONE_MINUS_SRC_ALPHA
        8 => 0x4304,  // DST_ALPHA
        9 => 0x4305,  // ONE_MINUS_DST_ALPHA
        10 => 0xc001, // CONSTANT_COLOR
        11 => 0xc002, // ONE_MINUS_CONSTANT_COLOR
        12 => 0xc003, // CONSTANT_ALPHA
        13 => 0xc004, // ONE_MINUS_CONSTANT_ALPHA
        14 => 0x4308, // SRC_ALPHA_SATURATE
        15 => 0xc900, // SRC1_COLOR
        16 => 0xc901, // ONE_MINUS_SRC1_COLOR
        17 => 0xc902, // SRC1_ALPHA
        18 => 0xc903, // ONE_MINUS_SRC1_ALPHA
        _ => 0x4000,
    }
}

/// Whether a VkBlendFactor reads the shader's second colour.
pub const fn is_src1(vk: u32) -> bool {
    matches!(vk, 15..=18)
}

/// A VkLogicOp (CLEAR 0 .. SET 15) as SET_LOGIC_OP_FUNC: 0x1500 + op
/// (NVK's vk_to_nv9097_logic_op asserts the same).
pub const fn logic_op(vk: u32) -> u32 {
    0x1500 | (vk & 0xf)
}

/// A write mask (VkColorComponentFlags: R 1, G 2, B 4, A 8) as
/// SET_CT_WRITE's word: a nibble per component.
pub const fn ct_write(mask: u32) -> u32 {
    (mask & 1) | ((mask >> 1) & 1) << 4 | ((mask >> 2) & 1) << 8 | ((mask >> 3) & 1) << 12
}

/// One colour target's blend and write mask, in Vulkan's values.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Target {
    pub enable: bool,
    /// VkBlendFactor and VkBlendOp, colour then alpha.
    pub src_color: u32,
    pub dst_color: u32,
    pub color_op: u32,
    pub src_alpha: u32,
    pub dst_alpha: u32,
    pub alpha_op: u32,
    /// VkColorComponentFlags: the components written.
    pub write: u32,
}

impl Target {
    /// No blending, every component written: ONE, ZERO, ADD.
    pub const OPAQUE: Target = Target {
        enable: false, src_color: 1, dst_color: 0, color_op: 0, src_alpha: 1, dst_alpha: 0, alpha_op: 0,
        write: 0xf,
    };

    /// The seven SET_BLEND_PER_TARGET_* words: separate for alpha, then
    /// the colour and alpha equations.
    pub fn equation(&self) -> [u32; 7] {
        [1, op(self.color_op), factor(self.src_color), factor(self.dst_color),
         op(self.alpha_op), factor(self.src_alpha), factor(self.dst_alpha)]
    }
}

/// Everything about how a draw's pixels are written to its colour
/// targets. Plain values only - all-zero bytes are a valid value, as the
/// state shadow's memo needs.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Blend {
    pub targets: [Target; MAX_TARGETS],
    /// The blend constant, four f32s as bits.
    pub constants: [u32; 4],
    /// The logic op, when on: a VkLogicOp.
    pub logic: bool,
    pub logic_op: u32,
    pub alpha_to_coverage: bool,
    /// The sample mask (one sample here: bit 0 decides).
    pub sample_mask: u32,
}

impl Blend {
    /// Opaque, every component of every target, no logic op, every
    /// sample: what a pipeline with no colour blend state means.
    pub const OPAQUE: Blend = Blend {
        targets: [Target::OPAQUE; MAX_TARGETS], constants: [0; 4], logic: false, logic_op: 3,
        alpha_to_coverage: false, sample_mask: 0xffff,
    };

    /// Every word of it for a draw binding `count` colour targets, in a
    /// fixed order: NVK's context words, then the constant, the logic
    /// op, alpha to coverage and the sample mask, then per target the
    /// enables, the equations and the write masks. Sent whole; the
    /// shadow drops what has not changed.
    pub fn emit(&self, count: u32, m: &mut dyn FnMut(u32, &[u32])) {
        let n = (count as usize).clamp(1, MAX_TARGETS);
        // Fixed, as NVK's context init leaves them.
        m(SET_BLEND_STATE_PER_TARGET, &[1]);
        m(SET_BLEND_SEPARATE_FOR_ALPHA, &[1]);
        m(SET_SINGLE_ROP_CONTROL, &[0]);
        m(SET_BLEND_PER_FORMAT_ENABLE, &[BLEND_SNORM8_UNORM16_SNORM16]);
        m(SET_BLEND_OPT_CONTROL, &[1]);
        m(SET_BLEND_FLOAT_OPTION, &[1]);
        m(SET_COLOR_CLAMP, &[1]);
        m(SET_ALPHA_TO_COVERAGE_OVERRIDE, &[1]);
        // The draw's.
        m(SET_BLEND_CONST_RED, &self.constants);
        m(SET_LOGIC_OP, &[self.logic as u32, logic_op(self.logic_op)]);
        m(SET_ANTI_ALIAS_ALPHA_CONTROL, &[self.alpha_to_coverage as u32]);
        let mask = self.sample_mask & 0xffff;
        m(SET_SAMPLE_MASK_X0_Y0, &[mask, mask, mask, mask]);
        let mut enables = [0u32; MAX_TARGETS];
        let mut writes = [0u32; MAX_TARGETS];
        for (i, t) in self.targets.iter().enumerate().take(n) {
            enables[i] = t.enable as u32;
            writes[i] = ct_write(t.write);
        }
        m(SET_BLEND, &enables[..n]);
        for (i, t) in self.targets.iter().enumerate().take(n) {
            m(SET_BLEND_PER_TARGET + i as u32 * PER_TARGET_STRIDE, &t.equation());
        }
        m(SET_CT_WRITE, &writes[..n]);
        // One mask for all, when they agree - NVK's macro's rule.
        let common = writes[..n].iter().all(|w| *w == writes[0]);
        m(SET_SINGLE_CT_WRITE_CONTROL, &[common as u32]);
    }
}

/// `emit`'s words as a stream of their own (subchannel 0).
pub fn words(b: &Blend, count: u32) -> alloc::vec::Vec<u32> {
    let mut w = alloc::vec::Vec::new();
    b.emit(count, &mut |method, data| {
        w.push(crate::gpfifo::header(method, data.len() as u32, GR_SUBCHANNEL));
        w.extend_from_slice(data);
    });
    w
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::gpfifo::header;

    /// The class header, as published (MIT).
    const CLC797: &str = include_str!("../tests/nvidia/clc797.h");

    fn define(name: &str) -> &'static str {
        for line in CLC797.lines() {
            let mut it = line.split_whitespace();
            if it.next() == Some("#define") && it.next() == Some(name) {
                let v = it.next().unwrap();
                return std::boxed::Box::leak(v.trim_start_matches('(').trim_end_matches(')').into());
            }
        }
        std::panic!("{name} is not in clc797.h");
    }

    fn number(name: &str) -> u32 {
        u32::from_str_radix(define(name).trim_start_matches("0x").trim_start_matches("0X"), 16).unwrap()
    }

    /// An indexed method's first: `(0x1e00+(j)*32)` is 0x1e00.
    fn first(name: &str) -> u32 {
        let v = define(name).split('+').next().unwrap();
        u32::from_str_radix(v.trim_start_matches("0x"), 16).unwrap()
    }

    /// An indexed method's stride: the `*32` of `(0x1e00+(j)*32)`.
    fn stride(name: &str) -> u32 {
        define(name).rsplit('*').next().unwrap().trim_end_matches(')').parse().unwrap()
    }

    fn lo(name: &str) -> u32 {
        define(name).split_once(':').unwrap().1.parse().unwrap()
    }

    #[test]
    fn method_addresses_are_the_class_headers() {
        assert_eq!(SET_BLEND, first("NVC797_SET_BLEND(i)"));
        assert_eq!(stride("NVC797_SET_BLEND(i)"), 4);
        assert_eq!(SET_BLEND_STATE_PER_TARGET, number("NVC797_SET_BLEND_STATE_PER_TARGET"));
        assert_eq!(SET_BLEND_SEPARATE_FOR_ALPHA, number("NVC797_SET_BLEND_SEPARATE_FOR_ALPHA"));
        assert_eq!(SET_BLEND_CONST_RED, number("NVC797_SET_BLEND_CONST_RED"));
        for (k, c) in ["GREEN", "BLUE", "ALPHA"].iter().enumerate() {
            assert_eq!(number(&std::format!("NVC797_SET_BLEND_CONST_{c}")), SET_BLEND_CONST_RED + 4 * (k as u32 + 1));
        }
        assert_eq!(SET_CT_WRITE, first("NVC797_SET_CT_WRITE(i)"));
        assert_eq!(stride("NVC797_SET_CT_WRITE(i)"), 4);
        assert_eq!(SET_SINGLE_CT_WRITE_CONTROL, number("NVC797_SET_SINGLE_CT_WRITE_CONTROL"));
        assert_eq!(SET_SINGLE_ROP_CONTROL, number("NVC797_SET_SINGLE_ROP_CONTROL"));
        assert_eq!(SET_BLEND_PER_FORMAT_ENABLE, number("NVC797_SET_BLEND_PER_FORMAT_ENABLE"));
        assert_eq!(BLEND_SNORM8_UNORM16_SNORM16, 1 << lo("NVC797_SET_BLEND_PER_FORMAT_ENABLE_SNORM8_UNORM16_SNORM16"));
        assert_eq!(SET_BLEND_OPT_CONTROL, number("NVC797_SET_BLEND_OPT_CONTROL"));
        assert_eq!(SET_BLEND_FLOAT_OPTION, number("NVC797_SET_BLEND_FLOAT_OPTION"));
        assert_eq!(SET_COLOR_CLAMP, number("NVC797_SET_COLOR_CLAMP"));
        assert_eq!(SET_LOGIC_OP, number("NVC797_SET_LOGIC_OP"));
        assert_eq!(number("NVC797_SET_LOGIC_OP_FUNC"), SET_LOGIC_OP + 4);
        assert_eq!(SET_ANTI_ALIAS_ALPHA_CONTROL, number("NVC797_SET_ANTI_ALIAS_ALPHA_CONTROL"));
        assert_eq!(lo("NVC797_SET_ANTI_ALIAS_ALPHA_CONTROL_ALPHA_TO_COVERAGE"), 0);
        assert_eq!(SET_ALPHA_TO_COVERAGE_OVERRIDE, number("NVC797_SET_ALPHA_TO_COVERAGE_OVERRIDE"));
        assert_eq!(lo("NVC797_SET_ALPHA_TO_COVERAGE_OVERRIDE_QUALIFY_BY_ANTI_ALIAS_ENABLE"), 0);
        assert_eq!(SET_SAMPLE_MASK_X0_Y0, number("NVC797_SET_SAMPLE_MASK_X0_Y0"));
        for (k, q) in ["X1_Y0", "X0_Y1", "X1_Y1"].iter().enumerate() {
            assert_eq!(number(&std::format!("NVC797_SET_SAMPLE_MASK_{q}")), SET_SAMPLE_MASK_X0_Y0 + 4 * (k as u32 + 1));
        }
        // The per-target equation: seven consecutive methods in the
        // order `Target::equation` writes them, 32 bytes per target.
        let names = ["SEPARATE_FOR_ALPHA", "COLOR_OP", "COLOR_SOURCE_COEFF", "COLOR_DEST_COEFF", "ALPHA_OP",
                     "ALPHA_SOURCE_COEFF", "ALPHA_DEST_COEFF"];
        for (k, n) in names.iter().enumerate() {
            let name = std::format!("NVC797_SET_BLEND_PER_TARGET_{n}(j)");
            assert_eq!(first(&name), SET_BLEND_PER_TARGET + 4 * k as u32, "{name}");
            assert_eq!(stride(&name), PER_TARGET_STRIDE, "{name}");
        }
        // The write mask's four enables.
        for (bit, c) in ["R", "G", "B", "A"].iter().enumerate() {
            assert_eq!(1 << lo(&std::format!("NVC797_SET_CT_WRITE_{c}_ENABLE")), ct_write(1 << bit));
        }
        assert_eq!(ct_write(0xf), 0x1111);
        assert_eq!(ct_write(0b0101), 0x0101);
    }

    /// Every VkBlendOp and VkBlendFactor, by the class header's name for
    /// it - the colour and the alpha methods both, source and dest.
    #[test]
    fn ops_and_factors_are_the_class_headers() {
        let ops = ["FUNC_ADD", "FUNC_SUBTRACT", "FUNC_REVERSE_SUBTRACT", "MIN", "MAX"];
        for (vk, n) in ops.iter().enumerate() {
            for which in ["COLOR_OP", "ALPHA_OP"] {
                assert_eq!(op(vk as u32), number(&std::format!("NVC797_SET_BLEND_PER_TARGET_{which}_V_OGL_{n}")),
                           "{which} {n}");
            }
        }
        let factors = ["ZERO", "ONE", "SRC_COLOR", "ONE_MINUS_SRC_COLOR", "DST_COLOR", "ONE_MINUS_DST_COLOR",
                       "SRC_ALPHA", "ONE_MINUS_SRC_ALPHA", "DST_ALPHA", "ONE_MINUS_DST_ALPHA", "CONSTANT_COLOR",
                       "ONE_MINUS_CONSTANT_COLOR", "CONSTANT_ALPHA", "ONE_MINUS_CONSTANT_ALPHA",
                       "SRC_ALPHA_SATURATE", "SRC1COLOR", "INVSRC1COLOR", "SRC1ALPHA", "INVSRC1ALPHA"];
        for (vk, n) in factors.iter().enumerate() {
            for which in ["COLOR_SOURCE_COEFF", "COLOR_DEST_COEFF", "ALPHA_SOURCE_COEFF", "ALPHA_DEST_COEFF"] {
                let name = std::format!("NVC797_SET_BLEND_PER_TARGET_{which}_V_OGL_{n}");
                assert_eq!(factor(vk as u32), number(&name), "{name}");
            }
        }
        assert!(is_src1(15) && is_src1(18) && !is_src1(14) && !is_src1(10));
        let logic = ["CLEAR", "AND", "AND_REVERSE", "COPY", "AND_INVERTED", "NOOP", "XOR", "OR", "NOR", "EQUIV",
                     "INVERT", "OR_REVERSE", "COPY_INVERTED", "OR_INVERTED", "NAND", "SET"];
        for (vk, n) in logic.iter().enumerate() {
            assert_eq!(logic_op(vk as u32), number(&std::format!("NVC797_SET_LOGIC_OP_FUNC_V_{n}")), "{n}");
        }
    }

    /// Three targets, the second blending additively with a mask of
    /// red and alpha: its enable, its equation at 0x1e20, its mask; the
    /// masks differ so the single-mask control is off.
    #[test]
    fn a_draw_states_each_targets_own() {
        let mut b = Blend::OPAQUE;
        b.targets[1] = Target { enable: true, src_color: 1, dst_color: 1, color_op: 0, src_alpha: 6, dst_alpha: 7,
                                alpha_op: 4, write: 0b1001 };
        b.constants = [0.5f32.to_bits(), 0, 0, 1.0f32.to_bits()];
        let w = words(&b, 3);
        let at = |m: u32, n: u32| w.iter().position(|x| *x == header(m, n, 0)).expect("method") + 1;
        assert_eq!(&w[at(SET_BLEND, 3)..][..3], &[0, 1, 0]);
        assert_eq!(&w[at(SET_BLEND_PER_TARGET + 32, 7)..][..7], &[1, 0x8006, 0x4001, 0x4001, 0x8008, 0x4302, 0x4303]);
        assert_eq!(&w[at(SET_BLEND_PER_TARGET, 7)..][..7], &[1, 0x8006, 0x4001, 0x4000, 0x8006, 0x4001, 0x4000]);
        assert_eq!(&w[at(SET_CT_WRITE, 3)..][..3], &[0x1111, 0x1001, 0x1111]);
        assert_eq!(w[at(SET_SINGLE_CT_WRITE_CONTROL, 1)], 0);
        assert_eq!(&w[at(SET_BLEND_CONST_RED, 4)..][..4], &b.constants);
        assert_eq!(&w[at(SET_LOGIC_OP, 2)..][..2], &[0, 0x1503]);
        // Nothing past the third target.
        assert!(!w.contains(&header(SET_BLEND_PER_TARGET + 3 * 32, 7, 0)));
        // One target, opaque: one mask, the single control on.
        let w = words(&Blend::OPAQUE, 1);
        let at = |m: u32, n: u32| w.iter().position(|x| *x == header(m, n, 0)).expect("method") + 1;
        assert_eq!(w[at(SET_CT_WRITE, 1)], 0x1111);
        assert_eq!(w[at(SET_SINGLE_CT_WRITE_CONTROL, 1)], 1);
        assert_eq!(w[at(SET_BLEND_STATE_PER_TARGET, 1)], 1);
    }
}

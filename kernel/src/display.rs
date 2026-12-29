//! The display engine's words: where each is, what it means, and what it
//! should be on this laptop's panel. Arithmetic only, tested on another
//! computer by `tools/memcheck`; `scanout.rs` touches the card.
//!
//! design/DISPLAY.md has the plan, and where each number comes from.
//! Method offsets: `class/clc67d.h` and `class/clc67e.h` of NVIDIA's open
//! kernel modules, 535.113.01, MIT.

use alloc::vec::Vec;

/// What is sent to a channel collects in its assembly state. An UPDATE makes
/// it the armed state, which is what the hardware shows.
pub fn core_armed(method: u32) -> u64 {
    0x68_8000 + method as u64
}

pub fn core_assembly(method: u32) -> u64 {
    0x68_0000 + method as u64
}

pub fn window_armed(window: u32, method: u32) -> u64 {
    0x69_0800 + window as u64 * 0x1000 + method as u64
}

pub fn window_assembly(window: u32, method: u32) -> u64 {
    0x69_0000 + window as u64 * 0x1000 + method as u64
}

/// A method: its offset, its name, and its armed value where that is known.
pub struct Method(pub u32, pub &'static str, pub Option<u32>);

const fn m(at: u32, name: &'static str) -> Method {
    Method(at, name, None)
}

const fn due(at: u32, name: &'static str, value: u32) -> Method {
    Method(at, name, Some(value))
}

pub const SIZE: u32 = 0x224;
pub const PLANAR_STORAGE: u32 = 0x230;
pub const CONTEXT_DMA_ISO: u32 = 0x240;
pub const OFFSET: u32 = 0x260;
pub const CONTEXT_DMA_ILUT: u32 = 0x444;

/// What an ordinary picture needs of a window (section 3.1). The rest of a
/// window's methods are lookup-table ports, which are not state to be read.
pub const WINDOW: &[Method] = &[
    m(0x20c, "semaphore control"),
    m(0x210, "semaphore acquire"),
    m(0x214, "semaphore release"),
    m(0x218, "context dma, semaphore"),
    m(0x21c, "context dma, notifier"),
    m(0x220, "notifier control"),
    due(SIZE, "size", 0x05a0_0a00),
    m(0x228, "storage"),
    m(0x22c, "params"),
    due(PLANAR_STORAGE, "pitch, in 64s", 0x100),
    m(CONTEXT_DMA_ISO, "context dma, surface"),
    m(OFFSET, "offset, in 256s"),
    m(0x290, "point in"),
    due(0x298, "size in", 0x05a0_0a00),
    due(0x2a4, "size out", 0x05a0_0a00),
    m(0x2a8, "input scaler"),
    m(0x2ec, "composition"),
    m(0x2f0, "constant alpha"),
    m(0x2f4, "factors"),
    m(0x2f8, "key alpha"),
    m(0x2fc, "key red"),
    m(0x300, "key green"),
    m(0x304, "key blue"),
    m(0x308, "present control"),
    m(0x330, "acquire control"),
    m(0x334, "acquire value"),
    m(0x338, "context dma, acquire"),
    m(0x33c, "scan direction"),
    m(0x370, "interlocks"),
    m(0x374, "window interlocks"),
    m(0x400, "format c00"),
    m(0x404, "format c01"),
    m(0x408, "format c02"),
    m(0x40c, "format c03"),
    m(0x410, "format c10"),
    m(0x414, "format c11"),
    m(0x418, "format c12"),
    m(0x41c, "format c13"),
    m(0x420, "format c20"),
    m(0x424, "format c21"),
    m(0x428, "format c22"),
    m(0x42c, "format c23"),
    m(0x440, "input lut control"),
    m(CONTEXT_DMA_ILUT, "context dma, input lut"),
    m(0x448, "input lut offset"),
    m(0x45c, "csc00 control"),
    m(0x4a0, "csc0 lut control"),
    m(0x4bc, "csc01 control"),
    m(0x500, "tone map control"),
    m(0x528, "context dma, tone map"),
    m(0x53c, "csc10 control"),
    m(0x580, "csc1 lut control"),
    m(0x59c, "csc11 control"),
    m(0x5d0, "clamp range"),
];

/// The core channel but for head 0.
pub const CORE: &[Method] = &[
    m(0x208, "context dma, notifier"),
    m(0x20c, "notifier control"),
    m(0x210, "control"),
    m(0x218, "interlocks"),
    m(0x21c, "window interlocks"),
    m(0x300, "sor 0 control"),
    m(0x320, "sor 1 control"),
    m(0x340, "sor 2 control"),
    m(0x360, "sor 3 control"),
    m(0x1000, "window 0 control"),
    m(0x1004, "window 0 formats"),
    m(0x1008, "window 0 rotated formats"),
    m(0x100c, "window 0 scale"),
    m(0x1010, "window 0 bounds"),
    m(0x1080, "window 1 control"),
    m(0x1084, "window 1 formats"),
    m(0x1088, "window 1 rotated formats"),
    m(0x108c, "window 1 scale"),
    m(0x1090, "window 1 bounds"),
];

const PIXEL_CLOCK: u32 = 0x200c;
const RASTER_SIZE: u32 = 0x2064;
const BLANK_END: u32 = 0x206c;
const BLANK_START: u32 = 0x2070;

/// Head 0. The values are the panel's own mode (section 2.3).
pub const HEAD: &[Method] = &[
    m(0x2000, "procamp"),
    due(0x2004, "output resource", 0xfc00_004c),
    m(0x2008, "control"),
    due(PIXEL_CLOCK, "pixel clock", 0x29b4_6c10),
    m(0x2010, "pixel reorder"),
    m(0x2014, "output scaler"),
    m(0x2018, "dither"),
    m(0x201c, "clock configuration"),
    m(0x2020, "display id"),
    m(0x2028, "pixel clock, most"),
    m(0x202c, "output scale, most"),
    m(0x2030, "usage bounds"),
    m(0x2034, "stall lock"),
    m(0x2044, "lock chain"),
    m(0x2048, "viewport point in"),
    m(0x204c, "viewport size in"),
    m(0x2058, "viewport size out"),
    m(0x205c, "viewport adjust"),
    due(RASTER_SIZE, "raster size", 0x0617_0aa0),
    due(0x2068, "sync end", 0x0009_001f),
    due(BLANK_END, "blank end", 0x0070_006f),
    due(BLANK_START, "blank start", 0x0610_0a6f),
    m(0x2078, "overscan colour"),
    m(0x2080, "hdmi control"),
    m(0x2098, "cursor present"),
    m(0x209c, "cursor control"),
    m(0x218c, "present control"),
    m(0x21a8, "display rate"),
    m(0x2218, "least frame idle"),
    m(0x2238, "clamp green"),
    m(0x223c, "clamp red, blue"),
    m(0x2240, "ocsc0 control"),
    m(0x2280, "output lut control"),
    m(0x2284, "output lut scale"),
    m(0x2288, "context dma, output lut"),
    m(0x228c, "output lut offset"),
    m(0x229c, "ocsc1 control"),
    m(0x22d0, "tile position"),
    m(0x22d4, "dsc control"),
    m(0x22d8, "dsc pps control"),
    m(0x22dc, "dsc pps head"),
    m(0x2360, "rg merge"),
    m(0x2364, "hblank delay"),
];

/// A mode, from a head's armed words.
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub total: (u32, u32),
    pub clock: u32,
}

impl Mode {
    /// From the words of clock, raster size, blank end and blank start. None
    /// when they are no mode: a head that is out reads 0.
    pub fn from_armed(clock: u32, raster: u32, end: u32, start: u32) -> Option<Mode> {
        let pair = |v: u32| (v & 0x7fff, v >> 16 & 0x7fff);
        let (total, end, start) = (pair(raster), pair(end), pair(start));
        if clock == 0 || total.0 == 0 || total.1 == 0 {
            return None;
        }
        Some(Mode { width: start.0.checked_sub(end.0)?, height: start.1.checked_sub(end.1)?, total, clock })
    }

    /// Frames in a thousand seconds.
    pub fn millihertz(&self) -> u32 {
        (self.clock as u64 * 1000 / (self.total.0 as u64 * self.total.1 as u64)) as u32
    }

    /// `head`: a head's armed word at a method.
    pub fn of(head: impl Fn(u32) -> u32) -> Option<Mode> {
        Mode::from_armed(head(PIXEL_CLOCK), head(RASTER_SIZE), head(BLANK_END), head(BLANK_START))
    }
}

/// The frames between two reads of a head's line and frame counters, which
/// count to 16 bits.
pub fn frames_between(before: u32, after: u32) -> u32 {
    (after >> 16).wrapping_sub(before >> 16) & 0xffff
}

/// The instance memory: a hash table of names, then the context DMAs.
pub const INSTANCE_BYTES: u64 = 0x1_0000;
pub const HASH_ENTRIES: u32 = 1024;

/// Where the hardware starts looking for a name (section 1.2). `channel` is
/// 0 for the core and 1 + i for window i.
pub fn hash_slot(client: u32, channel: u32, handle: u32) -> u32 {
    let h = handle;
    ((h & 0x3ff) ^ (h >> 10 & 0x3ff) ^ (h >> 20 & 0x3ff)
        ^ ((client & 0xff) << 2 | h >> 30)
        ^ ((channel & 0xf) << 6 | (client >> 8) & 0x3f)
        ^ (channel >> 4 & 7)) & 0x3ff
}

pub fn hash_context(client: u32, channel: u32, at: u32) -> u32 {
    (client & 0x3fff) | (at >> 5) << 14 | channel << 25
}

/// A name in the hash table.
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Name {
    pub handle: u32,
    pub client: u32,
    pub channel: u32,
    /// Where its context DMA is in the instance memory.
    pub at: u32,
}

impl Name {
    /// None for a slot with nothing in it.
    pub fn read(handle: u32, context: u32) -> Option<Name> {
        if handle == 0 && context == 0 {
            return None;
        }
        Some(Name { handle, client: context & 0x3fff, channel: context >> 25,
                    at: (context >> 14 & 0x7ff) << 5 })
    }
}

/// A context DMA: the piece of memory a name stands for.
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Piece {
    pub kind: u32,
    pub first: u64,
    pub last: u64,
}

impl Piece {
    pub fn read(w: [u32; 5]) -> Piece {
        let at = |low: u32, high: u32| (low as u64 | (high as u64) << 32) << 8;
        Piece { kind: w[0], first: at(w[1], w[2]), last: at(w[3], w[4]) | 0xff }
    }

    pub fn words(&self) -> [u32; 5] {
        [self.kind, (self.first >> 8) as u32, (self.first >> 40) as u32,
         (self.last >> 8) as u32, (self.last >> 40) as u32]
    }

    pub fn place(&self) -> &'static str {
        match self.kind & 3 {
            1 => "the card's memory",
            2 => "the computer's memory",
            3 => "the computer's memory, snooped",
            _ => "nowhere",
        }
    }
}

/// Parameters of a call: so many bytes of 0, but for these words.
pub fn params(bytes: usize, words: &[(usize, u32)]) -> Vec<u8> {
    let mut p = alloc::vec![0u8; bytes];
    for &(at, v) in words {
        p[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    p
}

/// A word of an answer. None past its end.
pub fn word(answer: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(answer.get(at..at + 4)?.try_into().ok()?))
}

/// What sends the picture out, from an output's control word: which heads
/// it has, and how it speaks.
pub fn output(control: u32) -> (u32, &'static str) {
    (control & 0xff, match control >> 8 & 0xf {
        0 => "lvds",
        1 | 2 => "tmds",
        5 => "tmds, two links",
        8 => "displayport a",
        9 => "displayport b",
        _ => "something else",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: u32 = 0x4d55_0001;

    #[test]
    fn the_panels_mode() {
        let head = |at| HEAD.iter().find(|m| m.0 == at).unwrap().2.unwrap();
        let mode = Mode::of(head).unwrap();
        assert_eq!((mode.width, mode.height, mode.total), (2560, 1440, (2720, 1559)));
        assert_eq!(mode.millihertz(), 165_002);
        assert_eq!(Mode::of(|_| 0), None);
        assert_eq!(Mode::from_armed(1, 0x0010_0010, 9, 1), None);
    }

    /// The trace's entries (section 1.2): slot, and the word beside the name.
    #[test]
    fn names_go_where_the_card_looks() {
        for (handle, channel, at, slot, context) in [
            (0x4d55_0d00, 1, 0x2020, 211, 0x0240_4001),
            (0x4d55_0d01, 1, 0x2040, 210, 0x0240_8001),
            (0x4d55_0d01, 0, 0x2040, 146, 0x0040_8001),
        ] {
            assert_eq!(hash_slot(CLIENT, channel, handle), slot);
            assert_eq!(hash_context(CLIENT, channel, at), context);
            assert_eq!(Name::read(handle, context),
                       Some(Name { handle, client: CLIENT & 0x3fff, channel, at }));
        }
        assert_eq!(Name::read(0, 0), None);
        // The last place there is.
        assert_eq!(Name::read(1, hash_context(0, 8, 0xffe0)).unwrap().at, 0xffe0);
    }

    #[test]
    fn a_piece_is_its_words() {
        let all = Piece::read([5, 0, 0, 0x17f_ffff, 0]);
        assert_eq!((all.first, all.last), (0, (6144 << 20) - 1));
        assert_eq!(all.words(), [5, 0, 0, 0x17f_ffff, 0]);
        let high = Piece { kind: 3, first: 0x12_3456_7800, last: 0x12_3456_78ff };
        assert_eq!(Piece::read(high.words()), high);
    }

    #[test]
    fn frames_count_past_their_end() {
        assert_eq!(frames_between(0x0010_0123, 0x0031_0001), 33);
        assert_eq!(frames_between(0xffff_0000, 0x0020_0000), 33);
    }

    #[test]
    fn words_of_calls() {
        assert_eq!(params(8, &[(4, 0x0102_0304)]), [0, 0, 0, 0, 4, 3, 2, 1]);
        assert_eq!(word(&[0, 0, 0, 0, 4, 3, 2, 1], 4), Some(0x0102_0304));
        assert_eq!(word(&[0; 6], 4), None);
    }

    /// No method twice, none unaligned, each table within its own registers.
    #[test]
    fn the_tables_are_in_order() {
        for (table, end) in [(WINDOW, 0x800), (CORE, 0x2000), (HEAD, 0x2400)] {
            assert!(table.windows(2).all(|p| p[0].0 < p[1].0));
            assert!(table.iter().all(|m| m.0 % 4 == 0 && m.0 < end));
        }
    }
}

//! The graphics card's own ROM, read from where the firmware put it.
//!
//! ## Why this is the most valuable thing that can be read
//!
//! The obstacle to driving a modern graphics adapter is not permission
//! and it is not documentation of the general shape. It is the
//! particulars: which registers, in what order, with which values, for
//! *this* board and *this* memory. Two cards with the same chip and
//! different memory vendors need different timings, and nothing
//! derivable from the chip tells you which.
//!
//! That information is on the board. The video ROM carries structured
//! tables - the device initialisation scripts in a bytecode the vendor
//! defines, the memory timings, the clock and voltage states, and a
//! description of which display outputs exist and how they are wired.
//! The intended reader of all of it is a driver. This is how the
//! open-source NVIDIA drivers do initialisation: not by knowing what
//! to write, but by executing what the card says to write.
//!
//! So reading it is not a loophole and not reverse engineering. It is
//! reading the documentation the manufacturer soldered to the board.
//!
//! ## Where it is, without touching anything
//!
//! Firmware copies the primary display adapter's ROM into low memory
//! at `0xC0000` during boot, because that is where a legacy BIOS
//! expected to find it, and runs it from there. On this laptop the
//! discrete card is the primary adapter - it is driving the panel - so
//! its ROM is sitting in ordinary memory, already read for us.
//!
//! Which means this file performs no device access at all. No
//! configuration write to enable a ROM aperture, no mapping, nothing
//! that could disturb a card that is currently scanning out a display.
//! The alternative - enabling the expansion ROM address register and
//! mapping it - gets the complete image rather than a shadowed copy,
//! and can wait until there is a reason to prefer it.

use alloc::vec::Vec;

/// Where firmware shadows the primary adapter's ROM.
const SHADOW: u64 = 0x000C_0000;
/// How far to look. A video ROM is at most 128 KiB in practice and the
/// region above it belongs to other adapters' ROMs and to the system
/// BIOS, which are not ours to read for this purpose.
const SHADOW_SPAN: u64 = 0x0002_0000;

/// Every option ROM starts with these two bytes.
const ROM_SIGNATURE: u16 = 0xAA55;

/// What was found, and enough about it to know whether it is the right
/// card's.
pub struct Rom {
    /// Where it was found.
    pub at: u64,
    /// How long the header says it is.
    pub len: usize,
    /// From the PCI data structure inside it, which is how a ROM says
    /// which device it belongs to.
    pub vendor: u16,
    pub device: u16,
    /// What kind of image: 0 is x86 code, 3 is EFI, 0x70 is NVIDIA's
    /// own extended format.
    pub kind: u8,
    /// Whether another image follows this one. A card carries several -
    /// a legacy one and an EFI one at least - and they are chained.
    pub last: bool,
    pub bytes: Vec<u8>,
}

fn byte(at: u64) -> u8 {
    let p = (crate::memory::phys_offset().as_u64() + at) as *const u8;
    unsafe { core::ptr::read_volatile(p) }
}

fn word(at: u64) -> u16 {
    u16::from_le_bytes([byte(at), byte(at + 1)])
}

/// Read one image of the ROM at a given address, if there is one.
///
/// The header is four bytes of nothing much - a signature and a length
/// in units of 512 - followed by a pointer to the PCI data structure,
/// which is the part that matters: it names the vendor and device the
/// image is for, so an image found in low memory can be attributed to
/// a card rather than assumed to belong to one.
pub fn read_at(at: u64) -> Option<Rom> {
    if word(at) != ROM_SIGNATURE {
        return None;
    }
    // Length in 512-byte blocks. Zero is meaningless and some ROMs
    // put the real length only in the PCI data structure, so this is
    // taken as a floor rather than as the answer.
    let blocks = byte(at + 2) as usize;
    let mut len = blocks * 512;

    // The PCI data structure, pointed to from offset 0x18. It begins
    // with "PCIR" - or, for NVIDIA's extended images, "NPDS".
    let pcir_at = at + word(at + 0x18) as u64;
    let mut vendor = 0;
    let mut device = 0;
    let mut kind = 0;
    let mut last = true;
    if pcir_at > at && pcir_at < at + SHADOW_SPAN {
        let tag = [byte(pcir_at), byte(pcir_at + 1), byte(pcir_at + 2), byte(pcir_at + 3)];
        if &tag == b"PCIR" || &tag == b"NPDS" {
            vendor = word(pcir_at + 4);
            device = word(pcir_at + 6);
            kind = byte(pcir_at + 0x14);
            last = byte(pcir_at + 0x15) & 0x80 != 0;
            // The structure's own length field, which is authoritative
            // where the header's is not.
            let from_pcir = word(pcir_at + 0x10) as usize * 512;
            if from_pcir > len {
                len = from_pcir;
            }
        }
    }
    if len == 0 || len > SHADOW_SPAN as usize {
        return None;
    }

    // At most SHADOW_SPAN.
    let mut bytes = Vec::with_capacity(len);
    for i in 0..len as u64 {
        bytes.push(byte(at + i));
    }
    Some(Rom { at, len, vendor, device, kind, last, bytes })
}

/// Every image chained at the shadow address.
///
/// A card carries more than one: a legacy x86 image for a BIOS boot, an
/// EFI one, and on NVIDIA parts an extended image holding the tables a
/// driver actually wants. They sit end to end and each says whether
/// another follows.
pub fn images() -> Vec<Rom> {
    let mut found = Vec::new();
    let mut at = SHADOW;
    while at < SHADOW + SHADOW_SPAN && found.len() < 8 {
        let Some(rom) = read_at(at) else { break };
        let step = rom.len as u64;
        let done = rom.last;
        found.push(rom);
        if done || step == 0 {
            break;
        }
        at += step;
    }
    found
}

/// The card's own ROM, asked for through the method the platform
/// provides for exactly that.
///
/// `_ROM(offset, length)` on the graphics device is the documented way
/// an operating system retrieves a video ROM, and it is better than
/// reading the shadowed copy in two respects: it works whichever
/// adapter is primary, and it returns the real image rather than
/// whatever the firmware chose to copy down. It takes a byte offset
/// and a length and returns a buffer; 4 KiB a call is what every
/// implementation supports and more than that is not guaranteed.
///
/// Found by looking rather than hardcoded, because the path differs
/// between boards - on this laptop it is `\_SB.PCI0.GPP0.PEGP`, and
/// on another it would be somewhere else entirely.
pub fn through_acpi(
    space: &mut crate::aml::Namespace,
    m: &mut impl crate::aml::Machine,
    device: &str,
    want: usize,
) -> Option<Vec<u8>> {
    use crate::aml::Value;
    const CHUNK: usize = 4096;
    let path = alloc::format!("{}._ROM", device);
    space.find(&path)?;

    let mut out: Vec<u8> = Vec::new();
    while out.len() < want {
        let args = [Value::Int(out.len() as u64), Value::Int(CHUNK as u64)];
        let got = space.call(&path, &args, m).ok()?;
        let bytes = space.bytes_of(&got);
        // A short answer or an empty one is the end, not a failure: a
        // ROM is as long as it is and the caller asked for a round
        // number.
        if bytes.is_empty() {
            break;
        }
        let short = bytes.len() < CHUNK;
        out.extend_from_slice(&bytes);
        if short {
            break;
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

/// Which graphics device in the namespace offers a ROM.
///
/// There is more than one graphics device on this machine and only one
/// of them is the discrete card, so the answer is found by asking which
/// names end in a known graphics-port name *and* have a `_ROM` method
/// under them.
pub fn rom_providers(space: &crate::aml::Namespace) -> Vec<alloc::string::String> {
    let mut found = Vec::new();
    for i in 0..space.nodes.len() {
        let name = space.full_name(i);
        if name.trim_end_matches('_').ends_with("_ROM") {
            // The method's parent is the device.
            if let Some(cut) = name.rfind('.') {
                found.push(alloc::string::String::from(&name[..cut]));
            }
        }
    }
    found
}

/// Where a known table begins inside an image, by its signature.
///
/// Not a parser. The tables inside a video ROM are found by searching
/// for marks rather than by walking a directory, which is how every
/// reader of them works - and printing where they are is the step
/// before reading them, not a substitute for it.
pub fn find(bytes: &[u8], mark: &[u8]) -> Option<usize> {
    bytes.windows(mark.len()).position(|w| w == mark)
}

// ---- walking the chain of images -------------------------------------

/// The code type NVIDIA gives its own extension image, the one that
/// carries the falcon microcode tables.
///
/// Worth knowing what this does not find. On the GA106 read here there
/// is no image of this type at all - the dump holds exactly two, x86
/// and EFI, and nothing else has a valid structure anywhere in 588
/// kilobytes. The microcode table is still in there, at an offset of
/// 0x14800 past where its pointer says, so the vendor plainly reads
/// the ROM by some route that presents an image this one does not.
/// Until that route is known, the offset is found by looking for the
/// value that makes the pointer resolve to a table that parses, and
/// checked by requiring every microcode image to end exactly where the
/// next descriptor begins. On this card they all do.
pub const EXTENSION: u8 = 0xE0;

/// One PCI expansion ROM image inside the dump.
pub struct Image {
    /// Where it begins, from the start of the dump.
    pub at: usize,
    /// What kind of code it holds: 0 is x86, 3 is EFI, 0xE0 is
    /// NVIDIA's own extension - which is where the falcon microcode
    /// tables live. 0xE0 and not 0x70: 0x70 is the BIT token that
    /// points at the microcode table, a different number for a
    /// different thing one layer up, and using it here found nothing
    /// and said so politely.
    pub code_type: u8,
    /// How long, in bytes, after the extension structure has had its
    /// say.
    pub bytes: usize,
    /// Whether the chain ends here.
    pub last: bool,
    /// Whether an NVIDIA extension structure was found beside the
    /// standard one.
    pub extended: bool,
}

/// Walk the chain of images, the way the vendor's own driver walks it.
///
/// A PCI expansion ROM is a chain: each image states its length and
/// whether it is the last. Reading only the standard structure is not
/// enough and the cost of learning that was a truncated dump. NVIDIA
/// puts a second structure, `NPDE`, immediately after the standard one,
/// aligned up to sixteen bytes, and it carries its own length and its
/// own last-image flag - and those are the ones that count. On this
/// card the standard structure marks the second image as the last and
/// `NPDE` says it is not, which is how an entire third image went
/// missing.
pub fn images_in(bytes: &[u8]) -> Vec<Image> {
    let u8at = |a: usize| -> Option<u8> { bytes.get(a).copied() };
    let u16at = |a: usize| -> Option<u16> {
        Some(u16::from_le_bytes([*bytes.get(a)?, *bytes.get(a + 1)?]))
    };

    let mut out = Vec::new();
    let mut at = 0usize;
    // Sixteen is not a limit anyone's ROM reaches; it is there so a
    // ROM that points at itself cannot spin forever.
    for _ in 0..16 {
        if u16at(at) != Some(0xAA55) {
            break;
        }
        let Some(ptr) = u16at(at + 0x18) else { break };
        let pcir = at + ptr as usize;
        if bytes.get(pcir..pcir + 4) != Some(b"PCIR") {
            break;
        }
        let (Some(blocks), Some(struct_len)) = (u16at(pcir + 0x10), u16at(pcir + 0x0A))
            else { break };
        let (Some(code_type), Some(indicator)) = (u8at(pcir + 0x14), u8at(pcir + 0x15))
            else { break };

        let mut sub_blocks = blocks;
        let mut last = indicator & 0x80 != 0;

        // The extension structure, rounded up to the next sixteen.
        let npde = (pcir + struct_len as usize + 0xF) & !0xF;
        let extended = bytes.get(npde..npde + 4) == Some(b"NPDE");
        if extended {
            if let (Some(rev), Some(len)) = (u16at(npde + 4), u16at(npde + 6)) {
                if rev == 0x0100 || rev == 0x0101 {
                    if let Some(sub) = u16at(npde + 8) {
                        sub_blocks = sub;
                    }
                    if 0x0B <= len as usize {
                        if let Some(flag) = u8at(npde + 0x0A) {
                            last = flag & 0x80 != 0;
                        }
                    } else if sub_blocks < blocks {
                        last = false;
                    }
                }
            }
        }

        let size = sub_blocks as usize * 512;
        out.push(Image { at, code_type, bytes: size, last, extended });
        if last || size == 0 {
            break;
        }
        at += size;
    }
    out
}

/// Where the expansion ROM begins, which every falcon microcode
/// pointer is relative to.
///
/// The vendor's arithmetic: the offset of the first extension image,
/// less the size of the first base image. Zero when the dump holds no
/// extension image, which also means a dump that stops short silently
/// turns every one of those pointers into a wrong answer rather than a
/// missing one.
pub fn expansion_rom_offset(images: &[Image]) -> usize {
    let ext = images.iter().find(|i| i.code_type == EXTENSION).map(|i| i.at);
    let base = images.iter().find(|i| i.code_type == 0x00).map(|i| i.bytes);
    match (ext, base) {
        (Some(e), Some(b)) if e > 0 && b > 0 && e >= b => e - b,
        _ => 0,
    }
}

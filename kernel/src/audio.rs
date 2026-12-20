//! Making a sound: the codec's graph, a path through it, and a tone.
//!
//! `hda.rs` stops at the controller - registers, ring buffers, DMA
//! engines, and a stream tag. None of that knows anything about
//! audio. This is the other half.
//!
//! ## A codec is a graph, not a device
//!
//! Behind the controller's serial link sits a small directed graph of
//! *widgets*, each one a numbered node answering the same handful of
//! questions. A **converter** turns samples into volts or back. A
//! **pin complex** is a physical connection - a jack, or the wires to
//! the laptop's own speakers. **Selectors** choose one input of
//! several; **mixers** sum all of them. Every widget says which other
//! widgets feed it, and *that* is the graph: edges point towards the
//! source, so finding a way to play something means walking backwards
//! from a speaker until a converter turns up.
//!
//! Nothing about the layout is fixed. Two laptops with the same codec
//! part number wire it differently, and the codec itself does not know
//! what the wires do - only the firmware does, which is why every pin
//! carries a **configuration default**: a word the manufacturer
//! programmed saying whether this pin is a jack or an internal
//! speaker, where on the chassis it is, and what colour the plastic
//! is. It is the one piece of this that is a datasheet rather than a
//! measurement.
//!
//! ## What has to be true for a sound to come out
//!
//! Seven things, and six of them are silent when wrong:
//!
//! 1. The function group is powered. Codecs boot asleep.
//! 2. Every widget on the path is powered.
//! 3. Each selector is pointed at the right one of its inputs.
//! 4. Every amplifier on the path is unmuted and at some gain above
//!    nothing.
//! 5. The pin's output driver is switched on, and its external
//!    amplifier too if it has one - laptop speakers almost always do,
//!    and a laptop with `EAPD` left clear is a laptop that works
//!    perfectly and plays nothing.
//! 6. The converter is told the sample format, which must match what
//!    the DMA engine was told to the bit.
//! 7. The converter is told the stream tag, which must match the one
//!    in the engine's control register.
//!
//! Only the first has a symptom of its own. The rest produce a
//! machine where every register reads back correctly, the position
//! counter climbs, and the room is quiet.

use crate::hda::{self, Controller};
use alloc::vec::Vec;

/// Verbs. See `hda.rs` for how the twenty bits are divided; the ones
/// marked wide take a sixteen-bit payload and go through `verb16`.
const GET_CONNECTION: u32 = 0xF02;
const GET_CONNECTION_SELECT: u32 = 0xF01;
const SET_CONNECTION_SELECT: u32 = 0x701;
const GET_POWER_STATE: u32 = 0xF05;
const SET_POWER_STATE: u32 = 0x705;
const GET_CONVERTER_STREAM: u32 = 0xF06;
const SET_CONVERTER_STREAM: u32 = 0x706;
const GET_PIN_CONTROL: u32 = 0xF07;
const SET_PIN_CONTROL: u32 = 0x707;
const GET_EAPD: u32 = 0xF0C;
const SET_EAPD: u32 = 0x70C;
const GET_CONFIG_DEFAULT: u32 = 0xF1C;
/// Wide: the sixteen format bits, the same ones the engine gets.
const GET_FORMAT: u32 = 0xA;
const SET_FORMAT: u32 = 0x2;
/// Wide: which amplifier, which channels, an index, a mute and a gain.
const SET_GAIN: u32 = 0x3;
/// And reading one back, which is a different payload shape: bit 15
/// picks output over input, bit 13 picks left over right, and the low
/// four bits are the index. The answer carries the mute in bit 7 and
/// the gain in the low seven.
const GET_GAIN: u32 = 0xB;
/// The codec's own general purpose pins. Not audio at all - they are
/// wires from the codec to whatever else the manufacturer put on the
/// board, and on a great many laptops one of them is the enable line
/// of the amplifier chip that actually drives the speakers. A codec
/// can be configured perfectly and be inaudible because of a bit in
/// here.
const GET_GPIO_DATA: u32 = 0xF15;
const SET_GPIO_DATA: u32 = 0x715;
const GET_GPIO_MASK: u32 = 0xF16;
const SET_GPIO_MASK: u32 = 0x716;
const GET_GPIO_DIRECTION: u32 = 0xF17;
const SET_GPIO_DIRECTION: u32 = 0x717;
/// How many of them there are.
const GPIO_COUNT: u8 = 0x11;

/// Realtek's processing coefficients: an index register and a data
/// register, reached through a vendor-defined widget.
///
/// These are not in the HD Audio specification. They are the private
/// configuration space of the codec, and on Realtek parts they are
/// where board-specific behaviour lives - which amplifier is
/// connected, how it is driven, what the second speaker pair needs.
/// Linux's Realtek driver is largely a list of these, written per
/// laptop model, because there is no other way to know.
///
/// The convention is node `0x20`. That is why a Realtek codec always
/// has a vendor widget there.
const SET_COEF_INDEX: u32 = 0x5;
const GET_PROC_COEF: u32 = 0xC;
const SET_PROC_COEF: u32 = 0x4;
const REALTEK_COEF_NODE: u8 = 0x20;

/// What a widget is. The type field of its capabilities.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Samples in, sound out. The far end of every playback path.
    Dac,
    /// Sound in, samples out.
    Adc,
    /// Sums all of its inputs.
    Mixer,
    /// Passes one of its inputs, chosen.
    Selector,
    /// A physical connection: a jack, or wires to something built in.
    Pin,
    Power,
    VolumeKnob,
    Beep,
    Vendor,
    Other(u8),
}

impl Kind {
    fn of(caps: u32) -> Kind {
        match (caps >> 20) & 0xF {
            0x0 => Kind::Dac,
            0x1 => Kind::Adc,
            0x2 => Kind::Mixer,
            0x3 => Kind::Selector,
            0x4 => Kind::Pin,
            0x5 => Kind::Power,
            0x6 => Kind::VolumeKnob,
            0x7 => Kind::Beep,
            0xF => Kind::Vendor,
            n => Kind::Other(n as u8),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Dac => "converter out",
            Kind::Adc => "converter in",
            Kind::Mixer => "mixer",
            Kind::Selector => "selector",
            Kind::Pin => "pin",
            Kind::Power => "power",
            Kind::VolumeKnob => "volume knob",
            Kind::Beep => "beep",
            Kind::Vendor => "vendor",
            Kind::Other(_) => "unknown",
        }
    }
}

/// What the firmware says a pin is wired to.
#[derive(Clone, Copy)]
pub struct Pin {
    pub caps: u32,
    pub config: u32,
}

impl Pin {
    pub fn drives_output(self) -> bool {
        self.caps & (1 << 4) != 0
    }
    pub fn takes_input(self) -> bool {
        self.caps & (1 << 5) != 0
    }
    /// Whether it can sense a plug going in.
    pub fn senses(self) -> bool {
        self.caps & (1 << 2) != 0
    }
    /// Whether it can drive headphones, which wants more current and
    /// a separate enable.
    pub fn headphones(self) -> bool {
        self.caps & (1 << 3) != 0
    }
    /// Whether it has an external amplifier to switch on. Laptop
    /// speakers do; this is the bit that keeps a working driver
    /// silent.
    pub fn amplified(self) -> bool {
        self.caps & (1 << 16) != 0
    }
    pub fn hdmi(self) -> bool {
        self.caps & (1 << 7) != 0
    }

    /// 0 jack, 1 nothing attached, 2 built in, 3 both.
    pub fn attachment(self) -> u8 {
        ((self.config >> 30) & 0x3) as u8
    }
    /// Whether anything is on the other side of it at all. A pin the
    /// manufacturer marked as unconnected is one the board does not
    /// route, and driving it is driving a trace to nowhere.
    pub fn wired(self) -> bool {
        self.attachment() != 1
    }
    pub fn device(self) -> u8 {
        ((self.config >> 20) & 0xF) as u8
    }

    pub fn device_name(self) -> &'static str {
        match self.device() {
            0x0 => "line out",
            0x1 => "speaker",
            0x2 => "headphones",
            0x3 => "CD",
            0x4 => "S/PDIF out",
            0x5 => "digital out",
            0x6 => "modem line",
            0x7 => "modem handset",
            0x8 => "line in",
            0x9 => "aux",
            0xA => "microphone",
            0xB => "telephony",
            0xC => "S/PDIF in",
            0xD => "digital in",
            _ => "other",
        }
    }

    /// Which functional group of pins this one belongs to.
    ///
    /// The firmware uses this to say "these pins are one device". A
    /// surround set is four or five pins sharing an association, with
    /// the sequence saying which is front and which is centre. Zero
    /// means the board does not use this pin for anything - which is
    /// how a codec can advertise six speaker pins when the laptop has
    /// one pair of speakers.
    pub fn association(self) -> u8 {
        ((self.config >> 4) & 0xF) as u8
    }
    /// Where in its association it comes. Zero is the primary.
    pub fn sequence(self) -> u8 {
        (self.config & 0xF) as u8
    }
    /// What is physically on the other end of it.
    pub fn connection_name(self) -> &'static str {
        match (self.config >> 16) & 0xF {
            0x0 => "unknown",
            0x1 => "eighth inch",
            0x2 => "quarter inch",
            0x3 => "ATAPI",
            0x4 => "RCA",
            0x5 => "optical",
            0x6 => "other digital",
            0x7 => "other analogue",
            0x8 => "multichannel analogue",
            0xE => "combination",
            _ => "other",
        }
    }

    pub fn where_name(self) -> &'static str {
        match (self.config >> 24) & 0x3F {
            // The top two bits are gross location, the low four fine.
            n if n >> 4 == 0x1 => "external",
            n if n >> 4 == 0x2 => "internal",
            n if n >> 4 == 0x3 => "separate chassis",
            _ => "unspecified",
        }
    }
}

/// One node of the codec.
#[derive(Clone)]
pub struct Widget {
    pub node: u8,
    pub caps: u32,
    pub kind: Kind,
    pub channels: u8,
    /// Which widgets feed this one, in list order. The index into this
    /// is what a selector is set to.
    pub inputs: Vec<u8>,
    pub pin: Option<Pin>,
}

impl Widget {
    /// Whether it can be powered down on its own.
    pub fn switchable(&self) -> bool {
        self.caps & (1 << 10) != 0
    }
    pub fn out_amp(&self) -> bool {
        self.caps & (1 << 2) != 0
    }
    pub fn in_amp(&self) -> bool {
        self.caps & (1 << 1) != 0
    }
    pub fn digital(&self) -> bool {
        self.caps & (1 << 9) != 0
    }
    /// Whether its amplifier range is its own rather than the function
    /// group's. When this is clear, the group's answer is the one that
    /// applies - a detail worth getting right, because the group's
    /// range and a widget's are often different.
    pub fn own_amp_range(&self) -> bool {
        self.caps & (1 << 3) != 0
    }
}

/// A codec's audio function group, surveyed.
pub struct Graph {
    pub codec: u8,
    pub group: u8,
    pub widgets: Vec<Widget>,
}

impl Graph {
    pub fn widget(&self, node: u8) -> Option<&Widget> {
        self.widgets.iter().find(|w| w.node == node)
    }
}

/// One way from a converter to one pin.
pub struct Path {
    /// Where sound leaves the codec.
    pub pin: u8,
    /// Everything from the pin inwards, each with which of its inputs
    /// the path came in on. The converter is not in here.
    pub hops: Vec<(u8, usize)>,
}

/// Everything one converter is driving.
///
/// More than one pin, because a laptop is more than one speaker. This
/// one describes two: a pin in association 1 and a pin in association
/// 2, both marked speaker, both internal, identical in every other
/// field. That is the firmware saying there are two speaker *devices*
/// - a tweeter pair and a woofer pair - and the right answer to "which
/// one do I use" is both of them.
///
/// Picking one was the shape of the bug underneath this. Two pins
/// scored identically, the ranking took the first, and the first was
/// the one behind an amplifier chip nothing here knows how to switch
/// on. Driving every speaker the firmware describes makes that
/// question stop mattering: the pair that works carries the sound, and
/// the pair that needs more carries it too once it gets it.
pub struct Route {
    /// The converter. Where samples enter the codec.
    pub dac: u8,
    /// The best path first, then any other pin the same converter
    /// reaches that the firmware describes as part of the same output.
    pub paths: Vec<Path>,
}

impl Route {
    /// The pin this route is named by - the best of them.
    pub fn pin(&self) -> u8 {
        self.paths.first().map(|p| p.pin).unwrap_or(0)
    }

    /// Everything between that pin and the converter.
    pub fn hops(&self) -> &[(u8, usize)] {
        self.paths.first().map(|p| p.hops.as_slice()).unwrap_or(&[])
    }

    /// Every pin it drives.
    pub fn pins(&self) -> Vec<u8> {
        self.paths.iter().map(|p| p.pin).collect()
    }

    /// Every node on every path, plus the converter, without repeats.
    pub fn nodes(&self) -> Vec<u8> {
        let mut v: Vec<u8> = Vec::new();
        for path in &self.paths {
            for (n, _) in &path.hops {
                if !v.contains(n) {
                    v.push(*n);
                }
            }
        }
        v.push(self.dac);
        v
    }
}

/// Read a widget's connection list.
///
/// Two encodings. The short one packs four node numbers into each
/// response; the long one, for codecs with more than 127 nodes, packs
/// two. In either, the top bit of an entry means *range*: it is not a
/// node but a shorthand for every node from the previous entry up to
/// this one, which is how a mixer with thirty inputs fits in a list of
/// four.
///
/// Bit 8 of a widget's capabilities is meant to say whether it has a
/// list at all, and the length parameter is only defined when that bit
/// is set. The bit is not consulted here. A widget with no list
/// answers zero, which is the same as not having asked, and a codec
/// that has a list and neglects to advertise it - which happens,
/// including in the emulator - would otherwise look like a dead end
/// and take the only path to a speaker with it. The length is
/// sanity-checked instead, which is the thing the bit was standing in
/// for.
fn connections(c: &mut Controller, codec: u8, node: u8) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let Some(len) = c.parameter(codec, node, hda::CONNECTION_LIST_LENGTH) else {
        return out;
    };
    if len == 0 || len > 0xFF {
        return out;
    }
    let long = len & 0x80 != 0;
    let count = (len & 0x7F) as usize;
    let per = if long { 2 } else { 4 };

    let mut i = 0;
    while i < count {
        let Some(word) = c.verb(codec, node, GET_CONNECTION, i as u32) else {
            break;
        };
        for slot in 0..per {
            if i + slot >= count {
                break;
            }
            let (entry, range) = if long {
                let v = (word >> (slot * 16)) & 0xFFFF;
                ((v & 0x7FFF) as u8, v & 0x8000 != 0)
            } else {
                let v = (word >> (slot * 8)) & 0xFF;
                ((v & 0x7F) as u8, v & 0x80 != 0)
            };
            match (range, out.last().copied()) {
                (true, Some(from)) if entry > from => {
                    for n in (from + 1)..=entry {
                        out.push(n);
                    }
                }
                // A range with nothing before it, or going backwards,
                // is a malformed list. Take it as a plain entry rather
                // than inventing nodes.
                _ => out.push(entry),
            }
        }
        i += per;
    }
    out
}

/// Walk a codec and write down what is there.
pub fn survey(c: &mut Controller, codec: u8) -> Option<Graph> {
    // Node zero names its children; one of them is the audio function
    // group. A codec may also carry a modem group, which is why this
    // looks for the type rather than taking the first.
    let sub = c.parameter(codec, 0, hda::SUBORDINATE_NODE_COUNT)?;
    let first = ((sub >> 16) & 0xFF) as u8;
    let count = (sub & 0xFF) as u8;
    let mut group = None;
    for n in first..first.saturating_add(count) {
        if c.parameter(codec, n, hda::FUNCTION_GROUP_TYPE).map(|k| k & 0x7F) == Some(0x01) {
            group = Some(n);
            break;
        }
    }
    let group = group?;

    let sub = c.parameter(codec, group, hda::SUBORDINATE_NODE_COUNT)?;
    let first = ((sub >> 16) & 0xFF) as u8;
    let count = (sub & 0xFF) as u8;

    let mut widgets = Vec::new();
    for node in first..first.saturating_add(count) {
        let Some(caps) = c.parameter(codec, node, hda::WIDGET_CAPS) else {
            continue;
        };
        if caps == 0 {
            continue;
        }
        let kind = Kind::of(caps);
        // Channel count is split across the word: the low bit is
        // "stereo" and bits 15:13 extend it, in pairs.
        let channels = (((caps >> 13) & 0x7) as u8) * 2 + (caps & 1) as u8 + 1;
        let inputs = connections(c, codec, node);
        let pin = if kind == Kind::Pin {
            Some(Pin {
                caps: c.parameter(codec, node, hda::PIN_CAPS).unwrap_or(0),
                config: c.verb(codec, node, GET_CONFIG_DEFAULT, 0).unwrap_or(0),
            })
        } else {
            None
        };
        widgets.push(Widget { node, caps, kind, channels, inputs, pin });
    }

    Some(Graph { codec, group, widgets })
}

/// How much we want to play out of a given pin.
///
/// Built-in speakers first, because this is a laptop and they are the
/// thing that can be heard without plugging anything in. Then a line
/// out, then headphones - which on most machines is the same amplifier
/// as the speakers with a jack sense in front of it. Digital pins come
/// last and only if nothing else exists: HDMI audio works, but it goes
/// to whatever is on the other end of the cable rather than to the
/// room.
fn appeal(w: &Widget) -> i32 {
    let Some(p) = w.pin else { return -1 };
    if !p.drives_output() || !p.wired() {
        return -1;
    }
    let mut score = match p.device() {
        0x1 => 40, // speaker
        0x0 => 30, // line out
        0x2 => 20, // headphones
        0x4 | 0x5 => 10,
        _ => 5,
    };
    // Something soldered to the board beats something that needs a
    // plug in it.
    if p.attachment() == 2 {
        score += 5;
    }
    // A digital pin is capped below everything analogue rather than
    // ruled out. It is a real output and on a machine that has only
    // digital outputs it is the right answer - but it goes wherever
    // the cable goes, which may be a monitor in another room, so
    // anything with a speaker on the end of it wins.
    if w.digital() || p.hdmi() {
        score = score.min(8);
    }
    // And then what the firmware says about how the board uses it.
    //
    // This is the part that was missing, and it is the only part that
    // is not a guess. A codec advertises every pin the silicon has;
    // the board wires a few of them. The association says which ones
    // the board treats as a device, and zero means none - so a pin
    // marked "speaker" with no association is a pad on the die with
    // nothing soldered to it, sitting there looking exactly as good
    // as the pin that reaches the cones.
    //
    // This laptop has two pins reading "speaker, external" with
    // identical scores. One of them makes a sound.
    if p.association() == 0 {
        score -= 25;
    }
    // Within an association, sequence zero is the primary. A small
    // nudge, so a front pair beats a rear pair without a surround set
    // ever outranking a plain speaker.
    score -= p.sequence() as i32;
    score
}

/// Find a way from some converter to the most promising output pin.
///
/// Depth-first, backwards along the edges, because that is the
/// direction they point. The depth limit is not a guess about graphs
/// in general - it is longer than any real codec's playback path,
/// which is a pin, at most a mixer and a selector, and a converter.
pub fn find_output(g: &Graph) -> Option<(i32, Route)> {
    let mut best: Option<(i32, Route)> = None;
    let mut pins: Vec<(i32, u8)> = g
        .widgets
        .iter()
        .map(|w| (appeal(w), w.node))
        .filter(|(s, _)| *s >= 0)
        .collect();
    pins.sort_by(|a, b| b.0.cmp(&a.0));

    for (score, pin) in pins {
        if let Some((dac, path)) = trace(g, pin) {
            if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
                best = Some((score, Route { dac, paths: alloc::vec![path] }));
            }
        }
    }

    // And then everything else that belongs to the same output.
    //
    // Conservative on purpose: the same kind of device, a different
    // association - so a second *device* rather than a second channel
    // of this one - wired, reachable from the same converter. A pin
    // the board does not use is still left alone, and a headphone jack
    // is never added to a speaker set.
    if let Some((_, route)) = best.as_mut() {
        let Some(first) = g.widget(route.pin()).and_then(|w| w.pin) else {
            return best;
        };
        let mut taken: Vec<u8> = alloc::vec![route.pin()];
        for w in &g.widgets {
            let Some(p) = w.pin else { continue };
            if taken.contains(&w.node) || appeal(w) < 0 {
                continue;
            }
            if p.device() != first.device()
                || p.association() == 0
                || p.association() == first.association()
            {
                continue;
            }
            if let Some((dac, path)) = trace(g, w.node) {
                if dac == route.dac {
                    taken.push(w.node);
                    route.paths.push(path);
                }
            }
        }
    }
    best
}

/// Whether an HD Audio controller is part of a graphics device.
///
/// A graphics card's audio function is an HD Audio controller and
/// looks like any other from the bus: same class, same registers, same
/// codecs. What makes it different is where it is. It sits at the same
/// bus and device number as the display controller, one function
/// along, because it *is* that chip - and it shares the display
/// engine's power and clock domain. Its codec's pins are the monitor
/// outputs, and the codec holds the description the attached monitor
/// sent back.
///
/// Which means resetting it is not a local act. The controller reset
/// tears down the codec link and everything the link had learned, in
/// hardware that something else is currently using to drive a screen.
///
/// So they are identified and left alone. On a machine with a sound
/// chip of its own, they are never opened at all.
///
/// The vendor has to match as well as the address, and that is not a
/// belt-and-braces check - it is the whole test on an AMD laptop. On
/// this one the Radeon is `06:00.0`, its display audio is `06:00.1`,
/// and the chipset's ordinary HD Audio controller - the one wired to
/// the speakers - is `06:00.6`. Same bus, same device, three
/// functions of one package. Address alone calls the sound chip a
/// display's and leaves it alone, which is how a version of this left
/// the laptop silent and played a tone down an HDMI cable instead.
/// What separates them is who made them: `1002` is the graphics,
/// `1022` is the chipset.
pub fn display_audio(all: &[crate::pci::Device], d: &crate::pci::Device) -> bool {
    all.iter().any(|o| {
        o.class == 0x03
            && o.vendor == d.vendor
            && o.at.bus == d.at.bus
            && o.at.device == d.at.device
    })
}

/// Every HD Audio controller on the machine, the machine's own first
/// and any that belong to a graphics device last.
pub fn controllers(all: &[crate::pci::Device]) -> (Vec<&crate::pci::Device>, Vec<&crate::pci::Device>) {
    let sound: Vec<&crate::pci::Device> = all
        .iter()
        .filter(|d| d.class == 0x04 && d.subclass == 0x03)
        .collect();
    let mut own = Vec::new();
    let mut screens = Vec::new();
    for d in sound {
        if display_audio(all, d) {
            screens.push(d);
        } else {
            own.push(d);
        }
    }
    (own, screens)
}

/// A controller, a codec and a way out of it: everything needed to
/// play something.
pub struct Rig {
    pub controller: Controller,
    pub graph: Graph,
    pub route: Route,
    /// How good a way out this is. Comparable between controllers,
    /// which is the point: a machine with speakers and an HDMI port
    /// has two sound devices and only one of them can be heard
    /// without a cable.
    pub score: i32,
}

/// Survey a controller: the first codec that describes itself, and
/// the best path out of it.
///
/// The controller is taken rather than borrowed because a rig owns it
/// for as long as it plays - and because the ones that turn out to
/// have nothing attached should be let go of, not kept in a list.
pub fn rig(mut c: Controller) -> Option<Rig> {
    for codec in c.codecs() {
        let Some(graph) = survey(&mut c, codec) else { continue };
        if let Some((score, route)) = find_output(&graph) {
            return Some(Rig { controller: c, graph, route, score });
        }
    }
    None
}

/// A path to one particular pin, chosen by hand.
///
/// The ranking above is a guess about what a person wants to hear,
/// and on a laptop it can be wrong in a way that matters: the
/// built-in speakers of several machines - this one included - are
/// driven by a separate amplifier chip that the codec does not
/// control, so the codec plays perfectly into silence while the
/// headphone jack works. Being able to say which pin turns that from
/// a mystery into a one-word answer.
pub fn path_to(g: &Graph, pin: u8) -> Option<Route> {
    let (dac, path) = trace(g, pin)?;
    Some(Route { dac, paths: alloc::vec![path] })
}

/// One pin, traced back to a converter.
fn trace(g: &Graph, pin: u8) -> Option<(u8, Path)> {
    const DEEPEST: usize = 8;
    // Each entry is a node and the index of the next of its inputs to
    // try. When a child is pushed the parent's index has already been
    // advanced, so the edge actually taken is one less.
    let mut path: Vec<(u8, usize)> = Vec::new();
    path.push((pin, 0));

    while let Some(&(node, next)) = path.last() {
        let Some(w) = g.widget(node) else {
            path.pop();
            continue;
        };
        if w.kind == Kind::Dac && path.len() > 1 {
            let hops = path[..path.len() - 1]
                .iter()
                .map(|(n, i)| (*n, i - 1))
                .collect();
            return Some((node, Path { pin, hops }));
        }
        if path.len() >= DEEPEST || next >= w.inputs.len() {
            path.pop();
            continue;
        }
        let last = path.len() - 1;
        path[last].1 = next + 1;
        let child = w.inputs[next];
        // A codec graph can have loops through a mixer that feeds back
        // for monitoring. Walking into one would never end.
        if path.iter().any(|(n, _)| *n == child) {
            continue;
        }
        path.push((child, 0));
    }
    None
}

/// Bring a widget to full power and wait for it to say it is there.
///
/// The answer carries two nibbles: what it was told to be, and what it
/// actually is. They differ while it is on the way, and a converter
/// asked for samples on the way up produces a click or nothing.
fn wake(c: &mut Controller, codec: u8, node: u8) -> bool {
    c.verb(codec, node, SET_POWER_STATE, 0);
    for _ in 0..50 {
        match c.verb(codec, node, GET_POWER_STATE, 0) {
            Some(s) if (s >> 4) & 0xF == 0 => return true,
            Some(_) => crate::time::spin_ms(1),
            None => return false,
        }
    }
    false
}

/// Unmute an amplifier and set it to a sensible gain.
///
/// "Sensible" is the offset the codec reports, which is the step it
/// considers unity - not the top of the range, which on a lot of
/// hardware is well into distortion. If a widget does not override the
/// range, the function group's answer is the one that applies.
fn amplify(c: &mut Controller, g: &Graph, node: u8, input: Option<usize>) -> Option<u32> {
    let w = g.widget(node)?;
    let which = if input.is_some() { hda::AMP_IN_CAP } else { hda::AMP_OUT_CAP };
    if input.is_some() && !w.in_amp() {
        return None;
    }
    if input.is_none() && !w.out_amp() {
        return None;
    }

    // Where the range comes from, and what to do when it is not
    // there. The widget's own answer applies when it says it
    // overrides; otherwise the function group's does. But a group that
    // answers zero has told us nothing, and taking that at face value
    // writes a gain of zero - a working path, correctly configured,
    // silent. So fall back to asking the widget directly.
    let from = if w.own_amp_range() { node } else { g.group };
    let mut cap = c.parameter(g.codec, from, which).unwrap_or(0);
    if cap & 0x7F7F == 0 && from != node {
        cap = c.parameter(g.codec, node, which).unwrap_or(0);
    }
    let offset = cap & 0x7F;
    let steps = (cap >> 8) & 0x7F;
    let gain = if offset != 0 { offset } else { steps };

    // Bit 15 picks the output amplifier, 14 the input one; 13 and 12
    // say both channels; 11:8 is which input, for an amplifier that
    // has one per connection; bit 7 is mute, left clear.
    let select = if input.is_some() { 1 << 14 } else { 1 << 15 };
    let index = (input.unwrap_or(0) as u32 & 0xF) << 8;
    c.verb16(
        g.codec,
        node,
        SET_GAIN,
        select | (1 << 13) | (1 << 12) | index | (gain & 0x7F),
    );
    Some(gain & 0x7F)
}

/// What an amplifier is actually set to, asked of the codec.
///
/// Every amplifier on the path being unmuted is one of the five
/// things in this file that gets written and never confirmed, and
/// after a day of instruments that could not produce a result it is
/// the obvious hole. A pin whose amplifier reads back muted explains
/// a speaker that clicks and will not play, and nothing else in the
/// output would say so.
pub fn read_amp(c: &mut Controller, g: &Graph, node: u8, output: bool, left: bool)
    -> Option<(bool, u32)>
{
    let payload = (if output { 1 << 15 } else { 0 }) | (if left { 1 << 13 } else { 0 });
    let v = c.verb16(g.codec, node, GET_GAIN, payload)?;
    Some((v & 0x80 != 0, v & 0x7F))
}

/// What gain each widget on a route was given, for printing.
///
/// Every amplifier being unmuted and above zero is one of the five
/// things on the list that the codec will not confirm. This does not
/// confirm it either - it reports what was written and where the
/// number came from, which is enough to tell a muted path from a path
/// that was told to play at nothing.
pub fn gains(c: &mut Controller, g: &Graph, r: &Route) -> Vec<(u8, u32, u32)> {
    let mut out = Vec::new();
    for node in r.nodes() {
        let Some(w) = g.widget(node) else { continue };
        if !w.out_amp() {
            continue;
        }
        let from = if w.own_amp_range() { node } else { g.group };
        let mut cap = c.parameter(g.codec, from, hda::AMP_OUT_CAP).unwrap_or(0);
        if cap & 0x7F7F == 0 && from != node {
            cap = c.parameter(g.codec, node, hda::AMP_OUT_CAP).unwrap_or(0);
        }
        let offset = cap & 0x7F;
        let steps = (cap >> 8) & 0x7F;
        out.push((node, if offset != 0 { offset } else { steps }, steps));
    }
    out
}

/// What every amplifier on a route reads back as, after being set.
///
/// Returns the node, then the left and right output amplifiers as
/// they are - muted or not, and at what step. Written beside what was
/// asked for, this is the difference between "the unmute was sent"
/// and "the unmute took".
pub fn amp_state(c: &mut Controller, g: &Graph, r: &Route)
    -> Vec<(u8, Option<(bool, u32)>, Option<(bool, u32)>)>
{
    let mut out = Vec::new();
    for node in r.nodes() {
        let Some(w) = g.widget(node) else { continue };
        if !w.out_amp() {
            continue;
        }
        out.push((
            node,
            read_amp(c, g, node, true, true),
            read_amp(c, g, node, true, false),
        ));
    }
    out
}

/// The codec's general purpose pins: how many, which are enabled,
/// which are outputs, and what they are driving.
pub fn gpio(c: &mut Controller, g: &Graph) -> (u32, u32, u32, u32) {
    let count = c.parameter(g.codec, g.group, GPIO_COUNT).unwrap_or(0) & 0xFF;
    (
        count,
        c.verb(g.codec, g.group, GET_GPIO_MASK, 0).unwrap_or(0),
        c.verb(g.codec, g.group, GET_GPIO_DIRECTION, 0).unwrap_or(0),
        c.verb(g.codec, g.group, GET_GPIO_DATA, 0).unwrap_or(0),
    )
}

/// Drive a set of the codec's general purpose pins high.
///
/// Three registers, in an order that matters: a pin has to be enabled
/// and made an output before setting its data means anything.
///
/// This is a guess by design. Which pin does what is board knowledge
/// that lives in the manufacturer's driver and nowhere else, so the
/// way to find it is to try them - which costs nothing, because none
/// of it survives a power cycle.
/// Exactly these, not these as well as whatever was there. An
/// experiment that adds a bit each time cannot tell which bit did it,
/// and whatever the firmware had set is gone regardless - opening the
/// controller resets the codec link, which clears all three of these
/// registers before anything here runs.
///
/// Three values and not one, because a pin has three states and the
/// first version of this could only reach two of them. It wrote the
/// same bits to the enable, the direction and the data, so a pin was
/// either untouched and floating, or an output driven *high*. Driven
/// **low** - enabled, an output, data clear - was not reachable, and
/// an amplifier enable is as likely to be active low as active high.
/// Half the search space was missing and nothing said so.
pub fn set_gpio(c: &mut Controller, g: &Graph, mask: u32, dir: u32, data: u32)
    -> (u32, u32, u32)
{
    c.verb(g.codec, g.group, SET_GPIO_MASK, mask);
    c.verb(g.codec, g.group, SET_GPIO_DIRECTION, dir);
    c.verb(g.codec, g.group, SET_GPIO_DATA, data);
    let (_, mask, dir, data) = gpio(c, g);
    (mask, dir, data)
}

/// What a pin is set to, read rather than assumed.
pub fn pin_control(c: &mut Controller, g: &Graph, pin: u8) -> u32 {
    c.verb(g.codec, pin, GET_PIN_CONTROL, 0).unwrap_or(0) & 0xFF
}

/// Whether its external amplifier is on.
pub fn pin_eapd(c: &mut Controller, g: &Graph, pin: u8) -> u32 {
    c.verb(g.codec, pin, GET_EAPD, 0).unwrap_or(0) & 0xFF
}

/// What power state a widget is in: what it was told, and what it is.
pub fn power_state(c: &mut Controller, g: &Graph, node: u8) -> u32 {
    c.verb(g.codec, node, GET_POWER_STATE, 0).unwrap_or(0) & 0xFF
}

/// Which widget the processing coefficients are reached through.
///
/// Node `0x20` if it is a vendor-defined widget, which is Realtek's
/// convention and the only one this knows. Returning nothing rather
/// than guessing: writing private registers of a codec that does not
/// have them is not a thing to do speculatively.
pub fn coef_node(g: &Graph) -> Option<u8> {
    g.widget(REALTEK_COEF_NODE)
        .filter(|w| w.kind == Kind::Vendor)
        .map(|w| w.node)
}

/// Read one processing coefficient. Index first, then the data
/// register - two verbs, and the index persists between them.
pub fn read_coef(c: &mut Controller, g: &Graph, node: u8, index: u16) -> Option<u32> {
    c.verb16(g.codec, node, SET_COEF_INDEX, index as u32)?;
    c.verb16(g.codec, node, GET_PROC_COEF, 0).map(|v| v & 0xFFFF)
}

/// Write one, and read it back.
pub fn write_coef(c: &mut Controller, g: &Graph, node: u8, index: u16, value: u16) -> Option<u32> {
    c.verb16(g.codec, node, SET_COEF_INDEX, index as u32)?;
    c.verb16(g.codec, node, SET_PROC_COEF, value as u32)?;
    read_coef(c, g, node, index)
}

/// Set a pin's external amplifier bits to exactly this.
///
/// Three bits, and only one of them has been tried. Bit 1 is the
/// amplifier enable, which is the obvious one and is already set
/// everywhere in this file. Bit 0 is *balanced* output - a speaker
/// driven differentially across two pins rather than against ground,
/// which is how a woofer is usually wired because it doubles the
/// voltage swing. Bit 2 swaps left and right.
///
/// A pair of speakers that clicks but will not play is exactly what a
/// bridged output looks like when only one side of it is driven.
pub fn set_eapd(c: &mut Controller, g: &Graph, pin: u8, bits: u32) -> u32 {
    c.verb(g.codec, pin, SET_EAPD, bits & 0x7);
    c.verb(g.codec, pin, GET_EAPD, 0).unwrap_or(!0) & 0xFF
}

/// Every pin that could carry sound out of the machine, best first.
///
/// The same ranking `find_output` uses, exposed because the ranking is
/// a guess and the way to settle a guess is to try all of them. A
/// laptop's codec commonly has several pins marked as speakers - a
/// woofer pair, a tweeter pair, and nodes the board does not use at
/// all - and which one is wired to a cone is not something the codec
/// is able to say.
pub fn outputs(g: &Graph) -> Vec<(i32, u8)> {
    let mut pins: Vec<(i32, u8)> = g
        .widgets
        .iter()
        .map(|w| (appeal(w), w.node))
        .filter(|(s, _)| *s >= 0)
        .collect();
    pins.sort_by(|a, b| b.0.cmp(&a.0));
    pins
}

/// Set up every widget on a route so that samples arriving at the
/// converter leave through the pin.
///
/// Returns false only for the things that can be checked. Most of what
/// this does cannot fail loudly - a mute left set or an amplifier left
/// off reads back perfectly and is silent - so the two that *are*
/// checkable, the format and the stream tag, are read back from the
/// codec rather than assumed.
pub fn route(c: &mut Controller, g: &Graph, r: &Route, tag: u8, fmt: u16,
             audible: bool) -> bool {
    // The function group first: nothing under it can power up while it
    // is asleep.
    if !wake(c, g.codec, g.group) {
        return false;
    }
    for node in r.nodes() {
        if g.widget(node).map(|w| w.switchable()).unwrap_or(false) {
            wake(c, g.codec, node);
        }
    }

    // Every path, inwards from its pin. Each hop was reached along one
    // particular input, and anything that chooses between its inputs
    // has to be told which.
    for path in &r.paths {
        for (node, input) in &path.hops {
            if let Some(w) = g.widget(*node) {
                match w.kind {
                    // A selector or a pin passes one input and has to
                    // be aimed. A mixer sums everything and has no
                    // select register at all - telling it would be an
                    // error response.
                    Kind::Selector | Kind::Pin if w.inputs.len() > 1 => {
                        c.verb(g.codec, *node, SET_CONNECTION_SELECT, *input as u32);
                    }
                    _ => {}
                }
            }
        }
    }

    // The amplifiers, the pin drivers and the speaker chip, only when
    // somebody actually wants to be heard. A boot check verifying
    // that the engine walks and the codec takes the stream needs none
    // of them - and with them, the amplifier chip waking up was the
    // beep at the start of every boot.
    if audible {
        loudspeaker(c, g, r);
    }

    // And the two that join this to the DMA engine. Format first: a
    // converter told a stream tag before it knows the format will
    // start fetching in the wrong shape.
    c.verb16(g.codec, r.dac, SET_FORMAT, fmt as u32);
    c.verb(g.codec, r.dac, SET_CONVERTER_STREAM, ((tag as u32) & 0xF) << 4);

    // Read both back. These are the only two settings here whose being
    // wrong is guaranteed to mean silence, and the only two the codec
    // will confirm.
    let said_format = c.verb16(g.codec, r.dac, GET_FORMAT, 0).unwrap_or(!0) & 0xFFFF;
    let said_tag = (c.verb(g.codec, r.dac, GET_CONVERTER_STREAM, 0).unwrap_or(!0) >> 4) & 0xF;
    said_format == fmt as u32 && said_tag == tag as u32 & 0xF
}

/// Open the mouth: unmute every amplifier on the route, drive the
/// pins, and switch the external speaker amplifier on.
///
/// Split out of `route` so the silent boot checks never touch it: a
/// stream can be verified end to end with the speaker path dead, and
/// sound becomes audible only when a command or a program asks for
/// it. Idempotent - telling an open amplifier to open costs a verb
/// and changes nothing.
pub fn loudspeaker(c: &mut Controller, g: &Graph, r: &Route) {
    for path in &r.paths {
        for (node, input) in &path.hops {
            if let Some(w) = g.widget(*node) {
                // A mixer's gain is per input; everything else's is on
                // the way out.
                if w.kind == Kind::Mixer {
                    amplify(c, g, *node, Some(*input));
                }
                amplify(c, g, *node, None);
            }
        }
        // The pin's own driver, and the amplifier beyond it.
        if let Some(p) = g.widget(path.pin).and_then(|w| w.pin) {
            let mut control = 1 << 6;
            if p.headphones() {
                control |= 1 << 7;
            }
            c.verb(g.codec, path.pin, SET_PIN_CONTROL, control);
            if p.amplified() {
                // Bit 1 is the external amplifier. Bit 0 is balanced
                // output and bit 2 swaps the channels; neither is
                // wanted.
                c.verb(g.codec, path.pin, SET_EAPD, 1 << 1);
            }
        }
    }
    amplify(c, g, r.dac, None);
}

/// Stop the converter fetching, and stop driving the pin.
pub fn hush(c: &mut Controller, g: &Graph, r: &Route) {
    c.verb(g.codec, r.dac, SET_CONVERTER_STREAM, 0);
    for pin in r.pins() {
        c.verb(g.codec, pin, SET_PIN_CONTROL, 0);
    }
}

/// A sine, by Bhaskara's approximation, which needs no floating point.
///
/// `sin(pi*x) ~ 16x(1-x) / (5 - 4x(1-x))` for x in zero to one, which
/// is within a fifth of a percent of the real thing everywhere - and
/// this is a test tone, not a measurement. Written as integers: with
/// `d` half the period and `n` the position within that half, the
/// numerator is `16*n*(d-n)` and the denominator `5d^2 - 4n(d-n)`,
/// which is exactly `amplitude` at the quarter-period and zero at both
/// ends. The second half is the first negated.
///
/// The alternative was a table, and a table would have been a lie
/// about where the numbers came from.
pub fn sine(phase: u32, period: u32, amplitude: i16) -> i16 {
    let half = (period / 2).max(1) as i64;
    let p = phase as i64 % (half * 2);
    let (n, sign) = if p < half { (p, 1i64) } else { (p - half, -1i64) };
    let u = n * (half - n);
    let v = (16 * u * amplitude as i64) / (5 * half * half - 4 * u);
    (sign * v) as i16
}

/// Fill a stream's buffer with a tone, the same in both channels.
///
/// The buffer repeats forever, so its length has to be a whole number
/// of cycles or there is a click at the seam every time round. This
/// does not fix that - it reports the period, and whoever chose the
/// length gets to live with it.
pub fn tone(s: &mut hda::Stream, rate: u32, hz: u32, amplitude: i16, channels: usize) -> u32 {
    let period = (rate / hz).max(2);
    let frames = s.cyclic as usize / (2 * channels);
    unsafe {
        let p = s.samples.at.as_mut_ptr::<i16>();
        for f in 0..frames {
            let v = sine(f as u32 % period, period, amplitude);
            for ch in 0..channels {
                core::ptr::write_volatile(p.add(f * channels + ch), v);
            }
        }
    }
    period
}

/// Silence, for stopping without a thump.
pub fn mute(s: &mut hda::Stream) {
    unsafe {
        let p = s.samples.at.as_mut_ptr::<i16>();
        for i in 0..(s.cyclic as usize / 2) {
            core::ptr::write_volatile(p.add(i), 0);
        }
    }
}

/// Whether the pin is still being driven and the converter still holds
/// the tag - read from the codec, for printing after the fact.
pub fn settings(c: &mut Controller, g: &Graph, r: &Route) -> (u32, u32, u32, u32) {
    (
        c.verb(g.codec, r.pin(), GET_PIN_CONTROL, 0).unwrap_or(!0),
        c.verb(g.codec, r.pin(), GET_EAPD, 0).unwrap_or(!0),
        c.verb(g.codec, r.dac, GET_CONVERTER_STREAM, 0).unwrap_or(!0),
        c.verb(g.codec, r.dac, GET_CONNECTION_SELECT, 0).unwrap_or(!0),
    )
}

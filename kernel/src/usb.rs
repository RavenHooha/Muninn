//! What is on the other end of the wire.
//!
//! The controller gets a device as far as answering to an address. Past
//! that point it is USB's own protocol: ask the device to describe
//! itself, read a tree of descriptors out of it, pick a configuration,
//! and configure the endpoints that configuration names.
//!
//! A keyboard is the easy case and deliberately so. Every USB keyboard
//! made supports the HID boot protocol, which exists for exactly this
//! situation: a fixed eight-byte report, one modifier byte and six
//! keycodes, with no report descriptor to parse. Put the device in boot
//! protocol and an interrupt endpoint hands you keys.

use alloc::string::String;
use alloc::vec::Vec;
use crate::lock::Mutex;
use x86_64::structures::paging::{FrameAllocator, Mapper, Size4KiB};

use crate::msc::Storage;
use crate::xhci::{Device, Xhci};

const GET_DESCRIPTOR: u8 = 6;
const SET_CONFIGURATION: u8 = 9;
const DESC_DEVICE: u8 = 1;
const DESC_CONFIG: u8 = 2;
const DESC_STRING: u8 = 3;

/// An interface worth driving, and the endpoint it reads from.
#[derive(Clone, Copy)]
pub struct Interface {
    pub number: u8,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    /// The first interrupt IN endpoint, which is how a keyboard talks.
    pub endpoint: u8,
    pub packet: u16,
    pub interval: u8,
    /// The bulk pair, which is how a disk talks.
    pub bulk_in: u8,
    pub bulk_out: u8,
    pub bulk_packet: u16,
}

impl Interface {
    /// A bulk-only mass storage interface.
    ///
    /// Class 8 is mass storage, subclass 6 is the transparent SCSI
    /// command set, protocol 0x50 is bulk-only transport. Every USB
    /// stick made in twenty years is this exact triple.
    pub fn is_storage(&self) -> bool {
        self.class == 0x08
            && self.subclass == 0x06
            && self.protocol == 0x50
            && self.bulk_in != 0
            && self.bulk_out != 0
    }
}

pub struct Info {
    pub vendor: u16,
    pub product: u16,
    pub class: u8,
    pub packet0: u16,
    pub configuration: u8,
    pub interfaces: Vec<Interface>,
    pub name: String,
}

impl Info {
    /// A keyboard, if this device has one.
    ///
    /// Class 3 is HID and protocol 1 is a keyboard. Subclass 1 is the
    /// boot subclass, and a device that reports it is promising the
    /// fixed eight-byte layout works - which is what lets this skip
    /// report descriptors entirely.
    ///
    /// The boot subclass is preferred and not required. A laptop that
    /// puts its own keyboard on USB for n-key rollover may describe the
    /// interface without it while still answering SET_PROTOCOL, because
    /// the firmware needs the same thing we do to run a boot menu.
    /// Insisting on the subclass would skip the one keyboard this
    /// machine has.
    pub fn keyboard(&self) -> Option<Interface> {
        let usable = |i: &Interface| i.class == 3 && i.protocol == 1 && i.endpoint != 0;
        self.interfaces
            .iter()
            .copied()
            .find(|i| usable(i) && i.subclass == 1)
            .or_else(|| self.interfaces.iter().copied().find(usable))
    }

    /// A mouse, if this device has one.
    ///
    /// Class 3 and protocol 2, with the boot subclass preferred for the
    /// same reason as the keyboard's: subclass 1 is the promise that
    /// SET_PROTOCOL buys the fixed layout - buttons, then X and Y as
    /// signed bytes, then on most mice a wheel.
    pub fn mouse(&self) -> Option<Interface> {
        let usable = |i: &Interface| i.class == 3 && i.protocol == 2 && i.endpoint != 0;
        self.interfaces
            .iter()
            .copied()
            .find(|i| usable(i) && i.subclass == 1)
            .or_else(|| self.interfaces.iter().copied().find(usable))
    }

    /// A bulk-only mass storage interface, if this device has one.
    pub fn storage(&self) -> Option<Interface> {
        self.interfaces.iter().copied().find(|i| i.is_storage())
    }

    /// A HID interface we are not driving, for saying so.
    pub fn unclaimed_hid(&self) -> Option<Interface> {
        if self.keyboard().is_some() || self.mouse().is_some() {
            return None;
        }
        self.interfaces.iter().copied().find(|i| i.class == 3)
    }

    pub fn what(&self) -> &'static str {
        if self.keyboard().is_some() {
            return "keyboard";
        }
        if self.mouse().is_some() {
            return "mouse";
        }
        if self.storage().is_some() {
            return "disk";
        }
        let c = if self.class != 0 {
            self.class
        } else {
            self.interfaces.first().map(|i| i.class).unwrap_or(0)
        };
        match c {
            1 => "audio",
            3 => "input",
            7 => "printer",
            8 => "storage",
            9 => "hub",
            0x0E => "camera",
            0xE0 => "wireless",
            _ => "device",
        }
    }
}

fn get_descriptor(kind: u8, index: u8, length: u16) -> [u8; 8] {
    [
        0x80,
        GET_DESCRIPTOR,
        index,
        kind,
        0,
        0,
        length as u8,
        (length >> 8) as u8,
    ]
}

/// Read a descriptor into the device's buffer and copy it out.
fn fetch(c: &mut Xhci, dev: &mut Device, kind: u8, index: u8, length: u16) -> Option<Vec<u8>> {
    let got = c.control(dev, get_descriptor(kind, index, length), length)?;
    let n = got.min(length as u32) as usize;
    // At most 65,535, which is what a descriptor can say.
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        out.push(unsafe { core::ptr::read_volatile((dev.buf.as_u64() as usize + i) as *const u8) });
    }
    Some(out)
}

/// USB strings are UTF-16 with a two-byte header. Nothing here needs
/// more than the ASCII subset, and a name is a convenience rather than
/// something to be correct about.
fn fetch_string(c: &mut Xhci, dev: &mut Device, index: u8) -> String {
    let mut s = String::new();
    if index == 0 {
        return s;
    }
    let Some(d) = fetch(c, dev, DESC_STRING, index, 64) else { return s };
    if d.len() < 4 {
        return s;
    }
    // Byte 0 is the descriptor's own length. A device is free to return
    // more than that - padding to the packet size is normal - and
    // reading to the end of what came back prints the padding.
    let end = (d[0] as usize).min(d.len());
    let mut i = 2;
    while i + 1 < end {
        let ch = u16::from_le_bytes([d[i], d[i + 1]]);
        if ch == 0 {
            break;
        }
        s.push(if (0x20..0x7F).contains(&ch) { ch as u8 as char } else { '?' });
        i += 2;
    }
    s
}

/// Walk a device's descriptors and configure it.
///
/// The order matters. The device descriptor has to be read in two bites
/// because its own first byte says how big it is and the control
/// endpoint's packet size is a guess until then. The configuration
/// descriptor has the same problem one level up: its header says how
/// long the whole tree is, and the tree is what names the endpoints.
pub fn enumerate(c: &mut Xhci, dev: &mut Device) -> Option<Info> {
    let Some(head) = fetch(c, dev, DESC_DEVICE, 0, 8) else {
        crate::diag!("port {}: no answer to the first descriptor read", dev.port);
        return None;
    };
    if head.len() < 8 {
        crate::diag!("port {}: device descriptor came back {} bytes", dev.port, head.len());
        return None;
    }
    // Byte 7 is bMaxPacketSize0. On super speed it is an exponent
    // rather than a size, because 512 does not fit in a byte.
    let packet0 = if dev.speed >= 4 { 1u16 << head[7] } else { head[7] as u16 };
    c.set_packet0(dev, packet0);

    let Some(full) = fetch(c, dev, DESC_DEVICE, 0, 18) else {
        crate::diag!("port {}: full device descriptor refused (packet0 {})",
                     dev.port, packet0);
        return None;
    };
    if full.len() < 18 {
        crate::diag!("port {}: device descriptor short, {} bytes", dev.port, full.len());
        return None;
    }
    let vendor = u16::from_le_bytes([full[8], full[9]]);
    let product = u16::from_le_bytes([full[10], full[11]]);
    let class = full[4];
    let name_index = full[15];

    let Some(head) = fetch(c, dev, DESC_CONFIG, 0, 9) else {
        crate::diag!("port {}: {:04x}:{:04x} refused its configuration descriptor",
                     dev.port, vendor, product);
        return None;
    };
    if head.len() < 9 {
        return None;
    }
    let total = u16::from_le_bytes([head[2], head[3]]).min(2048);
    let tree = fetch(c, dev, DESC_CONFIG, 0, total)?;
    if tree.len() < 9 {
        return None;
    }
    let configuration = tree[5];

    // The tree is a flat run of length-prefixed records: interfaces,
    // each followed by the endpoints that belong to it. Nothing says
    // where one interface's endpoints end except the next interface.
    let mut interfaces: Vec<Interface> = Vec::new();
    let mut i = 0usize;
    let mut current: Option<Interface> = None;
    while i + 1 < tree.len() {
        let len = tree[i] as usize;
        let kind = tree[i + 1];
        if len < 2 || i + len > tree.len() {
            break;
        }
        if kind == 4 && len >= 9 {
            if let Some(f) = current.take() {
                interfaces.push(f);
            }
            current = Some(Interface {
                number: tree[i + 2],
                class: tree[i + 5],
                subclass: tree[i + 6],
                protocol: tree[i + 7],
                endpoint: 0,
                packet: 0,
                interval: 0,
                bulk_in: 0,
                bulk_out: 0,
                bulk_packet: 0,
            });
        } else if kind == 5 && len >= 7 {
            // An endpoint. Take the first interrupt IN one for this
            // interface and ignore the rest; a keyboard has exactly one
            // and anything with more is not a keyboard.
            if let Some(f) = current.as_mut() {
                let address = tree[i + 2];
                let attributes = tree[i + 3];
                let packet = u16::from_le_bytes([tree[i + 4], tree[i + 5]]) & 0x07FF;
                let is_in = address & 0x80 != 0;
                match attributes & 0x03 {
                    // Interrupt. The first IN one is the keyboard's.
                    0x03 if is_in && f.endpoint == 0 => {
                        f.endpoint = address;
                        f.packet = packet;
                        f.interval = tree[i + 6];
                    }
                    // Bulk. A disk needs both directions.
                    0x02 => {
                        if is_in && f.bulk_in == 0 {
                            f.bulk_in = address;
                            f.bulk_packet = packet;
                        } else if !is_in && f.bulk_out == 0 {
                            f.bulk_out = address;
                            f.bulk_packet = packet;
                        }
                    }
                    _ => {}
                }
            }
        }
        i += len;
    }
    if let Some(f) = current.take() {
        interfaces.push(f);
    }

    let name = fetch_string(c, dev, name_index);

    // Put the device into its configuration. Until this lands its
    // endpoints do not exist as far as the device is concerned, however
    // thoroughly the controller has been told about them.
    if c.control(dev, [0x00, SET_CONFIGURATION, configuration, 0, 0, 0, 0, 0], 0)
        .is_none()
    {
        crate::diag!("port {}: {:04x}:{:04x} refused set-configuration {}",
                     dev.port, vendor, product, configuration);
        return None;
    }

    Some(Info { vendor, product, class, packet0, configuration, interfaces, name })
}

/// A keyboard, configured and reporting.
pub struct Keyboard {
    pub dev: Device,
    dci: u8,
    report_phys: u64,
    report: x86_64::VirtAddr,
    /// How many bytes to ask for. The boot report is eight, but the
    /// endpoint is allowed to be wider and a device that sends more
    /// than was asked for is a babble error, which halts the endpoint.
    /// Asking for the endpoint's full size costs nothing and a halt
    /// costs the keyboard.
    len: u32,
    /// What was held down last time, so that a key held is not a key
    /// pressed again. USB reports state, not events.
    last: [u8; 8],
    /// Halts recovered from, for saying whether this is happening.
    pub stalls: u32,
}

/// The interval an interrupt endpoint is polled at, in the controller's
/// units.
///
/// xHCI wants an exponent: the endpoint is polled every 2^interval
/// microframes. High speed devices report an exponent too, offset by
/// one. Full and low speed devices report a plain millisecond count, so
/// the two have to be reconciled or the controller polls thousands of
/// times more often than the device asked for.
fn interval_exponent(speed: u8, raw: u8) -> u8 {
    if speed >= 3 {
        raw.saturating_sub(1).min(15)
    } else {
        // One millisecond is eight microframes, so the exponent is three
        // plus log2 of the count.
        let ms = raw.max(1) as u32;
        let mut e = 3u8;
        let mut v = 1u32;
        while v * 2 <= ms && e < 15 {
            v *= 2;
            e += 1;
        }
        e
    }
}

impl Keyboard {
    pub fn attach(
        c: &mut Xhci,
        mut dev: Device,
        iface: Interface,
        mapper: &mut impl Mapper<Size4KiB>,
        frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
    ) -> Option<Self> {
        let interval = interval_exponent(dev.speed, iface.interval);
        // Endpoint type 3 is interrupt; configure_endpoint turns that
        // into the IN flavour from the address.
        let dci = c.configure_endpoint(
            &mut dev,
            iface.endpoint,
            3,
            iface.packet.max(8),
            interval,
            mapper,
            frames,
        )?;

        // Boot protocol, and no idle rate limiting. SET_PROTOCOL is what
        // makes the eight-byte layout a promise; a device left in report
        // protocol sends whatever its report descriptor says, which we
        // are not parsing.
        c.control(&mut dev, hid_request(0x0B, 0, iface.number), 0);
        c.control(&mut dev, hid_request(0x0A, 0, iface.number), 0);

        // Reports land in the second half of the device's page. The
        // first half is still holding its descriptors, and overwriting
        // those while reading keys makes both wrong.
        let report = dev.buf + 2048u64;
        let report_phys = dev.buf_phys + 2048;

        let len = (iface.packet.max(8) as u32).min(64);
        let mut k = Keyboard {
            dev,
            dci,
            report_phys,
            report,
            len,
            last: [0; 8],
            stalls: 0,
        };
        k.arm(c);
        Some(k)
    }

    /// Queue the next read. An interrupt endpoint with nothing queued is
    /// an endpoint that drops what the device sends.
    fn arm(&mut self, c: &mut Xhci) {
        unsafe { core::ptr::write_bytes(self.report.as_mut_ptr::<u8>(), 0, self.len as usize) };
        c.queue_in(&mut self.dev, self.dci, self.report_phys, self.len);
    }

    /// Every key that has gone down or come up since last asked, in the
    /// order the reports say, as scan codes (`scan_of`).
    pub fn poll(&mut self, c: &mut Xhci, mut key: impl FnMut(u16, bool)) {
        while let Some((r, got)) = self.next_report(c) {
            // Only the boot report, which is exactly eight bytes.
            //
            // This endpoint carries more than one kind. A laptop
            // keyboard also sends 33-byte reports starting 5d 0a and
            // 2-byte ones, whatever they are for, and the first eight
            // bytes of those are not a keyboard report. Reading them as
            // one says no keys are held, which wipes the record of what
            // is down - and then the next report for a key still held
            // looks like a fresh press and types the character again.
            //
            // That was the doubling. Not the decoder, and not the
            // keyboard sending twice: a third kind of report in between
            // two halves of one keystroke.
            if got != 8 {
                continue;
            }
            self.decode(r, &mut key);
        }
    }

    /// The next raw report and how many bytes of it the device sent.
    ///
    /// Separate from decoding so that the reports can be looked at
    /// without being interpreted. Every theory about why a keystroke
    /// arrives twice is a theory about what is in here, and guessing at
    /// it from the characters that come out the other end has already
    /// cost one boot.
    pub fn next_report(&mut self, c: &mut Xhci) -> Option<([u8; 8], u32)> {
        loop {
            // By endpoint, so that a mouse report arriving first is put
            // aside for the mouse instead of being thrown away - a
            // discarded report is an endpoint that never re-arms.
            let e = c.transfer_for(self.dev.slot, self.dci)?;
            let mut r = [0u8; 8];
            for i in 0..8 {
                r[i] = unsafe {
                    core::ptr::read_volatile((self.report.as_u64() as usize + i) as *const u8)
                };
            }
            // A halted endpoint ignores everything queued on it, so
            // re-arming without clearing the halt queues reads that
            // will never run - the keyboard works until the first error
            // and is dead afterwards, which is what it did.
            //
            // 1 is success and 13 a short packet, which for a report is
            // the device saying it had less to say. Anything else means
            // the endpoint needs picking up off the floor first.
            if e.code() != 1 && e.code() != 13 {
                self.stalls += 1;
                c.reset_endpoint(&mut self.dev, self.dci);
                self.arm(c);
                continue;
            }
            // Re-arm before deciding whether the report was
            // interesting. A report that produced no character still
            // has to be followed by another queued read, or the
            // keyboard goes quiet the first time a key is released.
            let got = self.len - e.residue().min(self.len);
            self.arm(c);
            return Some((r, got));
        }
    }

    /// Turns a report into the keys that changed since the one before.
    ///
    /// USB reports state, not events: the modifier keys as eight bits and
    /// up to six other keys held, by usage. What went down or came up is
    /// the difference from the last report - releases first, as a
    /// keyboard that sends make and break codes orders them when one
    /// finger lifts as another lands.
    fn decode(&mut self, report: [u8; 8], key: &mut impl FnMut(u16, bool)) {
        // Too many keys held for the keyboard to tell which: every slot
        // says so (usage 1), and the report describes nothing.
        if report[2..8].iter().any(|&k| k == 1) {
            return;
        }
        for &held in &self.last[2..8] {
            if held > 1 && !report[2..8].contains(&held) {
                if let Some(scan) = scan_of(held) {
                    key(scan, false);
                }
            }
        }
        let changed = report[0] ^ self.last[0];
        for bit in 0..8 {
            if changed & (1 << bit) != 0 {
                if let Some(scan) = scan_of(0xE0 + bit) {
                    key(scan, report[0] & (1 << bit) != 0);
                }
            }
        }
        for &held in &report[2..8] {
            // A key present in both reports is a key still held, not a
            // key pressed. Without this one keystroke repeats for as
            // long as a finger stays on it.
            if held > 1 && !self.last[2..8].contains(&held) {
                if let Some(scan) = scan_of(held) {
                    key(scan, true);
                }
            }
        }
        self.last = report;
    }
}

/// A mouse, configured and accumulating.
///
/// The boot report is buttons, then X and Y as signed bytes, then on
/// most mice a wheel. A mouse with no read queued accumulates motion
/// and sends the total when one is, so polling slower than the report
/// rate loses immediacy and nothing else. Idle rate zero means it only
/// reports when something changed - a still mouse is a silent one.
pub struct Mouse {
    pub dev: Device,
    dci: u8,
    report_phys: u64,
    report: x86_64::VirtAddr,
    len: u32,
    /// Buttons as of the last report: bit 0 left, 1 right, 2 middle,
    /// 3 and 4 the two at the side, where a mouse has them.
    pub buttons: u8,
    pub stalls: u32,
}

impl Mouse {
    pub fn attach(
        c: &mut Xhci,
        mut dev: Device,
        iface: Interface,
        mapper: &mut impl Mapper<Size4KiB>,
        frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
    ) -> Option<Self> {
        let interval = interval_exponent(dev.speed, iface.interval);
        let dci = c.configure_endpoint(
            &mut dev,
            iface.endpoint,
            3,
            iface.packet.max(8),
            interval,
            mapper,
            frames,
        )?;

        // Boot protocol and no idle limit, same as the keyboard. For a
        // mouse, idle zero also means no report while nothing moves.
        c.control(&mut dev, hid_request(0x0B, 0, iface.number), 0);
        c.control(&mut dev, hid_request(0x0A, 0, iface.number), 0);

        let report = dev.buf + 2048u64;
        let report_phys = dev.buf_phys + 2048;
        let len = (iface.packet.max(8) as u32).min(64);
        let mut m = Mouse {
            dev,
            dci,
            report_phys,
            report,
            len,
            buttons: 0,
            stalls: 0,
        };
        m.arm(c);
        Some(m)
    }

    fn arm(&mut self, c: &mut Xhci) {
        unsafe {
            core::ptr::write_bytes(self.report.as_mut_ptr::<u8>(), 0,
                                   self.len as usize)
        };
        c.queue_in(&mut self.dev, self.dci, self.report_phys, self.len);
    }

    /// Hands over every report that has arrived, each as a step: how
    /// far it moved, the wheel, and the buttons held after it. True if
    /// anything did.
    pub fn drain(&mut self, c: &mut Xhci, mut step: impl FnMut(Step)) -> bool {
        let mut any = false;
        loop {
            let Some(e) = c.transfer_for(self.dev.slot, self.dci) else {
                return any;
            };
            if e.code() != 1 && e.code() != 13 {
                self.stalls += 1;
                c.reset_endpoint(&mut self.dev, self.dci);
                self.arm(c);
                continue;
            }
            let got = self.len - e.residue().min(self.len);
            let mut r = [0u8; 4];
            for (i, b) in r.iter_mut().enumerate() {
                *b = unsafe {
                    core::ptr::read_volatile(
                        (self.report.as_u64() as usize + i) as *const u8)
                };
            }
            self.arm(c);
            // Anything shorter than buttons-X-Y is not a boot report.
            if got < 3 {
                continue;
            }
            self.buttons = r[0] & 0x1F;
            step(Step {
                dx: r[1] as i8 as i32,
                dy: r[2] as i8 as i32,
                wheel: if got >= 4 { r[3] as i8 as i32 } else { 0 },
                buttons: self.buttons,
            });
            any = true;
        }
    }
}

/// One report of a mouse: how far it moved, how far its wheel turned
/// (away from the hand is positive), and the buttons held once it had.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Step {
    pub dx: i32,
    pub dy: i32,
    pub wheel: i32,
    pub buttons: u8,
}

/// A HID class request on an interface. Direction out, type class,
/// recipient interface.
fn hid_request(request: u8, value: u16, interface: u8) -> [u8; 8] {
    [0x21, request, value as u8, (value >> 8) as u8, interface, 0, 0, 0]
}

/// A HID keyboard usage as the scan code a PS/2 keyboard sends for the
/// same key (set 1, the make code): the low byte alone, or 0xE0 above it
/// for the keys that send that prefix, or 0xE11D for Pause, which sends
/// 0xE1 0x1D 0x45. Microsoft publishes the table (the USB HID to PS/2
/// scan code translation table); it is what Windows reports for a USB
/// keyboard, so it is what a Windows program is told here.
pub fn scan_of(usage: u8) -> Option<u16> {
    /// Usages 0x04 to 0x67 in order; zero where there is no key.
    const MAIN: [u16; 100] = [
        0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32,
        0x31, 0x18, 0x19, 0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C,
        0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B,
        0x1C, 0x01, 0x0E, 0x0F, 0x39, 0x0C, 0x0D, 0x1A, 0x1B, 0x2B, 0x2B, 0x27, 0x28,
        0x29, 0x33, 0x34, 0x35, 0x3A,
        0x3B, 0x3C, 0x3D, 0x3E, 0x3F, 0x40, 0x41, 0x42, 0x43, 0x44, 0x57, 0x58,
        0xE037, 0x46, 0xE11D,
        0xE052, 0xE047, 0xE049, 0xE053, 0xE04F, 0xE051, 0xE04D, 0xE04B, 0xE050, 0xE048,
        0x45, 0xE035, 0x37, 0x4A, 0x4E, 0xE01C,
        0x4F, 0x50, 0x51, 0x4B, 0x4C, 0x4D, 0x47, 0x48, 0x49, 0x52, 0x53,
        0x56, 0xE05D, 0xE05E, 0x59,
    ];
    /// Usages 0x68 to 0x73: F13 to F24.
    const LATE: [u16; 12] = [0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6A, 0x6B, 0x6C, 0x6D, 0x6E, 0x76];
    /// Usages 0xE0 to 0xE7: the modifiers, left then right.
    const HELD: [u16; 8] = [0x1D, 0x2A, 0x38, 0xE05B, 0xE01D, 0x36, 0xE038, 0xE05C];
    let scan = match usage {
        0x04..=0x67 => MAIN[(usage - 0x04) as usize],
        0x68..=0x73 => LATE[(usage - 0x68) as usize],
        0xE0..=0xE7 => HELD[(usage - 0xE0) as usize],
        _ => 0,
    };
    (scan != 0).then_some(scan)
}

/// Bring up everything attached and return what we drive.
pub fn scan(
    c: &mut Xhci,
    mapper: &mut impl Mapper<Size4KiB>,
    frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
) -> (Vec<(u8, Info)>, Option<Keyboard>, Option<Mouse>, Option<Storage>) {
    let mut found = Vec::new();
    let mut keyboard = None;
    let mut mouse = None;
    let mut disk = None;
    for port in c.connected() {
        if !c.reset_port(port) {
            continue;
        }
        // One retry behind a real port reset. A device that will not
        // address on a port this driver never reset is worth asking
        // twice, and the second ask costs nothing when the first works.
        let addressed = match c.address_device(port, mapper, frames) {
            Some(d) => Some(d),
            None => {
                if c.force_reset_port(port) {
                    c.address_device(port, mapper, frames)
                } else {
                    None
                }
            }
        };
        let Some(mut dev) = addressed else { continue };
        let Some(info) = enumerate(c, &mut dev) else { continue };
        let as_keyboard = info.keyboard();
        let as_mouse = info.mouse();
        let as_disk = info.storage();
        found.push((port, info));
        // A device is claimed by at most one driver, keyboard first. A
        // device describing both a keyboard and a mouse interface loses
        // its mouse half here; the ones on this desk are separate.
        if let (Some(f), true) = (as_keyboard, keyboard.is_none()) {
            keyboard = Keyboard::attach(c, dev, f, mapper, frames);
        } else if let (Some(f), true) = (as_mouse, mouse.is_none()) {
            mouse = Mouse::attach(c, dev, f, mapper, frames);
        } else if let (Some(f), true) = (as_disk, disk.is_none()) {
            disk = Storage::attach(c, dev, f, mapper, frames);
        }
    }
    (found, keyboard, mouse, disk)
}

/// The live stack.
///
/// The shell reads characters from three places and none of them should
/// have to be threaded through its context as a borrow. A keyboard that
/// has to be lent to the thing reading it is a keyboard that cannot also
/// be listed by a command, so this lives in one place and both ask.
pub struct Stack {
    pub c: Xhci,
    pub kbd: Option<Keyboard>,
    pub mouse: Option<Mouse>,
    pub disk: Option<Storage>,
    pub devices: Vec<(u8, Info)>,
    /// Ports `rescan` has tried and how often: a device that will not
    /// describe itself is asked a few times, not reset forever.
    pub tried: Vec<(u8, u8)>,
}

/// How many times `rescan` asks a port that will not enumerate.
const RESCAN_TRIES: u8 = 3;

impl Stack {
    /// Every port with something on it that the scan never described:
    /// reset, addressed, described and claimed as the scan would have.
    /// Returns how many devices came up.
    fn rescan(
        &mut self,
        index: usize,
        mapper: &mut impl Mapper<Size4KiB>,
        frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
    ) -> usize {
        let mut up = 0;
        for port in self.c.connected() {
            if self.devices.iter().any(|(p, _)| *p == port) {
                continue;
            }
            let tries = match self.tried.iter().position(|(p, _)| *p == port) {
                Some(i) => i,
                None => {
                    self.tried.push((port, 0));
                    self.tried.len() - 1
                }
            };
            if self.tried[tries].1 >= RESCAN_TRIES {
                continue;
            }
            self.tried[tries].1 += 1;
            if !self.c.reset_port(port) {
                continue;
            }
            let addressed = match self.c.address_device(port, mapper, frames) {
                Some(d) => Some(d),
                None if self.c.force_reset_port(port) => self.c.address_device(port, mapper, frames),
                None => None,
            };
            let Some(mut dev) = addressed else { continue };
            let Some(info) = enumerate(&mut self.c, &mut dev) else { continue };
            crate::serial_println!("  usb: controller {} port {} came up after the scan: {:04x}:{:04x} {} {}",
                                   index, port, info.vendor, info.product, info.what(), info.name);
            let (as_keyboard, as_mouse, as_disk) = (info.keyboard(), info.mouse(), info.storage());
            self.devices.push((port, info));
            up += 1;
            if let (Some(f), true) = (as_keyboard, self.kbd.is_none()) {
                self.kbd = Keyboard::attach(&mut self.c, dev, f, mapper, frames);
            } else if let (Some(f), true) = (as_mouse, self.mouse.is_none()) {
                self.mouse = Mouse::attach(&mut self.c, dev, f, mapper, frames);
            } else if let (Some(f), true) = (as_disk, self.disk.is_none()) {
                self.disk = Storage::attach(&mut self.c, dev, f, mapper, frames);
                if let Some(d) = self.disk.as_ref() {
                    crate::serial_println!("  usb: disk {}  {} blocks of {} bytes", d.name(), d.blocks, d.block_size);
                }
            }
        }
        up
    }
}

/// Looks again at every controller's ports, for what the boot's one look
/// missed: a USB 3 link that finished training after it, a stick put back
/// in, a keyboard plugged in late. `scan` ran once at boot and nothing
/// looked again, so a stick that connected a moment too late was never
/// mounted and the boot stopped at a bare prompt - twice on the laptop
/// (2026-12-24), where waiting longer for training had been tried first
/// and was not enough.
///
/// Returns how many devices came up. A port that will not describe
/// itself is tried `RESCAN_TRIES` times and then left alone.
pub fn rescan() -> usize {
    let mut mapper = unsafe { crate::memory::page_table(crate::memory::phys_offset()) };
    let mut frames = crate::memory::GlobalFrames;
    let mut stacks = crate::thread::hold(&STACK);
    let mut up = 0;
    for (i, st) in stacks.iter_mut().enumerate() {
        up += st.rescan(i, &mut mapper, &mut frames);
    }
    up
}

/// Every controller that came up. There is more than one on a laptop
/// and the thing you are looking for is not always on the first.
pub static STACK: Mutex<Vec<Stack>> = Mutex::new(Vec::new());

// ---- input, reached without waiting for the stack ------------------
//
// The desktop reads the keyboard and the mouse through `STACK`, and it
// only ever tries for the lock: a compositor that waited for a disk
// would freeze the screen. But the stick is on the same lock, and a
// file written to it takes the lock back a few hundred nanoseconds
// after letting it go, block after block - so a poll that tries once
// every few milliseconds almost never lands in the gap, and the pointer
// stood still for as long as any file was being written. On the laptop
// that was every one of the 295 lines DXVK appended to its log files at
// D3DTEST's start, each a rewrite of the file on the stick.
//
// So whoever holds the stack serves the input devices: the desktop's
// own poll when it gets the lock, and the disk path after every block
// it moves. What they take off the devices waits here, outside the
// lock, for the next poll - which reads it whether or not it got the
// lock itself.

use core::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};

static MOUSE_BUTTONS: AtomicU8 = AtomicU8::new(0);
/// A mouse was found on a stack that was served.
static MOUSE_THERE: AtomicBool = AtomicBool::new(false);
/// The devices were served since the mouse was last asked about.
static SERVED_SINCE_ASKED: AtomicBool = AtomicBool::new(false);
/// Every time the devices were served, by anybody - for the boot check
/// that measures how long input can go unreached during a write.
static INPUT_SERVED: AtomicU64 = AtomicU64::new(0);

/// Keys taken off the keyboard and not yet read, each a scan code and
/// whether it went down. A ring with a bound: keys typed while nobody
/// reads are type-ahead, not a heap's problem.
const KEYS_HELD: usize = 64;
static KEYS: Mutex<([(u16, bool); KEYS_HELD], usize, usize)> = Mutex::new(([(0, false); KEYS_HELD], 0, 0));

/// The mouse's steps not yet read, oldest first. A step that only moves
/// is folded into the one before it when that one left the same buttons
/// held, so a mouse nobody reads for a second is one step, and a click
/// is never folded away.
const STEPS_HELD: usize = 64;
static STEPS: Mutex<([Step; STEPS_HELD], usize)> =
    Mutex::new(([Step { dx: 0, dy: 0, wheel: 0, buttons: 0 }; STEPS_HELD], 0));

pub fn input_served() -> u64 {
    INPUT_SERVED.load(Ordering::Relaxed)
}

/// Takes what every device on the stacks has to give: the mouse's
/// motion into the counters above, the keyboard's characters into the
/// ring. For a caller already holding `STACK`.
pub fn serve_input(stacks: &mut [Stack]) {
    for stack in stacks.iter_mut() {
        let Stack { c, kbd, mouse, .. } = stack;
        serve_one(c, kbd, mouse);
    }
    served();
}

/// Says that the devices were reached: the pointer's reader goes by it.
pub fn served() {
    SERVED_SINCE_ASKED.store(true, Ordering::Release);
    INPUT_SERVED.fetch_add(1, Ordering::Relaxed);
    // How long they went without: a pointer that stands still is this.
    let now = crate::time::cycles();
    let last = LAST_SERVED.swap(now, Ordering::Relaxed);
    if last != 0 {
        let ms = now.saturating_sub(last) / crate::time::ms(1).max(1);
        if ms > 20 {
            UNREAD_TIMES.fetch_add(1, Ordering::Relaxed);
            UNREAD_LONGEST.fetch_max(ms, Ordering::Relaxed);
        }
    }
}
static LAST_SERVED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static UNREAD_TIMES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static UNREAD_LONGEST: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

static LAST_ASKED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static OUT_OF_REACH_SINCE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static AWAY: [core::sync::atomic::AtomicU64; 2] = [const { core::sync::atomic::AtomicU64::new(0) }; 2];
static OUT_OF_REACH: [core::sync::atomic::AtomicU64; 2] = [const { core::sync::atomic::AtomicU64::new(0) }; 2];

/// How many times whoever draws the pointer was more than fifty milliseconds
/// in coming round, and the longest; and how many times it came round and
/// found the devices out of reach and unread for more than twenty, and the
/// longest of those.
pub fn pointer_stood() -> [u64; 4] {
    let l = |a: &core::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);
    [l(&AWAY[0]), l(&AWAY[1]), l(&OUT_OF_REACH[0]), l(&OUT_OF_REACH[1])]
}

/// How many times the keyboard and the mouse went unread for more than
/// twenty milliseconds, and the longest of those.
pub fn unread() -> (u64, u64) {
    (UNREAD_TIMES.load(Ordering::Relaxed), UNREAD_LONGEST.load(Ordering::Relaxed))
}

/// The same for one stack, by its parts: for whoever has its controller
/// borrowed for something else meanwhile (`stick::raw`).
pub fn serve_one(c: &mut Xhci, kbd: &mut Option<Keyboard>, mouse: &mut Option<Mouse>) {
    {
        if let Some(m) = mouse.as_mut() {
            m.drain(c, |step| {
                // Not preemptible while the ring is held: the reader
                // may be the compositor on another core, spinning.
                let _np = crate::thread::NoPreempt::new();
                let mut held = STEPS.lock();
                let (steps, len) = &mut *held;
                match steps[..*len].last_mut() {
                    Some(last) if last.buttons == step.buttons
                        && (step.wheel == 0 || *len == STEPS_HELD) =>
                    {
                        last.dx += step.dx;
                        last.dy += step.dy;
                        last.wheel += step.wheel;
                    }
                    _ if *len < STEPS_HELD => {
                        steps[*len] = step;
                        *len += 1;
                    }
                    // Full of clicks nobody read: the newest is the one
                    // that says which buttons are held now.
                    _ => steps[STEPS_HELD - 1] = step,
                }
            });
            MOUSE_THERE.store(true, Ordering::Release);
        }
        if let Some(k) = kbd.as_mut() {
            k.poll(c, |scan, down| {
                let _np = crate::thread::NoPreempt::new();
                let mut ring = KEYS.lock();
                let (buf, head, len) = &mut *ring;
                if *len < KEYS_HELD {
                    buf[(*head + *len) % KEYS_HELD] = (scan, down);
                    *len += 1;
                }
            });
        }
    }
}

/// Serves the devices if the stack is free this instant. Never waits.
fn serve_if_free() -> bool {
    match STACK.try_lock() {
        Some(mut held) => {
            serve_input(&mut held);
            true
        }
        None => false,
    }
}

/// A key of a USB keyboard that went down or came up - its scan code and
/// which - if one is attached and a key moved.
/// The mouse is served on the same visit, so its motion keeps folding
/// up - and its endpoint keeps re-arming - while only keys are asked for.
pub fn poll_key() -> Option<(u16, bool)> {
    serve_if_free();
    let _np = crate::thread::NoPreempt::new();
    let mut ring = KEYS.lock();
    let (buf, head, len) = &mut *ring;
    if *len == 0 {
        return None;
    }
    let key = buf[*head];
    *head = (*head + 1) % KEYS_HELD;
    *len -= 1;
    Some(key)
}

/// Whether a mouse has been found on a stack that was served.
pub fn mouse_there() -> bool {
    MOUSE_THERE.load(Ordering::Acquire)
}

/// How many steps `poll_steps` can hand over at once.
pub const STEPS_MOST: usize = STEPS_HELD;

/// What the mouse has done since last asked, step by step, oldest first:
/// how many steps were written to `into`. None when no mouse is
/// attached, or when nobody has reached the devices since the last ask -
/// the stack busy and no disk block moved either, which is what the
/// compositor's starvation alarm is for.
pub fn poll_steps(into: &mut [Step; STEPS_MOST]) -> Option<usize> {
    // Two ways for a pointer to stand still, told apart: whoever draws it
    // did not come round, or came round and found the devices out of reach
    // and unread by whoever had them.
    let now = crate::time::cycles();
    let last = LAST_ASKED.swap(now, Ordering::Relaxed);
    if last != 0 {
        let ms = now.saturating_sub(last) / crate::time::ms(1).max(1);
        if ms > 50 {
            AWAY[0].fetch_add(1, Ordering::Relaxed);
            AWAY[1].fetch_max(ms, Ordering::Relaxed);
        }
    }
    let reached = serve_if_free();
    let served = SERVED_SINCE_ASKED.swap(false, Ordering::AcqRel);
    if !(reached || served) {
        let _ = OUT_OF_REACH_SINCE.compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed);
    } else {
        let since = OUT_OF_REACH_SINCE.swap(0, Ordering::Relaxed);
        if since != 0 {
            let ms = now.saturating_sub(since) / crate::time::ms(1).max(1);
            if ms > 20 {
                OUT_OF_REACH[0].fetch_add(1, Ordering::Relaxed);
                OUT_OF_REACH[1].fetch_max(ms, Ordering::Relaxed);
            }
        }
    }
    if !MOUSE_THERE.load(Ordering::Acquire) || !(reached || served) {
        return None;
    }
    let _np = crate::thread::NoPreempt::new();
    let mut held = STEPS.lock();
    let (steps, len) = &mut *held;
    let n = *len;
    into[..n].copy_from_slice(&steps[..n]);
    *len = 0;
    Some(n)
}

/// What the mouse has done since last asked, folded into one: dx, dy,
/// wheel, buttons held, presses. For a caller that only wants to know
/// whether there is a mouse and how far it went.
pub fn poll_mouse() -> Option<(i32, i32, i32, u8, u32)> {
    let mut steps = [Step::default(); STEPS_MOST];
    let n = poll_steps(&mut steps)?;
    Some(fold(&steps[..n]))
}

/// Steps as one movement: dx, dy, wheel, the buttons held at the end -
/// as they were before, when nothing was reported - and how many times a
/// button went down.
pub fn fold(steps: &[Step]) -> (i32, i32, i32, u8, u32) {
    let mut held = MOUSE_BUTTONS.load(Ordering::Acquire);
    let (mut dx, mut dy, mut wheel, mut presses) = (0, 0, 0, 0);
    for s in steps {
        dx += s.dx;
        dy += s.dy;
        wheel += s.wheel;
        presses += (s.buttons & !held).count_ones();
        held = s.buttons;
    }
    MOUSE_BUTTONS.store(held, Ordering::Release);
    (dx, dy, wheel, held, presses)
}

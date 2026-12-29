//! Every bus a keyboard can be on, asked in turn.
//!
//! There are three, and which one a given machine uses is not knowable
//! in advance. A desktop has a USB keyboard on a root port. Most laptops
//! emulate a PS/2 controller for their internal one, because the
//! firmware needs keys before any USB stack exists. A growing number of
//! laptops put the internal keyboard on I2C instead and leave the PS/2
//! controller out of the silicon entirely.
//!
//! The thing that kept this kernel mute was not a missing driver. It
//! was that failure on each of these buses looks identical from above:
//! no bytes arrive. A controller nobody enabled, a bus with nothing on
//! it, and a keyboard on a bus with no driver all read as silence. So
//! this asks each one separately and says which answer it got, because
//! "nothing works" and "nothing is there" need different work.

use core::sync::atomic::{AtomicBool, Ordering};

use alloc::vec::Vec;
use x86_64::structures::paging::{FrameAllocator, Mapper, Size4KiB};

use crate::i2c::{self, I2c};

static RECORDED: AtomicBool = AtomicBool::new(false);

/// A character from whichever bus has one.
///
/// Serial is nothing on a machine with no port; the PS/2 controller is
/// nothing on a laptop whose firmware does not emulate one; USB is
/// nothing until the controller comes up. Asking all three is how one
/// piece of code works on every machine, and having one function do it
/// is how the shell and the screen stay in agreement about what a key
/// is.
/// Characters put there by the kernel rather than typed.
///
/// For testing the path a program's standard input travels, which is
/// otherwise only reachable by somebody pressing a key - and a check
/// that needs a person is a check that does not run. The sources below
/// are what prove a key arrives at all; this proves what happens to it
/// after that.
static INJECTED: crate::lock::Mutex<alloc::collections::VecDeque<char>> =
    crate::lock::Mutex::new(alloc::collections::VecDeque::new());

/// Queues characters as though they had been typed.
pub fn inject(text: &str) {
    let mut q = INJECTED.lock();
    for c in text.chars() {
        q.push_back(c);
    }
}

/// Whether anything is waiting, without taking it.
pub fn pending() -> bool {
    !INJECTED.lock().is_empty()
}

/// The last key somebody pressed, whoever it went to, and a count of them
/// above it so that the same one twice is seen as two.
static TYPED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// How many keys have been pressed, and the last. For a question that is
/// answered whichever window has the keyboard.
pub fn typed() -> (u32, Option<char>) {
    let v = TYPED.load(Ordering::Relaxed);
    ((v >> 32) as u32, char::from_u32(v as u32).filter(|c| *c != '\0'))
}

pub fn key() -> Option<char> {
    if let Some(c) = INJECTED.lock().pop_front() {
        return Some(c);
    }
    let c = pressed()?;
    let count = (typed().0 as u64).wrapping_add(1) << 32;
    TYPED.store(count | c as u64, Ordering::Relaxed);
    Some(c)
}

fn pressed() -> Option<char> {
    if let Some(c) = crate::serial::poll() {
        return Some(c);
    }
    if let Some(c) = crate::usb::poll_char() {
        return Some(c);
    }
    crate::i8042::poll_press().and_then(crate::i8042::to_char)
}

/// An I2C device that speaks HID.
pub struct I2cHid {
    pub controller: u64,
    pub address: u16,
    pub register: u16,
    pub vendor: u16,
    pub product: u16,
    pub input_register: u16,
    pub max_input: u16,
    pub report_descriptor_length: u16,
}

pub struct Found {
    pub controllers: Vec<(u64, u32)>,
    pub hid: Vec<I2cHid>,
    /// Addresses that answered but did not describe themselves as HID.
    pub other: Vec<(u64, u16)>,
}

/// The two register addresses the HID descriptor is ever at.
///
/// Properly this comes out of the firmware's ACPI tables, through a
/// device-specific method that needs an AML interpreter to call. These
/// are the two values that method returns in practice, and asking both
/// is cheaper than the interpreter by several thousand lines.
const DESCRIPTOR_REGISTERS: [u16; 2] = [0x0001, 0x0020];

/// Ask one address whether it is a HID device.
///
/// The HID descriptor is self-describing in a way that makes a false
/// positive very unlikely: its first field is its own length, which must
/// be 30, and its second is a version, which must be 1.0. Something that
/// is not a HID device would have to answer with those two values by
/// coincidence.
fn describe(c: &I2c, address: u16, register: u16) -> Option<I2cHid> {
    let mut buf = [0u8; 30];
    let request = register.to_le_bytes();
    if c.write_read(address, &request, &mut buf).is_err() {
        return None;
    }
    let at = |i: usize| u16::from_le_bytes([buf[i], buf[i + 1]]);
    if at(0) != 30 || at(2) != 0x0100 {
        return None;
    }
    Some(I2cHid {
        controller: 0,
        address,
        register,
        report_descriptor_length: at(4),
        input_register: at(8),
        max_input: at(10),
        vendor: at(20),
        product: at(22),
    })
}

/// Walk every I2C controller and every address HID devices use.
pub fn scan_i2c(
    mapper: &mut impl Mapper<Size4KiB>,
    frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
) -> Found {
    let mut out = Found { controllers: Vec::new(), hid: Vec::new(), other: Vec::new() };
    for c in i2c::controllers(mapper, frames) {
        out.controllers.push((c.phys, c.version));
        for address in i2c::HID_ADDRESSES {
            if !c.responds(address) {
                continue;
            }
            let mut described = false;
            for register in DESCRIPTOR_REGISTERS {
                if let Some(mut d) = describe(&c, address, register) {
                    d.controller = c.phys;
                    out.hid.push(d);
                    described = true;
                    break;
                }
            }
            if !described {
                out.other.push((c.phys, address));
            }
        }
    }
    out
}

/// Probe everything and print what each bus said.
pub fn survey(
    mapper: &mut impl Mapper<Size4KiB>,
    frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
) {
    crate::println!("");
    crate::println!("  ---- input ----");

    // USB first, because by this point it has already been brought up
    // and the answer is known.
    let (usb_keyboard, usb_mouse) = crate::usb::STACK
        .try_lock()
        .map(|s| (s.iter().any(|s| s.kbd.is_some()),
                  s.iter().any(|s| s.mouse.is_some())))
        .unwrap_or((false, false));
    crate::println!("  usb    {}{}", if usb_keyboard {
        "keyboard attached"
    } else {
        "no keyboard on any root port"
    }, if usb_mouse { ", mouse attached" } else { "" });

    // PS/2, brought up properly rather than read and hoped at.
    // Probed, not reset. The full init happens later, once the gentle
    // path has had its chance - doing it here would spend the only
    // undisturbed shot at the controller before the experiment runs.
    let ps2 = crate::i8042::gentle();
    crate::println!("  ps/2   {}", crate::i8042::describe());

    let found = scan_i2c(mapper, frames);
    if found.controllers.is_empty() {
        crate::println!("  i2c    no designware controller at any known window");
    } else {
        for (phys, version) in found.controllers.iter() {
            // The version register holds four ASCII digits, so a
            // controller reports its own revision as text.
            let v = version.to_be_bytes();
            crate::println!("  i2c    controller at {:#x}, revision {}{}{}{}",
                phys, v[0] as char, v[1] as char, v[2] as char, v[3] as char);
        }
        for d in found.hid.iter() {
            crate::println!("         hid at {:#04x}  {:04x}:{:04x}  {} byte reports",
                d.address, d.vendor, d.product, d.max_input);
        }
        for (phys, address) in found.other.iter() {
            crate::println!("         {:#04x} on {:#x} answered but is not hid",
                address, phys);
        }
        if found.hid.is_empty() && found.other.is_empty() {
            crate::println!("         nothing answered at any hid address");
        }
    }

    // One of the three has to work for this machine to be usable
    // directly. Which one is a fact about the machine, not a failure.
    //
    // Recorded once. This runs again whenever the shell asks, and a
    // verdict log that grows every time you look at it would push the
    // earlier entries out of a fixed-size array - a measurement harness
    // losing results because it was consulted.
    let any = usb_keyboard || ps2 == crate::i8042::State::Ready || !found.hid.is_empty();
    if !RECORDED.swap(true, Ordering::Relaxed) {
        if any {
            crate::check::record("a keyboard exists", true, "at least one bus has one");
        } else {
            crate::check::record("a keyboard exists", false,
                                 "nothing on usb, ps/2 or i2c - serial only");
        }
    }

    // The I2C-HID devices found here are reported, not driven. Reading
    // their reports needs the report descriptor parsed, and writing that
    // parser before knowing whether this machine has such a device at
    // all is work aimed at a guess.
    if !found.hid.is_empty() {
        crate::println!("  i2c-hid devices are described but not yet driven.");
    }
}

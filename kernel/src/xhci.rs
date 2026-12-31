//! An xHCI driver.
//!
//! USB is not a bus you poke. It is a bus you ask a controller to drive
//! for you, and the controller is programmed almost entirely through
//! memory: rings of 16-byte descriptors it reads, rings it writes back
//! into, and a table of per-device context structures it keeps up to
//! date on your behalf. There are only a handful of actual registers,
//! and all but two of them are status.
//!
//! The shape is:
//!
//! - a **command ring** we write into and the controller consumes
//! - an **event ring** the controller writes into and we consume
//! - a **transfer ring per endpoint**, same direction as the command ring
//! - a **device context base address array**, one entry per device slot
//!
//! Every ring ends in a Link TRB pointing back at its own start, so the
//! controller never runs off the end. The cycle bit is how both sides
//! tell this lap's entries from last lap's: the producer writes a bit,
//! the consumer reads until the bit stops matching. Get that bit wrong
//! and the controller either sees nothing or replays an old command.
//!
//! Two things here are easy to skip and fatal to skip. The first is the
//! BIOS handoff: firmware owns the controller at boot so that USB
//! keyboards work in the setup screen, and it holds that ownership with
//! an SMI that fires behind our back. Taking the controller without
//! asking leaves the firmware fighting us for it. The second is that
//! almost every port register bit worth touching sits next to a
//! write-one-to-clear bit, so a read-modify-write that does not mask
//! them clears status we have not looked at yet.

use alloc::vec::Vec;
use x86_64::structures::paging::{FrameAllocator, Mapper, Page, PageTableFlags, PhysFrame, Size4KiB};
use x86_64::{PhysAddr, VirtAddr};

use crate::time;

// ---- capability registers, at the base of the window ----
const CAPLENGTH: usize = 0x00;
const HCSPARAMS1: usize = 0x04;
const HCSPARAMS2: usize = 0x08;
const HCCPARAMS1: usize = 0x10;
const DBOFF: usize = 0x14;
const RTSOFF: usize = 0x18;

// ---- operational registers, at base + CAPLENGTH ----
const USBCMD: usize = 0x00;
const USBSTS: usize = 0x04;
const CRCR: usize = 0x18;
const DCBAAP: usize = 0x30;
const CONFIG: usize = 0x38;
const PORTSC: usize = 0x400;

const CMD_RUN: u32 = 1 << 0;
const CMD_RESET: u32 = 1 << 1;
const STS_HALTED: u32 = 1 << 0;
const STS_NOT_READY: u32 = 1 << 11;

/// Every write-one-to-clear bit in PORTSC. A read-modify-write that
/// leaves these set acknowledges changes nobody has read.
const PORTSC_RW1C: u32 = (1 << 17) | (1 << 18) | (1 << 19) | (1 << 20)
    | (1 << 21) | (1 << 22) | (1 << 23);
/// Port Enabled is write-one-to-clear too, which means writing back what
/// you read disables the port you were trying to configure.
const PORTSC_PED: u32 = 1 << 1;

const TRB_LINK: u32 = 6;
const TRB_ENABLE_SLOT: u32 = 9;
const TRB_ADDRESS_DEVICE: u32 = 11;
const TRB_CONFIGURE_ENDPOINT: u32 = 12;
const TRB_EVALUATE_CONTEXT: u32 = 13;
const TRB_RESET_ENDPOINT: u32 = 14;
const TRB_SET_TR_DEQUEUE: u32 = 16;
const TRB_NOOP_CMD: u32 = 23;
const TRB_TRANSFER_EVENT: u32 = 32;
const TRB_COMMAND_COMPLETE: u32 = 33;
const TRB_PORT_STATUS: u32 = 34;

/// TRBs in one ring segment. One page, less the Link TRB at the end.
const RING_TRBS: usize = 256;

/// Where the driver's own mappings live. Clear of NVMe's window.
///
/// One controller per 256 MiB slice. A laptop has more than one xHCI
/// controller and the stick is not always on the first - mapping them
/// all at one fixed address means the second fails to map and reads as
/// a controller that is not there.
const WINDOW: u64 = 0x_7778_0000_0000;
const WINDOW_STRIDE: u64 = 0x1000_0000;

/// A 16-byte transfer request block, as the controller sees it.
#[derive(Clone, Copy, Default)]
#[repr(C, align(16))]
pub struct Trb {
    pub param: u64,
    pub status: u32,
    pub control: u32,
}

impl Trb {
    pub fn kind(&self) -> u32 {
        (self.control >> 10) & 0x3F
    }
    pub fn code(&self) -> u32 {
        self.status >> 24
    }
    pub fn slot(&self) -> u8 {
        (self.control >> 24) as u8
    }
    pub fn endpoint(&self) -> u8 {
        ((self.control >> 16) & 0x1F) as u8
    }
    /// Bytes the controller did *not* move. Short reads are normal on
    /// USB and this is the only way to learn the real length.
    pub fn residue(&self) -> u32 {
        self.status & 0xFFFFFF
    }
}

/// A producer ring: command rings and transfer rings both work this way.
pub struct Ring {
    base: VirtAddr,
    phys: u64,
    index: usize,
    cycle: bool,
}

impl Ring {
    fn new(base: VirtAddr, phys: u64) -> Self {
        let r = Ring { base, phys, index: 0, cycle: true };
        // The last slot is a Link TRB back to the start, with Toggle
        // Cycle set so the consumer's cycle bit flips when it follows
        // the link. Without the toggle both sides drift apart after one
        // lap and the ring silently stops being read.
        let link = Trb {
            param: phys,
            status: 0,
            control: (TRB_LINK << 10) | (1 << 1), // TC
        };
        unsafe { core::ptr::write_volatile(r.at(RING_TRBS - 1), link) };
        r
    }

    fn at(&self, i: usize) -> *mut Trb {
        (self.base.as_u64() as usize + i * 16) as *mut Trb
    }

    /// Physical address of the slot a TRB will land in, which is how
    /// completion events are matched back to what was asked for.
    fn next_phys(&self) -> u64 {
        self.phys + (self.index as u64) * 16
    }

    fn push(&mut self, mut trb: Trb) -> u64 {
        let where_ = self.next_phys();
        trb.control = (trb.control & !1) | self.cycle as u32;
        unsafe { core::ptr::write_volatile(self.at(self.index), trb) };
        self.index += 1;
        if self.index == RING_TRBS - 1 {
            // Hand the consumer the link, then follow it ourselves.
            let link = Trb {
                param: self.phys,
                status: 0,
                control: (TRB_LINK << 10) | (1 << 1) | self.cycle as u32,
            };
            unsafe { core::ptr::write_volatile(self.at(RING_TRBS - 1), link) };
            self.index = 0;
            self.cycle = !self.cycle;
        }
        where_
    }
}

/// A frame, mapped uncached, with its physical address kept.
///
/// Uncached because every one of these is shared with a bus master. A
/// cached read of an event the controller just wrote returns whatever
/// the line held before, forever, and the symptom is a driver that
/// hangs waiting for something that already happened.
fn dma(
    mapper: &mut impl Mapper<Size4KiB>,
    frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
    virt: u64,
) -> Option<(VirtAddr, u64)> {
    let f: PhysFrame<Size4KiB> = frames.allocate_frame()?;
    let page: Page<Size4KiB> = Page::containing_address(VirtAddr::new(virt));
    let flags = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::NO_CACHE
        | PageTableFlags::WRITE_THROUGH;
    unsafe { mapper.map_to(page, f, flags, frames).ok()?.flush() };
    let v = VirtAddr::new(virt);
    unsafe { core::ptr::write_bytes(v.as_mut_ptr::<u8>(), 0, 4096) };
    Some((v, f.start_address().as_u64()))
}

/// A closure of somebody's who has the controller for a while. Only there
/// while they have it, and so never seen from another thread: which is
/// what lets a controller that holds one be handed between threads.
struct Meanwhile(*mut dyn FnMut(&mut Xhci));
unsafe impl Send for Meanwhile {}

pub struct Xhci {
    /// How long to wait for a command completion, in milliseconds.
    patience: u64,
    /// This controller's own slice of the driver window.
    window: u64,
    /// Where it sits on the bus, for saying which one is being talked
    /// about when there are several.
    pub at: crate::pci::Address,
    cap: u64,
    op: u64,
    run: u64,
    db: u64,
    pub ports: u8,
    pub slots: u8,
    /// 64 when the controller wants large contexts, 32 otherwise. Guess
    /// this wrong and every field past the first is read from the wrong
    /// offset.
    ctx_bytes: usize,
    cmd: Ring,
    events: VirtAddr,
    events_phys: u64,
    event_index: usize,
    event_cycle: bool,
    dcbaa: VirtAddr,
    /// Next free page in the driver's window, in pages.
    next_page: u64,
    /// The last port status change the controller reported, if any.
    pub port_changed: bool,
    /// Transfer completions pulled off the event ring while something
    /// else was being waited for. One event ring serves every endpoint,
    /// so whoever polls sees everyone's completions; discarding another
    /// endpoint's is what kills it - its driver never sees the event,
    /// so it never queues the next read. At most one completion can be
    /// outstanding per endpoint, because nothing here queues a second
    /// read before consuming the first, so eight slots covers the bus.
    stash: [Option<Trb>; 8],
    /// Something to do every millisecond while a transfer is waited for:
    /// set by whoever has the stack for a long one, and taken away by them
    /// before they let go (`stick::raw`). A stick and a mouse on one
    /// controller share its event ring, and the mouse's report sat put
    /// aside until the stick's block was done - a second, on a slow stick,
    /// with the pointer standing still (2026-12-31).
    meanwhile: Option<Meanwhile>,
}

impl Xhci {
    #[inline]
    fn r32(&self, at: u64) -> u32 {
        unsafe { core::ptr::read_volatile(at as *const u32) }
    }
    #[inline]
    fn w32(&self, at: u64, v: u32) {
        unsafe { core::ptr::write_volatile(at as *mut u32, v) }
    }
    #[inline]
    fn w64(&self, at: u64, v: u64) {
        // Split deliberately, and the high half first.
        //
        // Some controllers act on the low write - CRCR's low dword
        // carries the cycle state, ERDP's carries the busy flag - and
        // acting on it while the high half still holds whatever the
        // firmware left there points the controller at an address in
        // nobody's memory. Writing high first means the pointer is only
        // ever complete or not yet armed.
        unsafe {
            core::ptr::write_volatile(at as *mut u32, v as u32);
            core::ptr::write_volatile((at + 4) as *mut u32, (v >> 32) as u32);
        }
    }

    fn portsc(&self, port: u8) -> u64 {
        self.op + PORTSC as u64 + (port as u64 - 1) * 0x10
    }

    /// 32 or 64, as the controller asked for.
    pub fn context_size(&self) -> usize {
        self.ctx_bytes
    }

    pub fn port_status(&self, port: u8) -> u32 {
        self.r32(self.portsc(port))
    }

    /// Set bits in PORTSC without acknowledging anything else.
    fn port_set(&self, port: u8, bits: u32) {
        let now = self.port_status(port);
        self.w32(self.portsc(port), (now & !PORTSC_RW1C & !PORTSC_PED) | bits);
    }

    /// Acknowledge exactly the change bits named, and nothing else.
    fn port_ack(&self, port: u8, bits: u32) {
        let now = self.port_status(port);
        self.w32(self.portsc(port), (now & !PORTSC_RW1C & !PORTSC_PED) | bits);
    }

    fn doorbell(&self, slot: u8, target: u8) {
        self.w32(self.db + slot as u64 * 4, target as u32);
    }

    /// A page from the driver's window, mapped uncached.
    fn page(
        &mut self,
        mapper: &mut impl Mapper<Size4KiB>,
        frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
    ) -> Option<(VirtAddr, u64)> {
        let n = self.next_page;
        self.next_page += 1;
        // Eight pages of registers come first; everything past that is
        // ours, and a controller that needs more than this many device
        // contexts has more devices than ports.
        if n >= (WINDOW_STRIDE / 4096) - 16 {
            return None;
        }
        dma(mapper, frames, self.window + 0x20000 + n * 4096)
    }

    /// A page of uncached memory with its physical address, for a driver
    /// that needs buffers of its own.
    pub fn alloc_page(
        &mut self,
        mapper: &mut impl Mapper<Size4KiB>,
        frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
    ) -> Option<(VirtAddr, u64)> {
        self.page(mapper, frames)
    }

    /// # Safety
    /// `bar` must be the controller's register window.
    pub unsafe fn new(
        bar: u64,
        at: crate::pci::Address,
        index: u64,
        mapper: &mut impl Mapper<Size4KiB>,
        frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
    ) -> Option<Self> {
        let window = WINDOW + index * WINDOW_STRIDE;
        // The register window. Eight pages covers the capability,
        // operational, runtime and doorbell blocks on everything real;
        // the port array alone can reach past four on a big controller.
        for i in 0..8u64 {
            let page: Page<Size4KiB> =
                Page::containing_address(VirtAddr::new(window + i * 4096));
            let f: PhysFrame<Size4KiB> =
                PhysFrame::containing_address(PhysAddr::new(bar + i * 4096));
            let flags = PageTableFlags::PRESENT
                | PageTableFlags::WRITABLE
                | PageTableFlags::NO_CACHE
                | PageTableFlags::WRITE_THROUGH;
            match unsafe { mapper.map_to(page, f, flags, frames) } {
                Ok(f) => f.flush(),
                Err(_) => {
                    crate::diag!("xhci {:02x}:{:02x}.{} could not map {:#x} -> {:#x}",
                                 at.bus, at.device, at.function,
                                 bar + i * 4096, window + i * 4096);
                    return None;
                }
            }
        }

        let cap = window;
        let caplen = unsafe { core::ptr::read_volatile(cap as *const u8) } as u64;
        let hcs1 = unsafe { core::ptr::read_volatile((cap + HCSPARAMS1 as u64) as *const u32) };
        let hcs2 = unsafe { core::ptr::read_volatile((cap + HCSPARAMS2 as u64) as *const u32) };
        let hcc1 = unsafe { core::ptr::read_volatile((cap + HCCPARAMS1 as u64) as *const u32) };
        let dboff = unsafe { core::ptr::read_volatile((cap + DBOFF as u64) as *const u32) } as u64;
        let rtsoff = unsafe { core::ptr::read_volatile((cap + RTSOFF as u64) as *const u32) } as u64;

        // The whole first dword, not a decoded field: CAPLENGTH is its
        // low byte and HCIVERSION its high half, and seeing it raw tells
        // the difference between a register that answered oddly and one
        // that did not answer at all.
        let first = unsafe { core::ptr::read_volatile(cap as *const u32) };
        crate::diag!("xhci {:02x}:{:02x}.{} bar {:#x} dw0 {:08x} hcs1 {:08x} hcc1 {:08x}",
                     at.bus, at.device, at.function, bar, first, hcs1, hcc1);
        if caplen == 0 || caplen > 0x80 {
            // All ones is what an unmapped read returns. A controller
            // answering that way has not been reached, which is a
            // different problem from one that will not start.
            crate::diag!("xhci registers do not answer - the window is wrong");
            return None;
        }

        let mut d = Xhci {
            patience: Self::PATIENT,
            window,
            at,
            cap,
            op: cap + caplen,
            run: cap + (rtsoff & !0x1F),
            db: cap + (dboff & !0x3),
            ports: (hcs1 >> 24) as u8,
            slots: (hcs1 & 0xFF) as u8,
            ctx_bytes: if hcc1 & (1 << 2) != 0 { 64 } else { 32 },
            // Filled in once there is memory for them.
            cmd: Ring { base: VirtAddr::new(0), phys: 0, index: 0, cycle: true },
            events: VirtAddr::new(0),
            events_phys: 0,
            event_index: 0,
            event_cycle: true,
            dcbaa: VirtAddr::new(0),
            next_page: 0,
            port_changed: false,
            stash: [None; 8],
            meanwhile: None,
        };

        // Ask the firmware for the controller before touching it.
        d.handoff(hcc1, at);

        // Stop it, then reset it. Resetting a running controller is
        // undefined, and this one may well be running: the firmware has
        // been using it to read the keyboard in the boot menu.
        let cmd_now = d.r32(d.op + USBCMD as u64);
        crate::diag!("xhci usbcmd {:#x} usbsts {:#x} before reset",
                     cmd_now, d.r32(d.op + USBSTS as u64));
        // Not ready means not listening. The specification says to
        // wait for this before writing any operational register, and
        // this code was writing USBCMD without looking - so on a
        // controller that came up slowly, the halt and the reset were
        // both written into a register that was dropping writes.
        if !d.wait_for(|x| x.r32(x.op + USBSTS as u64) & STS_NOT_READY == 0, 1000) {
            crate::diag!("xhci was not ready before reset: usbsts {:#x}",
                         d.r32(d.op + USBSTS as u64));
        }

        // Halted first, and only then reset. Setting the reset bit
        // while the controller is running is undefined by the
        // specification, which is a polite way of saying it is the
        // caller's fault afterwards.
        if cmd_now & CMD_RUN != 0 {
            d.w32(d.op + USBCMD as u64, cmd_now & !CMD_RUN);
        }
        if !d.wait_for(|x| x.r32(x.op + USBSTS as u64) & STS_HALTED != 0, 100) {
            crate::diag!("xhci would not halt: usbsts {:#x}",
                         d.r32(d.op + USBSTS as u64));
            return None;
        }

        d.w32(d.op + USBCMD as u64, CMD_RESET);

        // Once, and then wait. There used to be a second write here
        // when the first second went by - on the reasoning that a warm
        // reboot hands the controller back in a strange state and
        // asking twice costs nothing. It costs the reset: the
        // controller clears HCHalted as soon as the reset begins, so
        // the retry sets the reset bit on a controller that reports
        // itself not halted, which the specification forbids. The
        // boots where this machine came up with five dead controllers
        // all show that second write, and all show the bit never
        // clearing afterwards.
        //
        // Five seconds rather than one. Linux allows ten for
        // controllers it knows are slow, and the only cost of waiting
        // is on a machine that is already broken.
        if !d.wait_for(|x| x.r32(x.op + USBCMD as u64) & CMD_RESET == 0, 5000) {
            // The controller will not reset itself. Reset the function
            // from the bus side, which does not go through the part
            // that is stuck, and then ask once more.
            crate::diag!("xhci reset bit never cleared: usbcmd {:#x} - function reset",
                         d.r32(d.op + USBCMD as u64));
            let device = crate::pci::Device {
                at, vendor: 0, id: 0, class: 0x0C, subclass: 0x03,
                prog_if: 0x30, header: 0,
            };
            // Two levers, in order of how much they cost. A function
            // level reset is the clean one and these controllers do
            // not have it; the power transition is the old one and
            // every device with power management does.
            let mut how = "function reset";
            if !device.flr() {
                crate::diag!("xhci {:02x}:{:02x}.{} has no function level reset - power cycling",
                             at.bus, at.device, at.function);
                if !device.power_cycle() {
                    crate::diag!("xhci {:02x}:{:02x}.{} has no power management either",
                                 at.bus, at.device, at.function);
                    return None;
                }
                how = "a trip through D3";
                // The window may not survive the device forgetting its
                // BARs, so the operational base is re-read rather than
                // assumed.
                d.caplength_again();
            }
            d.w32(d.op + USBCMD as u64, CMD_RESET);
            if !d.wait_for(|x| x.r32(x.op + USBCMD as u64) & CMD_RESET == 0, 1000) {
                crate::diag!("xhci still will not reset after {}: usbcmd {:#x}",
                             how, d.r32(d.op + USBCMD as u64));
                return None;
            }
            crate::diag!("xhci recovered by {}", how);
        }

        // And ready again before anything else is written to it. This
        // wait was already here and is the half of the pair that was
        // present; the missing half was the one before the reset.
        if !d.wait_for(|x| x.r32(x.op + USBSTS as u64) & STS_NOT_READY == 0, 1000) {
            crate::diag!("xhci stayed not-ready: usbsts {:#x}",
                         d.r32(d.op + USBSTS as u64));
            return None;
        }

        // Device context base address array: one 64-bit pointer per slot,
        // which the controller reads to find each device's state.
        let Some((dcbaa, dcbaa_phys)) = d.page(mapper, frames) else {
            crate::diag!("xhci could not allocate its device context array");
            return None;
        };
        d.dcbaa = dcbaa;

        // Scratchpad. The controller asks for however many pages it wants
        // as private working memory, handed over as an array of pointers
        // at slot zero of the DCBAA. Skip it and a controller that wanted
        // any will fail its first command with no explanation.
        let want = (((hcs2 >> 21) & 0x1F) << 5) | ((hcs2 >> 27) & 0x1F);
        crate::diag!("xhci hcs2 {:08x}: wants {} scratchpad pages", hcs2, want);
        if want > 0 {
            let (arr, arr_phys) = d.page(mapper, frames)?;
            // All of them. A controller given fewer private pages than
            // it asked for fails commands later with nothing to say.
            for i in 0..want.min(512) as u64 {
                let (_, p) = d.page(mapper, frames)?;
                unsafe {
                    core::ptr::write_volatile((arr.as_u64() + i * 8) as *mut u64, p);
                }
            }
            unsafe { core::ptr::write_volatile(dcbaa.as_u64() as *mut u64, arr_phys) };
        }
        d.w64(d.op + DCBAAP as u64, dcbaa_phys);

        // The command ring. Bit 0 of CRCR is the cycle state we start on.
        let (cbase, cphys) = d.page(mapper, frames)?;
        d.cmd = Ring::new(cbase, cphys);
        d.w64(d.op + CRCR as u64, cphys | 1);

        // The event ring, and the one-entry table that describes it. The
        // controller will not take a segment pointer directly — it reads
        // a segment table, so there has to be a table even for one.
        let (ebase, ephys) = d.page(mapper, frames)?;
        let (erst, erst_phys) = d.page(mapper, frames)?;
        d.events = ebase;
        d.events_phys = ephys;
        unsafe {
            core::ptr::write_volatile(erst.as_u64() as *mut u64, ephys);
            core::ptr::write_volatile((erst.as_u64() + 8) as *mut u32, RING_TRBS as u32);
        }
        let intr = d.run + 0x20;
        d.w32(intr + 0x08, 1); // ERSTSZ: one segment
        d.w64(intr + 0x10, erst_phys); // ERSTBA
        d.w64(intr + 0x18, ephys | (1 << 3)); // ERDP, busy acknowledged

        // Enable every slot the controller has. There is no cost to
        // enabling slots that go unused and a device plugged into a port
        // we did not account for simply fails to address.
        let cfg = d.r32(d.op + CONFIG as u64);
        d.w32(d.op + CONFIG as u64, (cfg & !0xFF) | d.slots as u32);

        d.w32(d.op + USBCMD as u64, CMD_RUN);
        if !d.wait_for(|x| x.r32(x.op + USBSTS as u64) & STS_HALTED == 0, 100) {
            crate::diag!("xhci would not run: usbsts {:#x}",
                         d.r32(d.op + USBSTS as u64));
            return None;
        }

        d.power_ports();
        crate::diag!("xhci running: usbsts {:08x} crcr {:08x} erdp {:08x} config {:08x}",
                     d.r32(d.op + USBSTS as u64),
                     d.r32(d.op + CRCR as u64),
                     d.r32(d.run + 0x20 + 0x18),
                     d.r32(d.op + CONFIG as u64));
        Some(d)
    }

    /// Stop the controller and leave it stopped.
    ///
    /// Whatever runs next inherits this machine, and a controller still
    /// running with rings pointing into memory that is about to belong
    /// to somebody else is a bad thing to hand over. It is also what
    /// made a warm reboot fail: the next boot found controllers in a
    /// state their reset would not clear.
    pub fn quiesce(&mut self) {
        let cmd = self.r32(self.op + USBCMD as u64);
        self.w32(self.op + USBCMD as u64, cmd & !CMD_RUN);
        let _ = self.wait_for(|x| x.r32(x.op + USBSTS as u64) & STS_HALTED != 0, 100);
    }

    /// What the controller says went wrong, after something did.
    ///
    /// Bit 2 of USBSTS is Host System Error: the controller tried to
    /// read or write memory we gave it and the transaction failed. That
    /// single bit separates "the driver programmed it wrong" from "the
    /// driver's memory is not reachable by the device", which are
    /// different problems with no other distinguishing symptom.
    pub fn complain(&mut self) {
        let sts = self.r32(self.op + USBSTS as u64);
        let first = unsafe { core::ptr::read_volatile(self.events.as_ptr::<[u32; 4]>()) };
        // Where our reader thinks it is, which is the difference between
        // "the event was never seen" and "it was seen and rejected".
        // Without it the same picture - a correct event sitting in the
        // ring after a timeout - fits both, and they need opposite
        // fixes.
        crate::diag!("  usbsts {:08x}{} crcr {:08x}/{:08x} idx {} cyc {} cmd {:08x}",
                     sts,
                     if sts & (1 << 2) != 0 { " HOST SYSTEM ERROR" } else { "" },
                     self.r32(self.op + CRCR as u64),
                     self.r32(self.op + CRCR as u64 + 4),
                     self.event_index, self.event_cycle as u32,
                     self.cmd.phys as u32);
        let _ = first;
        // Around the reader, not the start of the ring. The first four
        // entries are whatever happened at boot and say nothing about a
        // command that failed seventeen events later - which is what
        // they did say, at length, while the interesting entries sat
        // unlooked at.
        let from = self.event_index.saturating_sub(4);
        for i in from..(from + 8).min(RING_TRBS) {
            let e = unsafe {
                core::ptr::read_volatile(
                    (self.events.as_u64() as usize + i * 16) as *const [u32; 4])
            };
            let here = if i == self.event_index { " <-- reader" } else { "" };
            if e == [0; 4] {
                crate::diag!("  ev{} empty{}", i, here);
                continue;
            }
            crate::diag!("  ev{} {:08x} {:08x} ty {} code {} cyc {} slot {}{}",
                         i, e[0], e[2], (e[3] >> 10) & 0x3F, e[2] >> 24,
                         e[3] & 1, e[3] >> 24, here);
        }
        // And the command ring, which is where the controller stopped
        // if it stopped.
        crate::diag!("  cmd ring idx {} cyc {}", self.cmd.index, self.cmd.cycle as u32);
        for i in self.cmd.index.saturating_sub(3)..(self.cmd.index + 2).min(RING_TRBS) {
            let t = unsafe {
                core::ptr::read_volatile(
                    (self.cmd.base.as_u64() as usize + i * 16) as *const [u32; 4])
            };
            crate::diag!("  cmd{} {:08x} ty {} cyc {}",
                         i, t[0], (t[3] >> 10) & 0x3F, t[3] & 1);
        }
    }

    /// Turn the ports on, then wait for anything on them to be noticed.
    ///
    /// A controller with port power switches comes out of reset with
    /// them off, and a port with no power detects nothing on it. The
    /// emulator has no switches and reports every port powered from the
    /// start, so this costs nothing there and is the difference between
    /// finding devices and finding none on hardware that has them.
    ///
    /// Then the wait, which is not politeness either. Port power needs
    /// 20 ms to come up before the port means anything, a USB 2 device
    /// has to be debounced for 100 ms after it is seen, and a USB 3 link
    /// trains itself over a comparable stretch. Asking which ports are
    /// occupied immediately after starting the controller asks before
    /// any of that has happened, and gets the honest answer: none yet.
    fn power_ports(&self) {
        for port in 1..=self.ports {
            let sc = self.port_status(port);
            if sc & (1 << 9) == 0 {
                self.w32(self.portsc(port),
                         (sc & !PORTSC_RW1C & !PORTSC_PED) | (1 << 9));
            }
        }
        let until = time::cycles() + time::ms(20);
        while time::cycles() < until {
            core::hint::spin_loop();
        }
        // Settle. Long enough for debounce and link training, and short
        // enough that a machine with nothing plugged in does not feel
        // like it has stopped.
        let until = time::cycles() + time::ms(200);
        while time::cycles() < until {
            core::hint::spin_loop();
        }
        // Then for any USB 3 link still training. A port in Polling has
        // found something on its wires and is negotiating with it; until
        // that ends it reports nothing connected, so the scan that
        // follows would pass it by and nothing looks again. The spec
        // gives Polling 360 ms before it times out, and a stick that
        // takes longer than the settle above was skipped this way on the
        // laptop (2026-12-24): booted from, connected at SuperSpeed a
        // moment later, never enumerated - so nothing mounted and the
        // AUTORUN never ran. The wait ends as soon as no port is in
        // Polling, so a machine with nothing training pays nothing.
        let deadline = time::cycles() + time::ms(POLLING_WAIT_MS);
        let mut waited = false;
        while (1..=self.ports).any(|p| link_state(self.port_status(p)) == PLS_POLLING) {
            if time::cycles() >= deadline {
                let still: Vec<u8> = (1..=self.ports)
                    .filter(|&p| link_state(self.port_status(p)) == PLS_POLLING)
                    .collect();
                crate::serial_println!("xhci: port(s) {:?} still training after {} ms - passed over for now",
                             still, 220 + POLLING_WAIT_MS);
                break;
            }
            waited = true;
            core::hint::spin_loop();
        }
        if waited {
            crate::serial_println!("xhci: waited for a USB 3 link to finish training");
        }
    }

    /// Whether this controller switches port power at all.
    pub fn has_port_switches(&self) -> bool {
        let hcc1 = self.r32(self.cap + HCCPARAMS1 as u64);
        hcc1 & (1 << 3) != 0
    }

    /// Ports reporting power, for saying so when none are.
    pub fn powered(&self) -> usize {
        (1..=self.ports)
            .filter(|&p| self.port_status(p) & (1 << 9) != 0)
            .count()
    }

    /// Take the controller from the firmware.
    ///
    /// The extended capability list hangs off HCCPARAMS1. Capability 1
    /// is USB Legacy Support: the firmware sets a bit saying it owns the
    /// controller, we set a bit saying we want it, and it clears its own
    /// when it has stood down. If it never does, take it anyway and
    /// disable the SMI that would otherwise fire on every doorbell — a
    /// controller half-owned is worse than one taken rudely.
    fn handoff(&self, hcc1: u32, _at: crate::pci::Address) {
        let mut off = ((hcc1 >> 16) & 0xFFFF) as u64 * 4;
        if off == 0 {
            return;
        }
        for _ in 0..64 {
            let at = self.cap + off;
            let word = self.r32(at);
            let id = word & 0xFF;
            if id == 1 {
                // Bit 16 BIOS owned, bit 24 OS owned.
                self.w32(at, word | (1 << 24));
                let released = self.wait_for(|x| x.r32(at) & (1 << 16) == 0, 1000);
                crate::diag!("xhci legsup {:08x} -> {:08x}, firmware {}",
                             word, self.r32(at),
                             if released { "released it" } else { "DID NOT RELEASE" });
                // Clear every SMI enable and acknowledge every SMI
                // status bit in the control register that follows.
                let ctl = self.r32(at + 4);
                self.w32(at + 4, (ctl & !0x0001_E000) | 0xE0000000);
            }
            let next = (word >> 8) & 0xFF;
            if next == 0 {
                break;
            }
            off += next as u64 * 4;
        }
    }

    fn wait_for(&self, mut f: impl FnMut(&Self) -> bool, millis: u64) -> bool {
        let deadline = time::cycles() + time::ms(millis);
        while time::cycles() < deadline {
            if f(self) {
                return true;
            }
            crate::lock::wait_a_little();
        }
        f(self)
    }

    /// Take one event off the ring, if the controller has written one.
    /// Take one event off the ring, if the controller has written one.
    ///
    /// The cycle bit is the commit flag and it lives in the last dword
    /// of the TRB, so it has to be read first and everything else only
    /// after. Reading the whole structure at once does the opposite: it
    /// compiles to a load of the parameter at offset zero followed by a
    /// load of status and control at offset eight, and if the
    /// controller's write lands between the two you get the old
    /// parameter beside the new cycle bit.
    ///
    /// That is not a theoretical ordering concern. It is what this did.
    /// Command completions arrived with the right type, the right
    /// completion code and a parameter of zero, so every command was
    /// rejected as somebody else's - on hardware, while the emulator,
    /// which writes the whole TRB where the guest cannot see it happen,
    /// passed every time.
    fn next_event(&mut self) -> Option<Trb> {
        let base = self.events.as_u64() as usize + self.event_index * 16;
        let control = unsafe { core::ptr::read_volatile((base + 12) as *const u32) };
        if (control & 1 != 0) != self.event_cycle {
            return None;
        }
        // Nothing read after this point may be hoisted above the cycle
        // check, which is the whole guarantee being relied on.
        core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
        let trb = Trb {
            param: unsafe { core::ptr::read_volatile(base as *const u64) },
            status: unsafe { core::ptr::read_volatile((base + 8) as *const u32) },
            control,
        };
        self.event_index += 1;
        if self.event_index == RING_TRBS {
            self.event_index = 0;
            self.event_cycle = !self.event_cycle;
        }
        // Tell the controller how far we have read. The busy bit has to
        // go with it or the interrupter stays latched.
        let deq = self.events_phys + (self.event_index as u64) * 16;
        self.w64(self.run + 0x20 + 0x18, deq | (1 << 3));
        Some(trb)
    }

    /// Wait for an event of a given type, handling the rest as they come.
    ///
    /// Port status changes arrive unbidden and at any time. Dropping them
    /// on the floor while waiting for something else means a port that
    /// settles mid-transfer is never noticed.
    fn await_event(&mut self, kind: u32, millis: u64) -> Option<Trb> {
        let deadline = time::cycles() + time::ms(millis);
        while time::cycles() < deadline {
            while let Some(e) = self.next_event() {
                if e.kind() == kind {
                    return Some(e);
                }
                if e.kind() == TRB_PORT_STATUS {
                    self.port_changed = true;
                } else if e.kind() == TRB_TRANSFER_EVENT {
                    self.put_aside(e);
                }
            }
            crate::lock::wait_a_little();
        }
        None
    }

    /// Keep a transfer completion for whoever it belongs to.
    fn put_aside(&mut self, e: Trb) {
        if let Some(slot) = self.stash.iter_mut().find(|s| s.is_none()) {
            *slot = Some(e);
        }
        // A full stash drops the event and starves its endpoint, which
        // cannot happen while every endpoint has at most one read in
        // flight. If a driver ever queues deeper, grow the stash.
    }

    /// The completed transfer for one endpoint, if it has arrived.
    ///
    /// Other endpoints' completions are put aside, not dropped. A
    /// keyboard and a mouse both armed share the event ring, and the
    /// one being polled sees the other's reports first.
    pub fn transfer_for(&mut self, slot: u8, dci: u8) -> Option<Trb> {
        for s in self.stash.iter_mut() {
            if s.map(|e| e.slot() == slot && e.endpoint() == dci)
                .unwrap_or(false)
            {
                return s.take();
            }
        }
        while let Some(e) = self.poll_transfer() {
            if e.slot() == slot && e.endpoint() == dci {
                return Some(e);
            }
            self.put_aside(e);
        }
        None
    }

    /// What is done every millisecond while a transfer is waited for, or
    /// nothing. Whoever sets it takes it away again before the closure it
    /// points at is gone.
    ///
    /// # Safety
    /// The closure must outlive every wait until `meanwhile(None)`.
    pub unsafe fn meanwhile(&mut self, what: Option<&mut dyn FnMut(&mut Xhci)>) {
        self.meanwhile = what.map(|w| Meanwhile(unsafe {
            core::mem::transmute::<*mut dyn FnMut(&mut Xhci), *mut dyn FnMut(&mut Xhci)>(w as *mut _)
        }));
    }

    /// Wait for one endpoint's completion, up to a deadline.
    fn await_transfer(&mut self, slot: u8, dci: u8, millis: u64)
        -> Option<Trb> {
        let deadline = time::cycles() + time::ms(millis);
        let mut served = time::cycles();
        while time::cycles() < deadline {
            if let Some(e) = self.transfer_for(slot, dci) {
                return Some(e);
            }
            if time::cycles().wrapping_sub(served) > time::ms(1) {
                served = time::cycles();
                // Taken out while it runs: it reads other endpoints through
                // this controller, and must not be begun again from there.
                if let Some(what) = self.meanwhile.take() {
                    unsafe { (*what.0)(self) };
                    self.meanwhile = Some(what);
                }
            }
            crate::lock::wait_a_little();
        }
        None
    }

    /// Run one command and wait for its completion.
    pub fn command(&mut self, trb: Trb) -> Option<Trb> {
        let where_ = self.cmd.push(trb);
        self.doorbell(0, 0);

        // Wait for the completion that names *this* TRB, discarding any
        // that name an older one.
        //
        // Giving up on the first mismatch was wrong in a way that
        // compounds. A command that fails slowly - Address Device on an
        // unresponsive device takes longer than a second to come back
        // with a transaction error - times out here, and its completion
        // arrives afterwards with nobody waiting for it. The next
        // command then collects that stale answer, decides it belongs
        // to somebody else, and gives up too. From there every command
        // receives its predecessor's completion and nothing on the
        // controller can succeed again.
        //
        // The ring is in order, so a completion for an older TRB is
        // always stale and always safe to drop.
        let began = time::cycles();
        let deadline = began + time::ms(self.patience);
        while time::cycles() < deadline {
            let Some(done) = self.await_event(TRB_COMMAND_COMPLETE, 100) else {
                continue;
            };
            let took = time::ms_since(began);
            if done.param == where_ {
                // Only worth a line when it was slow enough to matter.
                // A command that takes most of its budget is a command
                // that will start timing out on a different machine.
                if took > 100 {
                    crate::diag!("  command {:08x} took {} ms, code {}",
                                 where_ as u32, took, done.code());
                }
                return Some(done);
            }
            crate::diag!("  dropped a stale completion for {:08x} after {} ms, code {}, waiting on {:08x}",
                         done.param as u32, took, done.code(), where_ as u32);
        }
        crate::diag!("  nothing answered for {:08x} in {} ms", where_ as u32, self.patience);
        None
    }

    /// How long to wait for a command, in milliseconds.
    ///
    /// Two seconds by default, which is generous and meant to be. The
    /// one command that gets less is Address Device, and only because
    /// there is a retry behind it.
    ///
    /// The number comes off this machine rather than out of the air:
    /// across a five-controller boot, not one command that succeeded
    /// took longer than a hundred milliseconds. Five hundred is five
    /// times the headroom anything has ever needed here, and it turns
    /// the cost of the port that always fails from two seconds into
    /// half of one.
    const PATIENT: u64 = 2000;
    const BRIEF: u64 = 500;

    /// Runs `f` with a shorter fuse.
    fn in_a_hurry<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let was = self.patience;
        self.patience = Self::BRIEF;
        let out = f(self);
        self.patience = was;
        out
    }

    /// Re-reads the capability length and recomputes where the
    /// operational registers start.
    ///
    /// A device that has just been through D3 has reinitialised, and
    /// anything cached from before it went is a guess. This is cheap
    /// and the alternative is reading registers at an offset the
    /// controller no longer agrees with.
    fn caplength_again(&mut self) {
        let len = (self.r32(self.cap) & 0xFF) as u64;
        if len != 0 {
            self.op = self.cap + len;
        }
    }

    pub fn noop(&mut self) -> bool {
        match self.command(Trb { param: 0, status: 0, control: TRB_NOOP_CMD << 10 }) {
            Some(e) => e.code() == 1,
            None => false,
        }
    }

    /// Ports with something plugged into them.
    pub fn connected(&self) -> Vec<u8> {
        (1..=self.ports)
            .filter(|&p| self.port_status(p) & 1 != 0)
            .collect()
    }

    /// Bring a port up far enough to talk to what is on it.
    ///
    /// USB 3 ports train themselves and arrive already enabled; USB 2
    /// ports need the reset driven by hand.
    ///
    /// "Already enabled" used to be the whole test, on the reasoning
    /// that a port nobody had to reset was a port that trained itself.
    /// That reads a USB 2 port wrong. Firmware enumerates the stick it
    /// booted from and leaves it enabled, addressed and configured - so
    /// the port looks exactly like a trained USB 3 port, while the
    /// device behind it is answering on an address of firmware's
    /// choosing and is deaf to anything sent to address 0. Address
    /// Device then never completes, because there is nothing listening
    /// for it.
    ///
    /// On this laptop that was both high-speed ports of 06:00.4: the
    /// boot stick and the bluetooth radio. Each cost two seconds of
    /// timeout before a forced reset rescued it.
    ///
    /// So the early-out is now the narrow claim it was always meant to
    /// be - SuperSpeed trains itself, and nothing else does. Resetting
    /// a USB 2 port that happens to be in good order costs a few
    /// milliseconds and returns it to the Default state the next step
    /// requires.
    pub fn reset_port(&mut self, port: u8) -> bool {
        let sc = self.port_status(port);
        if sc & 1 == 0 {
            return false;
        }
        // Acknowledge the connect first, or the change bit masks the
        // reset-complete we are about to wait for.
        self.port_ack(port, 1 << 17);
        let speed = ((sc >> 10) & 0xF) as u8;
        if sc & PORTSC_PED != 0 && speed >= 4 {
            return true;
        }
        self.port_set(port, 1 << 4); // PR
        let got = self.wait_for(|x| x.port_status(port) & (1 << 21) != 0, 500);
        // Acknowledge the connect again as well. A reset can set it a
        // second time, and a change bit left standing is one the next
        // wait mistakes for its own.
        self.port_ack(port, (1 << 21) | (1 << 17));
        // Reset takes the device to its default state; it needs a
        // breather before it will answer. The spec asks for 10ms and
        // this machine's high-speed ports want more than twenty - the
        // forced-reset path, which is identical but for waiting fifty,
        // was rescuing every one of them.
        let until = time::cycles() + time::ms(50);
        while time::cycles() < until {
            core::hint::spin_loop();
        }
        let after = self.port_status(port);
        crate::diag!("port {} reset: speed {} sc {:#x} -> {:#x} prc {}",
                     port, speed, sc, after, got);
        after & PORTSC_PED != 0
    }

    /// Drive a port reset whether or not the port looks enabled.
    ///
    /// reset_port returns early when the port is already enabled, which
    /// is right for a USB 3 port that trained itself and is a guess
    /// everywhere else. These two ports came up enabled without this
    /// driver having reset them, which is not how a USB 2 port is
    /// supposed to reach that state - so when addressing one fails,
    /// put it through a real reset and ask again.
    pub fn force_reset_port(&mut self, port: u8) -> bool {
        if self.port_status(port) & 1 == 0 {
            return false;
        }
        self.port_set(port, 1 << 4); // PR
        let got = self.wait_for(|x| x.port_status(port) & (1 << 21) != 0, 500);
        self.port_ack(port, (1 << 21) | (1 << 17));
        let until = time::cycles() + time::ms(50);
        while time::cycles() < until {
            core::hint::spin_loop();
        }
        let sc = self.port_status(port);
        crate::diag!("port {} forced reset: prc {} sc {:#x}", port, got, sc);
        sc & PORTSC_PED != 0
    }

    /// The speed the port trained at, as the controller reports it.
    pub fn port_speed(&self, port: u8) -> u8 {
        ((self.port_status(port) >> 10) & 0xF) as u8
    }

    pub fn speed_name(speed: u8) -> &'static str {
        match speed {
            1 => "full",
            2 => "low",
            3 => "high",
            4 => "super",
            5 => "super+",
            _ => "unknown",
        }
    }

    /// Default max packet size for the control endpoint, by speed.
    ///
    /// Low and full speed devices are allowed to differ and have to be
    /// asked; 8 is the only size every one of them supports, so it is
    /// the right thing to open with.
    fn default_packet(speed: u8) -> u16 {
        match speed {
            4 | 5 => 512,
            3 => 64,
            _ => 8,
        }
    }
}

/// One attached device, addressed and ready for control transfers.
pub struct Device {
    pub slot: u8,
    pub port: u8,
    pub speed: u8,
    pub packet0: u16,
    /// Input context: what we ask the controller to make true.
    input: VirtAddr,
    input_phys: u64,
    /// Output context: what the controller says is true.
    _output: VirtAddr,
    /// The control endpoint's transfer ring.
    ep0: Ring,
    /// A page for descriptors and reports to land in.
    pub buf: VirtAddr,
    pub buf_phys: u64,
    /// Transfer rings for endpoints past the control one, by DCI.
    rings: [Option<Ring>; 32],
}

impl Xhci {
    /// Give a port's device a slot and an address.
    pub fn address_device(
        &mut self,
        port: u8,
        mapper: &mut impl Mapper<Size4KiB>,
        frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
    ) -> Option<Device> {
        let speed = self.port_speed(port);
        let Some(e) = self.command(Trb { param: 0, status: 0, control: TRB_ENABLE_SLOT << 10 })
        else {
            crate::diag!("port {}: enable slot never completed", port);
            self.complain();
            return None;
        };
        if e.code() != 1 {
            crate::diag!("port {}: enable slot refused, code {}", port, e.code());
            return None;
        }
        let slot = e.slot();
        if slot == 0 || slot as usize > self.slots as usize {
            return None;
        }

        let (input, input_phys) = self.page(mapper, frames)?;
        let (output, output_phys) = self.page(mapper, frames)?;
        let (ring, ring_phys) = self.page(mapper, frames)?;
        let (buf, buf_phys) = self.page(mapper, frames)?;
        let ep0 = Ring::new(ring, ring_phys);
        let packet0 = Xhci::default_packet(speed);

        // The input control context says which of the contexts that
        // follow the controller should read. A1 is the slot context, A2
        // is endpoint 0 — both, because this is the first time it has
        // heard of either.
        let cb = self.ctx_bytes as u64;
        let icc = input.as_u64();
        unsafe {
            core::ptr::write_volatile((icc + 4) as *mut u32, 0b11); // add slot + ep0
        }
        // Slot context: one endpoint configured, the root port it is on,
        // and the speed the port trained at.
        let sc = icc + cb;
        unsafe {
            core::ptr::write_volatile(sc as *mut u32,
                (1u32 << 27) | ((speed as u32) << 20));
            core::ptr::write_volatile((sc + 4) as *mut u32, (port as u32) << 16);
        }
        // Endpoint 0: a bidirectional control endpoint, three retries
        // before it gives up, pointing at the ring we just built.
        let ec = icc + cb * 2;
        unsafe {
            core::ptr::write_volatile(ec as *mut u32, 0);
            core::ptr::write_volatile((ec + 4) as *mut u32,
                (3u32 << 1) | (4 << 3) | ((packet0 as u32) << 16));
            core::ptr::write_volatile((ec + 8) as *mut u64, ring_phys | 1);
            core::ptr::write_volatile((ec + 16) as *mut u32, 8);
        }

        // Publish the output context before asking the controller to
        // fill it in. It writes there the moment the command lands.
        unsafe {
            core::ptr::write_volatile(
                (self.dcbaa.as_u64() + slot as u64 * 8) as *mut u64,
                output_phys,
            );
        }

        // The short fuse. This is the one command on this machine that
        // is ever refused, it is refused with a transaction error that
        // takes longer to arrive than a working command ever does, and
        // there is a reset-and-retry waiting behind it. Waiting the
        // full two seconds to be told what the retry already assumes
        // is two seconds of a boot spent on nothing.
        let Some(done) = self.in_a_hurry(|c| c.command(Trb {
            param: input_phys,
            status: 0,
            control: (TRB_ADDRESS_DEVICE << 10) | ((slot as u32) << 24),
        })) else {
            crate::diag!("port {} slot {}: address device never completed", port, slot);
            self.complain();
            return None;
        };
        if done.code() != 1 {
            crate::diag!("port {} slot {}: address device refused, code {}",
                         port, slot, done.code());
            return None;
        }

        Some(Device {
            slot,
            port,
            speed,
            packet0,
            input,
            input_phys,
            _output: output,
            ep0,
            buf,
            buf_phys,
            rings: [const { None }; 32],
        })
    }

    /// A control transfer on endpoint 0.
    ///
    /// Three stages: the eight setup bytes, an optional data stage, and
    /// a status stage in the opposite direction that the device uses to
    /// say whether it went through. Returns the number of bytes actually
    /// moved, which is not always the number asked for.
    pub fn control(
        &mut self,
        dev: &mut Device,
        setup: [u8; 8],
        length: u16,
    ) -> Option<u32> {
        let input = setup[0] & 0x80 != 0;
        let packed = u64::from_le_bytes(setup);

        // IDT: the eight bytes travel in the TRB itself rather than
        // through a pointer, which is the only form the spec allows here.
        let trt: u32 = if length == 0 { 0 } else if input { 3 } else { 2 };
        dev.ep0.push(Trb {
            param: packed,
            status: 8,
            control: (TRB_SETUP << 10) | (1 << 6) | (trt << 16),
        });
        if length > 0 {
            dev.ep0.push(Trb {
                param: dev.buf_phys,
                status: length as u32,
                control: (TRB_DATA << 10) | ((input as u32) << 16),
            });
        }
        dev.ep0.push(Trb {
            param: 0,
            status: 0,
            // The status stage runs against the data: an IN transfer is
            // acknowledged OUT. With no data at all it is always IN.
            control: (TRB_STATUS << 10) | (1 << 5) | ((!input || length == 0) as u32) << 16,
        });
        self.doorbell(dev.slot, 1);

        // Waited for by endpoint, not by kind: with interrupt endpoints
        // armed, the first transfer event on the ring is as likely to
        // be a mouse report as this control transfer's completion.
        let e = self.await_transfer(dev.slot, 1, 1000)?;
        // 1 is success, 13 is a short packet — which for a descriptor
        // read is the device telling us it is smaller than we guessed,
        // not a failure.
        if e.code() != 1 && e.code() != 13 {
            return None;
        }
        Some(length as u32 - e.residue().min(length as u32))
    }

    /// Re-state endpoint 0 after learning the device's real packet size.
    ///
    /// Full and low speed devices are asked for eight bytes with a
    /// guessed packet size, and the first of those bytes is the real
    /// one. Leaving the guess in place works until a transfer crosses a
    /// packet boundary the controller has the wrong size for.
    pub fn set_packet0(&mut self, dev: &mut Device, packet: u16) -> bool {
        if packet == dev.packet0 || packet == 0 {
            return true;
        }
        let cb = self.ctx_bytes as u64;
        let icc = dev.input.as_u64();
        unsafe {
            core::ptr::write_volatile(icc as *mut u32, 0);
            core::ptr::write_volatile((icc + 4) as *mut u32, 0b10); // ep0 only
            let ec = icc + cb * 2;
            let w = core::ptr::read_volatile((ec + 4) as *const u32);
            core::ptr::write_volatile((ec + 4) as *mut u32,
                (w & 0xFFFF) | ((packet as u32) << 16));
        }
        let ok = self
            .command(Trb {
                param: dev.input_phys,
                status: 0,
                control: (TRB_EVALUATE_CONTEXT << 10) | ((dev.slot as u32) << 24),
            })
            .map(|e| e.code() == 1)
            .unwrap_or(false);
        if ok {
            dev.packet0 = packet;
        }
        ok
    }

    /// Add one endpoint to a device and give it a transfer ring.
    ///
    /// `address` is the endpoint address from its descriptor: the low
    /// four bits are the number, bit 7 says IN. The controller indexes
    /// endpoints by a different scheme — twice the number, plus one for
    /// IN — because it keeps both directions of each number together.
    pub fn configure_endpoint(
        &mut self,
        dev: &mut Device,
        address: u8,
        kind: u8,
        packet: u16,
        interval: u8,
        mapper: &mut impl Mapper<Size4KiB>,
        frames: &mut (impl FrameAllocator<Size4KiB> + ?Sized),
    ) -> Option<u8> {
        let number = address & 0x0F;
        let is_in = address & 0x80 != 0;
        let dci = number * 2 + is_in as u8;
        if dci < 2 || dci > 31 {
            return None;
        }

        let (ring, ring_phys) = self.page(mapper, frames)?;
        let r = Ring::new(ring, ring_phys);

        let cb = self.ctx_bytes as u64;
        let icc = dev.input.as_u64();
        unsafe {
            core::ptr::write_volatile(icc as *mut u32, 0);
            core::ptr::write_volatile((icc + 4) as *mut u32, 1 | (1 << dci));
            // The slot context has to come along, and its Context
            // Entries field has to reach the endpoint being added or the
            // controller stops reading before it gets there.
            let sc = icc + cb;
            let w = core::ptr::read_volatile(sc as *const u32);
            // Only ever grow. Adding a low-numbered endpoint after a high
            // one would otherwise tell the controller to stop reading
            // contexts before it reaches the one already there.
            let highest = ((w >> 27) & 0x1F).max(dci as u32);
            core::ptr::write_volatile(sc as *mut u32,
                (w & 0x07FF_FFFF) | (highest << 27));

            let ec = icc + cb * (dci as u64 + 1);
            core::ptr::write_bytes(ec as *mut u8, 0, cb as usize);
            core::ptr::write_volatile(ec as *mut u32, (interval as u32) << 16);
            // Endpoint type: 3 interrupt OUT, 7 interrupt IN; 2 and 6
            // are bulk. The IN flavour is always the OUT one plus four.
            let ep_type = kind as u32 + if is_in { 4 } else { 0 };
            core::ptr::write_volatile((ec + 4) as *mut u32,
                (3 << 1) | (ep_type << 3) | ((packet as u32) << 16));
            core::ptr::write_volatile((ec + 8) as *mut u64, ring_phys | 1);
            core::ptr::write_volatile((ec + 16) as *mut u32, packet as u32);
        }

        let done = self.command(Trb {
            param: dev.input_phys,
            status: 0,
            control: (TRB_CONFIGURE_ENDPOINT << 10) | ((dev.slot as u32) << 24),
        })?;
        if done.code() != 1 {
            return None;
        }
        dev.rings[dci as usize] = Some(r);
        Some(dci)
    }

    /// Queue a read on an endpoint and ring its doorbell.
    pub fn queue_in(&mut self, dev: &mut Device, dci: u8, phys: u64, len: u32) -> bool {
        let Some(r) = dev.rings[dci as usize].as_mut() else { return false };
        r.push(Trb {
            param: phys,
            status: len,
            control: (TRB_NORMAL << 10) | (1 << 5), // IOC
        });
        self.doorbell(dev.slot, dci);
        true
    }

    /// Move bytes on a bulk endpoint and wait for it to finish.
    ///
    /// Returns how many bytes actually moved. A short transfer is not an
    /// error here: a device answering a 36-byte inquiry with 24 bytes is
    /// telling you how much it had, and treating that as a failure
    /// throws away the answer.
    pub fn bulk(&mut self, dev: &mut Device, dci: u8, phys: u64, len: u32) -> Option<u32> {
        {
            let r = dev.rings[dci as usize].as_mut()?;
            r.push(Trb {
                param: phys,
                status: len,
                control: (TRB_NORMAL << 10) | (1 << 5), // IOC
            });
        }
        self.doorbell(dev.slot, dci);
        let Some(e) = self.await_transfer(dev.slot, dci, 2000) else {
            // Said aloud rather than swallowed: a bulk endpoint that
            // stops answering is the difference between "ls printed
            // nothing" and knowing why. One line per timeout, and the
            // timeout is two seconds, so this cannot flood anything.
            crate::serial_println!("  xhci: bulk on slot {} endpoint {} \
                gave no completion in 2000 ms ({} bytes asked)",
                dev.slot, dci, len);
            return None;
        };
        if e.code() != 1 && e.code() != 13 {
            crate::serial_println!("  xhci: bulk on slot {} endpoint {} \
                completed with code {}", dev.slot, dci, e.code());
            return None;
        }
        Some(len - e.residue().min(len))
    }

    /// Clear a halted endpoint.
    ///
    /// A device that rejects a command halts the endpoint and then
    /// ignores everything sent to it. Without this, one bad command ends
    /// the conversation permanently.
    pub fn reset_endpoint(&mut self, dev: &mut Device, dci: u8) -> bool {
        let ok = self
            .command(Trb {
                param: 0,
                status: 0,
                control: (TRB_RESET_ENDPOINT << 10)
                    | ((dci as u32) << 16)
                    | ((dev.slot as u32) << 24),
            })
            .map(|e| e.code() == 1)
            .unwrap_or(false);
        if !ok {
            return false;
        }
        // The ring still points wherever it stopped, and the controller
        // has forgotten. Tell it again.
        let Some(r) = dev.rings[dci as usize].as_ref() else { return false };
        let at = r.next_phys() | r.cycle as u64;
        self.command(Trb {
            param: at,
            status: 0,
            control: (TRB_SET_TR_DEQUEUE << 10)
                | ((dci as u32) << 16)
                | ((dev.slot as u32) << 24),
        })
        .map(|e| e.code() == 1)
        .unwrap_or(false)
    }

    /// Any completed transfer, without waiting.
    pub fn poll_transfer(&mut self) -> Option<Trb> {
        while let Some(e) = self.next_event() {
            if e.kind() == TRB_PORT_STATUS {
                self.port_changed = true;
                continue;
            }
            if e.kind() == TRB_TRANSFER_EVENT {
                return Some(e);
            }
        }
        None
    }
}

const TRB_NORMAL: u32 = 1;
const TRB_SETUP: u32 = 2;
const TRB_DATA: u32 = 3;
const TRB_STATUS: u32 = 4;

/// PORTSC's port link state, bits 8:5.
fn link_state(portsc: u32) -> u32 {
    (portsc >> 5) & 0xF
}

/// The link state of a USB 3 port that is training with a device it has
/// detected (xHCI 1.2, table 5-27: PLS 7, Polling).
const PLS_POLLING: u32 = 7;

/// How much longer than the settle a training link is waited for: with
/// the settle, past the Polling timeout (360 ms). Not longer - some ports
/// on the laptop sit in Polling with nothing on them, and every boot paid
/// for them - because a device that trains later still comes up:
/// `usb::rescan` looks again, and the autorun waits for a late stick.
const POLLING_WAIT_MS: u64 = 300;

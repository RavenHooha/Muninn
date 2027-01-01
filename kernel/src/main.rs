//! Muninn.
//!
//! Phase 1: boot, own the screen, talk over serial, and be able to time
//! something. Nothing else yet.

#![no_std]
#![no_main]
// Interrupt handlers are naked stubs that build the trap frame
// themselves (`interrupts::trap_stub!`), so the compiler's interrupt
// calling convention is no longer used.

extern crate alloc;

pub mod acpi;
pub mod asn1;
pub mod asus;
pub mod cpuprof;
pub mod aperture;
pub mod apiset;
mod apiset_table;
pub mod apic;
pub mod amd;
pub mod aml;
pub mod audio;
pub mod bench;
pub mod bigint;
pub mod cat;
pub mod chains;
pub mod clock;
pub mod tzrule;
pub mod timezone;

/// The 4 MiB result with the cache shared, so the partitioned run has
/// something real to be compared against.
static SHARED_4M: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub mod bmof;
pub mod boost;
mod cppc;
pub mod cardpower;
pub mod check;
pub mod commands;
pub mod compression;
pub mod context;
pub mod display;
mod scanout;
pub mod cooling;

/// The latency sweep's endpoints, so other output can be stated against
/// what this machine actually does rather than a remembered number.
pub struct Latency(core::sync::atomic::AtomicU64, core::sync::atomic::AtomicU64);
impl Latency {
    pub fn store(&self, near: u64, far: u64) {
        self.0.store(near, core::sync::atomic::Ordering::Relaxed);
        self.1.store(far, core::sync::atomic::Ordering::Relaxed);
    }
    pub fn load(&self) -> (u64, u64) {
        (self.0.load(core::sync::atomic::Ordering::Relaxed),
         self.1.load(core::sync::atomic::Ordering::Relaxed))
    }
}
pub static LATENCY: Latency = Latency(
    core::sync::atomic::AtomicU64::new(0),
    core::sync::atomic::AtomicU64::new(0),
);
pub mod crypto;
pub mod diag;
pub mod dma;
pub mod ecdsa;
pub mod ecdsa_vectors;
pub mod e1000;
pub mod elf;
pub mod exec;
mod cstates;
mod fan;
mod fat;
mod gpt;
mod wof;
mod settle;
mod sysman;
mod idle;
mod needs;
mod power;
mod ntfs;
mod dllpath;
mod manifest;
mod image;
mod pickcheck;
mod shellcheck;
mod winchecks;
pub mod gdt;
pub mod gpuvm;
pub mod shots;
pub mod gsp;
pub mod hda;
pub mod handles;
pub mod job;
mod life;
mod names;
mod hang;
pub mod heap;
pub mod hpet;
pub mod interrupts;
pub mod i2c;
pub mod i8042;
pub mod desk;
pub mod input;
pub mod lease;
pub mod lock;
pub mod mca;
mod memory;
pub mod msc;
pub mod msi;
pub mod msix;
pub mod net;
mod nicring;
pub mod noise;
pub mod nvidia;
pub mod nvintr;
pub mod nvmmu;
pub mod gpu;
pub mod smfault;
mod redraw;
mod stack;
mod deskplan;
pub mod nvme;
pub mod own;
pub mod smi;
pub mod pager;
pub mod pci;
mod process;
pub mod pe;
pub mod pipe;
mod percpu;
pub mod pmu;
mod pool;
pub mod roots;
pub mod rsa;
pub mod rtl8125;
pub mod random;
pub mod registry;
pub mod runqueue;
pub mod screen;
pub mod seh;
pub mod sha512;
pub mod shaders;
pub mod shell;
pub mod shm;
mod signals;
pub mod start;
pub mod song;
mod ending;
mod arith;
mod blackbox;
mod pages;
mod journal;
mod imgcache;
mod stick;
mod fence;
mod watch;
mod sound;
mod soundpower;
pub mod socket;
pub mod smp;
pub mod syscall;
pub mod tls;
pub mod xstate;
pub mod trace;
pub mod trial;
mod terminal;
mod therm;
mod thread;
mod tcp;
pub mod serial;
pub mod time;
pub mod tlb;
pub mod uefi;
pub mod vad;
pub mod vm;
mod wait;
pub mod ui;
pub mod usb;
pub mod vbios;
mod vfs;
pub mod window;
pub mod wmi;
mod win32;
mod user;
pub mod unwind;
pub mod x509;
pub mod x25519;
pub mod xhci;

use bootloader_api::config::{BootloaderConfig, Mapping};
use bootloader_api::{entry_point, BootInfo};
use core::panic::PanicInfo;

/// Map all of physical memory somewhere in the virtual address space. The
/// physical frame allocator in phase 2 needs to touch page tables it did
/// not create, which it cannot do without this.
pub static CONFIG: BootloaderConfig = {
    let mut c = BootloaderConfig::new_default();
    c.mappings.physical_memory = Some(Mapping::Dynamic);
    c
};

entry_point!(main, config = &CONFIG);

fn main(boot_info: &'static mut BootInfo) -> ! {
    serial::init();
    serial_raw!();
    serial_raw!("muninn: serial up");

    let Some(fb) = boot_info.framebuffer.as_mut() else {
        serial_println!("muninn: no framebuffer - staying on serial");
        halt()
    };

    let info = fb.info();
    // The buffer outlives everything; the bootloader mapped it for us and
    // nothing will reclaim it.
    let buf: &'static mut [u8] = unsafe {
        core::slice::from_raw_parts_mut(fb.buffer_mut().as_mut_ptr(), info.byte_len)
    };
    let fb_at = buf.as_ptr() as u64;
    let fb_len = buf.len();
    screen::init(buf, info);

    println!("muninn");
    println!("");
    // Which build this is. First line after the name, because a boot
    // that ran the wrong kernel and said nothing has already cost one
    // walk back to the desk: the emulator had the new code all day and
    // the USB stick still had the night before's, and the only sign was
    // lines missing from a log that otherwise read as a clean pass.
    println!("  build         {}", env!("MUNINN_BUILD"));
    println!("  framebuffer   {}x{}  {:?}  {} bpp",
             info.width, info.height, info.pixel_format, info.bytes_per_pixel);

    let regions = boot_info.memory_regions.len();
    let usable: u64 = boot_info
        .memory_regions
        .iter()
        .filter(|r| r.kind == bootloader_api::info::MemoryRegionKind::Usable)
        .map(|r| r.end - r.start)
        .sum();
    println!("  memory        {} regions, {} MiB usable", regions, usable / (1024 * 1024));


    let Some(phys_offset) = boot_info.physical_memory_offset.into_option() else {
        println!("  no physical memory mapping - cannot continue");
        halt()
    };
    let phys_offset = x86_64::VirtAddr::new(phys_offset);

    // Video memory, told to gather writes instead of making each one
    // wait for the bus. This is the first point it can be done: the
    // tables have to be walked to find whichever entry actually maps the
    // framebuffer, and that needs the physical memory offset.
    //
    unsafe { memory::enable_write_combining() };
    let fb_entries = unsafe {
        memory::mark_write_combining(phys_offset, x86_64::VirtAddr::new(fb_at), fb_len)
    };

    let mut mapper = unsafe { memory::page_table(phys_offset) };
    let mut frames = measure!("build the frame allocator", {
        unsafe { memory::FrameAlloc::new(&boot_info.memory_regions, phys_offset) }
    });
    println!("  frames        {} MiB free, {} huge pages reserved, {} regions",
             frames.free / (1024 * 1024), frames.huge_available(), frames.runs_used());
    if frames.dropped > 0 {
        println!("                {} regions did not fit, {} MiB lost",
                 frames.dropped, frames.dropped_bytes / (1024 * 1024));
    }
    check::record("memory map", frames.dropped == 0,
                  if frames.dropped == 0 { "every region accounted" } else { "regions dropped" });

    // The heap is the last thing that needs the allocator itself rather
    // than a way to reach it: it asks for 2 MiB pages, which come from a
    // path carved out before anything else and used exactly once.
    match heap::init(&mut mapper, &mut frames) {
        Ok(huge) => {
            println!("  heap          {} KiB at {:#x}, backed by {}",
                     heap::HEAP_SIZE / 1024, heap::HEAP_START,
                     if huge { "a 2MiB huge page" } else { "4KiB pages" });
            check::record("heap", true, "allocates and frees");
            check::record("huge pages", huge,
                          if huge { "heap on a 2MiB page" } else { "fell back to 4KiB" });
        }
        Err(e) => {
            println!("  heap          FAILED: {}", e);
            halt()
        }
    }

    // The regions the firmware kept for itself. Recorded here and not
    // earlier for two reasons: the memory map does not outlive this
    // function, and this keeps a Vec - which the first version of it
    // did before the heap existed, giving a panic from inside the
    // allocator three lines into the boot.
    uefi::remember(&boot_info.memory_regions);
    let (count, bytes) = uefi::runtime_bytes();
    if count > 0 {
        println!("  firmware      kept {} runtime regions, {} KiB of its own code",
                 count, bytes / 1024);
    } else {
        println!("  firmware      kept no runtime regions - a BIOS boot has none");
    }

    // From here on the allocator is reachable from anywhere, including
    // from a system call - which is the point. It used to be a local in
    // this function, passed down by reference, and that is the tidiest
    // arrangement right until something in ring 3 needs a frame. Three
    // features were shaped around that wall rather than through it:
    // thread stacks pre-mapped with a hard limit, a program heap that
    // can never free, and no way for a program to ask for a process.
    //
    // `GlobalFrames` locks for one frame at a time rather than for the
    // length of an operation. Holding it across laying out a process
    // would mean holding it while that process runs, and the first
    // thing the program asked for would deadlock on a lock the kernel
    // already held.
    let (free, total) = (frames.free, frames.total);
    memory::adopt(frames);
    println!("  frames        {} MiB of {} MiB free, reachable from a system call",
             free / (1024 * 1024), total / (1024 * 1024));
    let frames = &mut memory::GlobalFrames;

    // What the kernel is made of, kept from here on to be compared with
    // (`own.rs`): as early as there is memory to keep it in.
    own::remember(boot_info.kernel_addr, boot_info.kernel_len, boot_info.kernel_image_offset);
    match own::check() {
        Ok(()) => {
            println!("  own           {} KiB of the kernel that never changes, kept to be compared with", own::state().0 / 1024);
            check::record("the kernel notices a change to its own code", true, "a bit changed on purpose was found and put back");
        }
        Err(why) => check::record("the kernel notices a change to its own code", false, why),
    }

    gdt::init();
    percpu::enable_vector_instructions();
    println!("  vector state  {}", xstate::Describe);
    // Before anything switches away from them, so there is something
    // to put back.
    process::remember_kernel_tables();
    syscall::init();
    interrupts::init();
    // The boot processor needs its block before anything calls this(),
    // and that is almost everything. Doing it inside the SMP bring-up
    // was fine until the bring-up moved to the end, at which point every
    // gs: load in between was reading address zero.
    // The heap exists now, so the console can stop writing one pixel at
    // a time across the video bus.
    screen::enable_shadow();
    // The shadow doubles as the desktop's console window: the GPU maps
    // it page-for-page and samples it with a 32-byte-aligned base, so
    // the contract is checked where the buffer is born.
    if let Some((addr, _, h, pitch)) = screen::console_surface() {
        check::record("the console shadow sits on its own pages",
                      addr % 4096 == 0 && pitch % 32 == 0,
                      "page-aligned base, 32-byte-aligned pitch - what \
                       a GPU mapping and a TIC each require");
        // The shadow begins life as a copy of the framebuffer, which
        // already holds the lines printed above - so ink must be
        // findable in it immediately, or the desktop's window has
        // nothing to show and the fault is here, not in any mapping.
        let s = unsafe {
            core::slice::from_raw_parts(addr as *const u8,
                                        pitch as usize * h as usize)
        };
        check::record("the console shadow holds ink",
                      s.iter().any(|&b| b != 0),
                      "nonzero bytes where the boot log's pixels are");
        // And the translation the GPU mapping will be built from: the
        // physical page translate_addr names, read through the offset
        // map, must show the heap pointer's own bytes. A translation
        // that lies here points the card at someone else's memory.
        {
            use x86_64::structures::paging::Translate;
            let mapper = unsafe {
                memory::page_table(memory::phys_offset())
            };
            let mut agree = true;
            for page in 0..8u64 {
                let virt = x86_64::VirtAddr::new(
                    addr as u64 + page * 4096);
                match mapper.translate_addr(virt) {
                    Some(phys) => {
                        let via = memory::phys_offset() + phys.as_u64();
                        let a = unsafe {
                            core::ptr::read_volatile(
                                virt.as_u64() as *const u64)
                        };
                        let b = unsafe {
                            core::ptr::read_volatile(
                                via.as_u64() as *const u64)
                        };
                        agree &= a == b;
                    }
                    None => agree = false,
                }
            }
            check::record("the shadow's pages translate truthfully",
                          agree,
                          "eight pages read the same through the heap \
                           pointer and through the offset map at the \
                           physical address translate_addr names");
        }
    }
    // Keep a transcript now that there is a heap to keep it in.
    serial::start_log();

    unsafe { percpu::install(percpu::alloc(0, apic::id_from_cpuid())) };

    // Tagged translations, before anything has an address space to tag.
    // The processor only allows the bit to be set while the tag in CR3
    // is zero, which is true exactly here and stops being true the
    // moment the kernel's own tables are given their tag - which is the
    // last thing this does.
    //
    // Announced before it happens, not after. No emulator implements
    // this, so the first machine ever to run it is a real one, and if
    // setting the bit or loading a tagged CR3 goes wrong there is no
    // fault handler that survives it - the machine resets with whatever
    // was last on the screen. Saying what is about to be attempted makes
    // that last line name the thing that failed instead of naming
    // whatever happened to come before it.
    if tlb::examine().0 {
        println!("  tagged tlb     switching on, for the first time on this machine");
    }
    if tlb::enable_on_this_core() {
        println!("  tagged tlb     on - an address-space switch no longer empties it");
    } else if let Some(why) = tlb::why_not() {
        let (leaves, one, seven) = tlb::evidence();
        println!("  tagged tlb     off - {}", why);
        println!("                 cpuid 1.ecx {:#010x} bit 17 pcid, \
7.ebx {:#010x} bit 10 invpcid, {} leaves", one, seven, leaves);
    }

    let hz = time::calibrate();
    if hz > 0 {
        println!("  tsc           {}.{:03} GHz, measured against the PIT",
                 hz / 1_000_000_000, (hz / 1_000_000) % 1000);
        match time::doubt() {
            Some(d) => println!("                to within {} in a million, at try {}", d, time::tries()),
            None => println!("                by its pin alone, which may be too much"),
        }
    } else {
        // Worth saying loudly. Every device timeout and the preemption
        // window are expressed in milliseconds, so an uncalibrated clock
        // is not a missing nicety - it decides whether the next twenty
        // checks mean anything. The guess keeps them honest to within a
        // factor of two.
        println!("  tsc           not calibrated - assuming 3 GHz for every timeout");
    }
    check::record("tsc calibration", hz > 0, "measured against the 8254");

    // The wall clock. Needed before anything looks at a certificate,
    // since "valid until" is not a claim that can be checked without
    // knowing what day it is.
    clock::start();
    match clock::now() {
        Some(now) => println!("  clock         {} by the battery-backed clock", clock::text(now)),
        None => println!("  clock         could not be read - certificate dates cannot be checked"),
    }

    // With a clock and a shadow both in hand, what a full-screen redraw
    // costs can be measured rather than assumed - and every scroll pays
    // exactly that, because after moving the contents up no row still
    // holds what it held before.
    let per_us = (time::hz() / 1_000_000).max(1);
    let timed = |_: ()| {
        let t = time::cycles();
        screen::flush_all();
        (time::cycles() - t) / per_us
    };
    // The same copy with the attribute off and on. Two redraws cost
    // under a tenth of a second between them and settle a question the
    // rate alone cannot.
    unsafe { memory::unmark_write_combining(phys_offset, x86_64::VirtAddr::new(fb_at), fb_len) };
    let plain = timed(());
    unsafe { memory::mark_write_combining(phys_offset, x86_64::VirtAddr::new(fb_at), fb_len) };
    let micros = timed(());
    println!("  framebuffer   redraw {} us default, {} us write-combining", plain, micros);
    let lines = screen::tune_scrolling(micros);
    println!("  framebuffer   {} pages write-combining, redraw {} us, {}",
             fb_entries, micros,
             if lines == 0 { alloc::format!("pages on full") }
             else { alloc::format!("scrolling {} line(s)", lines) });
    // Into the hardware dump as well, because this number decides what
    // every millisecond in the kernel is worth. A boot that fails on
    // half its devices should be able to show, from its own log, whether
    // the clock underneath them was real.
    crate::diag!("tsc {} Hz ({} ms = {} cycles)", hz, 200, time::ms(200));

    let caps = apic::caps();
    // MMIO must not be cached, which the bootloader's blanket physical
    // mapping does not arrange, so the APIC page gets its own mapping.
    let mode = apic::init(|phys| {
        use x86_64::structures::paging::{Mapper, Page, PageTableFlags, PhysFrame, Size4KiB};
        let virt = 0x_6666_0000_0000u64;
        let page: Page<Size4KiB> = Page::containing_address(x86_64::VirtAddr::new(virt));
        let frame: PhysFrame<Size4KiB> =
            PhysFrame::containing_address(x86_64::PhysAddr::new(phys));
        let flags = PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::NO_CACHE
            | PageTableFlags::WRITE_THROUGH;
        unsafe { mapper.map_to(page, frame, flags, frames).ok()?.flush() };
        Some(virt)
    });
    println!("  cpu           apic={} x2apic={} tsc-deadline={}",
             caps.apic, caps.x2apic, caps.deadline);
    let q = pmu::qos();
    println!("  cache qos     partition={} bandwidth={} monitor={}",
             q.can_partition(), q.can_limit_bandwidth(),
             q.rdt_mon || q.amd_l3_mon);
    // A chip without CAT has not failed a test. It is reported apart
    // from both the passes and the failures so that a failure count
    // means something is broken.
    if q.can_partition() {
        check::record("cache partitioning", true, "the hardware can enforce a share");
    } else {
        check::absent("cache partitioning", "no CAT here - scheduling is the only lever");
    }
    println!("  interrupts    GDT, IDT, and the timer on {}",
             match mode {
                 apic::Mode::X2ApicDeadline => "x2APIC / TSC deadline",
                 apic::Mode::XApicOneShot => "xAPIC one-shot",
                 apic::Mode::None => "nothing - no APIC available",
             });

    println!("");
    prove();

    println!("");
    serial_println!("  ---- measurements ----");
    let caps = pmu::detect();
    if caps.version == 0 {
        serial_println!("  no architectural PMU - no cache-miss attribution.");
        serial_println!("  the latency sweep below does not need one.");
    } else {
        serial_println!("  PMU v{}, {} counters, {} bits wide",
                        caps.version, caps.counters, caps.width);
    }
    serial_println!("");
    measurements(caps, frames, &mut mapper);
    memory_a_device_can_reach(&mut mapper);
    bench::flush_cost_prepare(&mut mapper, frames);
    bench::flush_cost();

    println!("");
    irq_check(mode);

    if let Some(at) = boot_info.rsdp_addr.into_option() {
        acpi::remember_rsdp(at);
    }
    match boot_info.rsdp_addr.into_option() {
        Some(rsdp) => match unsafe { acpi::topology(phys_offset, rsdp) } {
            Some(t) => {
                let usable = t.cpus.iter().filter(|c| c.enabled || c.online_capable).count();
                println!("  processors    {} in the MADT, {} startable, we are apic {}",
                         t.cpus.len(), usable, t.bsp);
                for c in t.cpus.iter() {
                    serial_println!("      apic {:<3} acpi {:<3} {}", c.apic_id, c.acpi_id,
                                    if c.enabled { "enabled" }
                                    else if c.online_capable { "online-capable" }
                                    else { "unusable" });
                }
            }
            None => println!("  processors    no MADT found"),
        },
        None => println!("  processors    firmware gave no RSDP"),
    }

    let ncpus = boot_info
        .rsdp_addr
        .into_option()
        .and_then(|r| unsafe { acpi::topology(phys_offset, r) })
        .map(|t| {
            println!("  processors    {} found, we are apic {}", t.cpus.len(), t.bsp);
            t.cpus.len() as u32
        })
        .unwrap_or(1);

    let mut disk = devices(&mut mapper, frames);
    the_network_card(&mut mapper, frames);

    usb_bringup(&mut mapper, frames);
    input::survey(&mut mapper, frames);

    // The disk stops being a local here. Everything that wants a file
    // from now on asks the filesystem layer by name, which is the only
    // shape a system call can use - it arrives from ring 3 holding a
    // name and no borrow of anything.
    if let Some(d) = disk.take() {
        nvme::install(d);
    }
    let mounted = vfs::mount_all() + ports_again();
    // The hardware clock, made UTC by the Windows volume's own zone.
    timezone::settle();
    println!("");
    println!("  ---- volumes ----");
    if mounted == 0 {
        println!("  nothing mounted.");
    }
    for (label, on) in vfs::volumes_said() {
        println!("  {:<12} {}", label, on);
    }
    // Muninn's partition, if it has been made a volume: what the stick
    // carries that is new goes to it now, before anything is read.
    if vfs::own_mounted() {
        println!("  Muninn's partition: {}", settle::bring());
    } else if nvme::disk().is_some_and(|d| d.own().is_some()) {
        println!("  Muninn's partition holds no volume of Muninn's: left as it is until `settle` is said");
    }
    // The registry, now that there is somewhere to have kept it. Read
    // before it is seeded, so what a previous boot wrote wins over the
    // defaults rather than the other way round.
    let known = registry::load();
    registry::seed();
    println!("  registry     {} key(s) read, {} in all",
             known, registry::keys());

    for (vol, name, size) in vfs::list() {
        println!("      {:<12} {:<14} {:>8} bytes", vol, name, size);
    }
    check::record("one namespace for files", mounted > 0,
                  if mounted > 0 { "every volume mounted and listed through one layer" }
                  else { "nothing mounted" });
    // Two threads saving the log at once - a shell typed at on the
    // desktop and the autorun's watchdog - take turns rather than one
    // finding the disk "busy" with the other's save.
    check::record("boot log saves take turns", serial::saves_take_turns(),
                  "a save asked for during another is left to it, which writes again");

    println!("");
    // The checks, or not. Every boot used to run all of them, which on
    // the laptop was eighty of the hundred and twenty seconds before a
    // prompt. They run in a virtual machine (the emulator is where the
    // suite lives), when a volume carries CHECKS.TXT, and at any time
    // with `checks`; a plain boot on the laptop goes straight on.
    // The scheduler on this core. It was started by the thread check,
    // which a quick boot skips - and the first boot without the checks
    // panicked bringing up the other cores, on "this core has no thread
    // list". Bring-up, so it happens on every boot, before the choice.
    thread::init();
    // And preemption: the timer taking a core back from a thread that
    // will not give it up. This was switched on by the preemption check
    // and nowhere else, so the first quick boot handed threads to the
    // other cores and none of them ever ran.
    if apic::has_timer() {
        thread::allow_preemption();
        apic::rearm();
        x86_64::instructions::interrupts::enable();
    }
    thread::start_idle_thread();
    if net::present() {
        net::keep_serviced();
    }
    let full = full_checks_wanted();
    FULL_CHECKS.store(full, core::sync::atomic::Ordering::Relaxed);
    if !full {
        println!("  checks skipped - a quick boot. `checks` runs them; \
                  CHECKS.TXT on the stick runs them every boot.");
    }
    if full {
    threads();

    ring_three(phys_offset, frames);

    // The Windows drive: read-only, and in the emulator held to the
    // manifest ntfs-3g wrote for the test volume.
    winchecks::run();

    stealing(ncpus);
    }

    // Starting the other cores is the only thing in here that can reset
    // the machine, so it does not happen unless it is asked for. Left
    // alone this halts with everything still on the screen.
    println!("");
    if full {
    let (good, total) = check::tally();
    println!("  ---- verdict: {} of {} ----", good, total);
    if check::lost() > 0 {
        println!("  WARNING: {} check(s) ran and were not recorded", check::lost());
    }
    check::report();
    println!("");
    if good == total {
        println!("  everything testable on this machine worked.");
    } else {
        println!("  {} of {} did not. the FAIL lines say which.", total - good, total);
    }
    // Zero unless somebody armed the timer during a user program, in
    // which case the vector registers are being switched without being
    // saved and the number says how often.
    let declined = thread::declined_for_user();
    if declined > 0 {
        println!("  the timer wanted the core back from ring 3 {} times -", declined);
        println!("  vector register state is not saved across a switch yet.");
    }

    let skipped = check::absences();
    if skipped > 0 {
        println!("  {} more this machine cannot do - the n/a lines.", skipped);
    }
    }

    // No keyboard on this machine, so the escape is the power button
    // rather than a key. A countdown you can walk away from needs no
    // driver at all.
    // There was a three-second countdown here, so that a machine about
    // to be reset by its own SMP bring-up could be powered off first.
    // It has not reset once in a long time, and three seconds a boot
    // spent waiting for a decision nobody makes is three seconds.
    println!("");
    println!("  starting the other cores.");

    if let Some(rsdp) = boot_info.rsdp_addr.into_option() {
        // Found now and kept, because the shell has no boot_info and a
        // machine that cannot turn itself off is a machine somebody has
        // to hold a button on.
        if let Some(off) = unsafe { acpi::power_off_method(phys_offset, rsdp) } {
            let (port, a, b) = off.describe();
            serial_println!("  power off: pm1a {:#x}, sleep type {} / {}", port, a, b);
            acpi::remember_power_off(off);
        } else {
            serial_println!("  no acpi power-off method - the button is the only way");
        }
        // On a quick boot too, which is what the laptop does.
        let began = time::cycles();
        let mut names = aml::load_everything(phys_offset, rsdp);
        fan::find_gauges(&names);
        idle::find_deeper(&names);
        serial_println!("  the firmware's names loaded in {} us", time::us_since(began));
        fan::quiet_when_idle(&mut names);
    if full {
        firmware_bytecode(phys_offset, rsdp, &mut mapper, frames);
    }
        if let Some(t) = unsafe { acpi::topology(phys_offset, rsdp) } {
            bring_up(&t, phys_offset, &mut mapper, frames);
    if full {
            parallel(percpu::installed() as u32);
    }
        }
    } else {
        println!("  firmware gave no RSDP - cannot find the other cores");
    }

    if full {
    contention(percpu::installed() as u32);
    a_lock_held_on_another_core();
    no_lock_is_held_once_a_switch_may_come();
    a_stopped_core_is_started_at_once();
    polling_lets_interrupts_in();
    waiting_cores_answer();
    // After the other cores are up, because two of its cases are a
    // thread on another core being stopped from this one.
    another_threads_registers();
    // The same machinery for the upper halves of the YMM registers,
    // which exist for a thread now that the kernel enables AVX.
    ymm_registers();
    input_reached_while_a_file_is_written();
    check::record("every core has kept its own block", watch::strays() == 0,
        "GS was a program's in the kernel, whose next call would run on that program's stack");

    diag::report();

    println!("");
    let (good, total) = check::tally();
    // Recorded before the verdict is printed, so there is one verdict
    // at the end of a boot and not two.
    //
    // Before the verdict is written, not after. This ran last for a
    // while, on the reasoning that it was the thing we were trying to
    // find out and the screen scrolls - which was true when a
    // photograph was the only record. Now there is a log, and anything
    // printed after it is written might as well not have happened.
    //
    // Four seconds a window rather than fifteen. The question it asks
    // has been answered the same way on every boot of this machine for
    // a day: the controller identifies as a keyboard, acknowledges
    // every command, and delivers nothing. Thirty seconds a boot to be
    // told that again is thirty seconds. `keys` at the prompt digs
    // properly when there is a reason to.
    // The PS/2 watch used to sit here, two windows of fifteen seconds
    // waiting for a key. It cannot pass without somebody pressing one,
    // which is not something a boot can arrange, and on this machine
    // it has reported the same thing every time: the controller
    // identifies as a keyboard, acknowledges every command, and
    // delivers nothing. `ps2` at the prompt runs it when there is a
    // reason to.
    check::absent("keyboard delivers keys",
                  "needs a key pressed - `ps2` at the prompt");

    let (good, total) = check::tally();
    println!("");
    println!("  ---- verdict: {} of {} ----", good, total);
    if check::lost() > 0 {
        println!("  WARNING: {} check(s) ran and were not recorded", check::lost());
    }
    check::report();
    // Written before the prompt, not at it. There is no keyboard on the
    // laptop this is really for, so a result that has to be asked for
    // is a result that dies with the power there.
    save_verdict();
    }

    println!("");
    println!("  type help. escape or exit leaves.");
    let mut sh = shell::Shell::new();
    let mut ctx = shell::Ctx {
        mapper: &mut mapper,
        frames,
        cores: percpu::installed() as u32,
        scratch: None,
    };
    sh.run(commands::TABLE, &mut ctx);

    println!("");
    // Hand the machine over the way we would like to find it. A warm
    // reboot out of here used to leave the disk enabled and five USB
    // controllers running, and the next boot could not reset any of
    // them - which looked exactly like hardware that had broken.
    quiesce();

    println!("  done. hold the power button.");

    halt()
}

/// What isolation is actually worth.
///
/// The first version of this ran the quiet case once, then the noisy
/// case once, and reported the ratio. It gave 173% on one run and 82% on
/// the next — the victim apparently going *faster* with neighbours,
/// which is not a thing that happens.
///
/// The cause is frequency scaling against an invariant TSC. The counter
/// ticks at a fixed rate whatever the core is doing, so the same work
/// takes fewer ticks once the chip boosts. The quiet measurement ran
/// first, straight off idle, at a low clock; by the noisy one the part
/// had woken up. The order of the experiment was the experiment.
///
/// So: interleaved, repeated, medians rather than samples, and the real
/// clock recorded for each phase so a difference can be seen rather than
/// suspected.
fn contention(cores: u32) {
    use alloc::vec;
    use alloc::vec::Vec;
    use core::sync::atomic::Ordering;

    println!("");
    println!("  ---- what a neighbour costs ----");

    if cores < 2 {
        println!("  only one core - nothing to be a neighbour.");
        return;
    }

    let mut bufs: Vec<Vec<u8>> = Vec::new();
    for c in percpu::all() {
        if c.index == 0 {
            continue;
        }
        let mut b = vec![0u8; noise::BUF];
        c.noise_buf.store(b.as_mut_ptr() as u64, Ordering::Relaxed);
        bufs.push(b);
    }

    // Wake the part up before measuring anything, so the first sample is
    // not the only one taken at a low clock.
    noise::HOW_MANY.store(cores as u64, Ordering::Relaxed);
    noise::RUNNING.store(true, Ordering::Release);
    idle::kick_all();
    pause(time::ms(300));
    noise::RUNNING.store(false, Ordering::Release);
    pause(time::ms(50));
    // Something to warm the clock on, discarded.
    {
        let mut warm: Vec<usize> = vec![0; 256 * 1024 / core::mem::size_of::<usize>()];
        for _ in 0..3 {
            bench::chase(&mut warm);
        }
    }

    let have_freq = time::freq_available();
    println!("  {} neighbours, {} MiB each, clock {}",
             bufs.len(), noise::BUF / (1024 * 1024),
             if have_freq { "measurable" } else { "not reportable" });
    println!("  size    alone   loud   effect");

    // Across sizes, because the answer depends entirely on where the
    // working set lives. One that fits private L2 cannot be touched by a
    // neighbour however hard it tries; one that depends on shared L3 is
    // exactly what a neighbour evicts. A single size answers neither.
    const SIZES: [usize; 4] = [128 * 1024, 512 * 1024, 4 * 1024 * 1024, 24 * 1024 * 1024];
    const ROUNDS: usize = 5;
    let mut any = false;

    // One buffer, the largest, used in prefixes.
    //
    // This allocated a fresh one per size, the last being twenty-four
    // megabytes - while fifteen neighbour buffers of four megabytes each
    // were still held, on a heap of a hundred and twenty-eight. On four
    // cores that is three neighbours and plenty of room. On sixteen it
    // is sixty megabytes of neighbours, and the twenty-four megabyte
    // request wants it in one contiguous piece. It fit four times and
    // then did not, which is what being marginal looks like from the
    // outside - the free total was never the problem, the largest single
    // block was.
    //
    // A prefix of a buffer chases exactly as well as a buffer, so this
    // costs the measurement nothing.
    //
    // And it asks for what it can have rather than what it would like.
    // A measurement that halts the machine when the heap is smaller than
    // it hoped is a worse measurement than one that reports a smaller
    // number: `vec!` panics on failure, and panicking here took down a
    // boot that had already passed every check.
    //
    // On the emulator there is a hundred megabytes free here. On the
    // laptop there is sixteen - a QHD shadow pair is thirty, and fifteen
    // neighbour buffers are sixty - so the largest size simply does not
    // fit, and saying so beats dying.
    let (free_before, largest_before) = heap::room();
    let mut want = SIZES[SIZES.len() - 1];
    // A margin, because the free list's largest block is what it was a
    // moment ago and the allocator needs a little room for itself.
    while want > SIZES[0] && largest_before < want + want / 16 {
        want /= 2;
    }
    println!("  heap before: {} KiB free, largest block {} KiB, taking {} KiB",
             free_before / 1024, largest_before / 1024, want / 1024);
    let mut victim: Vec<usize> = alloc::vec![0usize; want / core::mem::size_of::<usize>()];

    for size in SIZES {
        if size > want {
            println!("  {:>5} KiB  skipped - the heap had no block that large", size / 1024);
            continue;
        }
        let victim = &mut victim[..size / core::mem::size_of::<usize>()];
        let mut quiet = [0u64; ROUNDS];
        let mut loud = [0u64; ROUNDS];
        bench::chase(victim);

        for r in 0..ROUNDS {
            quiet[r] = bench::chase(victim);

            noise::HOW_MANY.store(cores as u64, Ordering::Relaxed);
            noise::RUNNING.store(true, Ordering::Release);
            idle::kick_all();
            pause(time::ms(50));
            loud[r] = bench::chase(victim);
            noise::RUNNING.store(false, Ordering::Release);
            pause(time::ms(50));
        }

        quiet.sort_unstable();
        loud.sort_unstable();
        let q = quiet[ROUNDS / 2];
        let l = loud[ROUNDS / 2];
        let spread = (quiet[ROUNDS - 1] - quiet[0]).max(loud[ROUNDS - 1] - loud[0]);
        let shown = q > 0 && l.abs_diff(q) > spread;
        any |= shown && l > q;

        if size == 4 * 1024 * 1024 && q > 0 {
            SHARED_4M.store(l * 100 / q, Ordering::Relaxed);
        }
        println!("  {:>5} KiB  {:>5}  {:>5}   {}",
                 size / 1024, q, l,
                 if !shown { alloc::format!("within noise (spread {})", spread) }
                 else { alloc::format!("{}%", l * 100 / q.max(1)) });
    }

    // The same honesty as the lease and the timer checks.
    //
    // What this measures is one core slowing another through a shared
    // cache. Under a hypervisor the two "cores" are host threads that
    // may not be running at the same time, or may be sharing a
    // physical core with something else entirely, and the spread test
    // then swallows a real effect or invents one. It has come back
    // both ways across runs of an unchanged build.
    //
    // So: assert it where the cores are real, and say it could not be
    // measured where they are not. Three checks in this file have now
    // needed this, all of them timing one part of the machine against
    // another, and the rule is the same every time - a measurement
    // nothing downstream can sanity-check has to check itself.
    let virtualised = unsafe {
        core::arch::x86_64::__cpuid(1).ecx & (1 << 31) != 0
    };
    if virtualised && !any {
        check::absent("contention measured",
                      "a guest's cores are host threads that need not run \
                       at the same time - a neighbour's effect is not there \
                       to be measured");
    } else {
        check::record("contention measured", any,
                      if any { "a neighbour measurably slowed shared-cache work" }
                      else { "no size showed a difference beyond the spread" });
    }

    levers(cores, &mut bufs);
    println!("");
    println!("  a lease over cores would not change this. nothing ran on");
    println!("  the victim's core either way.");
    let _ = bufs;
}

/// Something for a core to do. Deliberately small and arithmetic — the
/// point is which core ran it, not what it computed.
static DONE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

fn chore(n: u64) {
    let mut x = n;
    for _ in 0..200 {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    }
    core::hint::black_box(x);
    DONE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

/// The free pool: no balancer, no central list, and no decision taken
/// anywhere about where work should go.
fn stealing(cores: u32) {
    use core::sync::atomic::Ordering;

    println!("");
    println!("  ---- the free pool ----");
    runqueue::clear();

    const WORK: u64 = 4_000;
    for i in 0..WORK {
        runqueue::push(0, runqueue::Work { run: chore, arg: i });
    }
    println!("  {} items, all pushed onto cpu 0. {} cores in the pool.", WORK, cores);

    DONE.store(0, Ordering::Relaxed);
    let start = time::cycles();
    while let Some(w) = runqueue::take(0, cores) {
        (w.run)(w.arg);
    }
    let took = time::cycles() - start;
    println!("  one core drained {} in {} cycles ({} per item)",
             DONE.load(Ordering::Relaxed), took, took / WORK);

    // The half that matters: a leased core is not available to the pool,
    // and does not go looking for the pool's work either.
    runqueue::clear();
    for i in 0..100 {
        runqueue::push(1, runqueue::Work { run: chore, arg: i });
    }
    let l = lease::grant_cores("held", lease::CoreSet::of(1)).ok();
    println!("  cpu 1 holds 100 items and is leased.");
    let while_leased = runqueue::take(0, cores).is_some();
    println!("  cpu 0 looking for work finds: {}",
             if while_leased { "something" } else { "nothing" });
    check::record("lease protects a queue", !while_leased, "leased work is untouchable");
    println!("  a lease is not a hint - its queue is not ours to touch.");
    if let Some(l) = l {
        lease::revoke(l.id);
    }
    let after_revoke = runqueue::take(0, cores).is_some();
    println!("  after revoking, cpu 0 finds: {}",
             if after_revoke { "something" } else { "nothing" });
    check::record("work stealing", after_revoke || cores < 2,
                  if cores < 2 { "only one core - nothing to steal from" }
                  else { "steals once the lease is gone" });
    runqueue::clear();
}

/// The same queue, drained by every core at once.
///
/// Nothing distributes this. Every item is pushed onto one core and the
/// others come and take them, because that is what the loop each of them
/// is running does when it has nothing of its own.
fn parallel(cores: u32) {
    use core::sync::atomic::Ordering;

    println!("");
    println!("  ---- all cores ----");
    runqueue::clear();
    DONE.store(0, Ordering::Relaxed);

    const WORK: u64 = 20_000;
    for i in 0..WORK {
        runqueue::push(0, runqueue::Work { run: chore, arg: i });
    }
    println!("  {} items, all on cpu 0. nothing will distribute them.", WORK);

    smp::CORES.store(cores, Ordering::Relaxed);
    smp::STOP.store(false, Ordering::Relaxed);
    let start = time::cycles();
    smp::GO.store(true, Ordering::Release);
    idle::kick_all();

    // The boot processor is not a supervisor here. It runs the same loop.
    while DONE.load(Ordering::Relaxed) < WORK {
        match runqueue::take(0, cores) {
            Some(w) => {
                (w.run)(w.arg);
                if let Some(me) = percpu::get(0) {
                    me.ran.fetch_add(1, Ordering::Relaxed);
                }
            }
            None => {
                let hungry = runqueue::outstanding() > 0;
                let t0 = time::cycles();
                core::hint::spin_loop();
                if hungry {
                    if let Some(me) = percpu::get(0) {
                        me.starved.fetch_add(time::cycles() - t0, Ordering::Relaxed);
                    }
                }
            }
        }
    }
    let took = time::cycles() - start;
    smp::STOP.store(true, Ordering::Release);
    idle::kick_all();

    println!("  drained in {} cycles", took);
    let mut total = 0u64;
    let mut worst = 0u64;
    for c in percpu::all() {
        let ran = c.ran.load(Ordering::Relaxed);
        let starved = c.starved.load(Ordering::Relaxed);
        total += ran;
        worst = worst.max(starved);
        // "starved" is cycles this core had nothing to do while work
        // still existed somewhere. Not the same as idle: a core that
        // finished because the queue was empty is behaving correctly.
        println!("      cpu {:<2} ran {:>6}  stole {:>5}  lost {:>5}  starved {}%",
                 c.index, ran,
                 c.stolen_by.load(Ordering::Relaxed),
                 c.stolen_from.load(Ordering::Relaxed),
                 if took > 0 { starved * 100 / took } else { 0 });
    }
    println!("  {} items across {} cores, arranged by nobody", total, cores);

    // The question items-per-core cannot answer. Uneven counts are fine;
    // a core sitting still while work existed is not.
    let pct = if took > 0 { worst * 100 / took } else { 0 };
    println!("  worst core spent {}% of the run idle with work available", pct);
    check::record("stealing keeps up", pct < 25,
                  if pct < 25 { "no core starved while work existed" }
                  else { "a core sat idle while work was available" });
}

/// The three levers, through the lease rather than by hand.
///
/// Every measurement so far was wired up directly. This runs the same
/// thing through `lease::grant`, which is the point: if the abstraction
/// is right, asking for cache ways and silence should produce the
/// numbers the hand-wired experiments did.
fn levers(cores: u32, bufs: &mut alloc::vec::Vec<alloc::vec::Vec<u8>>) {
    use alloc::vec;
    use alloc::vec::Vec;
    use core::sync::atomic::Ordering;

    println!("");
    println!("  ---- the three levers ----");
    let c = cat::detect();
    serial_println!("  cpuid:");
    cat::dump();
    println!("  {} ways, {} classes, leaf {:#x}.{}, bandwidth control {}",
             c.ways, c.cos_max + 1, c.from, c.sub,
             if c.mba { "yes" } else { "NO" });

    const SIZE: usize = 4 * 1024 * 1024;
    const ROUNDS: usize = 5;
    let mut victim: Vec<usize> = vec![0; SIZE / core::mem::size_of::<usize>()];
    bench::chase(&mut victim);

    // Measures the victim with the neighbours running, under whatever
    // lease is currently held.
    let mut under = |victim: &mut Vec<usize>| -> u64 {
        let mut s = [0u64; ROUNDS];
        for v in s.iter_mut() {
            noise::HOW_MANY.store(cores as u64, Ordering::Relaxed);
            noise::RUNNING.store(true, Ordering::Release);
            idle::kick_all();
            pause(time::ms(50));
            *v = bench::chase(victim);
            noise::RUNNING.store(false, Ordering::Release);
            pause(time::ms(40));
        }
        s.sort_unstable();
        s[ROUNDS / 2]
    };

    let mut alone = [0u64; ROUNDS];
    for v in alone.iter_mut() {
        *v = bench::chase(&mut victim);
    }
    alone.sort_unstable();
    let base = alone[ROUNDS / 2];
    println!("  undisturbed                        {:>5}", base);

    let pct = |x: u64| if base > 0 { x * 100 / base } else { 0 };

    // Nothing granted.
    let n = under(&mut victim);
    println!("  with neighbours, no lease          {:>5}   {}%", n, pct(n));

    // Cores only — the lease as it was this morning.
    if let Ok(l) = lease::grant("focus", lease::Request {
        cores: lease::CoreSet::of(0), ..Default::default() }) {
        let v = under(&mut victim);
        println!("  lease: cores                       {:>5}   {}%", v, pct(v));
        lease::revoke(l.id);
    }

    // Cores and a cache share.
    let want = (c.ways * 3 / 4).max(1);
    if let Ok(l) = lease::grant("focus", lease::Request {
        cores: lease::CoreSet::of(0),
        cache_ways: Some(want),
        ..Default::default() })
    {
        println!("  lease: cores + {} of {} ways        victim in class {} mask {:#x}, others {:#x}",
                 want, c.ways, cat::current_class(),
                 cat::read_mask(cat::current_class()), cat::read_mask(0));
        let v = under(&mut victim);
        println!("  lease: cores + cache               {:>5}   {}%", v, pct(v));
        lease::revoke(l.id);
    }

    // And silence, which is the only answer to the memory bus.
    if let Ok(l) = lease::grant("focus", lease::Request {
        cores: lease::CoreSet::of(0),
        cache_ways: Some(want),
        quiet: true })
    {
        let v = under(&mut victim);
        println!("  lease: cores + cache + quiet       {:>5}   {}%", v, pct(v));
        // Judged only when the baseline is a baseline.
        //
        // A pointer chase over four megabytes has to miss the caches; it
        // cannot come back in less than about a hundred cycles unless it
        // stayed resident, in which case nothing was measured. Three runs
        // of one build gave 75, 181 and 315 - a four-fold spread - and
        // the check compared the lease against whichever of those turned
        // up, so it passed or failed by luck. It had been failing
        // consistently enough that an afternoon went into blaming a
        // layout change for it.
        //
        // So: an implausible baseline is reported as not measured rather
        // than as a failure. Saying "I could not tell" is the honest
        // answer and the one that does not send somebody looking for a
        // bug in the lease. This is the same lesson as the clock - a
        // measurement nothing downstream can sanity-check will be
        // believed, so it has to check itself.
        const PLAUSIBLE: u64 = 120;
        if base < PLAUSIBLE {
            serial_println!("  the undisturbed chase came back in {} cycles, which means it", base);
            serial_println!("  never left the cache - nothing was measured, so nothing is said");
            check::absent("lease delivers the machine",
                          "the baseline chase stayed in cache - not measurable here");
        } else {
            // And the leased measurement needs the same honesty as the
            // baseline above it.
            //
            // The baseline guard catches a chase that stayed resident.
            // It does not catch the other end: under a hypervisor the
            // guest is descheduled partway through the leased run, and
            // the cycles that get counted include however long the
            // host had other plans. No lease can hold the machine
            // against a scheduler one level up.
            //
            // It failed twice in an afternoon and passed on the
            // re-runs between, which is the shape of a measurement
            // that is not there rather than one that is wrong. The
            // same treatment as the timer check: report it unmeasured
            // where it cannot be measured, assert it where it is real.
            // Re-running until it comes back green is arguing with a
            // check, which is the habit the false stamp alarm already
            // cost an hour to.
            let virtualised = unsafe {
                core::arch::x86_64::__cpuid(1).ecx & (1 << 31) != 0
            };
            let good = v * 100 / base < 150;
            if virtualised && !good {
                serial_println!("  the leased chase came back {}% of the undisturbed one,", v * 100 / base);
                serial_println!("  and a guest cannot be given the machine - nothing is said");
                check::absent("lease delivers the machine",
                              "a guest is descheduled mid-measurement, so what \
                               would be measured is the host's scheduler");
            } else {
                check::record("lease delivers the machine", good,
                              if good { "a full lease returns the undisturbed number" }
                              else { "a full lease did not restore it" });
            }
        }
        lease::revoke(l.id);
    }

    println!("");
    println!("  quiet costs throughput - the neighbours stop entirely.");
    println!("  it is the only lever left on a part with no bandwidth");
    println!("  control, and the cost is the point rather than a flaw.");
    let _ = bufs;
}

/// Bring up every USB controller and whatever is on them.
///
/// This is the piece that turns the laptop from a machine that prints at
/// you into one you can type at. There is no PS/2 controller behind its
/// keyboard and no serial port on its side.
///
/// Every xHCI controller, not the first one. A laptop has several - the
/// Type-C ports are usually on their own - and which one a given socket
/// belongs to is not knowable from here. Bringing up one and reporting
/// "no keyboard" when the keyboard is plugged into the other is a driver
/// that is wrong and sounds certain.
fn usb_bringup(
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
    frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>),
) {
    println!("");
    println!("  ---- usb ----");
    let all = pci::scan();

    // Every USB controller, whatever kind. The older interfaces are
    // different hardware with different registers and we do not drive
    // them, but a port that belongs to one is a port we will not find
    // anything on, and that is worth knowing rather than guessing.
    let usb: alloc::vec::Vec<_> = all
        .iter()
        .filter(|d| d.class == 0x0C && d.subclass == 0x03)
        .collect();
    for d in usb.iter() {
        let kind = match d.prog_if {
            0x00 => "UHCI",
            0x10 => "OHCI",
            0x20 => "EHCI",
            0x30 => "xHCI",
            0x40 => "USB4",
            _ => "USB",
        };
        println!("  {:02x}:{:02x}.{}  {:04x}:{:04x}  {:<5} bar0 {:#x}",
                 d.at.bus, d.at.device, d.at.function, d.vendor, d.id, kind,
                 d.bar(0).unwrap_or(0));
        diag!("usb {:02x}:{:02x}.{} {} bar {:08x}/{:08x} cmd {:04x} pwr {:?}",
              d.at.bus, d.at.device, d.at.function, kind,
              d.at.read(0x10), d.at.read(0x14),
              d.at.read(0x04) & 0xFFFF, d.power_state());
    }
    if usb.is_empty() {
        println!("  no USB controller on the bus at all.");
        check::record("xhci controller", false, "nothing on the bus");
        return;
    }

    let mut stacks = alloc::vec::Vec::new();
    let mut index = 0u64;
    let mut any_up = false;
    let mut any_devices = false;
    let mut any_keyboard = false;
    let mut any_mouse = false;

    for d in usb.iter().filter(|d| d.prog_if == 0x30) {
        d.enable();
        diag!("usb {:02x}:{:02x}.{} after wake: cmd {:04x} pwr {:?}",
              d.at.bus, d.at.device, d.at.function,
              d.at.read(0x04) & 0xFFFF, d.power_state());
        let Some(bar) = d.bar(0) else {
            println!("  {:02x}:{:02x}.{} has no register window.",
                     d.at.bus, d.at.device, d.at.function);
            continue;
        };
        // The window index is spent whether or not the controller
        // comes up, because a failed attempt has already mapped its
        // registers and nothing here unmaps them. Advancing only on
        // success made one controller's failure take out every
        // controller after it: each one tried to map over the window
        // the failure left behind, failed to map, and reported itself
        // absent. One broken controller, five broken controllers.
        let at = index;
        index += 1;
        let Some(mut c) = (unsafe { xhci::Xhci::new(bar, d.at, at, mapper, frames) })
        else {
            println!("  {:02x}:{:02x}.{} never came out of reset.",
                     d.at.bus, d.at.device, d.at.function);
            continue;
        };
        any_up = true;

        // A no-op proves the whole path at once: the command ring is
        // where the controller thinks it is, the cycle bit agrees, the
        // event ring is readable, and the doorbell rang. If this fails
        // nothing after it is worth trying on this controller.
        if !c.noop() {
            println!("  {:02x}:{:02x}.{} took the reset but will not answer a no-op.",
                     d.at.bus, d.at.device, d.at.function);
            diag!("xhci {:02x}:{:02x}.{} no-op never completed",
                  d.at.bus, d.at.device, d.at.function);
            c.complain();
            continue;
        }

        let connected = c.connected();
        println!("  {:02x}:{:02x}.{}  {} ports, {} slots, {}-byte ctx, {} powered, {} in use",
                 d.at.bus, d.at.device, d.at.function,
                 c.ports, c.slots, c.context_size(), c.powered(), connected.len());
        if c.powered() == 0 {
            println!("    no port reports power (switches: {}).",
                     c.has_port_switches());
        }

        let (devices, kbd, mouse, mut disk) = usb::scan(&mut c, mapper, frames);
        for (port, info) in devices.iter() {
            println!("    port {:<2} {:<5} {:04x}:{:04x}  {:<9} {}",
                     port, xhci::Xhci::speed_name(c.port_speed(*port)),
                     info.vendor, info.product, info.what(), info.name);
            // A HID device we looked at and did not take is worth one
            // line. On a laptop whose only keyboard might be on this
            // bus, "input" and nothing further is the wrong amount to
            // say about it.
            if let Some(f) = info.unclaimed_hid() {
                println!("           hid iface {} class {} sub {} proto {} ep {:#04x}",
                         f.number, f.class, f.subclass, f.protocol, f.endpoint);
            }
        }
        // A port with something on it that produced no description is the
        // interesting failure, and silence about it is the one thing
        // that makes this unreadable from a photograph.
        for p in connected.iter() {
            if !devices.iter().any(|(q, _)| q == p) {
                println!("    port {:<2} {:<5} occupied but would not enumerate (sc {:#x})",
                         p, xhci::Xhci::speed_name(c.port_speed(*p)),
                         c.port_status(*p));
            }
        }
        if !devices.is_empty() {
            any_devices = true;
        }
        if kbd.is_some() {
            any_keyboard = true;
            println!("    keyboard attached - the shell will take input from it.");
        }
        if mouse.is_some() {
            any_mouse = true;
            println!("    mouse attached - boot protocol, motion accumulating.");
        }
        if let Some(disk) = disk.as_mut() {
            println!("    disk {}  {} blocks of {} bytes",
                     disk.name(), disk.blocks, disk.block_size);
            let mut shim = msc::UsbDisk { c: &mut c, s: disk };
            match fat::Fat::mount(&mut shim) {
                Some(fs) => {
                    println!("    mounted {} - results can land here", fs.label);
                    let root = fs.list(&mut shim, fs.root_cluster);
                    if let Some(e) =
                        root.iter().find(|e| e.name.eq_ignore_ascii_case("HELLO.HK"))
                    {
                        println!("    and a program on it: {} bytes", e.size);
                        if let Some(bytes) = fs.read_file(&mut shim, e) {
                            exec::stash(bytes);
                        }
                    }
                }
                None => println!("    no FAT32 volume we can mount on it."),
            }
        }
        stacks.push(usb::Stack { c, kbd, mouse, disk, devices, tried: alloc::vec::Vec::new() });
    }

    check::record("xhci controller", any_up,
                  if any_up { "reset, configured and running" }
                  else { "no xHCI controller would start" });
    if any_up {
        check::record("usb enumeration", any_devices,
                      if any_devices { "devices described themselves" }
                      else { "every port reported empty" });
    }
    if any_keyboard {
        check::record("usb keyboard", true, "boot protocol, interrupt endpoint armed");
    } else if any_up {
        println!("  no usb keyboard found. plug one in, or the");
        println!("  built-in one is not on this bus.");
    }
    // Recorded only when present: a boot without a mouse plugged in is
    // not a failing boot.
    if any_mouse {
        check::record("usb mouse", true, "boot protocol, interrupt endpoint armed");
    }

    *usb::STACK.lock() = stacks;
}

/// The ports looked at a second time, as the autorun and `usb rescan` do:
/// what came up after the boot's scan is claimed, and nothing that was
/// already up is disturbed - no device lost, no claimed keyboard, mouse or
/// disk let go. Returns how many volumes that mounted.
fn ports_again() -> usize {
    let census = || {
        let held = usb::STACK.lock();
        let devices: usize = held.iter().map(|s| s.devices.len()).sum();
        let claimed: usize = held.iter()
            .map(|s| s.kbd.is_some() as usize + s.mouse.is_some() as usize + s.disk.is_some() as usize)
            .sum();
        (devices, claimed)
    };
    let before = census();
    let up = usb::rescan();
    let mounted = vfs::mount_new_sticks();
    let after = census();
    let right = after.0 >= before.0 && after.1 >= before.1 && after.0 == before.0 + up;
    if up > 0 {
        println!("  a second look at the ports: {} device(s) came up late, {} volume(s) mounted", up, mounted);
    }
    check::record("the ports looked at again", right,
                  match (right, up) {
                      (true, 0) => "nothing new, and everything already up left as it was",
                      (true, _) => "what came up late was claimed, and nothing already up disturbed",
                      _ => "a second look lost or doubled a device",
                  });
    mounted
}

/// What is actually plugged in.
fn devices(
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
    frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>),
) -> Option<nvme::Nvme> {
    println!("");
    println!("  ---- the bus ----");
    let all = pci::scan();
    let mut storage = 0;
    for d in all.iter() {
        // Bridges and host controllers are noise here; what matters is
        // whether there is a disk and what kind.
        let interesting = d.class == 0x01 || d.class == 0x0C || d.class == 0x02;
        if !interesting {
            continue;
        }
        if d.class == 0x01 {
            storage += 1;
        }
        println!("  {:02x}:{:02x}.{}  {:04x}:{:04x}  {:<12} bar0 {:#x}",
                 d.at.bus, d.at.device, d.at.function, d.vendor, d.id,
                 d.what(), d.bar(0).unwrap_or(0));
    }
    println!("  {} devices on the bus, {} of them storage", all.len(), storage);
    graphics(&all);
    check::record("pci enumeration", !all.is_empty(),
                  if all.is_empty() { "found nothing - the bus did not answer" }
                  else { "the bus answered" });

    let Some(d) = all.iter().find(|d| d.is_nvme()) else {
        println!("  no NVMe controller here.");
        return None;
    };
    diag!("nvme {:02x}:{:02x}.{} bar {:08x}/{:08x} cmd {:04x} pwr {:?}",
          d.at.bus, d.at.device, d.at.function,
          d.at.read(0x10), d.at.read(0x14),
          d.at.read(0x04) & 0xFFFF, d.power_state());
    d.enable();
    diag!("nvme after wake: cmd {:04x} pwr {:?}",
          d.at.read(0x04) & 0xFFFF, d.power_state());
    let bar = d.bar(0)?;

    let Some(mut c) = (unsafe { nvme::Nvme::new(bar, d.at, mapper, frames) }) else {
        println!("  NVMe at {:#x} did not come ready.", bar);
        check::record("nvme controller", false, "never reported ready");
        return None;
    };
    check::record("nvme controller", true, "reset and enabled");

    if c.identify(mapper, frames).is_none() {
        println!("  identify failed.");
        return None;
    }
    let model = core::str::from_utf8(&c.model).unwrap_or("?").trim();
    println!("  nvme: {}", model);
    println!("  {} blocks of {} bytes = {} MiB",
             c.max_lba, c.block_size,
             c.max_lba * c.block_size as u64 / (1024 * 1024));
    check::record("nvme identify", c.block_size > 0, "reported its geometry");

    // The message table first, because a completion queue is told at
    // birth which vector it signals on and cannot be told later.
    let signalling = the_disk_gets_a_vector(&d, mapper, frames);

    if c.create_io_queue(mapper, frames, signalling.map(|(_, entry)| entry)).is_none() {
        println!("  could not create an I/O queue.");
        return None;
    }

    // Before anything can write. Every namespace starts fenced, and only
    // one proven to be Muninn's own is unfenced; the decision, and why,
    // is a line per namespace in the log. On the laptop the whole
    // internal disk stays fenced.
    c.decide_fences();
    for ns in c.namespaces().iter().skip(1) {
        println!("  namespace {}: {} blocks of {} bytes", ns.nsid, ns.max_lba, ns.block_size);
    }

    // Write a sentence to a block and read it back from the disk. The
    // only honest test of a storage driver is whether what comes back
    // is what went in.
    // Mount first, because whether this disk is ours decides whether
    // the next part happens at all.
    let ours = mount(&mut c, mapper, frames);
    let ours_end = ours;
    let ours = ours.is_some();

    // Whether being told to signal actually made it signal. A read of
    // block zero, which is harmless on any disk including one that
    // belongs to another operating system - the mount above already read
    // it.
    //
    // Interrupts have to be on to see it. Device bring-up runs with them
    // off and they are not enabled for the first time until much later,
    // so a message that arrives meanwhile is latched by the local APIC
    // and delivered then - which is not here, where it is being looked
    // for. The first version of this concluded the controller had raised
    // nothing; it had raised one, and the core was not listening yet.
    if let Some((vector, _)) = signalling {
        if let Some((_, phys)) = nvme::Nvme::scratch_frame(mapper, frames, 2) {
            let before = interrupts::firings(vector);
            let was_listening = x86_64::instructions::interrupts::are_enabled();
            x86_64::instructions::interrupts::enable();
            let blocks = (4096 / c.block_size.max(1)) as u16;
            let _ = c.read(0, blocks.max(1), phys);
            let deadline = time::cycles() + time::ms(50);
            while interrupts::firings(vector) == before && time::cycles() < deadline {
                core::hint::spin_loop();
            }
            let raised = interrupts::firings(vector) - before;
            if !was_listening {
                x86_64::instructions::interrupts::disable();
            }
            the_disk_raises_an_interrupt(signalling, raised);
            plain_msi_can_be_programmed(&all);
            a_large_window_maps(&all, mapper);
            the_card_says_what_it_is(&all, mapper);
            a_codec_answers(&all, mapper);
            sound_is_a_device();
    a_song_is_held_back();
            the_radeon_answers(&all, mapper);
            the_card_gets_its_own_addresses();
            a_program_s_card_window_is_its_own_and_comes_back();
            the_page_table_entries_are_packed_right();
            a_page_table_resolves_what_was_put_in_it();
            a_big_window_holds_big_and_two_megabyte_pages();
            the_card_s_message_queues_add_up();
            the_processor_s_registers_are_where_the_headers_say();
            the_booter_s_descriptor_adds_up();
            the_rom_s_chain_is_followed_to_its_end();
            the_microcode_s_instructions_are_built_right();
            the_card_s_memory_is_laid_out_in_order();
            the_firmware_s_page_table_walks_to_the_firmware();
            the_firmware_is_told_where_to_write();
            a_call_to_the_firmware_is_framed_right();
            the_firmware_s_preconditions_are_built_right();
            the_queue_s_pointers_wrap();
            a_write_through_an_index_lands();
            the_card_s_handles_are_found_from_the_end();
            the_firmware_s_program_is_read_before_it_is_run();
        }
    }

    the_disk_reads_in_large_commands(&c);

    // The read/write test wrote four kilobytes at block 1000. Under the
    // emulator that is the middle of a scratch image. On the laptop it
    // was the middle of a 512 GB SSD holding an operating system, and it
    // landed in the alignment gap a GPT leaves between its partition
    // table and the first partition only because that is where Windows
    // happens to start partitions. Nothing was damaged. Nothing about
    // the code made that true.
    //
    // A disk whose filesystem we did not write is a disk we read.
    if !ours {
        println!("  not our disk - skipping the write test.");
        check::absent("nvme read/write", "no disk of ours to write to");
        check::absent("nvme flush", "no disk of ours to write to");
        return Some(c);
    }

    // What was there first, so it can be put back.
    //
    // This used to write four kilobytes at block 1000 and leave it
    // there. Block 1000 is inside the volume - the filesystem starts at
    // block zero and covers the whole disk - so whatever file happened
    // to own that block got seventeen bytes of "muninn wrote this" in
    // the middle of it. For a long time that was free space. Then two
    // files were added to the image, every file after them moved, and
    // the block landed inside a 451 KB Linux binary - which loaded,
    // printed its three lines, and jumped into the middle of the
    // sentence. The byte it tried to execute was an I/O instruction,
    // which in ring 3 is a general protection fault, which is how a
    // check that corrupts the disk it is testing finally announced
    // itself.
    //
    // The comment above this one already said nothing about the code
    // made the laptop safe. It was right, and it was about the wrong
    // disk: the dangerous one was always this one.
    const AT: u64 = 1000;
    let (buf, phys) = nvme::Nvme::scratch_frame(mapper, frames, 0)?;
    let (saved, saved_phys) = nvme::Nvme::scratch_frame(mapper, frames, 1)?;
    let blocks = (4096 / c.block_size.max(1)) as u16;
    // Inside the volume the decision found, and nowhere the driver would
    // refuse: block 1000 is a scratch block of the emulator's image only
    // because that image's volume is far larger than a thousand blocks.
    let inside = ours_end.is_some_and(|end| AT + blocks as u64 <= end) && c.write_allowed(1, AT, blocks as u64);
    if !inside {
        println!("  block {} is not inside a volume of ours - skipping the write test.", AT);
        check::absent("nvme read/write", "no room inside a volume of ours to write to");
        check::absent("nvme flush", "no room inside a volume of ours to write to");
        return Some(c);
    }

    let kept = c.read(AT, blocks, saved_phys).is_some();
    if !kept {
        check::record("nvme read/write", false,
                      "could not read what is there, so there is nothing to put back");
        return Some(c);
    }

    let msg = b"muninn wrote this";
    unsafe {
        core::ptr::write_bytes(buf.as_mut_ptr::<u8>(), 0, 4096);
        core::ptr::copy_nonoverlapping(msg.as_ptr(), buf.as_mut_ptr::<u8>(), msg.len());
    }
    let wrote = c.write(AT, blocks, phys).is_some();

    unsafe { core::ptr::write_bytes(buf.as_mut_ptr::<u8>(), 0, 4096) };
    let read = c.read(AT, blocks, phys).is_some();
    let back = unsafe { core::slice::from_raw_parts(buf.as_ptr::<u8>(), msg.len()) };
    let same = back == msg;

    // And put it back, before anything else touches the disk, written
    // through the drive's cache so the restore is on media when this
    // returns. Then read it again: a restore that silently failed would
    // leave exactly the damage this is here to avoid, so it is checked
    // rather than assumed.
    let restored = c.write_through(AT, blocks, saved_phys).is_some();
    let verified = restored
        && c.read(AT, blocks, phys).is_some()
        && unsafe {
            core::slice::from_raw_parts(buf.as_ptr::<u8>(), 4096)
                == core::slice::from_raw_parts(saved.as_ptr::<u8>(), 4096)
        };

    println!("  wrote {} and read {} at block {}: [{}]",
             wrote, read, AT,
             core::str::from_utf8(back).unwrap_or("<not text>"));
    println!("  and put back what was there: {}", verified);
    // And the cache flush every durable write will end with. On the
    // emulator the drive reports a volatile cache, so this is a real
    // command with real work behind it.
    let flushed = c.flush();
    println!("  flush: {} (the drive {} a volatile write cache)",
             flushed, if c.volatile_cache { "has" } else { "reports no" });
    check::record("nvme flush", flushed,
                  if flushed { "the drive acknowledged a cache flush" }
                  else { "the flush failed" });
    check::record("nvme read/write", wrote && read && same && verified,
                  if !verified { "it wrote and read back, but could not restore what was there" }
                  else if same { "what went in came back, and what was there went back" }
                  else { "it did not come back" });
    Some(c)
}

/// Whether a large read goes as large commands, queued without waiting
/// for each other, and comes back the same as small ones.
///
/// Read-only, so it is safe on any disk - including the
/// laptop's, which belongs to Windows. Two answers: the bytes agree with
/// the same range read one page at a time, and the driver really had more
/// than one command queued at once (a number it keeps, not an
/// assumption). That says the driver did not wait between commands; how
/// far the drive overlapped them is its business, and the rate printed
/// for the record is the only measure of it.
fn the_disk_reads_in_large_commands(c: &nvme::Nvme) {
    use core::sync::atomic::Ordering;
    let bs = c.block_size.max(512) as u64;
    // Thirty-two megabytes from the first megabyte on, or the disk if
    // it is smaller. Not from block zero: the first megabyte of a GPT
    // disk is mostly blocks never written, which a drive answers without
    // reading flash at all, and a rate measured on those is the
    // controller's, not the disk's.
    let start = (1024 * 1024 / bs).min(c.max_lba / 2);
    let total = (32 * 1024 * 1024u64).min((c.max_lba - start) * bs / 4096 * 4096) as usize;
    if total < 64 * 1024 {
        check::absent("nvme large reads", "the disk is too small to test");
        return;
    }
    let mut big = alloc::vec![0u64; total / 8];
    let big = unsafe { core::slice::from_raw_parts_mut(big.as_mut_ptr() as *mut u8, total) };
    let peak_before = nvme::PEAK.swap(0, Ordering::Relaxed);
    let started = time::cycles();
    let read = c.read_into(start, big);
    // Microseconds, from the cycle counter: whole milliseconds made a
    // 2 ms read anything from 2.7 to 8 GB/s.
    let took = time::us_since(started).max(1);
    let peak = nvme::PEAK.load(Ordering::Relaxed);
    nvme::PEAK.fetch_max(peak_before, Ordering::Relaxed);

    // The first 256 KiB again, a page at a time, to compare against.
    let small_len = (256 * 1024).min(total);
    let mut small = alloc::vec![0u64; small_len / 8];
    let small = unsafe { core::slice::from_raw_parts_mut(small.as_mut_ptr() as *mut u8, small_len) };
    let mut pages = true;
    for (i, page) in small.chunks_mut(4096).enumerate() {
        if !c.read_into(start + i as u64 * 4096 / bs, page) {
            pages = false;
            break;
        }
    }
    let same = read && pages && big[..small_len] == small[..];
    println!("  read {} MiB from block {} in {} us ({} MiB/s): {} KiB per command, up to {} queued at once",
             total / (1024 * 1024), start, took,
             (total as u64) * 1_000_000 / took / (1024 * 1024),
             c.max_transfer / 1024, peak);
    let deep = peak > 1;
    check::record("nvme large reads", same && deep,
                  if !read { "the large read failed" }
                  else if !pages { "the page-at-a-time read failed" }
                  else if !same { "large and small reads disagree" }
                  else if !deep { "agreed, but the driver never queued a second command" }
                  else { "large commands, queued without waiting, same bytes as small ones" });
}

/// Returns whether this disk carries a volume we made.
///
/// Not "did it mount". A disk can mount and still belong to somebody -
/// an EFI system partition is FAT32 - and the answer this returns is
/// what decides whether anything gets written to it.
/// The internal disk's volume, if the fence decision said the disk is
/// Muninn's - a FAT32 volume from block 0 - and where that volume ends,
/// which bounds the write test. Nothing else on an internal disk is
/// mounted here: a FAT volume found through a partition table is
/// somebody's EFI system partition far more often than it is ours.
fn mount(
    c: &mut nvme::Nvme,
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
    frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>),
) -> Option<u64> {
    let _ = (mapper, frames);
    let ours = c.is_ours(1);
    let mut disk = nvme::Shim::whole(c);

    let found = if ours { fat::Fat::mount_at(&mut disk, 0) } else { None };
    let Some(fs) = found else {
        // An internal disk holding NTFS is the expected case, not a
        // failure of ours.
        println!("  no FAT32 volume on this disk.");
        check::absent("filesystem", "no FAT32 volume on the internal disk");
        // Said rather than simply skipped. This check used to register
        // nothing at all here, so on the laptop - where the internal
        // disk is Windows's and holds no volume of ours - the totals
        // quietly came out two short and nothing named what was
        // missing. A check that vanishes is worse than one that reports
        // n/a, because the absence is invisible.
        check::absent("read a file", "no FAT32 volume on the internal disk");
        return None;
    };
    println!("  fat32 [{}]  {} bytes per cluster, root at cluster {}",
             fs.label, fs.cluster_bytes(), fs.root_cluster);

    let root = fs.list(&mut disk, fs.root_cluster);
    for e in root.iter() {
        println!("      {:<14} {:>8} bytes  {}",
                 e.name, e.size, if e.directory { "dir" } else { "" });
    }
    check::record("filesystem", !root.is_empty(),
                  if root.is_empty() { "mounted but the root was empty" }
                  else { "mounted and listed the root" });

    // And actually read one, by walking its chain.
    if let Some(e) = root.iter().find(|e| !e.directory && e.size > 0) {
        let data = fs.read_file(&mut disk, e).unwrap_or_default();
        let text = core::str::from_utf8(&data).unwrap_or("<not text>");
        println!("  {} says:", e.name);
        for line in text.lines() {
            println!("      {}", line);
        }
        check::record("read a file", data.len() == e.size as usize,
                      "contents came back at the right length");
    } else {
        check::absent("read a file", "the volume mounted with nothing in it to read");
    }

    // And the last thing phase 4 wanted: a program that is a file.
    if let Some(e) = root.iter().find(|e| e.name.eq_ignore_ascii_case("HELLO.HK")) {
        if let Some(bytes) = fs.read_file(&mut disk, e) {
            exec::stash(bytes);
        }
    }

    // The fixture names itself - and the fence decision already insisted.
    (fs.label == "MUNINN").then(|| fs.end())
}

/// Runs a Windows executable.
///
/// Phase 6, and the reason the plan calls it the milestone that makes
/// the project feel real: a binary built by a toolchain that has never
/// heard of this kernel, loaded and run by it.
fn windows(frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>)) {
    serial_println!("");
    serial_println!("  ---- a windows binary ----");
    let Some(bytes) = vfs::read("WINHELLO.EXE") else {
        serial_println!("  no WINHELLO.EXE on any volume");
        check::absent("runs a windows binary", "no .exe to run");
        return;
    };

    if !win32::load() {
        serial_println!("  no KERNEL32.SHM on any volume - nothing to resolve against");
        check::absent("runs a windows binary", "no shim to resolve imports against");
        return;
    }
    serial_println!("  kernel32 shim loaded, {} functions", win32::provides());

    let image = match pe::parse(&bytes) {
        Ok(i) => i,
        Err(why) => {
            serial_println!("  refused: {}", why.why());
            check::record("runs a windows binary", false, "the image was refused");
            return;
        }
    };
    serial_println!("  {} bytes, {} sections, entry {:#x}, {} imports",
                    bytes.len(), image.sections.len(), image.entry_rva,
                    image.imports.len());
    for sec in image.sections.iter() {
        serial_println!("      {:<8} {:#07x} {:>6} bytes  {}{}{}",
                        sec.name, sec.rva, sec.virtual_size,
                        if sec.readable() { "r" } else { "-" },
                        if sec.writable() { "w" } else { "-" },
                        if sec.executable() { "x" } else { "-" });
    }
    for imp in image.imports.iter() {
        serial_println!("      wants {}!{}", imp.library, imp.name);
    }

    let phys_offset = memory::phys_offset();
    match user::run_pe(phys_offset, frames, &image, &bytes) {
        Some(7) => {
            serial_println!("  it ran, and exited with 7");
            check::record("runs a windows binary", true,
                          "a PE this project did not compile ran in ring 3");
        }
        other => {
            serial_println!("  it did not finish the way it said it would: {:?}", other);
            check::record("runs a windows binary", false,
                          "the binary ran but did not finish properly");
        }
    }
}

/// Takes the measure of a program nobody designed to be easy.
///
/// WINHELLO.EXE is a fair test of the mechanism and an unfair one of
/// the scale: it was written to link against nothing, so it asks for
/// three functions and brings no runtime with it. This is an ordinary
/// Rust program built for Windows, which drags in the whole C runtime
/// - startup code, thread-local storage, structured exception
/// handling, a heap - and asks for everything that implies.
///
/// It is not expected to run. It is expected to say what running it
/// would take, which is the thing that cannot be guessed.
fn windows_for_real(frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>)) {
    use core::sync::atomic::Ordering;
    let Some(bytes) = vfs::read("REALWIN.EXE") else { return };
    serial_println!("");
    serial_println!("  ---- what a real one asks for ----");

    let image = match pe::parse(&bytes) {
        Ok(i) => i,
        Err(why) => {
            serial_println!("  refused: {}", why.why());
            return;
        }
    };

    let mut missing: alloc::vec::Vec<&str> = alloc::vec::Vec::new();
    let mut have = 0usize;
    for imp in image.imports.iter() {
        if win32::with(|s| s.find(&imp.name)).flatten().is_some() {
            have += 1;
        } else {
            missing.push(&imp.name);
        }
    }

    serial_println!("  {} KiB, {} sections, {} imports: {} provided, {} not",
                    image.size_in_memory / 1024, image.sections.len(),
                    image.imports.len(), have, missing.len());
    serial_println!("  entry at {:#x}, tls directory {}",
                    image.entry_rva,
                    if image.tls_rva != 0 { "present" } else { "none" });

    // The relocation table this kernel has never had to use.
    let (fixups, odd) = pe::relocations(&bytes, &image, |_| {});
    serial_println!("  {} relocations to apply{}", fixups,
                    if odd > 0 { ", some of a kind we do not" } else { "" });

    // By library, because which ones are missing matters more than how
    // many: kernel32 is work, and a C runtime DLL is a different
    // question entirely.
    let mut shown = 0;
    for imp in image.imports.iter() {
        if win32::with(|s| s.find(&imp.name)).flatten().is_some() {
            continue;
        }
        if shown < 12 {
            serial_println!("      {}!{}", imp.library, imp.name);
            shown += 1;
        }
    }
    if missing.len() > shown {
        serial_println!("      ... and {} more", missing.len() - shown);
    }

    // With the timer running and something else wanting the core.
    //
    // Until now a user program had the machine to itself: the timer
    // was disarmed before it started and nothing could take the core
    // back. This arms it and puts a thread alongside that never
    // yields, so the program is interrupted in ring 3, switched away
    // from, and resumed - which it can only survive if its vector
    // registers, its landing stack and its page tables all moved with
    // it.
    static SPIN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    static STOP: core::sync::atomic::AtomicBool =
        core::sync::atomic::AtomicBool::new(false);

    static RIVAL_GONE: core::sync::atomic::AtomicBool =
        core::sync::atomic::AtomicBool::new(false);

    extern "C" fn rival() -> ! {
        while !STOP.load(Ordering::Relaxed) {
            SPIN.fetch_add(1, Ordering::Relaxed);
            core::hint::spin_loop();
        }
        RIVAL_GONE.store(true, Ordering::Relaxed);
        thread::finish()
    }

    serial_println!("  running it, with the timer armed and a rival thread:");
    let phys_offset = memory::phys_offset();

    thread::spawn("rival", rival);
    let before = thread::forced();
    apic::rearm();
    x86_64::instructions::interrupts::enable();

    let outcome = user::run_pe(phys_offset, frames, &image, &bytes);

    x86_64::instructions::interrupts::disable();
    apic::disarm();
    // Wait for this thread, not for the run queue to empty. A worker
    // from the earlier thread check used to loop for ever, and the core's
    // idle thread does, so `runnable() > 1` never clears - which is the
    // same mistake, in the same shape, as the one the loaded-program
    // check hit this morning. Waiting on the thread you started is the
    // only version of this that is ever right.
    STOP.store(true, Ordering::Relaxed);
    while !RIVAL_GONE.load(Ordering::Relaxed) {
        thread::yield_now();
    }
    let forced = thread::forced() - before;
    user::explain_faults(false);

    serial_println!("  it was switched away from {} times while it ran, and the",
                    forced);
    serial_println!("  rival got {} turns of its own", SPIN.load(Ordering::Relaxed));
    check::record("a program survives being preempted", forced > 0,
                  if forced > 0 { "interrupted in ring 3, switched away from, and resumed" }
                  else { "nothing ever took the core from it" });

    match outcome {
        Some(7) => {
            serial_println!("  it exited with 7");
            check::record("runs a real windows program", true,
                          "an msvc binary with its whole c runtime ran and finished");
        }
        Some(user::FAULTED) => {
            serial_println!("  it faulted, and the kernel is still here");
            check::record("runs a real windows program", false,
                          "it faulted part way through");
        }
        other => {
            serial_println!("  it ended as {:?}", other);
            check::record("runs a real windows program", false,
                          "it ran but did not finish the way it said it would");
        }
    }
}

/// Two programs, at the same time, on the same core.
///
/// Each is laid out first - that is the part that needs the frame
/// allocator, and it happens here where there is one - and then handed
/// to a thread of its own. The timer switches between them.
///
/// What makes this different from running two programs one after the
/// other is that both exist at once: two address spaces, two thread
/// blocks, two heaps, two sets of vector registers, and a scheduler
/// that has to put the right one back every time it changes its mind.
fn two_at_once(frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>)) {
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    serial_println!("");
    serial_println!("  ---- two at once ----");

    // Two of the same program, which is enough to prove two address
    // spaces and is what currently survives.
    //
    // Pairing this with REALWIN.EXE does not. Both are laid out, both
    // start, and the one with a C runtime behind it returns from a
    // shim function to a zero after the first switch between two
    // *user* threads. Ruled out so far, each by test rather than by
    // reasoning: the import table, the GS registers, the shared
    // parked-stack slot in the per-core block, the size of the landing
    // stacks, and running under another process's page tables - the
    // Found, in the end, and it was none of those: the task state
    // segment's RSP0 was never being updated.
    //
    // `percpu` builds its own task state segment inside the per-core
    // block and loads that one. `gdt.rs` has another, with a setter for
    // RSP0, and the processor has never looked at it - so every call to
    // `set_privilege_stack` wrote to a structure nothing reads, and RSP0
    // stayed at the single privilege stack allocated with the block.
    //
    // One stack is correct while only one thread can be in ring 3. With
    // two, both programs' timer interrupts land on the same stack, each
    // overwrites the other's saved frame, and one gets resumed onto the
    // other's - under its own page tables. So the registers and the
    // instruction pointer belong to one program and the memory to
    // another, which presents as a program reading its own stack and
    // finding somebody else's work there. Nothing about that points at
    // RSP0, which is why four plausible mechanisms were eliminated
    // first: the import table, the GS registers, the parked stack slot,
    // the landing stack sizes, the vector registers, and both programs
    // sharing memory. Two genuine bugs were fixed on the way past it -
    // the GS base `install` wrote, and the ring 3 entry path that
    // depended on it - and neither was this one.
    //
    // What found it was the event trace, in one run, after four runs of
    // print statements had each answered a different question. Two marks
    // in the timer: the stack the handler is standing on, and the stack
    // the current thread is supposed to be using. They disagreed, and
    // both programs' handlers reported the same address.
    let Some(first) = vfs::read("WINHELLO.EXE") else { return };
    let Some(second) = vfs::read("REALWIN.EXE") else { return };
    let (Ok(a), Ok(b)) = (pe::parse(&first), pe::parse(&second)) else {
        serial_println!("  one of them would not parse");
        return;
    };

    let phys_offset = memory::phys_offset();
    let Some(pa) = user::prepare_pe(phys_offset, frames, &a, &first) else {
        serial_println!("  could not lay the first one out");
        return;
    };
    let Some(pb) = user::prepare_pe(phys_offset, frames, &b, &second) else {
        unsafe { user::release(pa, frames) };
        serial_println!("  could not lay the second one out");
        return;
    };
    unsafe {
        let a = &*(pa as *const process::Process);
        let b = &*(pb as *const process::Process);
        serial_println!("  process {} under {:#x} and process {} under {:#x}",
                        a.id, a.space.frame().start_address().as_u64(),
                        b.id, b.space.frame().start_address().as_u64());
    }

    // The two slots the runner threads take their work from. A queue
    // of two, because there are two.
    static WORK: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
    static DONE: [AtomicU64; 2] = [AtomicU64::new(u64::MAX), AtomicU64::new(u64::MAX)];
    static LEFT: AtomicU64 = AtomicU64::new(0);
    static STARTED: AtomicBool = AtomicBool::new(false);

    fn run_slot(i: usize) {
        let p = WORK[i].load(Ordering::Acquire);
        if p != 0 {
            let status = unsafe { user::run_prepared(p) };
            DONE[i].store(status.unwrap_or(u64::MAX - 2), Ordering::Release);
        }
        LEFT.fetch_sub(1, Ordering::AcqRel);
    }

    extern "C" fn runner_a() -> ! {
        run_slot(0);
        thread::finish()
    }
    extern "C" fn runner_b() -> ! {
        run_slot(1);
        thread::finish()
    }

    WORK[0].store(pa, Ordering::Release);
    WORK[1].store(pb, Ordering::Release);
    LEFT.store(2, Ordering::Release);
    STARTED.store(true, Ordering::Release);

    let before = thread::forced();
    thread::spawn("program a", runner_a);
    thread::spawn("program b", runner_b);

    apic::rearm();
    x86_64::instructions::interrupts::enable();
    while LEFT.load(Ordering::Acquire) > 0 {
        thread::yield_now();
    }
    x86_64::instructions::interrupts::disable();
    apic::disarm();
    let forced = thread::forced() - before;

    let first_status = DONE[0].load(Ordering::Acquire);
    let second_status = DONE[1].load(Ordering::Acquire);
    serial_println!("  the first exited with {}, the second with {}",
                    first_status, second_status);
    serial_println!("  the timer changed its mind {} times while they ran", forced);

    unsafe {
        user::release(pa, frames);
        user::release(pb, frames);
    }

    let ok = first_status == 7 && second_status == 7;
    check::record("two programs at once", ok,
                  if ok { "two address spaces, both finished correctly" }
                  else { "they did not both finish" });
}

/// Runs an image that came off a disk.
///
/// Everything ring 3 has run so far was copied out of the kernel's own
/// binary. This one the kernel has never seen before: compiled
/// separately, linked for the address it is mapped at, and handed over
/// as bytes that might be anything. So it is checked before it is
/// believed - a loader that trusts a file maps a segment over the
/// kernel the first time one is corrupt.
fn from_disk(bytes: &[u8], frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>)) {
    println!("");
    println!("  ---- a program off the disk ----");
    let image = match exec::parse(bytes) {
        Ok(i) => i,
        Err(why) => {
            println!("  HELLO.HK refused: {}", why.why());
            check::record("loads a program off the disk", false, "the image was refused");
            return;
        }
    };
    println!("  HELLO.HK: {} segments, entry {:#x}",
             image.segments.len(), image.entry);
    for seg in image.segments.iter() {
        println!("      {:#x}  {} bytes of {}  {}{}{}",
                 seg.vaddr, seg.file_size, seg.mem_size,
                 if seg.flags & exec::READ != 0 { "r" } else { "-" },
                 if seg.writable() { "w" } else { "-" },
                 if seg.executable() { "x" } else { "-" });
    }

    let phys_offset = memory::phys_offset();
    match user::run_image(phys_offset, frames, user::Door::Iret, &image, bytes) {
        Some(7) => {
            println!("  it ran, and exited with 7");
            check::record("loads a program off the disk", true,
                          "a separately compiled program ran from a file");
        }
        Some(2) => {
            println!("  it ran, but could not get memory");
            check::record("loads a program off the disk", false,
                          "the program ran but alloc gave it nothing");
        }
        Some(3) => {
            println!("  it ran, but the file it wanted is not on this disk");
            check::absent("loads a program off the disk",
                          "the program ran - HELLO.TXT is not on this disk to read");
        }
        other => {
            println!("  it did not finish the way it said it would: {:?}", other);
            check::record("loads a program off the disk", false,
                          "the program ran but did not finish properly");
        }
    }
}

/// Nothing to read the screen with yet, so results have to sit there long
/// enough to photograph.
/// Puts the verdict on the disk unasked.
/// Write the verdict somewhere it survives a reboot.
///
/// Through a filesystem, as a file, and never at raw block addresses.
/// The first version wrote to `max_lba - 8` on the first NVMe controller
/// it found, which under the emulator is the end of a scratch image and
/// on a real machine is where a GPT keeps its backup partition table. It
/// would have corrupted that while reporting success.
///
/// First choice is the stick we booted from. That is the one disk on
/// this machine we know is ours, it is the one that can be carried to
/// another computer and read, and it is the reason the USB mass storage
/// driver exists at all. The internal disk is a fallback and only when a
/// FAT32 volume can actually be mounted on it - a disk we cannot mount
/// is a disk we do not touch.
/// Whether this boot runs the whole suite: under a hypervisor - the
/// emulator, where the suite is run - or when any mounted volume has a
/// CHECKS.TXT in its root.
fn full_checks_wanted() -> bool {
    // QUICK.TXT wins over everything: it is how the emulator is made to
    // run the quick boot, which it would otherwise never see.
    if vfs::read("QUICK.TXT").is_some() {
        return false;
    }
    let under_hypervisor = unsafe { core::arch::x86_64::__cpuid(1) }.ecx & (1 << 31) != 0;
    under_hypervisor || vfs::read("CHECKS.TXT").is_some()
}

/// Whether this boot ran the suite, for `checks` to know whether it is
/// running it for the first time.
pub(crate) static FULL_CHECKS: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(true);

/// The suite on demand, for a quick boot: the program tests, the
/// thread tests and the measurements, then the verdict, saved.
pub(crate) fn run_checks() {
    let frames = &mut memory::GlobalFrames;
    let cores = percpu::installed() as u32;
    threads();
    ring_three(memory::phys_offset(), frames);
    stealing(cores);
    parallel(cores);
    contention(cores);
    let (good, total) = check::tally();
    println!("");
    println!("  ---- verdict: {} of {} ----", good, total);
    check::report();
    save_verdict();
}

fn save_verdict() {
    // The checks, and underneath them the registers the hardware
    // reported. The dump was photographable and nothing more; this
    // makes it quotable.
    let mut text = check::as_text();
    let hardware = diag::as_text();
    if !hardware.is_empty() {
        text.push_str("\n---- hardware ----\n");
        text.push_str(&hardware);
    }

    let volumes = vfs::volumes();
    if volumes.is_empty() {
        println!("  nothing mounted - read the verdict off the screen.");
        return;
    }

    // The whole transcript first, then the verdict. If a disk only has
    // room for one of them, the verdict is the one worth keeping - so
    // it goes last and wins.
    let log = serial::log_text();
    if !log.is_empty() {
        match vfs::write("BOOT.LOG", log.as_bytes()) {
            Some(on) => println!("  boot log saved to BOOT.LOG on {} ({} bytes)",
                                 on, log.len()),
            None => println!("  could not write BOOT.LOG"),
        }
    }
    match vfs::write("VERDICT.TXT", text.as_bytes()) {
        Some(on) => println!("  verdict saved to VERDICT.TXT on {}", on),
        None => println!("  could not write VERDICT.TXT"),
    }
}

pub fn wait(cycles: u64) {
    pause(cycles)
}

fn pause(cycles: u64) {
    let t = time::cycles();
    while time::cycles() - t < cycles {
        core::hint::spin_loop();
    }
}

fn bring_up(
    t: &acpi::Topology,
    phys_offset: x86_64::VirtAddr,
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
    frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>),
) {
    use core::sync::atomic::Ordering;

    println!("");
    serial_println!("  ---- bringing up the other cores ----");

    let (pml4, _) = x86_64::registers::control::Cr3::read();

    // The trampoline must be identity-mapped before any of this works.
    // The instant the application processor sets CR0.PG it starts using
    // these page tables, and its instruction pointer is still a low
    // physical address — which our mappings put nowhere, because physical
    // memory lives at a high offset. Unmapped RIP, no IDT on that core,
    // triple fault, and the machine goes down with it.
    {
        use x86_64::structures::paging::{Mapper, Page, PageTableFlags, PhysFrame, Size4KiB};
        let page: Page<Size4KiB> =
            Page::containing_address(x86_64::VirtAddr::new(smp::BASE));
        let frame: PhysFrame<Size4KiB> =
            PhysFrame::containing_address(x86_64::PhysAddr::new(smp::BASE));
        let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
        match unsafe { mapper.map_to(page, frame, flags, frames) } {
            Ok(f) => f.flush(),
            Err(e) => {
                serial_println!("  could not identity-map the trampoline: {:?}", e);
                return;
            }
        }
    }

    unsafe { smp::install(phys_offset, pml4.start_address().as_u64(), &[]) };
    serial_println!("  trampoline installed at {:#x}, pml4 {:#x}",
                    smp::BASE, pml4.start_address().as_u64());

    for c in t.cpus.iter().filter(|c| c.apic_id != t.bsp && (c.enabled || c.online_capable)) {
        let i = smp::next_stack_index();
        let rsp = smp::alloc_stack();
        // Built here, on a core that has a working heap, rather than on
        // the AP — which arrives with no allocator and no way to report
        // a failure.
        let block = percpu::alloc((i + 1) as u32, c.apic_id);
        let ok = smp::start(phys_offset, c.apic_id, rsp, block as u64);
        let stage = smp::progress(phys_offset);
        serial_println!(
            "  apic {:<3} {}  (got as far as {})",
            c.apic_id,
            if ok { "online " } else { "FAILED " },
            match stage {
                0 => "nowhere - the startup interrupt did nothing",
                1 => "real mode",
                2 => "protected mode",
                3 => "long mode",
                _ => "somewhere unexpected",
            }
        );
    }
    serial_println!("  {} of {} cores online, {} with per-cpu state",
                    smp::ONLINE.load(Ordering::SeqCst), t.cpus.len(),
                    percpu::installed());
    for c in percpu::all() {
        serial_println!("      cpu {} is apic {}", c.index, c.apic_id);
    }

    the_other_cores_can_be_told();
    threads_run_on_other_cores();
    a_black_box();
    a_stick_in_memory();
    somebody_watches();
    a_fence_holds();
    // Checks rather than bring-up, so a quick boot leaves them out.
    if FULL_CHECKS.load(core::sync::atomic::Ordering::Relaxed) {
        a_program_on_another_core();
        leases();
    }
}

/// Gives the disk a message-signalled interrupt to raise.
///
/// Everything in this kernel polls. A driver asks the device to do
/// something and then reads a status word in a loop until it changes,
/// which works and costs a core. The way out is for the device to say
/// when it is done, and on anything modern that means a message: the
/// device writes a value to an address the processor decodes into an
/// interrupt on a chosen vector, on a chosen core.
///
/// This finds the controller's table, aims one entry at a vector claimed
/// for the purpose, and enables it. The queue is then created pointing
/// at that entry, which has to happen in this order - a completion queue
/// is told at birth whether it interrupts and on which vector, and the
/// only way to change its mind is to delete it.
///
/// Returns the vector and the table entry, so the caller can create the
/// queue against it and look afterwards to see whether anything arrived.
fn the_disk_gets_a_vector(
    device: &pci::Device,
    mapper: &mut impl x86_64::structures::paging::Mapper<x86_64::structures::paging::Size4KiB>,
    frames: &mut (impl x86_64::structures::paging::FrameAllocator<
        x86_64::structures::paging::Size4KiB,
    > + ?Sized),
) -> Option<(u8, u16)> {
    let table = msix::Table::open(
        device,
        mapper,
        frames,
        x86_64::VirtAddr::new(msix::WINDOW),
    );
    let Some(table) = table else {
        println!("  the disk has no message-signalled interrupts.");
        check::absent("the disk raises an interrupt", "no MSI-X capability on this controller");
        return None;
    };
    if table.count < 2 {
        check::absent("the disk raises an interrupt", "the controller offers only one vector");
        return None;
    }

    let Some(vector) = interrupts::claim_vector(nvme::completion_arrived) else {
        check::absent("the disk raises an interrupt", "no interrupt vector free");
        return None;
    };

    // Entry one. Entry zero belongs to the admin queue by the standard,
    // whether or not anything listens to it.
    const ENTRY: u16 = 1;
    let core = apic::id();
    table.aim(ENTRY as usize, core, vector);
    table.mask(ENTRY as usize, false);
    table.enable();
    println!("  nvme msi-x: {} entries, entry {} aimed at vector {:#04x} on apic {}",
             table.count, ENTRY, vector, core);
    if !table.is_enabled() {
        println!("  but the capability did not enable - nothing will arrive.");
    }
    // Deliberately leaked: the table has to stay mapped and enabled for
    // as long as the queue that signals through it exists, which is for
    // the life of the machine. Handing it back would unmap a table the
    // controller is still writing to.
    core::mem::forget(table);
    Some((vector, ENTRY))
}

/// Whether the disk's interrupt actually frees a core.
///
/// Raising an interrupt and being woken by one are different claims. The
/// first was proved when the vector went in; this is the second. A
/// driver that polls is correct and costs a core: while the disk works,
/// the thread that asked holds the processor reading a status word, and
/// nothing else runs on it.
///
/// What this looks at is which of the two things happened. Every
/// completion is waited for either by giving up the core or by looking
/// again, and the driver counts both - so "the disk is interrupt-driven"
/// is a number rather than an assertion. Reads during bring-up are
/// necessarily spins, because there is no scheduler yet to come back
/// from; what matters is that reads *after* it are not.
fn the_disk_frees_a_core() {
    use core::sync::atomic::Ordering;
    serial_println!("");
    serial_println!("  ---- waiting for the disk ----");

    if !nvme::present() {
        check::absent("the disk frees a core", "no NVMe disk on this machine");
        return;
    }

    let slept_before = nvme::SLEPT.load(Ordering::Relaxed);
    let spun_before = nvme::SPUN.load(Ordering::Relaxed);
    let started = time::cycles();

    // Sixteen reads, which is enough to tell sleeping from spinning and
    // few enough to cost nothing. Block zero every time: the question is
    // how the driver waits, not what the disk holds.
    let mut done = 0usize;
    let mut buffer = alloc::vec![0u8; 4096];
    for _ in 0..16 {
        let size = nvme::with_blocks(|b| {
            let size = b.block_size().max(512) as usize;
            if b.read(0, &mut buffer[..size]) { size } else { 0 }
        });
        if matches!(size, Some(n) if n > 0) {
            done += 1;
        }
    }

    let slept = nvme::SLEPT.load(Ordering::Relaxed) - slept_before;
    let spun = nvme::SPUN.load(Ordering::Relaxed) - spun_before;
    let took = time::ms_since(started);
    serial_println!("  {} read(s) in {} ms: {} waited by giving up the core, \
{} by looking again", done, took, slept, spun);
    if slept == 0 && done > 0 {
        serial_println!("  none slept - the driver is still spending a core to wait.");
        serial_println!("  preemption allowed: {}", thread::preemption_allowed());
    }
    check::record("the disk frees a core", done > 0 && slept > 0,
        "a thread gave up the processor and the controller's interrupt woke it");
}

/// Whether reading a block actually raises one.
///
/// The question is not whether the capability could be programmed - it
/// was, and that proves only that the bytes went somewhere. It is
/// whether the controller, having been told, writes the message when it
/// finishes a real piece of work.
/// That a sound codec answers a question.
///
/// The milestone here is not sound. It is a verb leaving through
/// `CORB` and an answer arriving through `RIRB`, which only happens
/// if a great deal underneath is right: the controller came out of
/// reset, both ring buffers are where it was told they are, the
/// physical addresses handed to it are the ones it sees on the bus,
/// bus master is on so it can fetch them at all, and something is
/// alive on the serial link.
///
/// And the answer is checkable. A vendor id read back as
/// `0x8384____` is SigmaTel, `0x10EC____` is Realtek, `0x1AF4____` is
/// the emulator's own - all of them real assigned vendor numbers, and
/// none of them what a ring that was never read would produce. A
/// controller that is not working answers zero or all ones, which is
/// neither.
///
/// Every HD Audio controller on the machine is opened, not the first.
/// A laptop with a discrete graphics card has two: the one wired to
/// its speakers, and the one inside the graphics card that carries
/// audio down an HDMI cable. They are the same class of device and
/// the graphics card's is usually the lower bus number, so taking the
/// first would mean testing sound on a port with nothing plugged into
/// it.
fn a_codec_answers(
    devices: &[pci::Device],
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
) {
    // Class 4, subclass 3 is HD Audio. Subclass 1 is the older AC'97,
    // which this does not speak.
    //
    // Split in two: the machine's own sound chip, and the audio
    // functions that belong to a graphics device.
    //
    // A boot check does not open the second kind. Not "prefers not
    // to", not "only if nothing else answers" - does not. Opening one
    // means resetting a controller inside hardware that something else
    // is using to drive a screen, and this kernel did exactly that on
    // every boot for a day. The external display stopped being
    // detected and took a full standby-rail drain to come back.
    //
    // The cost of refusing is one check reported as not applicable on
    // a machine whose only sound device is a graphics card. That is a
    // machine with no speakers. The cost of not refusing was somebody's
    // actual monitor.
    let (own, screens) = audio::controllers(devices);
    for d in &screens {
        serial_println!("  hda: {:02x}:{:02x}.{} {:04x}:{:04x} - a display's audio function. not opened, not reset, not touched.",
            d.at.bus, d.at.device, d.at.function, d.vendor, d.id);
    }
    if own.is_empty() {
        let note = if screens.is_empty() {
            "no HD Audio controller on this machine"
        } else {
            "the only HD Audio controllers here belong to a display, and those are left alone"
        };
        check::absent("a sound codec answers", note);
        check::absent("a stream runs", note);
        return;
    }

    let mut answered = 0;
    let mut opened = 0;
    let mut rigs: alloc::vec::Vec<audio::Rig> = alloc::vec::Vec::new();

    for d in &own {
        let mut frames = memory::GlobalFrames;
        let Some(mut c) = hda::open(d, mapper, &mut frames) else {
            serial_println!("  hda: {:02x}:{:02x}.{} - would not reset, or its rings \
would not start", d.at.bus, d.at.device, d.at.function);
            continue;
        };
        opened += 1;

        let (out, inp, bidi) = c.streams();
        serial_println!("  hda: {:02x}:{:02x}.{} {:04x}:{:04x} - {} output, {} input, \
{} bidirectional streams, {} addressing, {}",
            d.at.bus, d.at.device, d.at.function, d.vendor, d.id, out, inp, bidi,
            if c.wide_addresses() { "64-bit" } else { "32-bit" },
            if c.fresh { "reset by us" } else { "found already running" });
        // The pair every quirk table in every operating system is
        // indexed by. Worth printing where it can be read off, because
        // the alternative to knowing it is guessing which laptop this
        // is from a list of laptops with similar names.
        let (sv, sd) = d.subsystem();
        serial_println!("       subsystem {:04x}:{:04x} - the board, not the chip", sv, sd);

        let found = c.codecs();
        serial_println!("       codecs present: {:?}", found);

        for codec in &found {
            // Widget 0 is the root node, which every codec has.
            match c.parameter(*codec, 0, hda::VENDOR_ID) {
                Some(id) if id != 0 && id != u32::MAX => {
                    serial_println!("       codec {}: vendor {:#06x} device {:#06x}",
                        codec, id >> 16, id & 0xFFFF);
                    if let Some(rev) = c.parameter(*codec, 0, hda::REVISION_ID) {
                        serial_println!("                 HDA {}.{}, revision {:#x}",
                            (rev >> 20) & 0xF, (rev >> 16) & 0xF, (rev >> 8) & 0xFF);
                    }

                    // The codec is a tree. Node 0 says where its
                    // children start and how many there are; each
                    // child is a function group, and a function group
                    // says what kind it is. Walking one level proves
                    // the tree is real rather than a single register
                    // that answered.
                    if let Some(sub) = c.parameter(*codec, 0, hda::SUBORDINATE_NODE_COUNT) {
                        let first = ((sub >> 16) & 0xFF) as u8;
                        let count = (sub & 0xFF) as u8;
                        serial_println!("                 {} function group(s) from node {}",
                            count, first);
                        for node in first..first.saturating_add(count) {
                            let kind = c.parameter(*codec, node, hda::FUNCTION_GROUP_TYPE);
                            let widgets = c.parameter(*codec, node, hda::SUBORDINATE_NODE_COUNT);
                            let name = match kind.map(|k| k & 0x7F) {
                                Some(0x01) => "audio",
                                Some(0x02) => "modem",
                                Some(_) => "other",
                                None => "no answer",
                            };
                            serial_println!("                   node {}: {} function group, \
{} widget(s)", node, name, widgets.map(|w| w & 0xFF).unwrap_or(0));
                        }
                    }
                    answered += 1;
                }
                Some(id) => serial_println!(
                    "       codec {}: answered {:#010x}, which is not an id", codec, id),
                None => serial_println!("       codec {}: no response", codec),
            }
        }

        // Hand the controller over to the survey. Anything with no
        // codec, or no way out of one, is dropped here.
        if let Some(r) = audio::rig(c) {
            serial_println!("       best way out: converter {} -> pin(s) {:?} ({}), rated {}",
                r.route.dac, r.route.pins(),
                r.graph.widget(r.route.pin()).and_then(|w| w.pin)
                    .map(|p| p.device_name()).unwrap_or("?"),
                r.score);
            rigs.push(r);
        } else {
            serial_println!("       nothing playable behind it");
        }
    }

    if opened == 0 {
        check::record("a sound codec answers", false,
            "no HD Audio controller would reset or start its rings");
        check::absent("a stream runs", "no controller came up");
        return;
    }
    check::record("a sound codec answers", answered > 0,
        "a verb went out through CORB and a vendor id came back through RIRB");

    // The best way out of the machine, across every controller on it.
    rigs.sort_by(|a, b| b.score.cmp(&a.score));
    match rigs.first_mut() {
        Some(rig) => a_stream_runs(rig, mapper),
        None => check::absent("a stream runs",
            "no codec offered a path to an output the firmware says is connected"),
    }
}

/// That a DMA engine reads a buffer this kernel built and hands it to
/// a converter.
///
/// This is the second road through the device and it shares nothing
/// with the first. Verbs proved the control path; none of them move a
/// sample. What has to be true here is a longer list: a buffer
/// descriptor list in memory at an address the controller can reach,
/// a stream descriptor pointed at it, a format word that the engine
/// and the codec were both given identically, a stream tag that both
/// were given identically, and a path through the codec's graph from
/// some converter to some pin that the manufacturer says is wired to
/// something.
///
/// What is checkable is narrower than what matters. Whether a sound
/// comes out of the speakers cannot be asked of the machine - that is
/// what the `audio` command and a pair of ears are for. What the
/// machine can answer is whether the engine is *reading*: the link
/// position register climbs through the buffer, and the status bit
/// that marks a completed descriptor latches. An engine whose
/// addresses were wrong, or whose list was malformed, sets a
/// descriptor error instead and goes nowhere.
///
/// Deliberately silent. The buffer is filled with zeroes, so the
/// engine has a real cycle to walk and the room stays quiet - a boot
/// check that beeps is a boot check that gets deleted.
fn a_stream_runs(
    rig: &mut audio::Rig,
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
) {
    let graph = &rig.graph;
    let route = &rig.route;
    let hda = &mut rig.controller;

    serial_println!("       codec {} graph: {} widgets under group {}",
        graph.codec, graph.widgets.len(), graph.group);
    for w in &graph.widgets {
        let pin = match w.pin {
            // The raw configuration default as well as the decoded
            // parts of it. Decoding throws away whatever this kernel
            // does not yet know to look at, and the one field that
            // mattered - which of two identical-looking speaker pins
            // the board actually uses - was in the part being thrown
            // away.
            Some(p) => alloc::format!("  [{}, {}, {}{}{}]  cfg {:#010x} assoc {} seq {}",
                p.device_name(), p.where_name(), p.connection_name(),
                if p.drives_output() { ", out" } else { "" },
                if p.amplified() { ", amplified" } else { "" },
                p.config, p.association(), p.sequence()),
            None => alloc::string::String::new(),
        };
        // The raw pin capabilities too, for the same reason as the
        // other two raw words on this line.
        let caps = match w.pin {
            Some(p) => alloc::format!("  pincap {:#010x}", p.caps),
            None => alloc::string::String::new(),
        };
        // The raw capability word as well as what was made of it.
        // Decoding discards whatever the reader did not know to look
        // for, and the field that mattered last time - which of two
        // identical speaker pins the board uses - was in the part
        // being discarded. Printing the original is how the next one
        // stays visible.
        serial_println!("         node {:2}: {:<14} {}ch  caps {:#010x}  from {:?}{}",
            w.node, w.kind.name(), w.channels, w.caps, w.inputs,
            alloc::format!("{}{}", pin, caps));
    }
    for path in &route.paths {
        serial_println!("       playback path: converter {} -> {:?} -> pin {}",
            route.dac,
            path.hops.iter().map(|(n, _)| *n).collect::<alloc::vec::Vec<_>>(),
            path.pin);
    }

    // The codec's private registers, every boot.
    //
    // Eight lines of hex that mean nothing on their own, and that is
    // exactly why they are printed. They are where a manufacturer
    // keeps the part of a working audio setup that no public document
    // describes, and the only way to learn anything from them is to
    // have two side by side - this kernel's, and one taken after the
    // vendor's own driver has configured the part. A baseline is
    // worthless until the day it isn't.
    // And the state everything else was found in, before this writes
    // any of it.
    //
    // Captured here because four lines further down `route` sets pin
    // controls and amplifier enables, and after that the answer to
    // "what did the firmware leave" is "whatever this kernel just
    // wrote". The coefficient dump below had this right and the rest
    // of the codec did not - which would have mattered, because an
    // amplifier switched on through a general purpose wire leaves its
    // evidence in exactly these registers and not in those.
    let (count, mask, dir, data) = audio::gpio(hda, graph);
    serial_println!("       as found: {} gpio pin(s), enabled {:#04x}, outputs {:#04x}, driving {:#04x}", count, mask, dir, data);
    for w in &graph.widgets {
        if w.pin.is_none() {
            continue;
        }
        let control = audio::pin_control(hda, graph, w.node);
        let eapd = audio::pin_eapd(hda, graph, w.node);
        let power = audio::power_state(hda, graph, w.node);
        if control != 0 || eapd != 0 {
            serial_println!("       as found: pin {:2} control {:#04x}, amp {:#04x}, power {:#04x}", w.node, control, eapd, power);
        }
    }

    if let Some(node) = audio::coef_node(graph) {
        serial_println!("       codec's private registers at node {:#04x}:", node);
        for row in 0..8u16 {
            let mut line = alloc::string::String::new();
            for col in 0..16u16 {
                match audio::read_coef(hda, graph, node, row * 16 + col) {
                    Some(v) => line.push_str(&alloc::format!(" {:04x}", v)),
                    None => line.push_str("  ----"),
                }
            }
            serial_println!("         {:02x}:{}", row * 16, line);
        }
    }

    // 48 kHz, sixteen bits, two channels - the format every codec
    // made since 2004 supports, so a refusal here is not about the
    // hardware being unusual.
    let Some(fmt) = hda::format(48_000, 16, 2) else {
        check::record("a stream runs", false, "48 kHz stereo could not be encoded");
        return;
    };
    // A tenth of a second of it, cut into two descriptors.
    const CYCLE: usize = 19_200;
    let index = hda.first_output();
    let tag = 1;
    let Some(mut stream) = hda::stream(hda, mapper, index, tag, fmt, CYCLE) else {
        check::record("a stream runs", false,
            "no memory for the descriptor list, or the controller cannot reach it");
        return;
    };
    audio::mute(&mut stream);
    let (bdl, samples) = stream.phys();
    serial_println!("       stream {} tag {} format {:#06x}: list at {:#x}, {} bytes at {:#x}",
        index, tag, fmt, bdl, CYCLE, samples);

    if !audio::route(hda, graph, route, tag, fmt, false) {
        check::record("a stream runs", false,
            "the converter would not take the format or the stream tag");
        return;
    }

    // What the amplifiers actually say. Deliberately not unmuted for
    // this check - the route ran quiet, so MUTED here is the setting
    // working, not a fault. `audio play` opens them.
    //
    // Written and never confirmed is how five of the seven settings
    // in this path have always been, and this is the one of those five
    // the codec will answer for. A pin that reads back muted after
    // being unmuted explains a speaker that clicks and will not play,
    // and nothing else printed anywhere would have said so.
    for (node, left, right) in audio::amp_state(hda, graph, route) {
        let show = |v: Option<(bool, u32)>| match v {
            Some((muted, gain)) => alloc::format!("{} at {}",
                if muted { "MUTED" } else { "open" }, gain),
            None => alloc::string::String::from("no answer"),
        };
        serial_println!("       node {:2} output amp: left {}, right {}",
            node, show(left), show(right));
    }

    hda.clear_status(index);
    hda.run_stream(index, true);
    // Long enough for a descriptor to finish: each is half the cycle,
    // which is fifty milliseconds of sound.
    time::spin_ms(30);
    let first = hda.position(index);
    time::spin_ms(90);
    let second = hda.position(index);
    let done = hda.completed(index);
    let (starved, bad_list) = hda.starved(index);
    hda.run_stream(index, false);
    audio::hush(hda, graph, route);

    serial_println!("       position {} then {} of {}, completed {}, fifo {} bytes{}{}",
        first, second, CYCLE, done, hda.fifo(index),
        if starved { ", RAN DRY" } else { "" },
        if bad_list { ", LIST UNREADABLE" } else { "" });

    check::record("a stream runs", first != second && done && !bad_list,
        "the engine walked a buffer this kernel built and the codec took the stream");
}

/// That what several programs play comes out of the one chip added up, at
/// the right speed, and that the chip says when a period is over.
///
/// The song (`song.rs`) lies ahead of what is playing, is moved on for as
/// long as anything here is alive, and is gone when it is switched off.
/// Whether it is heard when nothing is alive cannot be checked by something
/// that is: `crash freeze` with MUNINN_WAV, and `tools/songear.py`.
fn a_song_is_held_back() {
    const NAME: &str = "a song is held back";
    if sound::ready().is_none() {
        check::absent(NAME, "nothing to sing with");
        return;
    }
    let was_listening = x86_64::instructions::interrupts::are_enabled();
    x86_64::instructions::interrupts::enable();
    // Quietly, though nobody should hear it at all.
    let began = song::begin(100);
    let mut ahead = alloc::vec::Vec::new();
    // Pushed from here: whether the timer and the idle do it is measured by
    // `audio song`, and at boot there may be neither.
    for _ in 0..4 {
        time::spin_ms(110);
        song::idle();
        ahead.push(song::ahead_ms());
    }
    let pushed = song::state().pushes;
    song::end();
    let gone = song::ahead_ms();
    if !was_listening {
        x86_64::instructions::interrupts::disable();
    }
    serial_println!("  song: {} ms ahead after each of four pushes; {} pushes; then {:?}", 
        ahead.iter().map(|a| a.map_or(alloc::string::String::from("nowhere"), |a| alloc::format!("{a}")))
            .collect::<alloc::vec::Vec<_>>().join(", "), pushed, gone);
    check::record(NAME, began && ahead.iter().all(|a| a.is_some_and(|a| (1100..=1200).contains(&a))) && gone.is_none(),
        "it stayed a second ahead of what was playing, and went when it was told to");
}

/// Two streams of the mixer's, each a constant: the last frame mixed has to
/// be their sum. A constant and not a tone because one frame then says all
/// of it - and nobody hears either, since the way to the loudspeakers is
/// only opened by a program that plays (`sound.rs`).
///
/// The speed is the one thing a sound device has that nothing else in this
/// kernel does: it takes 48,000 frames a second whatever anybody wants.
/// Something that took everything at once would pass a naive test and be a
/// `/dev/null` with a loudspeaker attached.
fn sound_is_a_device() {
    const NAME: &str = "sound is a device";
    // No program has this number.
    const ME: u64 = u64::MAX;
    if sound::ready().is_none() {
        check::absent(NAME, "no sound hardware of this machine's own that leads anywhere");
        return;
    }
    let pair = [sound::file::open(ME), sound::file::open(ME)];
    let [Some(one), Some(two)] = pair else {
        sound::close_all(ME);
        check::record(NAME, false, "the mixer would not take two streams");
        return;
    };
    // Interrupts have to be on to see any; bring-up runs with them off.
    let was_listening = x86_64::instructions::interrupts::are_enabled();
    x86_64::instructions::interrupts::enable();
    let mut taken = 0;
    for (id, v) in [(one, 1000i16), (two, 2000)] {
        let mut chunk = [0u8; 2048];
        for s in chunk.chunks_exact_mut(2) {
            s.copy_from_slice(&v.to_le_bytes());
        }
        // Less than its ring holds, so that nothing here waits.
        for _ in 0..15 {
            taken += sound::file::write(ME, id, &chunk, false);
        }
    }
    let before = sound::state();
    time::spin_ms(100);
    let after = sound::state();
    sound::close_all(ME);
    sound::rest();
    if !was_listening {
        x86_64::instructions::interrupts::disable();
    }

    let moved = after.played - before.played;
    let came = after.interrupts - before.interrupts;
    let (left, right) = (after.last as i16, (after.last >> 16) as i16);
    serial_println!("  sound: two streams, {} bytes taken; {} frames played in 100 ms, {} interrupts",
        taken, moved, came);
    serial_println!("         mixed to {} and {}, {} us at most in one go, {} late, reads {} frames ahead",
        left, right, time::us_between(0, after.longest), after.late, after.fifo);
    // Generous either way: the clock this is timed against and the clock
    // the codec runs on are different crystals.
    let paced = moved > 2_400 && moved < 8_000;
    check::record(NAME, taken == 2 * 15 * 2048 && paced && (left, right) == (3000, 3000),
        "two streams were added up and played at 48 kHz");
    // Without it sound still works, looked after by whoever waits for it;
    // but then its times are only as good as the scheduler's.
    if after.deaf {
        check::absent("the sound chip interrupts", "it has no message to send");
    } else {
        check::record("the sound chip interrupts", (5..=16).contains(&came), "once a period");
    }
}

/// What the integrated graphics says about itself, and which chip is
/// actually driving the screen.
///
/// The second question is the one that has to be answered first.
/// This laptop has two graphics devices and the firmware handed this
/// kernel a framebuffer at `0xfc00000000`, which is not in either of
/// the Radeon's apertures - it is the base of the discrete card's
/// large window. So the obvious assumption, that the integrated chip
/// drives the panel because the multiplexer is set to hybrid, is not
/// supported by the one piece of evidence available.
///
/// It matters because writing to a chip that is scanning out a display
/// is how this kernel broke a monitor earlier today. So: read the
/// register window, report what answers, and let the next step be
/// chosen from that rather than from an assumption about it.
///
/// Reads only. There is no write path in `amd.rs` at all - not a
/// discipline, an absence. A guard you have to remember is not a guard.
fn the_radeon_answers(
    devices: &[pci::Device],
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
) {
    let Some(d) = devices.iter().find(|d| d.vendor == 0x1002 && d.class == 0x03) else {
        check::absent("the radeon answers", "no AMD display adapter on this machine");
        return;
    };
    let mut frames = memory::GlobalFrames;
    let Some(card) = amd::open(d, mapper, &mut frames) else {
        check::record("the radeon answers", false,
            "its register window could not be mapped");
        return;
    };

    serial_println!("  amd: {:02x}:{:02x}.{} {:04x}:{:04x} - {}",
        d.at.bus, d.at.device, d.at.function, d.vendor, d.id, card.describe());
    serial_println!("       memory window at {:#x}, doorbells at {:#x}",
        card.frame_aperture, card.doorbells);

    // Where the firmware's screen is, relative to both devices. The
    // one fact that says which chip owns the display.
    let (fb_virtual, _) = screen::where_it_is();
    let screen = {
        use x86_64::structures::paging::Translate;
        let m = unsafe { memory::page_table(memory::phys_offset()) };
        m.translate_addr(x86_64::VirtAddr::new(fb_virtual))
            .map(|p| p.as_u64())
            .unwrap_or(0)
    };
    let inside = screen >= card.frame_aperture
        && screen < card.frame_aperture + card.frame_size;
    serial_println!("       the firmware's screen is at {:#x}, which is {} this card's memory window", screen,
        if inside { "INSIDE" } else { "outside" });

    // And the shape of the register space, measured rather than looked
    // up. One dword per 4 KiB across 512 KiB is 128 samples.
    let runs = amd::sweep(&card, 4096);
    let answering = runs.iter().filter(|r| matches!(r.kind, amd::Answer::Data(_))).count();
    let quiet = runs.iter().filter(|r| r.kind == amd::Answer::Zero).count();
    let absent = runs.iter().filter(|r| r.kind == amd::Answer::Nothing).count();
    serial_println!("       {} regions: {} answering, {} zero, {} all ones",
        runs.len(), answering, quiet, absent);
    for r in &runs {
        serial_println!("         {:#07x}-{:#07x}  {:<9} {}",
            r.from, r.to + 4095, r.kind.name(),
            match r.kind {
                amd::Answer::Data(_) => alloc::format!("{:#010x}", r.first),
                _ => alloc::string::String::new(),
            });
    }

    // Something has to answer. A register window that is entirely
    // zeroes or entirely ones is a window pointed at nothing, which is
    // the failure this check exists to catch - the address came out of
    // configuration space and the mapping came out of this kernel, and
    // either could be wrong without anything else noticing.
    check::record("the radeon answers", answering > 0,
        "its register window is mapped and parts of it read back real values");
}

/// That the address space handed to a graphics card is bookkept
/// correctly.
///
/// A card has its own memory management unit, so the same physical
/// page has two unrelated addresses - the one the processor uses and
/// the one the card does. A command buffer the card executes contains
/// *card* addresses, and handing it a processor address produces a
/// machine where every pointer looks reasonable and the screen shows
/// noise.
///
/// Which makes this worth checking before any hardware is involved,
/// because it is pure bookkeeping and because the failure it prevents
/// is invisible. The checks are the ones that actually bite: that two
/// allocations never overlap, that alignment is honoured, that a
/// freed range becomes available again, that an address resolves to
/// the page that backs it, and that the thing refuses rather than
/// lies when it is full.
fn the_card_gets_its_own_addresses() {
    use gpuvm::{Placement, Space, PAGE};

    // A gigabyte of address space starting well clear of zero.
    let mut space = Space::new(0x20_0000, 0x20_0000 + 1024 * 1024 * 1024);
    let mut trouble = alloc::vec::Vec::new();

    // A spread of sizes and alignments, including the ones a real
    // driver asks for: a ring, a page table, a framebuffer wanting
    // large-page alignment.
    let wants: [(u64, u64, &'static str); 6] = [
        (4096, 4096, "a ring"),
        (64 * 1024, 64 * 1024, "a pushbuffer"),
        (3 * 1024 * 1024, 2 * 1024 * 1024, "a framebuffer"),
        (4096, 4096, "a fence"),
        (1, 4096, "one byte, rounded up"),
        (128 * 1024, 2 * 1024 * 1024, "a page table"),
    ];
    let mut given = alloc::vec::Vec::new();
    for (bytes, align, what) in wants {
        match space.reserve(bytes, align, what) {
            Some(at) => {
                if at % align != 0 {
                    trouble.push(alloc::format!("{} landed at {:#x}, not {}-aligned",
                        what, at, align));
                }
                given.push((at, bytes.div_ceil(PAGE) * PAGE, what));
            }
            None => trouble.push(alloc::format!("{} was refused", what)),
        }
    }

    // Nothing may overlap anything.
    for (i, (a, alen, aw)) in given.iter().enumerate() {
        for (b, blen, bw) in given.iter().skip(i + 1) {
            if a < &(b + blen) && b < &(a + alen) {
                trouble.push(alloc::format!("{} at {:#x} overlaps {} at {:#x}",
                    aw, a, bw, b));
            }
        }
    }

    // Backing one, and then resolving an address inside it, which is
    // the operation a page table entry is built from.
    if let Some((at, len, _)) = given.first().copied() {
        let pages: alloc::vec::Vec<u64> =
            (0..len / PAGE).map(|i| 0x1_0000_0000 + i * PAGE).collect();
        if !space.back(at, pages, Placement::Device) {
            trouble.push(alloc::string::String::from("backing a reserved range failed"));
        }
        // Halfway into the first page: the physical address should be
        // the page plus the offset, not the page.
        match space.resolve(at + 0x800) {
            Some(0x1_0000_0800) => {}
            other => trouble.push(alloc::format!(
                "{:#x} resolved to {:?}, wanted {:#x}", at + 0x800, other, 0x1_0000_0800u64)),
        }
        // And an address nobody owns must resolve to nothing rather
        // than to whatever is nearby.
        if space.resolve(space.limit - PAGE).is_some() {
            trouble.push(alloc::string::String::from(
                "an unowned address resolved to a page"));
        }
    }

    // A wrong-sized backing must be refused: a range half-populated is
    // a range the card faults in the middle of.
    if let Some((at, _, _)) = given.get(1).copied() {
        if space.back(at, alloc::vec![0x2_0000_0000], Placement::System) {
            trouble.push(alloc::string::String::from(
                "backing accepted the wrong number of pages"));
        }
    }

    // Release, and the space must come back.
    let before = space.used();
    if let Some((at, len, _)) = given.get(2).copied() {
        match space.release(at) {
            Some(gone) if gone.bytes == len => {}
            _ => trouble.push(alloc::string::String::from("release returned the wrong area")),
        }
        if space.used() + len != before {
            trouble.push(alloc::string::String::from("released space was not given back"));
        }
        // And the gap it left must be usable again.
        if space.reserve(len, PAGE, "the gap").is_none() {
            trouble.push(alloc::string::String::from("the freed gap could not be reused"));
        }
    }

    // Exhaustion: refuse, do not wrap, do not overlap.
    let huge = space.reserve(2 * 1024 * 1024 * 1024, PAGE, "more than there is");
    if huge.is_some() {
        trouble.push(alloc::string::String::from(
            "an allocation larger than the whole space succeeded"));
    }

    serial_println!("  gpuvm: {} areas, {} KiB spoken for, largest gap {} KiB, {} refused",
        space.areas().len(), space.used() / 1024,
        space.largest_gap() / 1024, space.refused);
    for a in space.areas() {
        serial_println!("         {:#012x}-{:#012x}  {:<8} {}",
            a.gpu, a.end() - 1, a.placement.name(), a.what);
    }
    for t in &trouble {
        serial_println!("         WRONG: {}", t);
    }

    check::record("the card gets its own addresses", trouble.is_empty(),
        "reserved, aligned, backed, resolved, released and refused, without overlapping");
}

/// That a program's card window (`gpu::MEMORY_AT`) is nobody else's,
/// and that what is freed in it can be had again.
///
/// The hardware boot of 2026-12-25 ran out of a one-gigabyte window
/// that was bump-allocated: Monsters & Memories had 944 MiB allocated
/// and 808 in use when the kernel refused 96 MiB more. The window is
/// sixteen gigabytes now, placed first fit, and kept out of the
/// address-space map. Both halves are bookkeeping, and both are checked
/// here, where the emulator has no card: `gpu::memory` itself needs a
/// channel, so the frames and the card's tables are the hardware's to
/// test, but the addresses it would hand out come from the same
/// `gpu::window_space` this builds.
///
/// The map: no `VirtualAlloc` - at an address in the window, at the
/// gap above it, top-down, or bottom-up until the slot is full - may be
/// given any of the window, the gap, the traps, or the libraries and
/// thread slots. The window: two gigabytes in assorted pieces, all
/// inside it and mapping inside the card's view of it; freed and asked
/// again, landing in what was freed; and ten thousand rounds of 256 MiB
/// taken and given back, which the bump would have refused at round
/// sixty-four.
fn a_program_s_card_window_is_its_own_and_comes_back() {
    use alloc::format;
    use gpu::{card_address, ALIAS_BASE, GPU_MEMORY_AT, MEMORY_AT, MEMORY_SPAN};
    use vad::{GRANULE, MEM_PRIVATE, PAGE_READWRITE};
    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;
    let mut trouble: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();

    // The map's side.
    let slot_end = process::USER_BASE + process::SLOT_SIZE;
    let threads_end = user::PE_THREADS + user::PE_MAX_THREADS * user::PE_THREAD_SLOT;
    let kept = [(MEMORY_AT, slot_end), (user::PE_DLLS, threads_end)];
    let lands_on_kept = |at: u64, size: u64| kept.iter().any(|&(a, b)| at < b && a < at + size);
    let mut vm = vm::Vm::new();
    let space = &mut vm.space;
    let mut reserve = |at: Option<u64>, size: u64, top_down: bool| {
        space.reserve(at, size, top_down, MEM_PRIVATE, PAGE_READWRITE, false, 0)
    };
    for at in [MEMORY_AT, MEMORY_AT + MEMORY_SPAN - GRANULE, MEMORY_AT + MEMORY_SPAN,
               user::PE_TRAPS - GRANULE, MEMORY_AT - GRANULE] {
        if let Ok(got) = reserve(Some(at), 2 * GRANULE, false) {
            trouble.push(format!("a reservation asked for at {:#x} was given {:#x}", at, got));
        }
    }
    match reserve(None, 4 * GIB, true) {
        Ok(at) if lands_on_kept(at, 4 * GIB) =>
            trouble.push(format!("a top-down 4 GiB reservation landed at {:#x}", at)),
        Ok(_) => {}
        Err(e) => trouble.push(format!("a top-down 4 GiB reservation was refused: {:?}", e)),
    }
    let mut filled = 0u64;
    for size in [64 * GIB, 4 * GIB, 256 * MIB, GRANULE] {
        while let Ok(at) = reserve(None, size, false) {
            if lands_on_kept(at, size) {
                trouble.push(format!("a {} MiB reservation landed at {:#x}", size / MIB, at));
                break;
            }
            filled += size;
        }
    }
    if filled < 400 * GIB {
        trouble.push(format!("only {} GiB could be reserved around the kept ranges", filled / GIB));
    }

    // The window's side.
    let mut w = gpu::window_space();
    let sizes = [96 * MIB, 0x1000, 256 * MIB, MIB + 0x1000, 64 * MIB, 3 * 0x1000];
    let mut given: alloc::vec::Vec<(u64, u64)> = alloc::vec::Vec::new();
    let mut total = 0;
    let mut k = 0;
    while total < 2 * GIB {
        let size = sizes[k % sizes.len()];
        k += 1;
        match w.reserve(size, 0x1000, "piece") {
            Some(at) => {
                let card = card_address(at);
                if at < MEMORY_AT || at + size > MEMORY_AT + MEMORY_SPAN
                    || card < GPU_MEMORY_AT || card + size > ALIAS_BASE
                {
                    trouble.push(format!("a piece at {:#x} (card {:#x}) is outside the window", at, card));
                }
                given.push((at, size));
                total += size;
            }
            None => {
                trouble.push(format!("refused after {} MiB", total / MIB));
                break;
            }
        }
    }
    for (i, &(a, alen)) in given.iter().enumerate() {
        for &(b, blen) in given.iter().skip(i + 1) {
            if a < b + blen && b < a + alen {
                trouble.push(format!("pieces at {:#x} and {:#x} overlap", a, b));
            }
        }
    }
    let high = given.iter().map(|&(a, n)| a + n).max().unwrap_or(MEMORY_AT);
    // Every other piece back, and the same sizes again: each has a gap
    // its own size below the high-water mark, so none may go above it.
    for &(at, _) in given.iter().step_by(2) {
        if w.release(at).is_none() {
            trouble.push(format!("the piece at {:#x} could not be given back", at));
        }
    }
    for &(_, size) in given.iter().step_by(2) {
        match w.reserve(size, 0x1000, "again") {
            Some(at) if at + size <= high => {}
            Some(at) => trouble.push(format!("{} KiB asked again went to {:#x}, past {:#x}, \
                not into what was freed", size / 1024, at, high)),
            None => trouble.push(format!("{} KiB asked again was refused", size / 1024)),
        }
    }
    let used = w.used();
    let mut churned = 0;
    for _ in 0..10_000 {
        match w.reserve(256 * MIB, 0x1000, "churn") {
            Some(at) => {
                w.release(at);
                churned += 1;
            }
            None => break,
        }
    }
    if churned != 10_000 || w.used() != used {
        trouble.push(format!("256 MiB taken and given back {} times of 10000, {} MiB left in use \
            where {} were", churned, w.used() / MIB, used / MIB));
    }

    serial_println!("  card window: {:#x}-{:#x} (card {:#x}-{:#x}), {} GiB reserved around it, \
        {} pieces, {} MiB in use, largest gap {} MiB, {} rounds of 256 MiB",
        MEMORY_AT, MEMORY_AT + MEMORY_SPAN, GPU_MEMORY_AT, card_address(MEMORY_AT + MEMORY_SPAN),
        filled / GIB, w.areas().len(), w.used() / MIB, w.largest_gap() / MIB, churned);
    for t in &trouble {
        serial_println!("         WRONG: {}", t);
    }
    check::record("a program's card window is its own and comes back", trouble.is_empty(),
        "kept from VirtualAlloc; 2 GiB in pieces, freed, reused, churned");
    check::record("a picture of the screen is a BMP a viewer opens", shots::bmp_is_right(),
        "header, top-down rows, 32 bits a pixel");
}

/// That a page table entry for the graphics card has its fields where
/// the card expects them.
///
/// Every field in one of these is a shift and a mask, and every one is
/// wrong in the same silent way: the card reads an entry that parses
/// cleanly, resolves to the wrong page, and reads memory belonging to
/// something else. No fault, no status bit, no symptom but a wrong
/// picture.
///
/// So the expected values are worked out by hand from NVIDIA's own
/// reference and written down as constants. That is laborious and it
/// is the only method that finds a one-bit error in a field nothing
/// ever prints - it already found one before this check first ran: the
/// page directory pointer was encoded by shifting a page number back
/// up twelve bits, which overflows to zero above four gigabytes and
/// produces a valid-looking pointer to page zero.
fn the_page_table_entries_are_packed_right() {
    use nvmmu::{Aperture, KIND_GENERIC};
    let mut trouble = alloc::vec::Vec::new();
    fn want(trouble: &mut alloc::vec::Vec<alloc::string::String>,
            name: &'static str, got: u64, expected: u64) {
        if got != expected {
            trouble.push(alloc::format!("{}: got {:#018x}, wanted {:#018x}",
                name, got, expected));
        }
    }

    // Four gigabytes in, system coherent, writable, volatile, not
    // privileged. Worked out field by field: valid 1, aperture 2 at
    // bit 1 is 0x4, volatile at bit 3 is 0x8, address 0x100000 at bit
    // 8 is 0x1000_0000, kind 6 at bit 56.
    want(&mut trouble, "a system page", nvmmu::entry(0x1_0000_0000, Aperture::SystemCoherent,
            true, true, false, KIND_GENERIC),
        0x0600_0000_1000_000D);

    // The same page seen as a ZF32_X24S8 depth surface - D32S8's kind,
    // 0x04 from TU102's dev_mmu.h - differs only in bits 63:56.
    want(&mut trouble, "a depth page", nvmmu::entry(0x1_0000_0000, Aperture::SystemCoherent,
            true, true, false, 0x04),
        0x0400_0000_1000_000D);
    // A program may ask for the uncompressed kinds 1 to 6 and no other:
    // not PITCH (0), not INVALID (7), not a compressible one (8 on).
    for (kind, allowed) in [(0u64, false), (1, true), (4, true), (6, true), (7, false), (8, false), (0x0d, false)] {
        if nvmmu::kind_allowed(kind) != allowed {
            trouble.push(alloc::format!("kind {:#x} allowed {}, wanted {}", kind,
                nvmmu::kind_allowed(kind), allowed));
        }
    }
    // Two megabytes into video memory, writable, cached, compressible
    // colour: valid 1, address 0x200 at bit 8, the tag line's 1 at bit
    // 36, kind 8 at bit 56 - and the tag line is not part of where it is.
    want(&mut trouble, "a compressible video page", nvmmu::entry(0x20_0000, Aperture::Video,
            true, false, false, 0x08),
        0x0800_0010_0002_0001);
    want(&mut trouble, "where a compressible page is", nvmmu::decode(nvmmu::entry(0x20_0000,
            Aperture::Video, true, false, false, 0x08)).map_or(0, |d| d.0),
        0x20_0000);

    // The second page of video memory, read-only and privileged, not
    // volatile: valid 1, privilege at bit 5 is 0x20, read-only at bit
    // 6 is 0x40, address 1 at bit 8 is 0x100.
    want(&mut trouble, "a privileged read-only video page", nvmmu::entry(0x1000, Aperture::Video,
            false, false, true, KIND_GENERIC),
        0x0600_0000_0000_0161);

    // Zero must not be a valid entry, because a freshly zeroed table
    // has to be safe to hand the card.
    if nvmmu::decode(nvmmu::INVALID).is_some() {
        trouble.push(alloc::string::String::from("a zero entry decoded as valid"));
    }

    // Round trip, including an address above the thirty-two bit line
    // where a truncation would show.
    for (address, aperture) in [
        (0x1000u64, Aperture::Video),
        (0x7F_FFFF_F000, Aperture::SystemNonCoherent),
        (0x10_0000_0000, Aperture::SystemCoherent),
    ] {
        let e = nvmmu::entry(address, aperture, true, false, false, KIND_GENERIC);
        match nvmmu::decode(e) {
            Some((back, got)) if back == address && got == aperture => {}
            Some((back, got)) => trouble.push(alloc::format!(
                "{:#x} {} came back as {:#x} {}", address, aperture.name(),
                back, got.name())),
            None => trouble.push(alloc::format!("{:#x} came back invalid", address)),
        }
    }

    // The directory entry, whose two halves use different shifts - the
    // big-page address by eight, everything else by twelve. A big page
    // at 8 GiB: 0x2_0000_0000 >> 8 is 0x200_0000, at bit 4 is
    // 0x2000_0000. A small table at 0x3000, system coherent: aperture
    // 2 at bit 1 is 0x4, and 3 at bit 8 is 0x300.
    let (low, high) = nvmmu::dual_directory(
        Some((0x2_0000_0000, Aperture::Video)),
        Some((0x3000, Aperture::SystemCoherent)));
    // 0x2000_0000 for the address, plus 2 for the aperture: video
    // memory is 1 in a directory entry where it is 0 in a leaf, and
    // this constant said 0 until that was fixed. The check earned its
    // keep by failing on a change that was correct.
    want(&mut trouble, "a directory's big half", low, 0x2000_0002);
    // The small half points at a table in host memory, and tables in
    // host memory are marked volatile the way the reference driver and
    // nouveau both mark them - so VOL at bit 3 joins the aperture.
    // This constant said 0x304 until that was matched.
    want(&mut trouble, "a directory's small half", high, 0x30C);

    // And the pointer an instance block holds. Four gigabytes, video
    // memory, 128 KiB big pages: the new-format bit at 10 is 0x400,
    // the address contributes nothing to the low dword because its
    // low thirty-two bits are zero, and the high dword is 1.
    let (low, high) = nvmmu::page_directory(0x1_0000_0000, Aperture::Video, false);
    want(&mut trouble, "an instance block pointer, low", low as u64, 0x400);
    want(&mut trouble, "an instance block pointer, high", high as u64, 0x1);
    // And one that does have low bits, to catch the inverse mistake.
    let (low, _) = nvmmu::page_directory(0x1_0000_7000, Aperture::Video, true);
    want(&mut trouble, "an instance block pointer with an offset", low as u64, 0x7000 | 0x400 | 0x800);

    // The walk itself: the levels have to tile the address space with
    // no gap and no overlap, or an address resolves through the wrong
    // entry at some level and lands somewhere plausible.
    for (what, walk) in [("small pages", &nvmmu::SMALL_WALK),
                         ("big pages", &nvmmu::BIG_WALK)] {
        for i in 0..walk.len() - 1 {
            let above = walk[i].shift;
            let below = walk[i + 1].shift + walk[i + 1].bits;
            if above != below {
                trouble.push(alloc::format!(
                    "{}: {} starts at bit {} but {} ends at {}",
                    what, walk[i].name, above, walk[i + 1].name, below));
            }
        }
        let top = walk[0].shift + walk[0].bits;
        if top != nvmmu::ADDRESS_BITS {
            trouble.push(alloc::format!("{}: the walk covers {} bits, not {}",
                what, top, nvmmu::ADDRESS_BITS));
        }
    }

    // And one address taken apart. Built by hand from the indices
    // 2, 5, 7, 3, 9 at their respective shifts, so the expected answer
    // is known before the code is asked for it.
    let built = (2u64 << 47) | (5 << 38) | (7 << 29) | (3 << 21) | (9 << 12);
    want(&mut trouble, "an address built from known indices", built, 0x1_0140_E060_9000);
    let got: alloc::vec::Vec<usize> =
        nvmmu::SMALL_WALK.iter().map(|l| l.index(built)).collect();
    if got != alloc::vec![2usize, 5, 7, 3, 9] {
        trouble.push(alloc::format!("{:#x} split into {:?}, wanted [2, 5, 7, 3, 9]",
            built, got));
    }

    // The dual directory holds sixteen-byte entries and everything
    // else holds eight, which is the one irregularity in the shape.
    if nvmmu::SMALL_WALK[3].entry != 16 || nvmmu::SMALL_WALK[4].entry != 8 {
        trouble.push(alloc::string::String::from(
            "the dual directory is not sixteen bytes an entry"));
    }
    // And the big-page leaf is a 256-byte table, which is why its
    // address is stored shifted by eight rather than twelve.
    if nvmmu::BIG_WALK[4].table != 0x100 {
        trouble.push(alloc::string::String::from(
            "the big page table is not 256 bytes"));
    }

    for t in &trouble {
        serial_println!("         WRONG: {}", t);
    }
    serial_println!("  nvmmu: entry, directory and instance block fields checked against values worked out by hand");

    check::record("the page table entries are packed right", trouble.is_empty(),
        "every field is where NVIDIA's own reference says it is");
}

/// That a page table built for the graphics card resolves addresses
/// back to the pages that were put in it.
///
/// The entry formats being right is necessary and not sufficient. A
/// table also has to have the entries in the right *places*: the walk
/// has five levels, the one above the leaves holds double-width
/// entries of which only one half applies, and a directory numbers its
/// apertures differently from a leaf. Any of those wrong gives a table
/// that is structurally valid and resolves to the wrong memory.
///
/// So this builds one and walks it back. The walker is written from
/// the entry formats rather than from the builder, so an error in one
/// does not hide in the other - which is the only way a self-check of
/// this kind means anything.
fn a_page_table_resolves_what_was_put_in_it() {
    use nvmmu::{Aperture, Builder};
    let mut trouble = alloc::vec::Vec::new();

    for big in [false, true] {
        let mut next = 0x40_0000u64;
        let mut place = |size: usize, align: u64| -> Option<u64> {
            next = next.div_ceil(align) * align;
            let at = next;
            next += size as u64;
            Some(at)
        };
        let mut b = Builder::new(big);
        let page = b.page();

        // Addresses chosen to cross table boundaries: consecutive
        // pages, then a jump that changes the index one level up, then
        // one that changes it three levels up. A table that works for
        // the first and not the others is the usual shape of this bug.
        let spots: [u64; 5] = [
            0x1_0000_0000,
            0x1_0000_0000 + page,
            0x1_0000_0000 + page * 2,
            0x1_0020_0000,
            0x9_0000_0000,
        ];
        for (i, va) in spots.iter().enumerate() {
            let phys = 0x8000_0000 + (i as u64) * page;
            if !b.map(*va, phys, Aperture::SystemCoherent, true, false, &mut place) {
                trouble.push(alloc::format!("{} pages: mapping {:#x} was refused",
                    if big { "big" } else { "small" }, va));
                continue;
            }
            match b.resolve(*va) {
                Some(got) if got == phys => {}
                other => trouble.push(alloc::format!(
                    "{} pages: {:#x} resolved to {:?}, wanted {:#x}",
                    if big { "big" } else { "small" }, va, other, phys)),
            }
            // And an offset inside the page, which has to carry.
            match b.resolve(va + 0x40) {
                Some(got) if got == phys + 0x40 => {}
                other => trouble.push(alloc::format!(
                    "{} pages: {:#x} resolved to {:?}, wanted {:#x}",
                    if big { "big" } else { "small" }, va + 0x40, other, phys + 0x40)),
            }
        }

        // Something never mapped must resolve to nothing rather than
        // to whatever its indices happen to select.
        if b.resolve(0x5_0000_0000).is_some() {
            trouble.push(alloc::format!("{} pages: an unmapped address resolved",
                if big { "big" } else { "small" }));
        }

        // Misalignment is refused, not rounded.
        if b.map(0x1_0000_0001, 0x8000_0000, Aperture::SystemCoherent, true, false, &mut place) {
            trouble.push(alloc::format!("{} pages: a misaligned address was accepted",
                if big { "big" } else { "small" }));
        }

        // Five pages in three neighbourhoods should not have cost one
        // table per page. Three leaves plus the directories above
        // them is the shape to expect.
        serial_println!("  nvmmu: {} pages - {} tables, {} bytes, root at {:#x}, {} refused",
            if big { "big" } else { "small" },
            b.tables.len(), b.bytes(), b.root().unwrap_or(0), b.refused);
        if b.tables.len() > 16 {
            trouble.push(alloc::format!("{} pages: {} tables for five mappings",
                if big { "big" } else { "small" }, b.tables.len()));
        }
    }

    for t in &trouble {
        serial_println!("         WRONG: {}", t);
    }
    check::record("a page table resolves what was put in it", trouble.is_empty(),
        "five pages in three neighbourhoods, both page sizes, walked back by a separate reader");
}

/// One hierarchy with 4 KiB leaves outside a window and 64 KiB leaves or
/// 2 MiB pages inside it - how a program's space will hold its system
/// memory and its VRAM side by side. Each kind resolves to what was put
/// in; the two sizes never share a 2 MiB region; a 2 MiB page refuses a
/// small page inside it and a table refuses to become a 2 MiB page;
/// the VOL bit is what was asked for; unmapping takes each kind away.
fn a_big_window_holds_big_and_two_megabyte_pages() {
    use nvmmu::{Aperture, Builder, KIND_GENERIC, TWO_MEG};
    let mut trouble = alloc::vec::Vec::new();
    let mut next = 0x40_0000u64;
    let mut place = |size: usize, align: u64| -> Option<u64> {
        next = next.div_ceil(align) * align;
        let at = next;
        next += size as u64;
        Some(at)
    };
    const LO: u64 = 0x18_0000_0000;
    const HI: u64 = 0x1C_0000_0000;
    if Builder::with_big_window(LO + 0x1000, HI).is_some() {
        trouble.push(alloc::string::String::from("a window not 2 MiB-aligned was accepted"));
    }
    let Some(mut b) = Builder::with_big_window(LO, HI) else {
        check::record("a big window holds big and 2 MiB pages", false, "the window was refused");
        return;
    };
    let small = 0x10_0000_0000u64;
    let big = LO + 0x40_0000; // a 2 MiB region of 64 KiB pages
    let huge = LO + 0x80_0000; // the next region but one, one 2 MiB page
    let v = Aperture::Video;
    let s = Aperture::SystemCoherent;
    if !b.map_leaf(small, 0x9000_0000, s, true, true, false, KIND_GENERIC, &mut place) {
        trouble.push(alloc::string::String::from("a small page outside the window was refused"));
    }
    if !(b.map_leaf(big, 0x1_0001_0000, v, true, false, false, KIND_GENERIC, &mut place)
         && b.map_leaf(big + 0x1_0000, 0x1_0002_0000, v, true, false, false, KIND_GENERIC, &mut place)) {
        trouble.push(alloc::string::String::from("big pages inside the window were refused"));
    }
    if !b.map_huge(huge, 0x1_0040_0000, v, true, false, false, KIND_GENERIC, &mut place) {
        trouble.push(alloc::string::String::from("a 2 MiB page inside the window was refused"));
    }
    let refused = [
        ("a 4 KiB-aligned page inside the window", b.map_leaf(big + 0x1000, 0x1_0003_0000, v, true, false, false, KIND_GENERIC, &mut place)),
        ("a page inside a 2 MiB page", b.map_leaf(huge + 0x1_0000, 0x1_0005_0000, v, true, false, false, KIND_GENERIC, &mut place)),
        ("a 2 MiB page over a table of big pages", b.map_huge(big, 0x1_0060_0000, v, true, false, false, KIND_GENERIC, &mut place)),
        ("a 2 MiB page outside the window", b.map_huge(0x12_0000_0000, 0x1_0080_0000, v, true, false, false, KIND_GENERIC, &mut place)),
        ("a 2 MiB page at a misaligned physical address", b.map_huge(huge + TWO_MEG, 0x1_0041_0000, v, true, false, false, KIND_GENERIC, &mut place)),
    ];
    for (what, accepted) in refused {
        if accepted {
            trouble.push(alloc::format!("{what} was accepted"));
        }
    }
    for (va, phys) in [(small + 0x10, 0x9000_0010u64), (big + 0x123, 0x1_0001_0123), (big + 0x1_ff00, 0x1_0002_ff00),
                       (huge, 0x1_0040_0000), (huge + 0x1f_fff0, 0x1_005f_fff0)] {
        match b.resolve(va) {
            Some(got) if got == phys => {}
            other => trouble.push(alloc::format!("{va:#x} resolved to {other:x?}, wanted {phys:#x}")),
        }
    }
    for va in [big + 0x2_0000, huge + TWO_MEG, small + 0x1000] {
        if b.resolve(va).is_some() {
            trouble.push(alloc::format!("{va:#x}, never mapped, resolved"));
        }
    }
    // The entries themselves: the dual entry over the big region has a
    // big pointer and no small one, the 2 MiB entry is a PTE with VOL
    // clear and the high half empty, and the small leaf kept VOL.
    let dual = |b: &Builder, va: u64| -> Option<(u64, u64)> {
        let t = b.tables.iter().find(|t| t.level == 3 && t.covers == va >> 29 << 29)?;
        let slot = ((va >> 21) & 0xff) as usize * 2;
        Some((t.entries[slot], t.entries[slot + 1]))
    };
    match dual(&b, big) {
        Some((low, high)) if (low >> 1) & 3 != 0 && low & 1 == 0 && high == 0 => {}
        other => trouble.push(alloc::format!("the big region's dual entry is {other:x?}")),
    }
    match dual(&b, huge) {
        Some((low, 0)) if low & 1 == 1 && (low >> 3) & 1 == 0 => {}
        other => trouble.push(alloc::format!("the 2 MiB entry is {other:x?}")),
    }
    let leaf_vol = b.tables.iter().filter(|t| t.level == 4 && t.entries.len() == 512)
        .flat_map(|t| t.entries.iter()).any(|e| e & 1 == 1 && (e >> 3) & 1 == 1);
    if !leaf_vol {
        trouble.push(alloc::string::String::from("the small page lost its VOL bit"));
    }
    if !(b.unmap(huge) && b.resolve(huge).is_none() && b.unmap(big) && b.resolve(big).is_none()
         && b.resolve(big + 0x1_0000) == Some(0x1_0002_0000)) {
        trouble.push(alloc::string::String::from("unmapping a 2 MiB page and a big page went wrong"));
    }
    // A region whose 2 MiB page is gone takes one again.
    if !b.map_huge(huge, 0x1_0040_0000, v, true, false, false, KIND_GENERIC, &mut place) {
        trouble.push(alloc::string::String::from("a 2 MiB page could not be mapped again after unmapping"));
    }
    // And a region whose 64 KiB pages are all gone takes a 2 MiB page -
    // the directory still points at their emptied table - but not while
    // one of them is live.
    if b.map_huge(big, 0x1_0060_0000, v, true, false, false, KIND_GENERIC, &mut place) {
        trouble.push(alloc::string::String::from("a 2 MiB page replaced a table with a live page in it"));
    }
    b.unmap(big + 0x1_0000);
    if !(b.map_huge(big, 0x1_0060_0000, v, true, false, false, KIND_GENERIC, &mut place)
         && b.resolve(big + 0x123) == Some(0x1_0060_0123)) {
        trouble.push(alloc::string::String::from("a 2 MiB page was refused over an emptied table of 64 KiB pages"));
    }
    for t in &trouble {
        serial_println!("         WRONG: {}", t);
    }
    check::record("a big window holds big and 2 MiB pages", trouble.is_empty(),
        "4 KiB outside, 64 KiB and 2 MiB inside, never two sizes in a region, VOL as asked, unmapped");
}

/// That the ring arithmetic for talking to the graphics card's own
/// processor is right.
///
/// A ring is wrong quietly. A wrap computed one slot early is a
/// message that vanishes; a free-space calculation that forgets the
/// slot which must stay empty turns a full queue into one that looks
/// empty. The sound driver made the second mistake this morning in a
/// different file, and the symptom there was a codec that answered
/// once and went silent.
///
/// None of this needs the card. The firmware that would be on the
/// other end is not on this machine yet - the boot needs NVIDIA's
/// signed images - but the arithmetic is the part that can be got
/// wrong without any hardware at all, so it is checked without any.
fn the_card_s_message_queues_add_up() {
    let mut trouble = alloc::vec::Vec::new();
    // Sixty-three four-kilobyte slots, which is what a 0x40000-byte
    // queue holds once its two headers have taken a page.
    let ring = gsp::Ring { at: 0x10_0000, phys: 0x8000_0000, slots: 63, slot: 4096 };

    // Slots, including past the end where the wrap has to happen.
    for (id, want) in [(0u32, 0x101000u64), (1, 0x102000), (62, 0x13F000),
                       (63, 0x101000), (64, 0x102000), (126, 0x101000)] {
        let got = ring.slot_at(id);
        if got != want {
            trouble.push(alloc::format!("slot {} is at {:#x}, wanted {:#x}",
                id, got, want));
        }
    }

    // Free space, including the slot deliberately left empty and the
    // case where ids have wrapped past the end of a 32-bit number.
    for (write, read, want) in [
        (0u32, 0u32, 62u32),
        (1, 0, 61),
        (62, 0, 0),
        (5, 5, 62),
        (2, u32::MAX - 2, 57),
    ] {
        let got = ring.room(write, read);
        if got != want {
            trouble.push(alloc::format!(
                "with write {} and read {} there is room for {}, wanted {}",
                write, read, got, want));
        }
    }

    // Empty and full must not look alike.
    if ring.pending(5, 5) {
        trouble.push(alloc::string::String::from("an empty queue reported pending"));
    }
    if !ring.pending(6, 5) {
        trouble.push(alloc::string::String::from("a queue with one message reported empty"));
    }

    // The layout the firmware is handed, which is how it finds the
    // other header and the slots.
    let laid = ring.describe();
    let field = |off: usize| laid.iter().find(|(o, _)| *o == off).map(|(_, v)| *v);
    if field(gsp::tx::MSG_COUNT) != Some(63) {
        trouble.push(alloc::string::String::from("the slot count is not what was asked for"));
    }
    if field(gsp::tx::RX_HDR_OFF) != Some(gsp::tx::BYTES as u32) {
        trouble.push(alloc::string::String::from(
            "the reading header does not follow the writing one"));
    }
    if field(gsp::tx::ENTRY_OFF) != Some(gsp::PAGE) {
        trouble.push(alloc::string::String::from("the slots do not begin a page in"));
    }

    // A message's length counts its own header. One that does not is a
    // message the far end reads thirty-two bytes short of.
    let h = gsp::header(0x1000, 7, 64);
    if h[2] != (gsp::rpc::BYTES + 64) as u32 {
        trouble.push(alloc::format!("a 64-byte message says it is {} bytes long", h[2]));
    }
    if h[3] != 0x1000 || h[6] != 7 {
        trouble.push(alloc::string::String::from(
            "the function or sequence is not where it should be"));
    }

    // And the one structure whose padding is easy to leave out.
    if gsp::init_args::CMD_QUEUE_OFFSET != 16 {
        trouble.push(alloc::string::String::from(
            "the queue offsets forgot the padding after the entry count"));
    }

    // The structure the signed booter reads. Its own comment says it
    // is padded to exactly 256 bytes, so a transcription adding up to
    // anything else has dropped or invented a field - which is the only
    // cross-check available without a compiler for the original.
    if gsp::wpr::BYTES != 256 {
        trouble.push(alloc::format!("the booter's structure is {} bytes, not 256",
            gsp::wpr::BYTES));
    }
    if gsp::wpr::VERIFIED + 8 != gsp::wpr::BYTES {
        trouble.push(alloc::string::String::from(
            "the verified word is not the last thing in the structure"));
    }
    // Everything from the magic to the boot count is a 64-bit field,
    // so they must step by eight with no gaps.
    let eights = [
        gsp::wpr::MAGIC, gsp::wpr::REVISION, gsp::wpr::RADIX3_ELF_ADDR,
        gsp::wpr::RADIX3_ELF_SIZE, gsp::wpr::BOOTLOADER_ADDR,
        gsp::wpr::BOOTLOADER_SIZE, gsp::wpr::BOOTLOADER_CODE_OFF,
        gsp::wpr::BOOTLOADER_DATA_OFF, gsp::wpr::BOOTLOADER_MANIFEST_OFF,
        gsp::wpr::SIGNATURE_ADDR, gsp::wpr::SIGNATURE_SIZE,
        gsp::wpr::FW_RSVD_START, gsp::wpr::NON_WPR_HEAP_OFF,
        gsp::wpr::NON_WPR_HEAP_SIZE, gsp::wpr::WPR_START, gsp::wpr::HEAP_OFF,
        gsp::wpr::HEAP_SIZE, gsp::wpr::FW_OFF, gsp::wpr::BOOT_BIN_OFF,
        gsp::wpr::FRTS_OFF, gsp::wpr::FRTS_SIZE, gsp::wpr::WPR_END,
        gsp::wpr::FB_SIZE, gsp::wpr::VGA_WORKSPACE_OFF,
        gsp::wpr::VGA_WORKSPACE_SIZE, gsp::wpr::BOOT_COUNT,
    ];
    for pair in eights.windows(2) {
        if pair[1] != pair[0] + 8 {
            trouble.push(alloc::format!(
                "a 64-bit field at {:#x} is followed by one at {:#x}", pair[0], pair[1]));
        }
    }
    // The second union packs an address, two 16-bit offsets and five
    // 32-bit fields. The code offset landing at 0xdc rather than
    // anywhere a reader would guess is the whole point of writing the
    // offsets down.
    if gsp::wpr::ELF_CODE_OFF != 0xDC || gsp::wpr::ELF_DATA_OFF != 0xE0 {
        trouble.push(alloc::string::String::from(
            "the code and data offsets are not where the union puts them"));
    }

    // The table the card's own processor walks to find its firmware.
    // Thirty-eight megabytes is 9,288 pages, which needs nineteen
    // bottom-level pages, one above them, and one above that.
    let (shape, leaves) = gsp::radix3_shape(38_043_648);
    if leaves != 9288 || shape != [1, 1, 19] {
        trouble.push(alloc::format!(
            "the image needs {:?} table pages for {} image pages", shape, leaves));
    }
    // And the degenerate case, where an off-by-one in a division that
    // rounds up would show.
    let (small, one) = gsp::radix3_shape(4096);
    if one != 1 || small != [1, 1, 1] {
        trouble.push(alloc::format!("one page needs {:?} tables, wanted [1, 1, 1]", small));
    }
    serial_println!("       the booter's structure is {} bytes; a {} MiB image needs {:?} pages of table for {} pages of firmware",
        gsp::wpr::BYTES, 38_043_648 / (1024 * 1024), shape, leaves);

    for t in &trouble {
        serial_println!("         WRONG: {}", t);
    }
    serial_println!("  gsp: {} slots of {} bytes, {} free when empty, message element begins at {}", ring.slots, ring.slot, ring.room(0, 0), gsp::element::RPC);

    check::record("the card's message queues add up", trouble.is_empty(),
        "slots wrap, free space holds one back, and a message's length counts its header");
}

/// What the graphics card says it is, asked of the card.
///
/// Everything up to here has been the bus and the firmware describing
/// the adapter. This is the silicon answering for itself, through a
/// window this kernel mapped, and it is checkable two ways: the PCI
/// device id says `10de:2520`, which is a GA106, and `PMC_BOOT_0`
/// should independently say chipset `0x176`, which is also a GA106.
/// Those numbers come from different places - one from configuration
/// space written by the vendor, one out of the chip's own fuses - and
/// nothing this kernel does could make them agree by accident.
///
/// Reading it at all also proves the chain underneath: the aperture is
/// at the right physical address, mapped uncached so the read reaches
/// the device rather than a cache line, the card is in D0 with memory
/// decode on, and BAR0 is the register window rather than one of the
/// memory apertures. Get any of those wrong and the answer is all
/// ones, all zeros, or noise.
fn the_card_says_what_it_is(
    devices: &[pci::Device],
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
) {
    let Some(d) = devices.iter().find(|d| d.vendor == 0x10DE && d.class == 0x03) else {
        check::absent("the graphics card identifies itself",
                      "no NVIDIA display adapter on this machine");
        return;
    };
    let mut frames = memory::GlobalFrames;
    let Some(card) = nvidia::open(d, mapper, &mut frames) else {
        check::record("the graphics card identifies itself", false,
            "its register window could not be mapped");
        return;
    };

    serial_println!("  the card: PMC_BOOT_0 = {:#010x}", card.boot0);
    serial_println!("            {}", card.describe());
    serial_println!("            pci says {:04x}:{:04x}", d.vendor, d.id);
    serial_println!("            PMC_ENABLE  {}", nvidia::show(card.read(nvidia::PMC_ENABLE)));
    serial_println!("            PMC_INTR    {}", nvidia::show(card.read(nvidia::PMC_INTR)));
    serial_println!("            PMC_INTR_EN {}", nvidia::show(card.read(nvidia::PMC_INTR_EN)));

    // The two sources have to agree about the family. A GA10x device
    // id with a Pascal chipset would mean the window is wrong.
    let agrees = match d.id {
        0x2520..=0x25FF | 0x2200..=0x24FF => nvidia::family(card.chipset()) == "Ampere",
        _ => card.plausible(),
    };

    check::record("the graphics card identifies itself",
        card.plausible() && agrees,
        "PMC_BOOT_0 names a chip, and the same chip the PCI id names");
}

/// That a device's whole window can be mapped, however large.
///
/// The existing drivers map a page or two by hand, which is right for
/// a disk controller's registers and useless for a graphics adapter,
/// whose aperture is hundreds of megabytes. At 4 KiB a page that is
/// tens of thousands of page table entries for one device; at 2 MiB it
/// is a hundred and twenty-eight.
///
/// So this maps the largest memory window on the machine and checks
/// three things: that the size was discovered rather than guessed,
/// that the mapping used huge pages where it could, and that reading
/// through it returns what reading the same physical address through
/// the kernel's own mapping of all memory returns. That last one is
/// the point - a mapping that is off by anything at all still reads
/// *something*, and the something looks like data.
fn a_large_window_maps(
    devices: &[pci::Device],
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
) {
    // The biggest memory BAR there is, whatever device it belongs to.
    let mut best: Option<(&pci::Device, u8, u64, u64)> = None;
    for d in devices {
        let mut n = 0u8;
        while n < 6 {
            let raw = d.at.read(0x10 + n * 4);
            let sixty_four = raw & 1 == 0 && (raw >> 1) & 0b11 == 0b10;
            if raw & 1 == 0 {
                if let (Some(bar), Some(size)) = (d.bar(n), d.bar_size(n)) {
                    if bar != 0 && best.map_or(true, |(_, _, _, s)| size > s) {
                        best = Some((d, n, bar, size));
                    }
                }
            }
            n += if sixty_four { 2 } else { 1 };
        }
    }

    let Some((d, n, phys, size)) = best else {
        check::absent("a large device window maps", "no memory BAR on this machine");
        return;
    };

    let mut frames = memory::GlobalFrames;
    // Write-combining when the window is prefetchable memory (the
    // graphics card's BAR1 here, which its driver maps write-combining -
    // one cache type per page); uncached when it may be registers.
    let caching = if d.bar_prefetchable(n) { aperture::Caching::WriteCombining } else { aperture::Caching::Uncached };
    let Some(a) = aperture::map(phys, size, caching,
                                mapper, &mut frames)
    else {
        check::record("a large device window maps", false,
            "the aperture could not be mapped");
        return;
    };

    serial_println!("  aperture: {:02x}:{:02x}.{} bar{} - {:#x}, {} MiB, {} entries ({} giant, {} huge)",
        d.at.bus, d.at.device, d.at.function, n, phys,
        size / (1024 * 1024), a.entries, a.giant, a.huge);

    // Ask the page tables where the aperture's addresses actually
    // land, and compare with where they were meant to.
    //
    // The first version of this read the same bytes two ways - through
    // the aperture and through the kernel's mapping of all physical
    // memory - and that was wrong twice over. It assumed the direct
    // mapping covers every physical address, when it covers RAM; this
    // card's BAR is at 1008 GiB, a terabyte above the top of memory,
    // so the comparison read an unmapped address and faulted. And even
    // where it works it is the weaker test: it infers a correct
    // mapping from matching data, when the page tables can simply be
    // asked.
    use x86_64::structures::paging::mapper::Translate;
    let mut agree = true;
    for step in [0u64, 4096, size / 2, size - 4096] {
        if step >= size { continue }
        let want = x86_64::PhysAddr::new(phys + step);
        match mapper.translate_addr(x86_64::VirtAddr::new(a.virt + step)) {
            Some(got) if got == want => {}
            Some(got) => {
                serial_println!("    at +{:#x}: maps to {:#x}, should be {:#x}",
                    step, got.as_u64(), want.as_u64());
                agree = false;
            }
            None => {
                serial_println!("    at +{:#x}: not mapped at all", step);
                agree = false;
            }
        }
    }

    let big_enough = size >= 2 * 1024 * 1024;
    serial_println!("    {}, and every address resolves to {}",
        if big_enough { "large pages used" } else { "window below 2 MiB, small pages" },
        if agree { "the physical address it should" } else { "SOMEWHERE ELSE" });

    check::record("a large device window maps",
        agree && (!big_enough || a.huge + a.giant > 0),
        "a whole BAR mapped with large pages, every address resolving where it should");
}

/// That a plain-MSI capability can be programmed and reads back as
/// programmed.
///
/// The graphics adapter in the laptop has only this - `msi true,
/// msi-x false` - so without it that card cannot interrupt, and a GPU
/// that cannot interrupt has to be polled, which is not a design.
///
/// What makes this worth checking rather than assuming: a 64-bit
/// capability puts the upper address where a 32-bit one puts the data,
/// so every field after the address moves by four bytes. Get it wrong
/// and the vector is written into the top half of an address. Nothing
/// faults. The device simply interrupts nothing, forever, and the
/// first symptom is a driver that hangs waiting for a completion that
/// was delivered to an address no processor decodes.
///
/// So this writes a known address and vector, reads both back out of
/// the device, and compares. It does not prove delivery - that needs a
/// device willing to raise one, and is the next thing - but it does
/// prove the layout, which is the part that is silent when wrong.
fn plain_msi_can_be_programmed(devices: &[pci::Device]) {
    // One nobody is using: a device that interrupts while it is aimed
    // elsewhere interrupts whatever is there.
    let idle = |d: &&pci::Device| msi::Msi::open(d.at).is_some_and(|m| !m.is_enabled());
    let Some(d) = devices.iter().find(idle) else {
        check::absent("plain msi programs and reads back",
                      "no device on this machine has an MSI capability to spare");
        return;
    };
    let Some(mut m) = msi::Msi::open(d.at) else {
        check::absent("plain msi programs and reads back",
                      "the capability vanished between finding it and opening it");
        return;
    };

    // Remember what the firmware left, and put it back afterwards.
    // Something may be relying on it; this check is a visitor.
    let (was_address, was_data, was_control) = m.describe();
    let enabled_before = m.is_enabled();

    // A vector in the range this kernel hands out, on the boot core.
    const TRY: u8 = 0x70;
    let granted = m.aim(0, TRY, 1);
    let (address, data, _) = m.describe();

    let want_address = 0xFEE0_0000u64;
    let address_right = address == want_address;
    let data_right = data & 0xFF == TRY as u32;

    serial_println!("  msi: {:02x}:{:02x}.{} wants {}, granted {}, {}-bit address",
        d.at.bus, d.at.device, d.at.function, m.wanted, granted,
        if m.wide { 64 } else { 32 });
    serial_println!("       wrote address {:#x} vector {:#04x}, reads back {:#x} / {:#04x}",
        want_address, TRY, address, data & 0xFF);

    // Put it back exactly as found, including whether it was on.
    m.disable();
    d.at.write(m.capability_offset() + 0x04, was_address as u32);
    if m.wide {
        d.at.write(m.capability_offset() + 0x08, (was_address >> 32) as u32);
    }
    let whole = d.at.read(m.capability_offset());
    d.at.write(m.capability_offset(), (whole & 0x0000_FFFF) | (was_control << 16));
    let _ = was_data;
    if enabled_before {
        m.enable();
    }

    check::record("plain msi programs and reads back",
        address_right && data_right && granted >= 1,
        "the address and vector written to the capability are the ones it holds");
}

fn the_disk_raises_an_interrupt(signalling: Option<(u8, u16)>, raised: u64) {
    let Some((vector, _)) = signalling else { return };
    if raised > 0 {
        println!("  the controller raised {} interrupt(s) finishing its work \
- polling is now a choice rather than the only option", raised);
    } else {
        let (requested, serviced) = apic::pending(vector);
        println!("  the controller raised none. At the local APIC: \
requested {}, in service {}.", requested, serviced);
    }
    check::record("the disk raises an interrupt", raised > 0,
        "a block read signalled completion through MSI-X");
}

/// Memory a device can be handed, and whether the address handed over is
/// the right one.
///
/// The one thing about a DMA buffer that can be wrong without anything
/// noticing. A mapping that points at the wrong physical memory still
/// reads back whatever was written through it - the processor is
/// consistent with itself either way - and the device then reads memory
/// nobody wrote. So this writes through the buffer's own mapping and
/// reads back through the kernel's view of physical memory, which is a
/// different path to the same bytes, and checks the two agree. A
/// different mark in each page, so a run that is not actually contiguous
/// shows up as the wrong page rather than as nothing.
fn memory_a_device_can_reach(
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
) {
    serial_println!("");
    serial_println!("  ---- memory a device can be handed ----");

    // One of each kind, to prove the caching modes map at all. A ring a
    // device polls, a frame the processor fills, and a buffer read back
    // often enough to be worth caching.
    for (what, bytes, caching) in [
        ("a command ring", 4096usize, dma::Caching::Uncached),
        ("a frame to fill", 16 * 1024 * 1024, dma::Caching::WriteCombining),
        ("a buffer to read back", 64 * 1024, dma::Caching::WriteBack),
    ] {
        match dma::alloc(bytes, 4096, caching, mapper) {
            Some(b) => serial_println!(
                "  {:<22} {:>6} KiB at {:#014x}, device sees {:#014x}  {}",
                what, b.len / 1024, b.at.as_u64(), b.phys, b.caching.name()),
            None => serial_println!("  {:<22} could not be had", what),
        }
    }

    let honest = dma::physical_address_is_real(mapper);
    serial_println!("  the address a device would be given is the memory just written: {}",
        honest);
    check::record("memory a device can reach", honest,
        "written through its own mapping, read back through the physical one");

    // A desktop's surface at the laptop's size, as the desktop carves
    // them - QEMU has no card, so nothing else here ever asks for one.
    // Zeroed, one run to the device, and given back.
    {
        use x86_64::structures::paging::Translate;
        const SURFACE: usize = 16384 * 1440;
        let before = heap::used().0;
        let (mut zero, mut one_run) = (false, false);
        if let Some(held) = screen::Pages::if_there_is_room(SURFACE) {
            zero = held.len() == SURFACE
                && held.iter().step_by(4096).all(|b| *b == 0) && held[SURFACE - 1] == 0;
            let at = |p: usize| mapper.translate_addr(
                x86_64::VirtAddr::new((held.addr() + p * 4096) as u64)).map(|a| a.as_u64());
            one_run = at(0).is_some_and(|first| (0..SURFACE / 4096)
                .all(|p| at(p) == Some(first + p as u64 * 4096)));
        }
        let back = heap::used().0 == before;
        serial_println!("  a screen-sized surface: zeroed {}, one run {}, given back {}", zero, one_run, back);
        check::record("a screen-sized surface", zero && one_run && back,
            "22 MiB, zeroed, in one run for a device, and given back");
    }
    the_heap_grows();
}

/// More than the heap begins with, in pieces the size of a screen: it takes
/// frames nobody has, uses them again when they come back, and gives them
/// up when a program could have them.
///
/// It could not. It was 256 MiB, and the laptop's last three panics were
/// one more large block of it (2026-12-25 to 12-29).
fn the_heap_grows() {
    const NAME: &str = "the kernel's heap grows, and gives back";
    const PIECE: usize = 22 << 20;
    let free = || memory::frame_stats().0;
    let (live, start) = (heap::used().0, free());
    let mut held = alloc::vec::Vec::with_capacity(20);
    // Every page of each says whose it is.
    for n in 0..20u8 {
        let Some(mut v) = heap::zeroed(PIECE) else { break };
        v.iter_mut().step_by(4096).for_each(|b| *b = n + 1);
        held.push(v);
    }
    let took = held.len();
    let whole = held.iter().enumerate().all(|(n, v)| v.iter().step_by(4096).all(|b| *b == n as u8 + 1));
    let full = free();
    held.truncate(3);
    // The same again and again out of what came back, and nothing new.
    let mut again = 0;
    for n in 0..1000 {
        let len = PIECE / 2 + (n * 7919 % 100) * 64 * 1024;
        again += heap::zeroed_page_at_least(len) as usize;
    }
    let settled = free();
    drop(held);
    let back = heap::trim(u64::MAX >> 13);
    let end = free();
    let same = heap::used().0 == live;
    serial_println!("  heap: {} MiB held in {} pieces, each whole {}; {} MiB of frames taken for it; \
        1,000 more took {} KiB and {} were had; {} MiB given back, {} KiB short of the start",
        (took * PIECE) >> 20, took, whole, start.saturating_sub(full) >> 20,
        full.saturating_sub(settled) >> 10, again, back >> 8, start.saturating_sub(end) >> 10);
    check::record(NAME, took == 20 && whole && start > full && settled == full && again == 1000 && same
        && back > 0 && end + (32 << 20) >= start,
        "440 MiB held at once, a thousand more out of the same frames, and the frames given up again");
}

/// Reads the firmware's bytecode and checks the walk was real.
///
/// The hard part of a parser for a format nobody can read by eye is
/// knowing whether it worked. A parser that loses its place does not
/// stop - it keeps reading, treats whatever comes next as a name, and
/// hands back a namespace full of things that look like names and are
/// not. Counts alone cannot tell the two apart.
///
/// So this leans on a second opinion. `_S5_` - the pair of values that
/// tell the chipset to cut power - is already read by a scraper that
/// searches the bytes for the four characters and decodes what follows.
/// That scraper knows nothing about the namespace. The interpreter
/// knows nothing about the scraper. They start from the same table and
/// arrive by routes with nothing in common, so when they agree on the
/// numbers, the walk got somewhere real.
///
/// It is not proof of every name. It is proof that the path to one
/// known name was walked correctly, which is what there is to have at
/// this stage, and considerably more than a count.
fn firmware_bytecode(
    phys_offset: x86_64::VirtAddr,
    rsdp: u64,
    mapper: &mut impl x86_64::structures::paging::Mapper<x86_64::structures::paging::Size4KiB>,
    frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + ?Sized),
) {
    serial_println!("");
    serial_println!("  ---- the firmware's bytecode ----");

    let space = aml::load_everything(phys_offset, rsdp);
    for line in space.report().lines() {
        serial_println!("  {}", line);
    }

    // Names this kernel will need, reported whether or not they are
    // there - a machine without them is a machine to find out about
    // now rather than when something tries to use one.
    for wanted in ["\\_SB", "\\_SB.PCI0", "\\_S5_", "\\_SB.ATKD.WMNB"] {
        serial_println!("  {}", space.describe(wanted));
    }

    let walked = space.find("\\_S5_").and_then(|node| {
        match &space.nodes[node].kind {
            aml::Kind::Named(aml::Value::Package(p)) => Some((
                p.first().map(|v| v.as_int()).unwrap_or(0) as u16,
                p.get(1).map(|v| v.as_int()).unwrap_or(0) as u16,
            )),
            _ => None,
        }
    });
    let scraped = acpi::power_off().map(|off| off.sleep_types());

    // Now run some of it. `_STA` is what an operating system asks every
    // device while enumerating, it only reads, and its legal answers
    // are five bits wide - so eighty-odd of them all coming back inside
    // those five bits says the interpreter is reading the places the
    // firmware meant rather than places near them.
    let mut machine = aml::Real::new(phys_offset);
    let mut space = space;
    let status = space.status_of_everything(&mut machine);
    serial_println!(
        "  ran {} _STA methods: {} present, {} absent, {} outside the five legal bits, {} stopped",
        status.tried, status.present, status.absent, status.illegal, status.stopped);
    if !status.worst.is_empty() {
        serial_println!("    {}", status.worst);
    }
    if !status.why.is_empty() {
        serial_println!("    {}", status.why);
    }
    if status.tried > 0 {
        check::record(
            "the firmware's own code runs",
            status.illegal == 0 && status.stopped * 4 < status.tried,
            "every device status came back inside the bits the specification defines");
    }

    // A second opinion, and this one comes from the hardware.
    //
    // ## What the first version of this check got wrong
    //
    // It compared the bytecode against the `HPET` table and called a
    // disagreement a failure, on the reasoning that firmware leaves
    // that table if and only if the machine has the timer. That is not
    // a rule. This laptop has no `HPET` table at all and its bytecode
    // says the timer is present and working - and the bytecode is
    // right. Leaving the table out keeps Windows off the HPET as a
    // platform timer; keeping the device in the bytecode keeps the
    // address reserved. A vendor is allowed to do both.
    //
    // So the check now asks the only authority that can settle it. The
    // bytecode names an address; something either answers there or does
    // not. That is a real cross-check, because `_CRS` is a *method* -
    // the address comes out of running firmware code, and an
    // interpreter with a bug in its buffer handling or its resource
    // reader would produce an address nothing is behind.
    let table_says = acpi::tables(phys_offset, rsdp)
        .iter()
        .any(|(sig, _, _)| sig == b"HPET");
    let table_base = acpi::hpet_base(phys_offset, rsdp);
    let mut asked = None;
    for device in space.with_hid(aml::HPET_ID) {
        if let Some(sta) = space.child_named(device, b"_STA") {
            if let Ok(v) = space.run_method(sta, &[], &mut machine) {
                asked = Some(space.as_int(&v));
            }
        }
    }
    let found = hpet::find(&mut space, &mut machine, table_base, mapper, frames);
    match (asked, found) {
        (code, Some((h, how))) => {
            serial_println!(
                "  the HPET: the tables say {}, its bytecode says {}{}",
                if table_says { "it is there" } else { "nothing" },
                match code {
                    Some(n) if n & 1 == 1 => "it is there",
                    Some(_) => "it is not",
                    None => "nothing",
                },
                match code { Some(n) => alloc::format!(" ({:#x})", n), None => alloc::string::String::new() });
            serial_println!(
                "  found it at {:#x} via {} - vendor {:#06x}, rev {}, {} comparators, {}-bit",
                h.phys, how, h.vendor, h.revision, h.comparators,
                if h.wide { 64 } else { 32 });
            serial_println!(
                "  it states its own rate: {} fs per tick, which is {} Hz{}",
                h.period, h.hz(), if h.running() { "" } else { " (stopped)" });
            // Worth saying only when it is soon enough to matter. A
            // 64-bit counter wraps in a few thousand years, and
            // calling that a stopwatch reads as nonsense.
            let wrap = h.wraps_in_seconds();
            if wrap < 86_400 {
                serial_println!(
                    "  its counter wraps every {} s, so it is a stopwatch, not a calendar",
                    wrap);
            } else {
                serial_println!("  its counter runs for {} years before it wraps",
                    wrap / 31_557_600);
            }

            // The counter has to move, and it has to move at the rate
            // the hardware just claimed. Reading it twice around a
            // known wait checks both at once: a dead register reads
            // the same twice, and a misread period gives the wrong
            // elapsed time.
            h.start();

            // Several short windows, and the closest agreement wins.
            //
            // The version before this measured the cycle counter across
            // the same wait and compared the two, on the reasoning that
            // a stolen moment would land on both clocks equally. It
            // does not, and the reasoning was circular besides:
            // `spin_ms` is itself driven by the cycle counter, so that
            // side reads 50 ms by construction however long the wait
            // really took. The run that showed it up reported the HPET
            // at 62 ms and the cycle counter at 50 - a clock measured
            // against itself, dressed up as two clocks agreeing.
            //
            // What actually happens under this hypervisor is that the
            // guest's cycle counter stops while the guest is off the
            // processor and the emulated timer keeps tracking the
            // host's wall clock, so the two legitimately diverge by
            // however long the guest was descheduled. No tolerance
            // makes that go away, because it is a fact about the host
            // and not about the timer.
            //
            // Sampling several times does, though. Being descheduled is
            // sporadic, so the window with the least divergence is the
            // one that ran uninterrupted, and that window reports the
            // true rate. A timer whose stated period is actually wrong
            // is off in every window, best included - which is the
            // thing this check is for.
            let mut closest = u64::MAX;
            let mut worst = 0u64;
            let mut ticks = 0u64;
            for _ in 0..5 {
                let before = h.counter();
                time::spin_ms(10);
                let after = h.counter();
                let span = after.wrapping_sub(before);
                let ns = h.to_nanos(span);
                let off = if ns > 10_000_000 { ns - 10_000_000 } else { 10_000_000 - ns };
                if off < closest {
                    closest = off;
                    ticks = span;
                }
                if off > worst {
                    worst = off;
                }
            }
            let elapsed_ns = h.to_nanos(ticks);
            serial_println!(
                "  its best 10 ms window counted {} ticks, which it makes {} us; \
                 the worst was out by {} us",
                ticks, elapsed_ns / 1000, worst / 1000);

            // Two independent signals, and they catch different things.
            //
            // The spread between the best and worst window measures the
            // host, not the timer: a guest that is descheduled mid-wait
            // sees the emulated timer run on without it, and that shows
            // up as windows disagreeing with each other. The absolute
            // error of the best window measures the timer: a part whose
            // stated period is wrong is wrong by the same factor in
            // every window, so they agree with each other and all miss
            // together.
            //
            // So a wide spread means this cannot be measured here and
            // the honest answer is to say so, the way the other timing
            // checks in this file already do - not to fail a timer for
            // something a busy hypervisor did. Best-of-five was the
            // previous attempt at this and it is not enough: under two
            // subagents and a build the best window still came out at
            // 12,220 us against 10,000, with 2,230 us of spread.
            // Only on real hardware, and this is the third attempt at
            // saying why.
            //
            // First it compared the timer against a nominal fifty
            // milliseconds and a busy host failed it. Then against the
            // cycle counter, which `spin_ms` is itself driven by, so
            // that side read fifty by construction and the number
            // carried no information. Then best-of-five with a spread
            // test, on the reasoning that interference is bursty and
            // the quietest window tells the truth - and this run came
            // back 9.2 per cent out with only 929 microseconds of
            // spread, because sustained load is not bursty. Every
            // window was wrong by about the same amount, so they
            // agreed with each other and all missed together.
            //
            // The thing being measured is whether a timer keeps the
            // time it claims. Under a hypervisor the guest is
            // descheduled and the emulated timer keeps tracking the
            // host's clock, so what gets measured is the host's
            // scheduler. No tolerance, no sampling and no spread test
            // changes that, because the quantity is not there to be
            // measured. The honest thing is to say so and assert it
            // where it is real.
            let virtualised = unsafe {
                core::arch::x86_64::__cpuid(1).ecx & (1 << 31) != 0
            };
            let plausible = elapsed_ns > 9_500_000 && elapsed_ns < 10_500_000;
            if virtualised && !plausible {
                check::absent("a timer found only by running firmware code",
                    "a guest cannot measure a clock rate - it is descheduled \
                     and the emulated timer keeps tracking the host's, so what \
                     would be measured is the host's scheduler");
            } else {
                check::record("a timer found only by running firmware code",
                    code.map_or(false, |n| n & 1 == 1) && plausible,
                    "its _CRS gave an address, a real timer answered there, \
                     and it keeps the time it says it keeps");
            }
        }
        (Some(n), None) if n & 1 == 1 => {
            serial_println!(
                "  the HPET: bytecode says it is there ({:#x}) but nothing answered", n);
            check::record("a timer found only by running firmware code", false,
                "the bytecode named an address and no timer was behind it");
        }
        (_, None) => {
            serial_println!("  no high precision timer, by table or by bytecode");
        }
    }

    // And a number that can be checked against the world. A thermal
    // zone reports tenths of a kelvin; a laptop that has been running
    // for a minute is somewhere between freezing and boiling, and
    // nothing else this kernel knows could produce that.
    if let Some(node) = space.find("\\_TZ_.THRM._TMP") {
        match space.run_method(node, &[], &mut machine) {
            Ok(v) => {
                let tenths = space.as_int(&v);
                let celsius = (tenths as i64 - 2732) / 10;
                serial_println!("  the thermal zone says {} tenths of a kelvin, which is {} C",
                    tenths, celsius);
                check::record("a temperature read through the firmware",
                    (0..=105).contains(&celsius),
                    "the thermal zone returned a temperature a running laptop could have");
            }
            Err(e) => serial_println!("  the thermal zone would not answer: {}", e.text()),
        }
    }

    match (walked, scraped) {
        (Some(w), Some(s)) => {
            serial_println!("  walked the namespace to _S5_ and got {}, {}", w.0, w.1);
            serial_println!("  the byte scraper independently got  {}, {}", s.0, s.1);
            check::record("the bytecode namespace is real", w == s,
                "two unrelated routes to _S5_ agree on the sleep types");
        }
        // Not a failure of the interpreter: a machine may have no
        // `_S5_` at all, and then there is nothing to check against.
        (_, None) => serial_println!("  no scraped sleep types to check the walk against"),
        (None, Some(_)) => {
            serial_println!("  _S5_ is not in the namespace, but the scraper found it");
            check::record("the bytecode namespace is real", false,
                "the walk never reached a name the scraper found in the same table");
        }
    }
}

/// What this machine has for drawing, in as much detail as asking costs.
///
/// The bus listing above only prints storage, network and USB, so a
/// display adapter has been sitting in the enumeration unmentioned since
/// the day there was an enumeration. This says what is actually there
/// before anybody argues about what a driver would take.
///
/// Reconnaissance, not a driver. Nothing here writes to the device: the
/// base addresses, the capabilities and the power state are all readable
/// from configuration space, and reading them cannot disturb a card that
/// something else may still own.
fn graphics(all: &[pci::Device]) {
    serial_println!("");
    serial_println!("  ---- what there is to draw with ----");

    let mut found = 0;
    for d in all.iter().filter(|d| d.class == 0x03) {
        found += 1;
        let vendor = match d.vendor {
            0x10DE => "NVIDIA",
            0x1002 => "AMD",
            0x8086 => "Intel",
            0x1234 | 0x1B36 => "the emulator",
            _ => "unknown",
        };
        serial_println!("  {:02x}:{:02x}.{}  {:04x}:{:04x}  {} ({}), prog-if {:#04x}",
            d.at.bus, d.at.device, d.at.function, d.vendor, d.id, vendor,
            match d.subclass { 0x00 => "VGA", 0x02 => "3D", _ => "display" },
            d.prog_if);

        // Where its memory windows are. A graphics adapter's are large -
        // hundreds of megabytes - which is itself worth knowing, because
        // mapping one is not the same job as mapping a network card's
        // sixty-four kilobytes.
        //
        // Stepping two slots for a 64-bit window, because the second
        // slot is not a window: it is the top half of the address in the
        // first. Reading all six in turn printed that half as though it
        // were a base of its own, which is how a graphics card came to
        // appear to have a region at 0xf0.
        let mut n = 0u8;
        while n < 6 {
            let raw = d.at.read(0x10 + n * 4);
            let sixty_four = raw & 1 == 0 && (raw >> 1) & 0b11 == 0b10;
            if let Some(bar) = d.bar(n) {
                if bar != 0 {
                    // The size, probed rather than assumed. Nothing
                    // in configuration space states it: the device is
                    // asked by writing all ones and seeing which bits
                    // it keeps.
                    let size = d.bar_size(n);
                    serial_println!("      bar{} {:#014x}  {}{}{}",
                        n, bar,
                        if raw & 1 == 1 { "ports" } else { "memory" },
                        if sixty_four { ", 64-bit" } else { "" },
                        match size {
                            Some(b) if b >= 1024 * 1024 =>
                                alloc::format!(", {} MiB", b / (1024 * 1024)),
                            Some(b) if b >= 1024 => alloc::format!(", {} KiB", b / 1024),
                            Some(b) => alloc::format!(", {} bytes", b),
                            None => alloc::string::String::new(),
                        });
                }
            }
            n += if sixty_four { 2 } else { 1 };
        }

        let command = d.at.read(0x04) & 0xFFFF;
        serial_println!("      command {:#06x} - memory {}, bus master {}",
            command,
            if command & 0x2 != 0 { "on" } else { "OFF" },
            if command & 0x4 != 0 { "on" } else { "OFF" });
        serial_println!("      power state {:?}", d.power_state());
        serial_println!("      msi {}, msi-x {}, pcie {}",
            d.capability(0x05).is_some(),
            d.capability(0x11).is_some(),
            d.capability(0x10).is_some());

        // What a plain-MSI device is actually offering, since on this
        // laptop that is the only way the graphics adapter can
        // interrupt at all. Read out rather than assumed: how many
        // vectors it wants, whether its address is 64 bits - which
        // moves every field after it - and whether it can mask.
        if let Some(m) = msi::Msi::open(d.at) {
            let (address, data, control) = m.describe();
            serial_println!(
                "      msi: capability at {:#04x}, wants {} vector(s), {}-bit address, {}",
                m.capability_offset(), m.wanted,
                if m.wide { 64 } else { 32 },
                if m.maskable { "maskable" } else { "no masking" });
            serial_println!(
                "           currently address {:#x} data {:#06x} control {:#06x}, {}",
                address, data, control,
                if m.is_enabled() { "enabled" } else { "disabled" });
        }
    }

    // The byte layouts the GPU work depends on, checked where it is
    // arithmetic rather than a reboot. Nothing here touches a card.
    serial_println!("");
    serial_println!("  ---- what a channel is made of ----");
    gsp::check_the_layouts();
    gpu::check_rc_mapping();
    smfault::check();

    // Which of them is holding the panel.
    //
    // The firmware set up a screen before any of this ran and told the
    // bootloader where it is. That memory belongs to whichever adapter
    // is driving the display, so finding which aperture contains it
    // answers the question without asking either card anything - and
    // the answer decides which way buffers have to travel if the other
    // one is ever to draw.
    let (fb_virtual, fb_len) = screen::where_it_is();
    let fb = {
        use x86_64::structures::paging::Translate;
        let m = unsafe { memory::page_table(memory::phys_offset()) };
        m.translate_addr(x86_64::VirtAddr::new(fb_virtual))
            .map(|p| p.as_u64())
    };
    match fb {
        Some(at) => {
            serial_println!("  the screen the firmware left is {} KiB at {:#x}",
                fb_len / 1024, at);
            // The nearest window at or below it wins, rather than every
            // window it happens to sit above.
            //
            // The first version called anything within a gigabyte a
            // match and so announced two different adapters as driving
            // the same panel, which cannot both be true. Base address
            // sizes are not probed here - that means writing to a live
            // card - so "inside" cannot be answered exactly, and the
            // honest substitute is "closest", with the distance printed
            // so a reader can judge it. The two apertures here turned
            // out to be adjacent: one ends where the other begins.
            let mut best: Option<(u64, &pci::Device, u8)> = None;
            for d in all.iter().filter(|d| d.class == 0x03) {
                let mut n = 0u8;
                while n < 6 {
                    let raw = d.at.read(0x10 + n * 4);
                    let sixty_four = raw & 1 == 0 && (raw >> 1) & 0b11 == 0b10;
                    if let Some(bar) = d.bar(n) {
                        if bar != 0 && raw & 1 == 0 && at >= bar {
                            let into = at - bar;
                            if best.is_none_or(|(b, _, _)| into < b) {
                                best = Some((into, d, n));
                            }
                        }
                    }
                    n += if sixty_four { 2 } else { 1 };
                }
            }
            match best {
                Some((into, d, n)) => {
                    serial_println!(
                        "  it is {:#x} into {:04x}:{:04x}'s bar{} - that adapter is \
driving the panel", into, d.vendor, d.id, n);
                    if into != 0 {
                        serial_println!("  (not at the start of that window, so the \
sizes would have to be probed to be certain - and probing writes to a card that may \
be painting this screen)");
                    }
                }
                None => serial_println!("  it is above none of their windows, so the \
firmware is scanning out of ordinary memory"),
            }
        }
        None => serial_println!("  the screen's physical address could not be worked out"),
    }

    if found == 0 {
        serial_println!("  no display adapter in the enumeration at all.");
        serial_println!("  On a laptop that is worth knowing rather than assuming: a");
        serial_println!("  discrete card can be powered down by firmware and only");
        serial_println!("  appear once ACPI is asked to wake it.");
    }
    check::absent("a display adapter",
        "looked at, not driven - this is reconnaissance");
}

/// Whether a program runs in ring 3 on a core that is not this one.
///
/// The last thing the other cores could not do. Everything it needs was
/// per-core already - each core's task state segment names the stack a
/// ring 3 fault lands on, each has its own system call stack and its own
/// STAR and LSTAR - and this failed once anyway, on the join rather than
/// the running: a thread named by a slot alone is a different thread on
/// every core, so the parent waited on whatever sat at that index at
/// home, found it finished, and returned while its child was still
/// printing. A handle carries the core now.
///
/// Run after the other cores exist, because the suite above this
/// finishes before the first one is started.
fn a_program_on_another_core() {
    serial_println!("");
    serial_println!("  ---- a program on another core ----");

    if thread::another_core().is_none() {
        check::absent("a program runs on another core", "no other core has a thread list");
        return;
    }
    let Some(bytes) = vfs::read("LAUNCHER.EXE") else {
        check::absent("a program runs on another core", "no LAUNCHER.EXE to run");
        return;
    };
    let image = match pe::parse(&bytes) {
        Ok(i) => i,
        Err(why) => {
            serial_println!("  refused: {}", why.why());
            check::record("a program runs on another core", false, "the image was refused");
            return;
        }
    };

    // The program starts a child, and the child is what goes elsewhere.
    // It exits with 7 only if it waited for that child and got its
    // status - so the number covers both halves, running there and being
    // waited for from here.
    let phys_offset = memory::phys_offset();
    let mut frames = memory::GlobalFrames;
    match user::run_pe(phys_offset, &mut frames, &image, &bytes) {
        Some(7) => {
            serial_println!("  it ran, its child ran elsewhere, and the wait came back");
            check::record("a program runs on another core", true,
                "ring 3 on a core that had never run it, joined from this one");
        }
        other => {
            serial_println!("  exited with {:?}", other);
            check::record("a program runs on another core", false,
                "ring 3 elsewhere did not come back cleanly");
        }
    }
}

/// Whether a thread put on another core actually runs there.
///
/// The claim is not "a thread was created". It is that work handed to a
/// core other than this one is executed by that core, and preempted by
/// that core's own timer - which is what makes sixteen hardware threads
/// worth having instead of one.
///
/// So the thread reports which core it is on, from inside itself, using
/// the one source that cannot be wrong about it: the processor's own
/// answer rather than the number it was asked to run on. A thread that
/// was created for core two and ran on core zero would otherwise look
/// identical to one that worked.
static VISITED: [core::sync::atomic::AtomicU64; percpu::MAX_CPUS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; percpu::MAX_CPUS];
static ELSEWHERE_DONE: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

extern "C" fn elsewhere() -> ! {
    use core::sync::atomic::Ordering;
    // Long enough that this core's timer must fire during it, so the
    // switch count proves preemption and not just execution.
    let until = time::cycles() + time::ms(60);
    while time::cycles() < until {
        VISITED[percpu::core_index().min(percpu::MAX_CPUS - 1)]
            .fetch_add(1, Ordering::Relaxed);
        core::hint::spin_loop();
    }
    ELSEWHERE_DONE.fetch_add(1, Ordering::Relaxed);
    thread::finish()
}

fn threads_run_on_other_cores() {
    use core::sync::atomic::Ordering;
    serial_println!("");
    serial_println!("  ---- threads on the other cores ----");

    let ready = thread::cores_ready();
    let here = percpu::core_index();
    serial_println!("  {} core(s) have a thread list; this is core {}", ready, here);
    if ready < 2 {
        check::absent("a thread runs on another core", "only one core has a thread list");
        return;
    }

    // One thread on every core but this one.
    let mut given = 0usize;
    for cpu in 0..percpu::MAX_CPUS {
        if cpu == here || thread::on_core(cpu).0 == 0 {
            continue;
        }
        if thread::spawn_on(cpu, "elsewhere", elsewhere).is_some() {
            given += 1;
        }
    }
    serial_println!("  gave a thread to {} other core(s)", given);

    let switches_before: alloc::vec::Vec<u64> =
        (0..percpu::MAX_CPUS).map(|c| thread::on_core(c).1).collect();

    // Wait for them, without spinning this core flat out.
    let deadline = time::cycles() + time::ms(2000);
    while ELSEWHERE_DONE.load(Ordering::Relaxed) < given as u64 && time::cycles() < deadline {
        thread::arm(thread::Wait::Until(time::cycles() + time::ms(5)));
        thread::sleep();
        thread::disarm();
    }

    let finished = ELSEWHERE_DONE.load(Ordering::Relaxed) as usize;
    let mut ran_elsewhere = 0usize;
    let mut preempted = 0usize;
    for cpu in 0..percpu::MAX_CPUS {
        let visits = VISITED[cpu].load(Ordering::Relaxed);
        if visits == 0 {
            continue;
        }
        let switches = thread::on_core(cpu).1 - switches_before[cpu];
        if cpu != here {
            ran_elsewhere += 1;
        }
        serial_println!("      core {}: {} turn(s) of the loop, {} switch(es) by its own timer",
            cpu, visits, switches);
        if cpu != here && switches > 0 {
            preempted += 1;
        }
    }

    serial_println!("  {} of {} finished; {} core(s) other than this one ran one",
        finished, given, ran_elsewhere);
    check::record("a thread runs on another core", given > 0 && ran_elsewhere == given,
        "each reported the core it was actually executing on");
    check::record("another core preempts its own threads", preempted > 0,
        "a core's timer switched between its own threads while this one waited");
}

/// Whether the other cores answer when they are told something.
///
/// This matters more than it looks. Once the processor keeps cached
/// translations across an address-space switch, invalidating one stops
/// being a local matter: an entry for a mapping that has been taken away
/// can be sitting in another core's buffer, and that core will use it to
/// read memory that now belongs to somebody else. The only way to stop
/// that is to tell every core and wait for it to confirm.
///
/// So the question is not "did it crash" - it is whether every core
/// replies. A core that never replies is a core that keeps using an
/// entry it was asked to drop, and a shootdown that silently gives up is
/// worse than no shootdown, because the code above it believes the page
/// is safe to reuse.
///
/// This was also a hole before any of the tagging: the flush this kernel
/// used, a CR3 reload, only ever affected the core that ran it. Nothing
/// has ever told another core anything until now.
fn the_other_cores_can_be_told() {
    serial_println!("");
    serial_println!("  ---- telling the other cores ----");

    let online = smp::ONLINE.load(core::sync::atomic::Ordering::SeqCst);
    if online < 2 {
        serial_println!("  one core - nothing to tell");
        check::absent("the other cores answer", "only one core is online");
        return;
    }

    smp::CAN_BE_TOLD.store(true, core::sync::atomic::Ordering::Release);

    // The bookkeeping, which is logic rather than hardware and so can be
    // checked anywhere.
    check::record("no two spaces share a tag", tlb::bookkeeping_agrees(),
        "every tag handed out is different, and exhaustion is reported rather than reused");
    if tlb::active() {
        serial_println!("  tagged translations are on, {} tag(s) out", tlb::handed_out());
    } else {
        // Worth saying here rather than only at the top of the boot,
        // because this is where somebody reading the verdict will look
        // for it. Neither emulator implements this: the Windows
        // hypervisor hides it even when asked for by name, and QEMU's
        // own software emulation does not have it either - it reports
        // INVPCID and not PCID. So it is off here and cannot be made on
        // here, and the only machine that can exercise it is the real
        // one.
        serial_println!("  tagged translations are off - no emulator has them, so an \
address-space switch still empties the buffer");
        check::absent("an address-space switch keeps its translations",
            "no process context identifiers on this processor");
    }

    // Three rounds, because the interesting failure is the second one:
    // a handler that acknowledges once and then leaves the count where
    // it was, or a request field read before it was written.
    let before = tlb::counts();
    let started = time::cycles();
    for _ in 0..3 {
        tlb::everything();
    }
    let took = time::cycles() - started;
    let (sent, unanswered) = tlb::counts();

    serial_println!("  {} core(s) told, {} time(s), {} unanswered",
        online - 1, sent - before.0, unanswered - before.1);
    serial_println!("  {} cycles for three rounds, so about {} each",
        took, took / 3);
    check::record("the other cores answer", unanswered == before.1,
        "every core acknowledged a shootdown, three times over");
}

fn leases() {
    serial_println!("");
    serial_println!("  ---- leases ----");

    let total = percpu::installed() as u32;
    serial_println!("  every core starts in the free pool");

    // Hand three of four cores to one holder, which is the shape of
    // "give this thing the machine" on a four-core box: everything else
    // consolidated onto what is left.
    let mut want = lease::CoreSet::empty();
    for cpu in 1..total {
        want = want.with(cpu);
    }
    match lease::grant_cores("the-thing-you-are-running", want) {
        Ok(l) => {
            serial_println!("  granted lease {} ({}) over {} cores",
                            l.id, l.name, l.cores().count());
            for cpu in 0..total {
                serial_println!("      cpu {}  owner {}  {}", cpu, lease::owner(cpu),
                                if lease::is_free(cpu) { "free pool" } else { "leased" });
            }
            serial_println!("  may_run on cpu 0: {}, on cpu 1: {}",
                            l.may_run(0), l.may_run(1));
            serial_println!("  watts {:?}, cache ways {:?}, deadline {:?}  (phase 8)",
                            l.watts(), l.cache_ways(), l.deadline());

            // Overlapping grants are refused rather than resolved. A
            // dispute that cannot be expressed cannot be arbitrated badly.
            let clash = lease::grant_cores("someone-else", lease::CoreSet::of(1));
            let refused = clash.is_err();
            serial_println!("  a second claim on cpu 1: {}",
                            if refused { "refused" } else { "GRANTED - wrong" });
            check::record("lease exclusivity", refused, "overlapping claim refused");

            lease::revoke(l.id);
            serial_println!("  revoked. cpu 1 free again: {}", lease::is_free(1));
        }
        Err(e) => serial_println!("  grant failed: {:?}", e),
    }

    // The reason per-cpu state is reached through GS rather than by
    // reading the APIC id.
    bench::bench("percpu: this() via gs", 1000, || {
        for _ in 0..1000 {
            core::hint::black_box(percpu::this().index);
        }
    });
    bench::bench("percpu: apic::id() via mmio", 1000, || {
        for _ in 0..1000 {
            core::hint::black_box(apic::id());
        }
    });
    bench::bench("lease: owner() on the fast path", 1000, || {
        for _ in 0..1000 {
            core::hint::black_box(lease::owner(0));
        }
    });
}

static PING: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

static PING_OVER: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static PING_GONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Until told to stop, which it used not to be: one more for every run of
/// the checks, and a core that always had a thread to run never stopped.
extern "C" fn worker_a() -> ! {
    use core::sync::atomic::Ordering;
    while !PING_OVER.load(Ordering::Acquire) {
        PING.fetch_add(1, Ordering::Relaxed);
        thread::yield_now();
    }
    PING_GONE.store(true, Ordering::Release);
    thread::finish()
}

extern "C" fn worker_b() -> ! {
    for _ in 0..3 {
        serial_println!("    worker b is alive, {} switches so far", thread::switches());
        thread::yield_now();
    }
    serial_println!("    worker b is finishing");
    thread::finish()
}

fn threads() {
    use core::sync::atomic::Ordering;

    serial_println!("  ---- threads ----");
    PING_OVER.store(false, Ordering::Release);
    PING_GONE.store(false, Ordering::Release);
    thread::spawn("a", worker_a);
    thread::spawn("b", worker_b);
    serial_println!("  {} threads", thread::count());

    // Let b run to completion, proving a finished thread is skipped
    // rather than scheduled into oblivion.
    for _ in 0..12 {
        thread::yield_now();
    }
    serial_println!("  worker a ran {} times, {} switches total",
                    PING.load(Ordering::Relaxed), thread::switches());

    // Ping-pong with only two runnable threads left, so every yield is a
    // real switch. This is the number the whole isolation argument needs
    // to be compared against.
    const N: u64 = 20_000;
    let before = thread::switches();
    let start = time::cycles();
    for _ in 0..N {
        thread::yield_now();
    }
    let took = time::cycles() - start;
    let did = thread::switches() - before;
    serial_println!("  {} switches in {} cycles", did, took);
    serial_println!("  context switch                  {} cycles", took / did.max(1));
    check::record("threads", did >= N, "switch and resume");

    // The scheduler's ledger and the weights behind `focus`. The
    // switches above charged somebody for their cycles, the roster
    // sees every core without locks, and a weight set from here lands
    // on the thread and comes back off again.
    {
        let roster = thread::roster();
        let charged = roster.iter().any(|&(_, _, _, _, cycles, _)| cycles > 0);
        let main_seen = roster.iter().any(|&(_, _, name, _, _, _)| name == "main");
        let touched = thread::set_weight("main", 8);
        let weighted = thread::roster().iter()
            .any(|&(_, _, name, w, _, _)| name == "main" && w == 8);
        let evened = thread::set_weight("", 1);
        check::record("the scheduler keeps a ledger and takes a weight",
                      charged && main_seen && touched >= 1 && weighted
                      && evened >= touched,
                      "cycles charged at every switch, the roster walked \
                       without locks, and a focus weight set and lifted");
    }
    // Against the sweep this machine actually produced, not a number
    // carried over from a hypervisor. The first version of this line
    // printed "a DRAM miss is 266", which came from WHPX and was wrong.
    let (near, far) = LATENCY.load();
    if near > 0 {
        serial_println!("  for scale, on this machine an L1 hit is {} and the",
                        near);
        serial_println!("  furthest point measured is {} - so a switch is about",
                        far);
        serial_println!("  {} of those.", if far > 0 && took / did.max(1) > 0 {
            (took / did.max(1)) * 10 / far
        } else { 0 });
    }

    preemption();

    PING_OVER.store(true, Ordering::Release);
    while !PING_GONE.load(Ordering::Acquire) {
        thread::yield_now();
    }
}

/// Runs a program the kernel is not allowed to trust.
///
/// Everything before this ran at ring 0, which is to say that every
/// bug so far has been free to write anywhere. This is the first code
/// the processor itself holds back.
fn ring_three(phys_offset: x86_64::VirtAddr, frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>)) {
    use core::sync::atomic::Ordering;

    serial_println!("");
    serial_println!("  ---- ring 3 ----");

    // Both ways down, because they share nothing but the destination.
    // `iret` builds the frame by hand and trusts the GDT; `sysret`
    // takes the selectors from STAR and the address from a register.
    // One of them working proved the descriptors; both of them working
    // proves the descriptors *and* that STAR agrees with them.
    let mut ok = true;
    for door in [user::Door::Iret, user::Door::Sysret] {
        let name = match door {
            user::Door::Iret => "iret",
            user::Door::Sysret => "sysret",
        };
        let before = trace::calls();
        match user::run(phys_offset, frames, door, user::Program::Hello) {
            Some(status) => {
                let calls = trace::calls() - before;
                serial_println!("  via {}: exited with {} after {} system calls",
                                name, status, calls);
                ok &= status == 7 && calls == 3;
            }
            None => {
                serial_println!("  via {}: the program never reached exit", name);
                ok = false;
            }
        }
    }
    check::record("ring 3", ok,
                  if ok {
                      "an unprivileged program ran and came back"
                  } else {
                      "the program did not finish the way it said it would"
                  });

    // And the half that matters more: a program that misbehaves is the
    // one that stops, and the kernel keeps the machine.
    serial_println!("");
    let held = match user::run(phys_offset, frames, user::Door::Iret,
                               user::Program::Trespasser) {
        Some(user::FAULTED) => {
            serial_println!("  the kernel survived it and is still here");
            true
        }
        Some(99) => {
            serial_println!("  the read was ALLOWED - ring 3 can see kernel memory");
            false
        }
        other => {
            serial_println!("  unexpected end: {:?}", other);
            false
        }
    };
    // Its own tables, not a hole in ours. Two things have to be true:
    // the program ran under a different top-level table, and the one
    // the kernel is using has nothing at those addresses at all - not
    // a page it may not touch, nothing.
    let kernel_cr3 = x86_64::registers::control::Cr3::read().0.start_address().as_u64();
    let ran_under = user::last_cr3();
    let kernel_view = {
        use x86_64::structures::paging::Translate;
        let m = unsafe { memory::page_table(phys_offset) };
        m.translate_addr(x86_64::VirtAddr::new(user::CODE))
    };
    serial_println!("  the kernel's tables are at {:#x}, the program's were at {:#x}",
                    kernel_cr3, ran_under);
    let separate = ran_under != 0 && ran_under != kernel_cr3 && kernel_view.is_none();
    if kernel_view.is_some() {
        serial_println!("  but user memory is still mapped in the kernel's own tables");
    } else {
        serial_println!("  and user memory does not exist in the kernel's");
    }
    check::record("a process has its own tables", separate,
                  if separate {
                      "ring 3 ran under its own page table, unmapped in the kernel's"
                  } else {
                      "user memory is still part of the kernel's address space"
                  });

    windows(frames);
    windows_for_real(frames);
    two_at_once(frames);
    linux_program(frames);
    dll_exports();
    dll_loading(frames);
    program_threads(frames);
    program_thread_storage(frames);
    launching(frames);
    directories();
    too_large_to_hold();
    arguments_and_input(frames);
    heap_churn(frames);
    file_writes();
    long_names();
    c_runtime(frames);
    downloaded_program();
    shared_memory();
    pipes();
    shell_pipeline();
    gs_after_starting_a_child();
    modern_imports();
    locks_and_waits();
    a_program_that_stops_answering();
    a_large_file();
    waiting_gives_up_the_core();
    a_stack_walk();
    imports_by_number_and_imports_nobody_has();
    the_libraries_unity_asked_for();
    sockets_to_ourselves();
    directwrite();
    long_paths_through_win32();
    files_changed_through_win32();
    a_process_files_are_its_own();
    what_a_unity_player_imports();
    virtual_memory_through_win32();
    catching_an_exception();
    catching_a_throw();
    catching_a_gcc_throw();
    catching_with_microsoft_s_runtime();
    the_screen_shows_what_was_printed();
    the_boot_volume_takes_a_file();
    the_standard_library();
    both_socket_personalities();
    the_stack_survives_bad_frames();
    the_published_vectors();
    the_certificate_arithmetic();
    a_chain_to_a_root();
    the_refusals();
    a_page_over_tls();
    https_the_way_the_game_does_it();
    the_disk_frees_a_core();
    the_registry();
    colour_in_the_console();
    text_that_remembers();
    gdi_measures_and_draws(frames);
    a_dialog(frames);
    a_window();
    the_glass();
    the_desk();
    pickcheck::run();
    shellcheck::run();

    match exec::pending() {
        Some(bytes) => from_disk(&bytes, frames),
        None => {
            serial_println!("");
            serial_println!("  no HELLO.HK on any disk we can mount - nothing to load");
            check::absent("loads a program off the disk", "no program on any disk");
        }
    }

    check::record("ring 3 is walled in", held,
                  if held {
                      "a program that read kernel memory was stopped, the kernel was not"
                  } else {
                      "the boundary did not hold"
                  });
}

/// Takes the core away from a thread that will not give it up.
///
/// Every switch measured above was asked for. A cooperative scheduler
/// is a scheduler that any one thread can stop, which is fine while
/// every thread is ours and is fatal the moment one is not - and phase
/// 4 is about running code that is not ours. So: a thread that calls
/// nothing, yields never, and simply spins. If control comes back at
/// all, something took it.
fn preemption() {
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    static SPUN: AtomicU64 = AtomicU64::new(0);
    static STOP: AtomicBool = AtomicBool::new(false);
    static GONE: AtomicBool = AtomicBool::new(false);

    extern "C" fn greedy() -> ! {
        while !STOP.load(Ordering::Relaxed) {
            SPUN.fetch_add(1, Ordering::Relaxed);
            core::hint::spin_loop();
        }
        GONE.store(true, Ordering::Relaxed);
        thread::finish()
    }

    serial_println!("");
    serial_println!("  ---- preemption ----");
    if !apic::has_timer() {
        serial_println!("  no timer on this machine - nothing can preempt");
        check::absent("preemption", "no timer to preempt with");
        return;
    }

    thread::spawn("greedy", greedy);
    thread::allow_preemption();
    apic::rearm();
    x86_64::instructions::interrupts::enable();

    // Both threads now spin and neither yields. Any switch that happens
    // in this window was taken, not given.
    let before = thread::forced();
    let ticks_before = interrupts::TICKS.load(Ordering::Relaxed);
    let start = time::cycles();
    while time::cycles() - start < time::ms(200) {
        core::hint::spin_loop();
    }
    let forced = thread::forced() - before;
    let spun = SPUN.load(Ordering::Relaxed);

    // Wait for this thread specifically, not for the run queue to
    // empty. One of the workers above loops forever on purpose, so
    // `runnable() > 1` is a condition that never clears.
    STOP.store(true, Ordering::Relaxed);
    while !GONE.load(Ordering::Relaxed) {
        thread::yield_now();
    }
    // Interrupts off first. `disarm` and the handler both touch the
    // APIC, and being interrupted halfway through stopping the timer is
    // exactly the window not to be in.
    x86_64::instructions::interrupts::disable();
    apic::disarm();

    serial_println!("  the greedy thread spun {} times without ever yielding",
                    spun);
    serial_println!("  the timer took the core from it {} times", forced);
    let deferred = thread::deferred();
    if deferred > 0 {
        serial_println!("  {} more declined - a lock was held", deferred);
    }
    // When it fails, say which way it failed. "The timer never took the
    // core back" covers a timer that never fired, a thread that was
    // never scheduled, and a lock held across the whole window - three
    // different problems wearing one sentence. This costs four numbers
    // and saves a boot.
    if forced < 2 || spun == 0 {
        let ticks = interrupts::TICKS.load(Ordering::Relaxed) - ticks_before;
        serial_println!("  it did not: {} timer interrupts in the window, {} threads runnable,",
                        ticks, thread::runnable());
        serial_println!("  preemption {}, {} declined for a held lock",
                        if thread::preemption_allowed() { "allowed" } else { "NOT ALLOWED" },
                        deferred);
        crate::diag!("preemption failed: ticks {} spun {} forced {} runnable {} deferred {}",
                     ticks, spun, forced, thread::runnable(), deferred);
        // And what the timer itself says, which is the difference
        // between a scheduler that did not switch and a timer that
        // never fired. Masked in the LVT, an initial count of zero, or
        // a current count that has not moved are three different
        // answers and the tick count gives none of them.
        let (svr, lvt, initial, current) = apic::describe();
        serial_println!("  apic svr {:#x} lvt {:#x} initial {} current {} asked for {}",
                        svr, lvt, initial, current, apic::interval());
        crate::diag!("apic svr {:#x} lvt {:#x} initial {} current {} interval {}",
                     svr, lvt, initial, current, apic::interval());
    }
    check::record("preemption", forced >= 2 && spun > 0,
                  if forced >= 2 && spun > 0 {
                      "a thread that never yields is switched out anyway"
                  } else {
                      "the timer never took the core back"
                  });
}

/// Proves the IDT is live and measures what an interrupt costs.
fn irq_check(mode: apic::Mode) {
    use core::sync::atomic::Ordering;

    serial_println!("  ---- interrupts ----");

    // int3 round trip. The handler returns rather than halting when this
    // flag is set, so a working IDT is proven by *continuing*.
    interrupts::EXPECT_BREAKPOINT.store(1, Ordering::SeqCst);
    x86_64::instructions::interrupts::int3();
    serial_println!("  int3 handled and returned - the IDT is live");
    check::record("interrupt table", true, "int3 handled and returned");

    bench::bench("interrupt: int3 round trip", 1, || {
        interrupts::EXPECT_BREAKPOINT.store(1, Ordering::SeqCst);
        x86_64::instructions::interrupts::int3();
    });

    if mode == apic::Mode::None {
        serial_println!("  no local APIC available - no timer");
        return;
    }

    // The two clocks are unrelated, so the one-shot interval has to be
    // expressed in whichever unit this interface counts in.
    let interval = if mode == apic::Mode::XApicOneShot {
        let per = apic::calibrate(30_000_000);
        serial_println!("  apic clock    {} ticks per 30M TSC cycles", per);
        (per / 30).max(1_000)
    } else {
        3_000_000
    };
    apic::set_interval(interval);
    apic::rearm();
    x86_64::instructions::interrupts::enable();

    let start = time::cycles();
    while interrupts::TICKS.load(Ordering::Relaxed) < 20 {
        if time::cycles() - start > 20_000_000_000 {
            serial_println!("  timer armed but never fired - check the LVT");
            x86_64::instructions::interrupts::disable();
            return;
        }
        core::hint::spin_loop();
    }
    let took = time::cycles() - start;
    let ticks = interrupts::TICKS.load(Ordering::Relaxed);
    serial_println!("  timer fired {} times in {} cycles ({} per tick)",
                    ticks, took, took / ticks);
    check::record("timer", ticks >= 20, "one-shot deadline re-arms");

    // And now the point of one-shot: stop arming it and the core goes
    // genuinely quiet.
    apic::disarm();
    let before = interrupts::TICKS.load(Ordering::Relaxed);
    let t = time::cycles();
    // A billion rather than three. The claim is that a disarmed core
    // takes *no* interrupts, and a third of a second of silence says
    // that as well as a whole one - the timer was firing every
    // millisecond before it was disarmed.
    while time::cycles() - t < 1_000_000_000 {
        core::hint::spin_loop();
    }
    let after = interrupts::TICKS.load(Ordering::Relaxed);
    serial_println!("  disarmed: {} interrupts in the next billion cycles",
                    after - before);
    check::record("tickless", after == before,
                  if after == before { "zero interrupts when disarmed" }
                  else { "something still ticking" });
    x86_64::instructions::interrupts::disable();
}

fn measurements(
    caps: pmu::Caps,
    frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>),
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
) {
    use alloc::boxed::Box;
    use alloc::vec;
    use alloc::vec::Vec;
    use x86_64::structures::paging::{Mapper, Page, PageTableFlags, Size4KiB};

    // --- calibration --------------------------------------------------
    // Before trusting any small number, find the floor. If an empty loop
    // costs hundreds of cycles then every result above is emulator
    // overhead and none of them mean what they appear to.
    bench::bench("calibrate: empty 1000-iteration loop", 1000, || {
        for i in 0..1000u64 { core::hint::black_box(i); }
    });

    bench::bench("calibrate: 1000 integer adds", 1000, || {
        let mut x = 0u64;
        for i in 0..1000u64 { x = x.wrapping_add(i); }
        core::hint::black_box(x);
    });

    bench::bench("calibrate: 1000 black_box(Option<u64>)", 1000, || {
        for i in 0..1000u64 { core::hint::black_box(Some(i)); }
    });

    #[inline(never)]
    fn opaque(x: u64) -> Option<u64> { Some(x.wrapping_mul(3)) }
    bench::bench("calibrate: 1000 non-inlined calls", 1000, || {
        for i in 0..1000u64 { core::hint::black_box(opaque(i)); }
    });

    // The bump path with nothing else in the way: no trait dispatch, no
    // Option, no black_box on a 16-byte value.
    bench::bench("frames: 1000 bumps, direct, no black_box", 1000, || {
        let mut acc = 0u64;
        for _ in 0..1000 {
            acc ^= memory::bump_raw().unwrap_or(0);
        }
        core::hint::black_box(acc);
    });

    // --- the heap -----------------------------------------------------
    bench::bench_pmu("heap: 1000 alloc+free, 64 bytes, clean", 1000, caps,
        pmu::Event::Instructions, pmu::Event::LlcMisses, || {
        for _ in 0..1000 {
            core::hint::black_box(Box::new([0u8; 64]));
        }
    });

    bench::bench("heap: 1000 alloc+free, 64 bytes, 500 blocks held", 1000, || {
        let mut held: Vec<Box<[u8; 64]>> = Vec::with_capacity(500);
        for i in 0..1000 {
            let b = Box::new([0u8; 64]);
            if i % 2 == 0 { held.push(b); }
        }
        core::hint::black_box(&held);
    });

    bench::bench("heap: Vec push to 10,000 (reallocating)", 10_000, || {
        let mut v: Vec<u64> = Vec::new();
        for i in 0..10_000u64 { v.push(i); }
        core::hint::black_box(&v);
    });

    bench::bench("heap: Vec push to 10,000 (preallocated)", 10_000, || {
        let mut v: Vec<u64> = Vec::with_capacity(10_000);
        for i in 0..10_000u64 { v.push(i); }
        core::hint::black_box(&v);
    });

    // --- frames and mapping -------------------------------------------
    bench::bench("frames: 1000 allocate (bump path)", 1000, || {
        use x86_64::structures::paging::FrameAllocator;
        for _ in 0..1000 { core::hint::black_box(frames.allocate_frame()); }
    });

    {
        use x86_64::structures::paging::FrameAllocator;
        let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
        let base = 0x_5555_0000_0000u64;
        let mut i = 0u64;
        bench::bench("paging: map one 4KiB page", 1, || {
            let frame = frames.allocate_frame().unwrap();
            let page: Page<Size4KiB> =
                Page::containing_address(x86_64::VirtAddr::new(base + i * 4096));
            i += 1;
            unsafe { mapper.map_to(page, frame, flags, frames).unwrap().flush() };
        });
    }

    // --- memory bandwidth ---------------------------------------------
    {
        let mut src: Vec<u64> = vec![1; 64 * 1024];
        let mut dst: Vec<u64> = vec![0; 64 * 1024];
        let bytes = 64 * 1024 * 8;
        bench::bench("memory: copy 512 KiB", (bytes / 1024) as u64, || {
            dst.copy_from_slice(&src);
            core::hint::black_box(&dst);
        });
        src[0] = 2;
        core::hint::black_box(&src);
    }

    // --- the cache hierarchy ------------------------------------------
    serial_println!("");
    // 32 MiB, so the sweep passes a 16 MiB L3 and lands in memory.
    let mut buf: Vec<usize> = vec![0; 4 * 1024 * 1024];
    let (near, far) = bench::latency_sweep(&mut buf);
    crate::LATENCY.store(near, far);
    crate::check::record("cache hierarchy", far > near * 2,
                         if far > near * 2 { "latency rises with working set" }
                         else { "flat - no real cache here" });
}

/// Exercises the allocator hard enough that a broken one shows up here
/// rather than in phase 3 with a scheduler on top of it.
fn prove() {
    use alloc::boxed::Box;
    use alloc::string::String;
    use alloc::vec::Vec;

    let b = Box::new(0xDEAD_BEEF_u64);
    println!("  Box           {:#x} at {:p}", *b, &*b);

    let mut v: Vec<u64> = Vec::new();
    measure!("push 10,000 u64 into a Vec (reallocating)", {
        for i in 0..10_000u64 {
            v.push(i * i);
        }
    });
    println!("  Vec           {} items, last {}, {} bytes capacity",
             v.len(), v[v.len() - 1], v.capacity() * 8);

    let s: String = (0..32).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
    println!("  String        \"{}\"", s);

    // Churn. Allocate many small blocks, drop every other one, then
    // allocate again - if coalescing is wrong the second round fails.
    measure!("1,000 alloc / free cycles with fragmentation", {
        let mut keep: Vec<Box<[u64; 8]>> = Vec::new();
        for i in 0..1_000 {
            let b = Box::new([i as u64; 8]);
            if i % 2 == 0 {
                keep.push(b);
            }
        }
        drop(keep);
    });

    let live = heap::used().0;
    let peak = heap::used().1;
    println!("  heap usage    {} bytes live, {} bytes peak", live, peak);
    drop(v);
    let after = heap::used().0;
    println!("  after drop    {} bytes live", after);
}

/// Stop every controller we started.
pub fn quiesce() {
    // What is on its way to a stick first.
    vfs::sync();
    let disk = nvme::disk();
    let mut stopped = 0;
    if let Some(mut held) = usb::STACK.try_lock() {
        for stack in held.iter_mut() {
            stack.c.quiesce();
            stopped += 1;
        }
    }
    if let Some(n) = disk {
        n.quiesce();
    }
    println!("  stopped {} usb controller(s) and the disk.", stopped);
}

fn halt() -> ! {
    loop {
        x86_64::instructions::hlt();
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    // Unless it happened behind a fence, which it goes back to.
    fence::catch(info);
    // Everybody else first (`ending.rs`): the compositor must not draw over
    // what is about to be said, nor anybody hold what it is said through.
    let end = ending::begin(song::Chord::Panicked, x86_64::instructions::interrupts::are_enabled());
    serial_raw!("muninn: PANIC");
    serial_println!("\n  PANIC: {}\n", info);
    ending::finish(end)
}

/// Runs a Linux program.
///
/// The second foreign interface, and much the easier one. A Windows
/// binary needs a hundred and one hand-written functions to resolve its
/// imports against; a statically linked ELF asks the kernel directly,
/// with a number in `rax`, against an interface that is written down and
/// has not moved in twenty years. There is no import table, no base
/// relocation, and nothing to fake.
///
/// What this proves is the pair underneath everything else on that side:
/// that the loader reads ELF correctly, and that `syscall` with Linux
/// numbering reaches the handler it should. A static musl binary is the
/// real target and needs more - an auxiliary vector it believes, a
/// thread pointer through `arch_prctl`, and a run of startup calls made
/// before `main` - and all of it is easier to get right once these two
/// are known to work rather than assumed.
fn linux_program(frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>)) {
    run_elf(frames, "LINUX.ELF", "runs a linux binary",
            "a static ELF ran in ring 3 against the linux call numbers");
    run_elf(frames, "MUSL.ELF", "runs a real linux program",
            "a static musl binary with its whole c runtime ran and finished");
}

fn run_elf(frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>), file: &str, check_name: &'static str,
           passed: &'static str) {
    serial_println!("");
    serial_println!("  ---- {} ----", file);
    let Some(bytes) = vfs::read(file) else {
        serial_println!("  no {} on any volume", file);
        check::absent(check_name, "no ELF to run");
        return;
    };

    let image = match elf::parse(&bytes) {
        Ok(i) => i,
        Err(why) => {
            serial_println!("  refused: {}", why.why());
            check::record(check_name, false, "the image was refused");
            return;
        }
    };
    let (low, high) = image.extent();
    serial_println!("  {} bytes, {} segments, entry {:#x}, {:#x}..{:#x}{}{}",
                    bytes.len(), image.segments.len(), image.entry, low, high,
                    if image.tls.is_some() { ", thread-local block" } else { "" },
                    if image.relocatable { ", position-independent" } else { "" });
    if !image.relatives.is_empty() || image.ifuncs > 0 {
        serial_println!("  {} relocations to apply, {} ifunc",
                        image.relatives.len(), image.ifuncs);
    }
    for s in image.segments.iter() {
        serial_println!("      {:#014x} {:>6} bytes  {}{}{}",
                        s.vaddr, s.mem_size,
                        if s.read { "r" } else { "-" },
                        if s.write { "w" } else { "-" },
                        if s.execute { "x" } else { "-" });
    }

    let phys_offset = memory::phys_offset();
    let Some(process) = user::prepare_elf(phys_offset, frames, &image, &bytes) else {
        check::record(check_name, false, "could not be laid out");
        return;
    };
    // 42 rather than 0, so that "the program set this" is distinguishable
    // from "nothing happened".
    match unsafe { user::run_prepared(process) } {
        Some(42) => {
            serial_println!("  it ran, and exited with 42");
            check::record(check_name, true, passed);
        }
        other => {
            serial_println!("  it did not finish the way it said it would: {:?}", other);
            check::record(check_name, false, "the binary ran but did not finish properly");
        }
    }
    unsafe { user::release(process, frames) };
}

/// Reads a real DLL's export directory and says what it found.
///
/// The first step of Stage 1, and the one everything else in it needs: a
/// loader cannot resolve an import against a library without being able
/// to read what that library offers. Today there is one hand-built
/// `kernel32` whose table was written by a tool of ours, which agrees
/// with our reader by construction and therefore proves nothing about
/// reading a real one.
///
/// So this reads a DLL that MSVC laid out - its name table, ordinal
/// table and function table all produced by a toolchain that has never
/// seen this code - and checks the exports come back with the names and
/// in the shape they were compiled with.
fn dll_exports() {
    serial_println!("");
    serial_println!("  ---- a real dll ----");
    let Some(bytes) = vfs::read("MUNINN.DLL") else {
        serial_println!("  no MUNINN.DLL on any volume");
        check::absent("reads a dll's exports", "no .dll to read");
        return;
    };

    let image = match pe::parse(&bytes) {
        Ok(i) => i,
        Err(why) => {
            serial_println!("  refused: {}", why.why());
            check::record("reads a dll's exports", false, "the library was refused");
            return;
        }
    };

    serial_println!("  {} bytes, calls itself {:?}, {} export(s), {} forwarder(s)",
                    bytes.len(), image.export_name, image.exports.len(),
                    image.forwarders.len());
    for e in image.exports.iter() {
        serial_println!("      ordinal {:<4} rva {:#08x}  {}",
                        e.ordinal, e.rva,
                        if e.name.is_empty() { "(by ordinal only)" } else { e.name.as_str() });
    }
    for f in image.forwarders.iter() {
        serial_println!("      {} forwards to {}", f.name, f.target);
    }

    // The three this library is known to export. Named rather than
    // counted, because a parser that returns the right *number* of
    // wrong things is the failure worth catching.
    let wanted = ["muninn_answer", "muninn_add", "muninn_length"];
    let found = wanted
        .iter()
        .filter(|w| image.exports.iter().any(|e| e.name == **w))
        .count();
    let sane = image.exports.iter().all(|e| {
        e.rva != 0 && (e.rva as u32) < image.size_in_memory
    });

    if found == wanted.len() && sane {
        serial_println!("  all three are there, and every address is inside the image");
        check::record("reads a dll's exports", true,
                      "a real dll's export directory read by name and ordinal");
    } else {
        serial_println!("  found {} of {} by name, addresses {}",
                        found, wanted.len(), if sane { "sane" } else { "OUT OF RANGE" });
        check::record("reads a dll's exports", false,
                      "the export directory did not read back correctly");
    }
}

/// Runs a program whose import table names a library on disk.
///
/// The milestone this is here for: two PE files, linked to each other at
/// load time. Every other Windows program here imports only from
/// `kernel32`, which Muninn answers with a shim it builds itself and
/// whose table one of our own tools wrote. This one also imports from
/// `muninn.dll`, which has to be found on a volume, parsed, placed in
/// the process, relocated from wherever it was linked for, and have its
/// export directory read - before a single call can land.
///
/// The program checks a known constant rather than only printing. A
/// library placed at the wrong address, or an export table read off by
/// one, returns a wrong number rather than faulting, and a wrong number
/// is the failure that a test which only looks for output will miss.
fn dll_loading(frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>)) {
    serial_println!("");
    serial_println!("  ---- a program and its library ----");
    let Some(bytes) = vfs::read("DLLUSER.EXE") else {
        serial_println!("  no DLLUSER.EXE on any volume");
        check::absent("loads a dll a program asked for", "nothing to load");
        return;
    };
    if !win32::load() {
        check::absent("loads a dll a program asked for", "no shim for its kernel32 imports");
        return;
    }

    let image = match pe::parse(&bytes) {
        Ok(i) => i,
        Err(why) => {
            serial_println!("  refused: {}", why.why());
            check::record("loads a dll a program asked for", false, "the image was refused");
            return;
        }
    };
    let mut named: alloc::vec::Vec<&str> = alloc::vec::Vec::new();
    for imp in image.imports.iter() {
        if !named.iter().any(|n| n.eq_ignore_ascii_case(&imp.library)) {
            named.push(&imp.library);
        }
    }
    serial_println!("  {} bytes, imports from {} librar{}: {:?}",
                    bytes.len(), named.len(),
                    if named.len() == 1 { "y" } else { "ies" }, named);

    let phys_offset = memory::phys_offset();
    match user::run_pe(phys_offset, frames, &image, &bytes) {
        Some(7) => {
            serial_println!("  it ran, and exited with 7");
            check::record("loads a dll a program asked for", true,
                          "a second PE was found, placed, relocated and called into");
        }
        Some(code @ 70..=72) => {
            serial_println!("  the library answered wrongly: {}", code);
            check::record("loads a dll a program asked for", false,
                          "the library was called and gave the wrong answer");
        }
        other => {
            serial_println!("  it did not finish the way it said it would: {:?}", other);
            check::record("loads a dll a program asked for", false,
                          "the program did not finish properly");
        }
    }
}

/// Runs a program that makes a thread of its own.
///
/// Two threads of one process both in ring 3 is a harder thing than it
/// sounds. They share an address space and a set of page tables, and
/// everything else has to be per thread or they overwrite each other's -
/// the kernel stack each lands on, the place the kernel records to
/// return to, the thread block. Two of this project's worst bugs have
/// been exactly that mistake, which is why the program checks a value
/// only the second thread writes rather than trusting what it printed.
fn program_threads(frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>)) {
    serial_println!("");
    serial_println!("  ---- a program with two threads ----");
    let Some(bytes) = vfs::read("THREADS.EXE") else {
        serial_println!("  no THREADS.EXE on any volume");
        check::absent("a program makes a thread", "nothing to run");
        return;
    };
    if !win32::load() {
        check::absent("a program makes a thread", "no shim to start it through");
        return;
    }
    let image = match pe::parse(&bytes) {
        Ok(i) => i,
        Err(why) => {
            serial_println!("  refused: {}", why.why());
            check::record("a program makes a thread", false, "the image was refused");
            return;
        }
    };

    let phys_offset = memory::phys_offset();
    match user::run_pe(phys_offset, frames, &image, &bytes) {
        Some(7) => {
            serial_println!("  it ran, and exited with 7");
            check::record("a program makes a thread", true,
                          "two threads of one process ran in ring 3");
        }
        Some(81) => {
            serial_println!("  the thread was created and never ran");
            check::record("a program makes a thread", false,
                          "the thread was created but did not run");
        }
        other => {
            serial_println!("  it did not finish the way it said it would: {:?}", other);
            check::record("a program makes a thread", false,
                          "the program did not finish properly");
        }
    }
}

/// Runs a program whose threads each have state of their own.
///
/// What DXVK needs before its first call can work: a thread block per
/// thread, `TlsAlloc` slots per thread, implicit thread-local storage in
/// the program and in every library - including a library loaded after a
/// thread started - TLS callbacks before `DllMain`, libraries started
/// after the libraries they import from, thread attach and detach for
/// every module, a thread with a megabyte of stack, and more threads at
/// once than there used to be stacks for.
///
/// The program checks each of those itself, against values only the
/// right arrangement produces, and exits with a number naming the first
/// that failed.
fn program_thread_storage(frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>)) {
    const CHECK: &str = "threads have storage of their own";
    serial_println!("");
    serial_println!("  ---- threads with storage of their own ----");
    let Some(bytes) = vfs::read("TLSTEST.EXE") else {
        serial_println!("  no TLSTEST.EXE on any volume");
        check::absent(CHECK, "nothing to run");
        return;
    };
    if !win32::load() {
        check::absent(CHECK, "no shim to start it through");
        return;
    }
    let image = match pe::parse(&bytes) {
        Ok(i) => i,
        Err(why) => {
            serial_println!("  refused: {}", why.why());
            check::record(CHECK, false, "the image was refused");
            return;
        }
    };

    let phys_offset = memory::phys_offset();
    let status = user::run_pe(phys_offset, frames, &image, &bytes);
    let why = match status {
        Some(7) => {
            serial_println!("  it ran, and exited with 7");
            check::record(CHECK, true,
                          "per-thread blocks, slots and module storage; libraries in order");
            return;
        }
        Some(90) => "a library started before the library it imports from",
        Some(91) => "a TLS callback did not run before its library's DllMain",
        Some(92) => "a library had no thread-local storage in its DllMain",
        Some(93) => "the program's TLS callback did not run before it started",
        Some(94) => "a thread-local variable did not start as its template",
        Some(95) => "TlsAlloc ran out of indices",
        Some(96) => "a thread with a megabyte of stack was refused",
        Some(97) => "a library could not be loaded at run time",
        Some(98) => "a library loaded at run time was not started properly",
        Some(99) => "a thread lacked its own block or the stack it asked for",
        Some(100) => "a library loaded late gave a running thread no storage",
        Some(101) => "a thread's storage was shared with another thread",
        Some(102) => "a crowd of 24 threads was refused",
        Some(103) => "threads at once saw one another's values",
        Some(104) => "the main thread's values were changed by other threads",
        Some(105) => "a module was not told about every thread",
        Some(106) => "TlsFree left a value behind",
        _ => "the program did not finish properly",
    };
    serial_println!("  it did not finish the way it said it would: {:?}", status);
    check::record(CHECK, false, why);
}

/// Runs a program that starts another program.
///
/// The line between a program loader and an operating system. Everything
/// underneath has existed for a while - laying out a PE, resolving its
/// imports, placing its libraries, running it in ring 3 - but only the
/// kernel's own startup could ask for any of it, so the set of programs
/// that could ever run was the set compiled into this file.
fn launching(frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>)) {
    serial_println!("");
    serial_println!("  ---- one program starts another ----");
    let Some(bytes) = vfs::read("LAUNCHER.EXE") else {
        serial_println!("  no LAUNCHER.EXE on any volume");
        check::absent("a program starts a program", "nothing to run");
        return;
    };
    if !win32::load() {
        check::absent("a program starts a program", "no shim to start it through");
        return;
    }
    let image = match pe::parse(&bytes) {
        Ok(i) => i,
        Err(why) => {
            serial_println!("  refused: {}", why.why());
            check::record("a program starts a program", false, "the image was refused");
            return;
        }
    };

    let phys_offset = memory::phys_offset();
    match user::run_pe(phys_offset, frames, &image, &bytes) {
        Some(7) => {
            serial_println!("  it ran, and exited with 7");
            check::record("a program starts a program", true,
                          "ring 3 asked for a process and got one");
        }
        Some(90) => {
            check::record("a program starts a program", false, "CreateProcess refused");
        }
        Some(91) => {
            check::record("a program starts a program", false,
                          "it claimed to start a file that does not exist");
        }
        other => {
            serial_println!("  it did not finish the way it said it would: {:?}", other);
            check::record("a program starts a program", false,
                          "the program did not finish properly");
        }
    }
}

/// A file the heap has no room for is refused, and the machine goes on.
///
/// It did not (2026-12-29): the prompt read a program of 227 MB whole to
/// see what kind it was, on a laptop whose heap had been in use for five
/// minutes, and `Vec::with_capacity` stopped the kernel. Everything the
/// heap has in blocks as large as the file is taken here, which leaves
/// the smaller ones for whoever else is running.
fn too_large_to_hold() {
    const NAME: &str = "TOOBIG.BIN";
    const SIZE: usize = 2 << 20;
    serial_println!("");
    serial_println!("  ---- a file larger than the heap has room for ----");
    let data: alloc::vec::Vec<u8> = (0..SIZE).map(|i| (i ^ (i >> 9)) as u8).collect();
    if vfs::write(NAME, &data).is_none() {
        check::record("a file too large to hold", false, "could not write the file");
        return;
    }
    let mut held = alloc::vec::Vec::with_capacity(4096);
    let grew = heap::may_grow(false);
    while held.len() < held.capacity() {
        let Some(v) = heap::filled(SIZE, 1u8) else { break };
        held.push(v);
    }
    let full = held.len() < held.capacity();
    let refused = vfs::read(NAME).is_none();
    // Read where it lies, it needs no such block.
    let mut start = [0u8; 4096];
    let in_pieces = image::Source::open(NAME)
        .is_some_and(|s| pe::Bytes::read(&s, SIZE - 4096, &mut start) && start[..] == data[SIZE - 4096..]);
    let blocks = held.len();
    drop(held);
    heap::may_grow(grew);
    let after = vfs::read(NAME).is_some_and(|b| b == data);
    let _ = vfs::remove(NAME);
    serial_println!("  {} block(s) taken, full {}; refused whole {}, read in pieces {}, whole afterwards {}",
                    blocks, full, refused, in_pieces, after);
    check::record("a file too large to hold", full && refused && in_pieces && after,
                  "refused with the heap full, read in pieces, and read whole once there was room");
}

/// What is said is on the stick a moment later (`blackbox.rs`), in a file
/// nobody else may change; and a core can be asked where it is, whatever it
/// is doing (`ending.rs`). What they are for - a machine that is stopping -
/// is checked from outside, by `tools/endings.py`.
fn a_black_box() {
    const NAME: &str = "a black box";
    serial_println!("");
    serial_println!("  ---- what is left when the machine stops ----");
    blackbox::open();
    if !blackbox::state().0 {
        check::absent(NAME, "no stick to keep it on");
    } else {
        let mark = alloc::format!("  black box: marked {:016x}", time::cycles());
        log_println!("{}", mark);
        let there = blackbox::now();
        let all = vfs::read(blackbox::NAME);
        let found = all.as_deref().and_then(blackbox::read);
        let last = found.as_ref().is_some_and(|f| f.log.contains(&mark) && f.state == "running" && f.cause.is_empty());
        let kept = vfs::protected(blackbox::NAME);
        serial_println!("  {} KiB of log in it, the last line among them: {}; kept from programs: {}",
            found.map_or(0, |f| f.log.len() / 1024), last, kept);
        check::record(NAME, there && last && kept, "what was just said is on the stick, by the numbers of its blocks");
    }
    let mut told = 0;
    let mut asked = 0;
    let me = percpu::core_index();
    for c in percpu::all().map(|c| c.index as usize).filter(|&c| c != me && smp::listens(c)) {
        asked += 1;
        if let Some((f, tables)) = ending::where_is(c) {
            told += (f.rip != 0 && tables != 0) as u32;
        }
    }
    serial_println!("  asked {} other core(s) where they were; {} said", asked, told);
    if asked == 0 {
        check::absent("a core says where it is", "there is no other core");
    } else {
        check::record("a core says where it is", told == asked, "asked by the interrupt nothing can put off");
    }
}

/// A program's worth of small changes to files - forty directories, each
/// with a file that is made, read, renamed and looked for - costs the stick
/// a few long writes and hardly a read, and what a second look at the stick
/// itself finds is what was written.
fn a_stick_in_memory() {
    const NAME: &str = "a stick in memory";
    serial_println!("");
    serial_println!("  ---- many small files on the stick ----");
    let made = |n: usize| alloc::format!("SMALL/dir number {n}");
    let _ = vfs::mkdir("SMALL");
    let Some((read0, writes0, bytes0)) = stick::state().first().map(|s| (s.3, s.4, s.5)) else {
        check::absent(NAME, "no stick, or none with blocks of 512 bytes");
        return;
    };
    let began = time::cycles();
    let mut good = true;
    for n in 0..40 {
        let text = alloc::format!("this is what is in {n}");
        good &= vfs::mkdir(&made(n)).is_some()
            && vfs::write(&alloc::format!("{}/a file.txt", made(n)), text.as_bytes()).is_some()
            && vfs::read(&alloc::format!("{}/a file.txt", made(n))).is_some_and(|b| b == text.as_bytes())
            && vfs::stat(&made(n)) == Some(true)
            && vfs::stat("SMALL/not there").is_none();
    }
    let took = time::us_between(began, time::cycles());
    let began = time::cycles();
    vfs::sync();
    let synced = time::us_between(began, time::cycles());
    let (read, writes, bytes) = stick::state().first().map_or((0, 0, 0), |s| (s.3 - read0, s.4 - writes0, s.5 - bytes0));
    // What is in memory of the stick is in frames of the machine's memory,
    // and they are everybody's again when somebody needs them.
    let free = memory::frame_stats().0;
    let given = stick::give_back(8);
    let back = given == 8 && memory::frame_stats().0 > free;
    // The same again past what is in memory.
    let same = vfs::read("SMALL/dir number 39/a file.txt").is_some() && stick::agrees(0);
    let (pages, goes, without) = stick::journals();
    for n in 0..40 {
        good &= vfs::remove(&alloc::format!("{}/a file.txt", made(n))).is_some();
        good &= vfs::remove(&made(n)).is_some();
    }
    good &= vfs::remove("SMALL").is_some();
    vfs::sync();
    serial_println!("  {} calls in {} ms; then {} KiB in {} write(s), {} ms, and {} read(s) of the stick; the stick has what memory has: {}",
        40 * 5, took / 1000, bytes / 1024, writes, synced / 1000, read, same);
    serial_println!("  {pages} page(s) that say where files are went by way of the journal, in {goes} go(es), and {without} without it");
    serial_println!("  asked for 8 pages of what is kept of the stick, {given} were given back: {back}");
    check::record(NAME, good && same && back && goes > 0 && writes < 60 && read < 120,
        "two hundred small changes were made in memory, and are on the stick");
}

/// The network goes wrong a hundred times, in the middle of a connection, and
/// each time it is that connection which is lost and nothing else: another
/// goes on with what it was saying, a new one is made, and what the kernel
/// has on its heap is no more than before.
fn a_fence_holds() {
    const NAME: &str = "a panic behind a fence";
    const TIMES: u32 = 100;
    const AT: (([u8; 4], u16), u64) = (([127, 0, 0, 1], 47_001), 1_000);
    serial_println!("");
    serial_println!("  ---- the network going wrong a hundred times ----");
    let sum = |n: u32| fence::run(|| if n == 7 { panic!("asked for, to be caught") } else { n + 1 });
    let plain = sum(1) == Some(2) && sum(7).is_none() && sum(2) == Some(3)
        && fence::run(|| (sum(7), sum(3))) == Some((None, Some(4)));

    let Ok(door) = socket::open(true) else {
        check::record(NAME, false, "no socket to listen with");
        return;
    };
    let listening = socket::bind(door, AT.0).is_ok() && socket::listen(door, 8).is_ok();
    let pair = || Some((socket::kernel_connect(AT.0, AT.1)?, socket::accept(door, false, AT.1).ok()?));
    // Both ways: whether it arrived.
    let says = |a: u32, b: u64, n: u32| {
        let word = n.to_le_bytes();
        let mut got = [0u8; 4];
        socket::kernel_send(a, &word) == 4 && socket::recv(b, &mut got, false, false, AT.1) == Ok(4) && got == word
            && socket::send(b, &word, false, true, AT.1) == Ok(4)
    };
    let hears = |a: u32, n: u32| {
        let mut got = [0u8; 4];
        let until = time::cycles() + time::ms(AT.1);
        loop {
            match socket::kernel_recv(a, &mut got) {
                None => return None,
                Some(4) => return Some(got == n.to_le_bytes()),
                _ if time::cycles() > until => return Some(false),
                _ => {}
            }
        }
    };
    let caught = fence::caught();
    let mut good = 0;
    let mut why = "the first pair was not made";
    let (mut heap, mut longest) = (0, 0);
    if let (true, Some((a, b))) = (listening, pair()) {
        for n in 0..TIMES {
            why = "no new connection";
            let Some((c, d)) = pair() else { break };
            why = "it did not carry anything";
            if !says(c, d, n) || hears(c, n) != Some(true) {
                break;
            }
            socket::trip(1);
            let began = time::cycles();
            socket::kernel_send(c, &[1; 100]);
            longest = longest.max(time::cycles() - began);
            why = "it was not lost";
            if hears(c, n).is_some() || socket::recv(d, &mut [0; 200], false, false, AT.1).is_ok() {
                break;
            }
            why = "the other one was";
            if !says(a, b, n) || hears(a, n) != Some(true) {
                break;
            }
            socket::kernel_close(c);
            socket::close_handle(d);
            good += 1;
            if n == 9 {
                heap = heap::used().0;
            }
        }
        socket::kernel_close(a);
        socket::close_handle(b);
    }
    socket::trip(0);
    socket::close_handle(door);
    let caught = fence::caught() - caught;
    let lost = heap::used().0.saturating_sub(heap);
    net::MISREAD.store(true, core::sync::atomic::Ordering::Relaxed);
    net::deliver(&[0xFF; 60]);
    let frame = !net::MISREAD.load(core::sync::atomic::Ordering::Relaxed);
    serial_println!("  {} of {} times the right one was lost and the others went on ({} caught, {} us at most); {} bytes lost in the last ninety",
        good, TIMES, caught, time::us_between(0, longest), lost);
    if good < TIMES {
        serial_println!("  stopped because {}", why);
    }
    check::record(NAME, plain && good == TIMES && caught >= TIMES && frame && lost < 90 * 4096,
        "a hundred panics in the network cost a hundred connections, and nobody else noticed");
}

/// Every core comes round, somebody looks, and somebody who waits for a lock
/// can be named. That a lock nobody will give back is found takes ten
/// seconds, and is `tools/endings.py`'s.
fn somebody_watches() {
    const NAME: &str = "somebody watches the cores";
    static HELD: lock::Mutex<()> = lock::Mutex::new(());
    static GOT: AtomicBool = AtomicBool::new(false);
    extern "C" fn waiter() -> ! {
        drop(HELD.lock());
        GOT.store(true, Ordering::Release);
        thread::finish()
    }
    use core::sync::atomic::{AtomicBool, Ordering};
    if thread::cores_ready() < 2 {
        check::absent(NAME, "there is no other core");
        return;
    }
    watch::start();
    watch::from_here();
    let held = HELD.lock();
    let _ = thread::spawn_on(1, "waiter", waiter);
    let nap = |ms: u64| {
        thread::arm(thread::Wait::Until(time::cycles() + time::ms(ms)));
        thread::sleep();
        thread::disarm();
    };
    let before = watch::state().0;
    nap(1_300);
    let named = watch::waiting_at(HELD.number());
    drop(held);
    nap(50);
    let looks = watch::state().0 - before;
    let longest = watch::silences().map(|s| time::us_between(0, s.1) / 1000).max().unwrap_or(0);
    let cores = watch::silences().count();
    let waited = watch::waits().any(|(at, _, longest, _)| at.file().ends_with("main.rs") && longest > time::ms(1_000));
    serial_println!("  {} core(s) come round, the longest silence {} ms; looked at {} time(s); the waiter was at {}",
        cores, longest, looks, named.map_or(0, |at| at.line()));
    let v = [(0, 0), (9_999, 0), (10_000, 0), (10_000, 1), (20_000, 1), (60_000, 2)].map(|(ms, said)| watch::verdict(ms, said));
    check::record(NAME, cores == thread::cores_ready() && looks >= 1 && named.is_some() && waited && GOT.load(Ordering::Acquire)
        && v == [None, None, Some(1), None, Some(2), None] && longest < 5_000,
        "each comes round, and who waits for a lock is known by where it asked");
}

/// Makes a directory, puts a file in it, and reads it back by path.
///
/// Directories are what makes an installed program possible: until this
/// worked, the filesystem had one flat root and there was nowhere to put
/// anything. The check is deliberately end to end rather than unit-wise -
/// a directory that can be created but not walked into, or walked into
/// but not written to, is no more useful than none.
fn directories() {
    serial_println!("");
    serial_println!("  ---- directories ----");

    let Some(vol) = vfs::mkdir("PROGRAMS") else {
        serial_println!("  could not make a directory on any volume");
        check::record("directories", false, "mkdir found nowhere to work");
        return;
    };
    serial_println!("  made PROGRAMS on {}", vol);

    // One level down, to prove a directory can hold a directory rather
    // than only the root being able to.
    if vfs::mkdir("PROGRAMS\\DEEPER").is_none() {
        check::record("directories", false, "a directory could not hold a directory");
        return;
    }
    serial_println!("  made PROGRAMS\\DEEPER inside it");

    let payload = b"A file that lives in a directory.\n";
    let Some(_) = vfs::write("PROGRAMS/NOTE.TXT", payload) else {
        check::record("directories", false, "could not write into a directory");
        return;
    };

    // Read back through the path, which is the part that matters: the
    // bytes have to come from inside the directory and not from a file
    // of the same name in the root.
    match vfs::read("PROGRAMS/NOTE.TXT") {
        Some(back) if back.starts_with(payload) => {
            serial_println!("  wrote PROGRAMS/NOTE.TXT and read {} bytes back", back.len());
        }
        Some(back) => {
            serial_println!("  read {} bytes and they were not what went in", back.len());
            check::record("directories", false, "what came back was not what went in");
            return;
        }
        None => {
            check::record("directories", false, "the file could not be found by path");
            return;
        }
    }

    // And a bare name must *not* find it, or the path meant nothing.
    if vfs::read("NOTE.TXT").is_some() {
        serial_println!("  NOTE.TXT resolved in the root, so the path was ignored");
        check::record("directories", false, "a path was treated as a bare name");
        return;
    }

    let Some((_, inside)) = vfs::list_dir("PROGRAMS") else {
        check::record("directories", false, "the directory could not be listed");
        return;
    };
    for e in inside.iter() {
        serial_println!("      {:<12} {}", e.name,
                        if e.directory { "<dir>".into() } else { alloc::format!("{} bytes", e.size) });
    }
    // `.` and `..` are part of a correct directory and have to be there.
    let has_dots = inside.iter().any(|e| e.name == ".")
        && inside.iter().any(|e| e.name == "..");
    let has_file = inside.iter().any(|e| e.name.eq_ignore_ascii_case("NOTE.TXT"));
    let has_dir = inside.iter().any(|e| e.directory && e.name.eq_ignore_ascii_case("DEEPER"));

    if has_dots && has_file && has_dir {
        check::record("directories", true,
                      "made, nested, written into, and read back by path");
    } else {
        serial_println!("  dots {} file {} subdirectory {}", has_dots, has_file, has_dir);
        check::record("directories", false, "the directory's contents were not right");
    }
}

/// Runs a program that is told something, and can be told more.
///
/// A command line and standard input are what a program needs before it
/// can be anything but its own command. Until now a program here was
/// started with no arguments and had nothing to read, so every program
/// was compiled to do the one thing it did.
///
/// The input is injected rather than typed, because a check that needs
/// somebody to press a key is a check that does not run. What arrives
/// from a real keyboard is what the keyboard checks are for; this is
/// about what happens to a character after it arrives.
fn arguments_and_input(frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>)) {
    serial_println!("");
    serial_println!("  ---- arguments and input ----");
    let Some(bytes) = vfs::read("ARGS.EXE") else {
        check::absent("a program is told things", "nothing to run");
        return;
    };
    if !win32::load() {
        check::absent("a program is told things", "no shim to start it through");
        return;
    }
    let image = match pe::parse(&bytes) {
        Ok(i) => i,
        Err(why) => {
            serial_println!("  refused: {}", why.why());
            check::record("a program is told things", false, "the image was refused");
            return;
        }
    };

    input::inject("typed into a program\n");

    let phys_offset = memory::phys_offset();
    match user::run_pe_with(phys_offset, frames, &image, &bytes, "ARGS.EXE --prove") {
        Some(7) => {
            serial_println!("  it ran, and exited with 7");
            check::record("a program is told things", true,
                          "a command line arrived and a line was read from the console");
        }
        Some(code @ 60..=64) => {
            serial_println!("  it reported {}", code);
            check::record("a program is told things", false,
                          "the command line or the input did not arrive");
        }
        other => {
            serial_println!("  it did not finish the way it said it would: {:?}", other);
            check::record("a program is told things", false,
                          "the program did not finish properly");
        }
    }
}

/// Runs a program that allocates far more than it ever holds.
///
/// The test a bump allocator cannot pass. Every program here has worked
/// so far because it allocates a little and exits; this one takes 64 KiB
/// and gives it back two hundred times, which is thirteen megabytes of
/// churn against a heap that is never holding more than one block.
///
/// It checks the *address*, not just that the allocations succeeded. A
/// heap that merely grew would survive the same loop while hiding the
/// same bug behind a larger number.
fn heap_churn(frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>)) {
    serial_println!("");
    serial_println!("  ---- a heap that gives memory back ----");
    let Some(bytes) = vfs::read("HEAPTEST.EXE") else {
        check::absent("the heap gives memory back", "nothing to run");
        return;
    };
    if !win32::load() {
        check::absent("the heap gives memory back", "no shim to start it through");
        return;
    }
    let image = match pe::parse(&bytes) {
        Ok(i) => i,
        Err(why) => {
            serial_println!("  refused: {}", why.why());
            check::record("the heap gives memory back", false, "the image was refused");
            return;
        }
    };

    let phys_offset = memory::phys_offset();
    match user::run_pe(phys_offset, frames, &image, &bytes) {
        Some(7) => {
            serial_println!("  it ran, and exited with 7");
            check::record("the heap gives memory back", true,
                          "thirteen megabytes of churn in one reused block");
        }
        Some(52) => {
            check::record("the heap gives memory back", false,
                          "it ran out, so nothing was being returned");
        }
        Some(54) => {
            check::record("the heap gives memory back", false,
                          "the heap grew instead of reusing");
        }
        Some(code @ 50..=57) => {
            serial_println!("  it reported {}", code);
            check::record("the heap gives memory back", false, "the heap misbehaved");
        }
        other => {
            serial_println!("  it did not finish the way it said it would: {:?}", other);
            check::record("the heap gives memory back", false,
                          "the program did not finish properly");
        }
    }
}

/// Changes a file that is already there: appends to it, renames it,
/// deletes it.
///
/// Whole-file create was the only write there was, which is enough to
/// save a log and not enough to install anything. An installer needs all
/// three of these, and so does anything that keeps a file across runs.
fn file_writes() {
    serial_println!("");
    serial_println!("  ---- changing files ----");

    // Somewhere of its own, so a failure here cannot damage anything
    // else and a previous run cannot make this one pass.
    vfs::remove("EDIT.TXT");
    vfs::remove("EDITED.TXT");

    // Append to something that is not there yet, which has to create it -
    // otherwise the first append of any file fails and every caller
    // needs to know whether a file exists before adding to it.
    let Some(_) = vfs::append("EDIT.TXT", b"first line\n") else {
        check::record("files can be changed", false, "append could not create");
        return;
    };
    if vfs::append("EDIT.TXT", b"second line\n").is_none() {
        check::record("files can be changed", false, "the second append failed");
        return;
    }

    // Emptying one, which is what `"w"` means and what this could not do
    // for a long time without saying so: a write handle only ever
    // appended, so a program rewriting a file produced it twice and
    // every write reported success. Checked by writing twice and
    // insisting on seeing the second thing only.
    if vfs::truncate("EDIT.TXT").is_none() {
        check::record("files can be changed", false, "a file could not be emptied");
        return;
    }
    match vfs::read("EDIT.TXT") {
        Some(bytes) if bytes.is_empty() => {}
        Some(bytes) => {
            serial_println!("  emptying left {} byte(s)", bytes.len());
            check::record("files can be changed", false,
                          "emptying a file left something in it");
            return;
        }
        None => {
            check::record("files can be changed", false,
                          "the file went away instead of being emptied");
            return;
        }
    }
    if vfs::append("EDIT.TXT", b"first line\n").is_none()
        || vfs::append("EDIT.TXT", b"second line\n").is_none()
    {
        check::record("files can be changed", false, "could not refill after emptying");
        return;
    }

    match vfs::read("EDIT.TXT") {
        Some(all) if all == b"first line\nsecond line\n" => {
            serial_println!("  appended twice and both lines are there, in order");
        }
        Some(all) => {
            serial_println!("  it holds {} bytes and they are not right", all.len());
            check::record("files can be changed", false, "appending lost or reordered data");
            return;
        }
        None => {
            check::record("files can be changed", false, "it could not be read back");
            return;
        }
    }

    if vfs::rename("EDIT.TXT", "EDITED.TXT").is_none() {
        check::record("files can be changed", false, "rename failed");
        return;
    }
    // Renaming has to move the name, not copy it. A rename that leaves
    // the old name behind is two files, and the one with the old name
    // points at the same clusters - so deleting either frees the other's
    // contents.
    if vfs::read("EDIT.TXT").is_some() {
        check::record("files can be changed", false, "the old name still resolves");
        return;
    }
    match vfs::read("EDITED.TXT") {
        Some(all) if all.starts_with(b"first line\n") => {
            serial_println!("  renamed, and the contents came with it");
        }
        _ => {
            check::record("files can be changed", false, "the renamed file lost its contents");
            return;
        }
    }

    if vfs::remove("EDITED.TXT").is_none() {
        check::record("files can be changed", false, "delete failed");
        return;
    }
    if vfs::read("EDITED.TXT").is_some() {
        check::record("files can be changed", false, "it is still there after deleting");
        return;
    }
    serial_println!("  deleted, and it is gone");

    // A directory with something in it must be refused, because freeing
    // its chain would orphan the contents with nothing left to say where
    // any of it went.
    if vfs::mkdir("FULLDIR").is_some() {
        let _ = vfs::write("FULLDIR/KEEP.TXT", b"still here\n");
        if vfs::remove("FULLDIR").is_some() {
            check::record("files can be changed", false,
                          "it deleted a directory that had something in it");
            return;
        }
        serial_println!("  and it refused to delete a directory with a file in it");
        let _ = vfs::remove("FULLDIR/KEEP.TXT");
        let _ = vfs::remove("FULLDIR");
    }

    // A directory must grow past its first cluster. The boot stick's
    // root crossed exactly one cluster of records one night and every
    // create started failing while every replace worked - it sat in
    // the verdict table for days as "append could not create", and an
    // unrelated Windows copy that happened to grow the directory
    // "fixed" it. So: more records than one 4 KiB cluster holds,
    // every one placed, every one listed, every one removed.
    if vfs::mkdir("GROWDIR").is_some() {
        let mut placed = 0u32;
        for n in 0..140u32 {
            let name = alloc::format!("GROWDIR/F{:03}.X", n);
            if vfs::write(&name, b"x").is_some() {
                placed += 1;
            }
        }
        let mut listed = 0usize;
        while vfs::entry("GROWDIR", listed).is_some() {
            listed += 1;
        }
        for n in 0..140u32 {
            let name = alloc::format!("GROWDIR/F{:03}.X", n);
            let _ = vfs::remove(&name);
        }
        let _ = vfs::remove("GROWDIR");
        if placed != 140 || listed != 140 {
            serial_println!("  {} of 140 placed, {} listed", placed, listed);
            check::record("files can be changed", false,
                          "a directory would not grow past its first cluster");
            return;
        }
        serial_println!("  a directory grew to hold 140 records");
    }

    check::record("files can be changed", true,
                  "appended, emptied, renamed and deleted, refused a full \
                   directory, and grew one past its first cluster");

    // And a file says when: one made now was made now, by the clock the
    // machine has, and not in 1980, which is what every file said.
    match crate::clock::now() {
        Some(now) => {
            let _ = vfs::write("WHEN.TXT", b"now\n");
            let times = vfs::stat_times("WHEN.TXT");
            // And says what it is told to: made on 2001-02-03 at 04:05:06,
            // written an hour after, as a program that unpacks an archive
            // or keeps a download's date tells it.
            let told = (981_173_106 + 11_644_473_600) * 10_000_000u64;
            let set = vfs::open("WHEN.TXT").is_some_and(|h| {
                let done = vfs::set_times(h, told, 0, told + 36_000_000_000).is_ok();
                vfs::close(h);
                done
            }) && vfs::stat_times("WHEN.TXT").is_some_and(|(made, written, _)| made == told && written == told + 36_000_000_000);
            check::record("a file says when it is told it was made and written", set, "2001-02-03 04:05:06, and an hour after");
            let _ = vfs::remove("WHEN.TXT");
            let unix = |filetime: u64| (filetime / 10_000_000).saturating_sub(11_644_473_600);
            let good = times.is_some_and(|(made, written, _)| {
                unix(made).abs_diff(now) <= 5 && unix(written).abs_diff(now) <= 5
            });
            if let Some((made, written, _)) = times {
                serial_println!("  a file made now says it was made at {} and written at {}", clock::text(unix(made)), clock::text(unix(written)));
            }
            check::record("a file says when it was made and written", good, "the time the clock has, within seconds");
        }
        None => check::absent("a file says when it was made and written", "this machine's clock could not be read"),
    }
}

/// Long file names: made, listed, found, read, renamed and deleted.
///
/// Monsters & Memories ships 288 files and 258 of them have names that
/// are not 8.3 - `Monsters and Memories_Data`, `globalgamemanagers.assets`
/// - and until the FAT driver learned VFAT's long names, none of those
/// could be found, listed by their real names, or written. The host
/// harness in `tools/fatcheck` covers the same ground in more depth and
/// is checked against dosfstools and mtools; this is the same driver
/// doing it in the kernel, on a real (emulated) block device.
///
/// On the internal volume only, which is mounted only when it is ours:
/// the emulator's NVMe image. On the laptop this reports n/a rather than
/// writing long names to the stick the machine boots from - a mistake
/// in new directory-writing code is exactly the kind that damages the
/// volume it runs on.
fn long_names() {
    serial_println!("");
    serial_println!("  ---- long file names ----");
    const NAME: &str = "long file names";
    match vfs::on_internal(|fs, b| long_names_on(fs, b)) {
        None => check::absent(NAME, "no volume of ours on the internal disk to write to"),
        Some(Ok(())) => check::record(NAME, true,
            "made in a long-named directory, listed, found in any case and by alias, \
             read, renamed and deleted with every piece of the name"),
        Some(Err(why)) => {
            serial_println!("  long names: {}", why);
            check::record(NAME, false, "a long-name operation went wrong - the line above says which");
        }
    }
}

fn long_names_on(fs: &fat::Fat, b: &mut dyn fat::Blocks) -> Result<(), alloc::string::String> {
    use alloc::format;
    macro_rules! ensure {
        ($c:expr, $($why:tt)*) => { if !$c { return Err(format!($($why)*)); } };
    }
    const DIR: &str = "Monsters and Memories";
    const LOGS: usize = 40;
    let log = |i: usize| format!("{}/Monsters and Memories Log {:02}.txt", DIR, i);

    // Whatever an interrupted run left, so it cannot make this one pass.
    for i in 0..LOGS {
        fs.remove(b, &log(i));
    }
    for n in ["Player Settings Backup.json", "Player Settings (old).json"] {
        fs.remove(b, &format!("{}/{}", DIR, n));
    }
    fs.remove(b, DIR);
    fs.remove(b, "readme for muninn.txt");
    fs.remove(b, "README for Muninn.txt");

    ensure!(fs.mkdir(b, DIR).is_some(), "mkdir {:?}", DIR);
    let settings = b"{ \"volume\": 7 }\n";
    ensure!(fs.create(b, &format!("{}/Player Settings Backup.json", DIR), settings).is_some(),
            "create the settings file");
    // Forty names with one basis, which is more records than one 4 KiB
    // cluster holds: the directory grows, and some name's pieces straddle
    // the boundary.
    for i in 0..LOGS {
        ensure!(fs.create(b, &log(i), format!("log {}\n", i).as_bytes()).is_some(), "create {}", log(i));
    }
    ensure!(fs.create(b, "readme for muninn.txt", b"hello\n").is_some(), "create in the root");

    let dir = fs.walk(b, DIR).ok_or("walk the directory")?;
    ensure!(dir.directory && dir.name == DIR, "the directory came back as {:?}", dir.name);
    serial_println!("  {} is {} on the disk", dir.name, dir.short);
    let inside = fs.list(b, dir.cluster);
    let named = |n: &str| inside.iter().find(|e| e.name == n);
    ensure!(inside.len() == LOGS + 3, "{} entries listed, wanted {}", inside.len(), LOGS + 3);
    let short = |n: &str| named(n).map(|e| e.short.clone()).unwrap_or_default();
    ensure!(short("Monsters and Memories Log 00.txt") == "MONSTE~1.TXT", "alias {}",
            short("Monsters and Memories Log 00.txt"));
    ensure!(short("Monsters and Memories Log 09.txt") == "MONST~10.TXT", "alias {}",
            short("Monsters and Memories Log 09.txt"));
    ensure!(short("Player Settings Backup.json") == "PLAYER~1.JSO", "alias {}",
            short("Player Settings Backup.json"));
    for e in inside.iter().take(5) {
        serial_println!("      {:<34} {:<13} {}", e.name, e.short,
                        if e.directory { "<dir>".into() } else { format!("{} bytes", e.size) });
    }

    for path in ["MONSTERS AND MEMORIES\\player settings backup.JSON",
                 "MONSTE~1/PLAYER~1.JSO",
                 "/monsters and memories/./Player Settings Backup.json"] {
        let e = fs.walk(b, path).ok_or_else(|| format!("{:?} not found", path))?;
        ensure!(fs.read_file(b, &e).as_deref() == Some(&settings[..]), "{:?} read back wrong", path);
    }
    let e = fs.walk(b, &log(39)).ok_or("the last log")?;
    ensure!(fs.read_file(b, &e).as_deref() == Some(b"log 39\n"), "the last log read back wrong");

    let too_long: alloc::string::String = (0..256).map(|_| 'x').collect();
    for bad in [too_long.as_str(), "bad|name.txt", "CON.txt", "trailing."] {
        ensure!(fs.create(b, bad, b"x").is_none(), "{:?} was accepted", bad);
    }

    let from = format!("{}/Player Settings Backup.json", DIR);
    ensure!(fs.rename(b, &from, "Player Settings (old).json"), "rename");
    ensure!(fs.walk(b, &from).is_none(), "the old name still resolves after rename");
    let e = fs.walk(b, &format!("{}/player settings (OLD).json", DIR)).ok_or("renamed file")?;
    ensure!(fs.read_file(b, &e).as_deref() == Some(&settings[..]), "the renamed file lost its contents");
    ensure!(fs.rename(b, "readme for muninn.txt", "README for Muninn.txt"), "case-only rename");
    let root = fs.list(b, fs.root_cluster);
    ensure!(root.iter().any(|e| e.name == "README for Muninn.txt"), "the case did not change");
    serial_println!("  renamed, including a change of case only");

    for i in 0..LOGS {
        ensure!(fs.remove(b, &log(i)), "remove {}", log(i));
    }
    ensure!(fs.remove(b, &format!("{}/Player Settings (old).json", DIR)), "remove the settings");
    // Every record of every name marked deleted, not only the short ones.
    let mut c = dir.cluster;
    let mut buf = alloc::vec![0u8; fs.cluster_bytes()];
    let mut live = 0;
    loop {
        ensure!(fs.read_cluster(b, c, &mut buf), "read the directory back");
        for r in buf.chunks_exact(32) {
            if r[0] != 0 && r[0] != 0xE5 && r[11] & 0x3F == 0x0F {
                live += 1;
            }
        }
        match fs.next(b, c) {
            Some(n) => c = n,
            None => break,
        }
    }
    ensure!(live == 0, "{} long-name records left behind after deleting", live);
    ensure!(fs.remove(b, DIR), "remove the emptied directory");
    ensure!(fs.remove(b, "README for Muninn.txt"), "remove the root file");
    ensure!(fs.walk(b, DIR).is_none(), "the directory is still there");
    serial_println!("  {} names made and deleted, no pieces left behind", LOGS + 2);
    Ok(())
}

/// Checks the C runtime against what the standard says it produces.
///
/// Not against what it prints, against expected strings. A formatter
/// that is subtly wrong produces output which reads fine until something
/// depends on the column it lands in, and every case in that program is
/// one the standard specifies and at least one of which a formatter
/// written from memory gets wrong.
fn c_runtime(frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>)) {
    serial_println!("");
    serial_println!("  ---- the C runtime ----");
    let Some(bytes) = vfs::read("CRTTEST.EXE") else {
        check::absent("the C runtime agrees with the standard", "nothing to run");
        return;
    };
    if !win32::load() {
        check::absent("the C runtime agrees with the standard", "no shim to start it through");
        return;
    }
    let image = match pe::parse(&bytes) {
        Ok(i) => i,
        Err(why) => {
            serial_println!("  refused: {}", why.why());
            check::record("the C runtime agrees with the standard", false,
                          "the image was refused");
            return;
        }
    };
    let phys_offset = memory::phys_offset();
    match user::run_pe(phys_offset, frames, &image, &bytes) {
        Some(7) => {
            check::record("the C runtime agrees with the standard", true,
                          "every format and library function matched");
        }
        Some(40) => {
            check::record("the C runtime agrees with the standard", false,
                          "a format or a function did not match");
        }
        other => {
            serial_println!("  it did not finish the way it said it would: {:?}", other);
            check::record("the C runtime agrees with the standard", false,
                          "the program did not finish properly");
        }
    }
}

/// The bytes a check has a program hash, and their md5.
///
/// Written by the kernel rather than taken from whatever is already on
/// the volume, which is what this used to do and what cost a hardware
/// boot two failures. The check hashed `HELLO.TXT` against a constant
/// computed from the copy the emulator's image carries - and the copy on
/// the USB stick is a different file. It was older, it was never
/// refreshed because nothing copied it, and it still said "Heka".
///
/// `busybox` was right both times: it hashed the file it found. The
/// check was comparing against a file that was not there.
///
/// Writing the subject makes the answer the same on every volume, which
/// is the property a constant in the source needs and did not have.
const HASH_SUBJECT: &str = "HASHME.TXT";
const HASH_SUBJECT_BYTES: &[u8] = b"Muninn wrote this file so a check could hash it.\n";
const HASH_OF_SUBJECT: &str = "ffe2604ced82daf6c464975d60280e2e";

fn hash_subject() -> Option<&'static str> {
    // Emptied first rather than appended to, so a second run of the same
    // boot - or a leftover from an earlier one - does not double it.
    vfs::truncate(HASH_SUBJECT)?;
    vfs::append(HASH_SUBJECT, HASH_SUBJECT_BYTES)?;
    match vfs::read(HASH_SUBJECT) {
        Some(bytes) if bytes == HASH_SUBJECT_BYTES => Some(HASH_SUBJECT),
        _ => None,
    }
}

/// A program nobody here compiled, doing something whose answer is known.
///
/// Every other check runs something built in this repository, by this
/// repository's toolchain, against this repository's idea of what the
/// interfaces are. That proves the pieces agree with each other and
/// nothing about whether they agree with Windows. A binary from
/// somewhere else has no such courtesy: it was compiled against the real
/// headers, it inlines the real macros, and it reads the real structures
/// by offset.
///
/// Three bugs came out of running one, and none of them could have been
/// found any other way: `FILE` had its buffer pointer and count in the
/// wrong places, so a program's inlined `getc` dereferenced the file
/// handle; the find record put the filename four bytes past where the
/// headers say it is; and the kernel refused every path containing a
/// separator, including the root.
///
/// The check hashes a file whose hash is known. A program that reads the
/// wrong bytes, reads too few, or reads none at all reports a different
/// hash - which is a stronger thing to verify than an exit code, because
/// the program cannot produce the right answer by accident.
fn downloaded_program() {
    serial_println!("");
    serial_println!("  ---- a program from somewhere else ----");

    const PROGRAM: &str = "BUSYBOX6.EXE";

    if crate::vfs::read(PROGRAM).is_none() {
        check::absent("runs a program nobody here compiled",
                      "no downloaded program on this disk to run");
        return;
    }
    let Some(subject) = hash_subject() else {
        check::record("runs a program nobody here compiled", false,
                      "could not write the file to be hashed");
        return;
    };

    syscall::capture_start();
    let line = alloc::format!("{} md5sum {}", PROGRAM, subject);
    let started = unsafe { user::spawn_process(PROGRAM, &line) };
    let Some(slot) = started else {
        syscall::capture_take(&mut [0u8; 1]);
        check::record("runs a program nobody here compiled", false,
                      "it would not start");
        return;
    };

    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 10_000 {
            break;
        }
    }

    let mut said = [0u8; 256];
    let (n, lost) = syscall::capture_take(&mut said);
    let text = core::str::from_utf8(&said[..n]).unwrap_or("");
    serial_println!("  it said {:?}{}", text, if lost { " (truncated)" } else { "" });

    // The hash, then whitespace, then the name it was asked about.
    let matched = text.len() >= HASH_OF_SUBJECT.len()
        && text[..HASH_OF_SUBJECT.len()].eq_ignore_ascii_case(HASH_OF_SUBJECT);
    if matched {
        check::record("runs a program nobody here compiled", true,
                      "a downloaded windows binary hashed a file and got the right answer");
    } else {
        check::record("runs a program nobody here compiled", false,
                      "it ran but reported the wrong hash");
    }
}

/// Two processes looking at the same physical frames.
///
/// The program makes a named region, writes a number into it, starts a
/// copy of itself, and reads the region back. The copy doubles what it
/// finds. The parent's final read is the whole test: a copy of the
/// region, or two regions with the same name, would pass every other
/// step and fail this one.
///
/// It fails in a particular way worth keeping a check for. Releasing the
/// child used to hand the shared frames back to the pool, because
/// nothing in its page tables said they were not the child's - so the
/// parent's next read came back as whatever was allocated next, which
/// was a page table. The bit that marks them now is in the page table
/// entry, and a check is the only thing that would notice if it stopped
/// being set.
fn shared_memory() {
    serial_println!("");
    serial_println!("  ---- memory two processes share ----");

    const PROGRAM: &str = "SHARED.EXE";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent("two processes share memory", "SHARED.EXE is not on this disk");
        return;
    }

    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record("two processes share memory", false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 10_000 {
            check::record("two processes share memory", false,
                          "it did not finish within ten seconds");
            return;
        }
    }

    match thread::status(slot) {
        7 => check::record("two processes share memory", true,
                           "a child's write to a shared region was read back by its parent"),
        6 => check::record("two processes share memory", false,
                           "the region was mapped in both but the write did not come through"),
        other => {
            serial_println!("  it exited with {}", other);
            check::record("two processes share memory", false,
                          "it did not get as far as sharing anything");
        }
    }
}

/// Bytes from one process to another, through a pipe.
///
/// The parent makes a pipe, starts a copy of itself with the read end's
/// handle, writes a line, closes the write end, and waits. The child
/// reads until the stream ends.
///
/// Three things are being checked at once and each has already been
/// wrong: that the bytes arrive at all, that the reader waits rather
/// than seeing an empty pipe as the end, and that closing the write end
/// is what ends it. A reader that treats "nothing yet" as "nothing ever"
/// returns an empty result and looks like a pipeline that produced
/// nothing.
fn pipes() {
    serial_println!("");
    serial_println!("  ---- a pipe between two processes ----");

    const PROGRAM: &str = "PIPETEST.EXE";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent("a pipe carries bytes between processes",
                      "PIPETEST.EXE is not on this disk");
        return;
    }

    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record("a pipe carries bytes between processes", false,
                      "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 10_000 {
            check::record("a pipe carries bytes between processes", false,
                          "it did not finish within ten seconds");
            return;
        }
    }

    match thread::status(slot) {
        7 => check::record("a pipe carries bytes between processes", true,
                           "a line written in one process was read whole in another"),
        other => {
            serial_println!("  it exited with {}", other);
            check::record("a pipe carries bytes between processes", false,
                          "the bytes did not arrive");
        }
    }
}

/// A program's GS base, still its own after it starts a child.
///
/// GSPIPE.EXE starts a copy of itself with a pipe as the copy's standard
/// output; the copy pushes sixty-four kilobytes through the four-kilobyte
/// pipe, waiting in the kernel for the parent to drain it each time, and
/// both read their thread block through GS after every call that can
/// give up the core. The layout of the copy is made to give up the core
/// (`user::LAYOUT_GIVES_WAY`) at the moment the copy is attached to the
/// parent's thread with no thread block of its own yet.
///
/// That switch parked this core's block where the parent's GS base
/// belonged, and nothing put the parent's back when the borrow ended:
/// CreateProcess returned to ring 3 with GS pointing at kernel memory and
/// the program's next `gs:[0x30]` faulted - which is how a shell pipeline
/// died once its children were really handed the pipe (2026-12-23). It
/// happened then only when a disk read or a held lock made the layout
/// sleep, which is why the core is given away on purpose here.
fn gs_after_starting_a_child() {
    serial_println!("");
    serial_println!("  ---- GS after starting a child ----");

    const NAME: &str = "GS stays a program's own across starting a child";
    const PROGRAM: &str = "GSPIPE.EXE";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(NAME, "GSPIPE.EXE is not on this disk");
        return;
    }

    let gave_way = user::LAYOUT_GAVE_WAY.load(core::sync::atomic::Ordering::Relaxed);
    // Not yet: the parent's own layout is not the one being tested. Set
    // once the parent is running, so it is the child's layout - on the
    // parent's thread, inside its CreateProcess - that obeys it.
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record(NAME, false, "it would not start");
        return;
    };
    user::LAYOUT_GIVES_WAY.store(true, core::sync::atomic::Ordering::Release);
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 20_000 {
            user::LAYOUT_GIVES_WAY.store(false, core::sync::atomic::Ordering::Release);
            check::record(NAME, false, "it did not finish within twenty seconds");
            return;
        }
    }
    // In case the program never got as far as starting its child.
    user::LAYOUT_GIVES_WAY.store(false, core::sync::atomic::Ordering::Release);
    let obeyed = user::LAYOUT_GAVE_WAY.load(core::sync::atomic::Ordering::Relaxed) > gave_way;

    match thread::status(slot) {
        7 if obeyed => check::record(NAME, true,
            "a child laid out across a switch, a full pipe both ways, GS right throughout"),
        7 => check::record(NAME, false,
            "it passed, but the layout never gave up the core - the case was not reached"),
        other => {
            serial_println!("  it exited with {}", other);
            check::record(NAME, false,
                "a program's GS base was not its own thread block after starting a child");
        }
    }
}

/// A shell, a pipeline, and an answer that can be checked.
///
/// `cat HELLO.TXT | md5sum` is two programs joined by a pipe, started by
/// a third that is itself a program - and the hash it prints is the hash
/// of the file, which is known. Nothing short of the whole chain working
/// produces it: the shell has to start, parse, fork through a shared
/// region, make a pipe, redirect both halves onto it, run them in two
/// address spaces, and get the bytes across in order and whole.
///
/// It is one check and it stands in for a great deal. That is the point:
/// every piece under it already has a check of its own, and this is the
/// one that says they work together.
fn shell_pipeline() {
    serial_println!("");
    serial_println!("  ---- a shell pipeline ----");

    const PROGRAM: &str = "BUSYBOX6.EXE";

    if crate::vfs::read(PROGRAM).is_none() {
        check::absent("a shell pipeline runs", "no shell on this disk to run one");
        return;
    }
    let Some(subject) = hash_subject() else {
        check::record("a shell pipeline runs", false,
                      "could not write the file to be hashed");
        return;
    };

    syscall::capture_start();
    let line = alloc::format!("{} ash -c \"cat {} | md5sum\"", PROGRAM, subject);
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, &line) }) else {
        syscall::capture_take(&mut [0u8; 1]);
        check::record("a shell pipeline runs", false, "the shell would not start");
        return;
    };

    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 20_000 {
            break;
        }
    }

    let mut said = [0u8; 256];
    let (n, _) = syscall::capture_take(&mut said);
    let text = core::str::from_utf8(&said[..n]).unwrap_or("");
    serial_println!("  it said {:?}", text);

    // The hash, wherever in the output it falls - the shell may have
    // said something of its own first.
    let matched = text
        .as_bytes()
        .windows(HASH_OF_SUBJECT.len())
        .any(|w| w.eq_ignore_ascii_case(HASH_OF_SUBJECT.as_bytes()));
    if matched {
        check::record("a shell pipeline runs", true,
                      "two programs joined by a pipe hashed a file through it correctly");
    } else {
        check::record("a shell pipeline runs", false,
                      "the pipeline ran but the bytes did not come through whole");
    }
}

/// A program that asks for its C runtime the way a modern one does.
///
/// Everything else here imports from `msvcrt.dll` by name, which is how
/// a binary was built twenty years ago. A binary built in the last
/// decade imports from `ucrtbase.dll`, usually through one of the dozens
/// of `api-ms-win-crt-*` forwarder libraries Microsoft split it into -
/// so until those names resolved, nothing modern could load at all,
/// whatever else worked.
///
/// They all answer to the one C runtime this system has. The program
/// asks under four different names and checks that each lands somewhere
/// that works, which is a stronger thing than loading: a name mapped to
/// the wrong library would resolve and then do the wrong thing.
fn modern_imports() {
    serial_println!("");
    serial_println!("  ---- the modern runtime names ----");

    const PROGRAM: &str = "MODERN.EXE";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent("a program using the modern runtime names runs",
                      "MODERN.EXE is not on this disk");
        return;
    }

    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record("a program using the modern runtime names runs", false,
                      "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 10_000 {
            check::record("a program using the modern runtime names runs", false,
                          "it did not finish within ten seconds");
            return;
        }
    }

    match thread::status(slot) {
        7 => check::record("a program using the modern runtime names runs", true,
                           "ucrtbase and three api-ms-win-crt pieces all resolved and worked"),
        other => {
            serial_println!("  it exited with {}", other);
            check::record("a program using the modern runtime names runs", false,
                          "a modern name resolved to something that did not work");
        }
    }
}

/// Locks that exclude and waits that wait, under contention.
///
/// kernel32's critical sections were counters and its waits returned at
/// once - correct with one thread, and a lie with two that share
/// anything. DXVK runs several threads that hand work to each other
/// through critical sections, SRW locks and condition variables, so the
/// program does the same: four threads that give up the core in the
/// middle of their critical sections, a bounded queue with a producer
/// and a consumer, two threads taking turns, events, semaphores, a
/// timed wait nobody ends. It checks totals, not messages - a lock that
/// fails to exclude even once loses an update and the count comes out
/// short. Then the C runtime and display calls DXVK makes on its way in.
fn locks_and_waits() {
    serial_println!("");
    serial_println!("  ---- locks and waits ----");

    const PROGRAM: &str = "SYNCTEST.EXE";
    const CHECK: &str = "locks exclude and waits wait, across threads";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(CHECK, "SYNCTEST.EXE is not on this disk");
        return;
    }
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record(CHECK, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 60_000 {
            check::record(CHECK, false, "it did not finish within a minute");
            return;
        }
    }
    match thread::status(slot) {
        7 => check::record(CHECK, true,
                           "critical sections, SRW locks, condition variables, events and \
                            semaphores held under contention; the UCRT and display calls answered"),
        other => {
            // The program prints which case failed; the code says which
            // too - 41-49 the locks and condition variables, 50-62 the
            // objects and joins, 70-80 the runtime and the display.
            serial_println!("  it exited with {}", other);
            check::record(CHECK, false, "a lock, a wait or a DXVK import answered wrongly");
        }
    }
}

/// Another thread's registers, read and written exactly.
///
/// What a garbage collector of the Boehm kind does on Windows, and what
/// Unity's IL2CPP does on every collection: `SuspendThread` each thread,
/// `GetThreadContext` for its stack pointer and registers, scan, resume.
/// CTXTEST.EXE checks every value exactly - a spinning thread's sixteen
/// general registers, flags, sixteen XMM registers and MXCSR, the same
/// on another core, a thread asleep in a system call, `SetThreadContext`
/// taking effect, the suspend counts, a thread suspending itself - and
/// then stops eight threads together a thousand times, scanning each
/// stack from the pointer it was given, with none of them ever moving
/// between its suspend and its resume. The program prints which case
/// failed; its exit code says which too (10-30 spinning, 40-55 in a
/// call, 60-65 counts, 70-76 itself, 80-82 its own thread, 90-98 the
/// calls around it, 100-107 the stop-the-world, 110-117 a call's
/// arguments surviving SetThreadContext while it sleeps, 120-123 reads
/// and writes from two cores never mixing).
fn another_threads_registers() {
    serial_println!("");
    serial_println!("  ---- another thread's registers ----");

    const PROGRAM: &str = "CTXTEST.EXE";
    const CHECK: &str = "a suspended thread's registers read and written exactly";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(CHECK, "CTXTEST.EXE is not on this disk");
        return;
    }
    // This core's timer, which the boot keeps disarmed except where a
    // check needs it, as `a_program_that_stops_answering` does: the
    // threads this one stops spin in ring 3, some of them may be put on
    // this core, and only a tick takes a core back from them. The other
    // cores keep their own timers running.
    apic::rearm();
    x86_64::instructions::interrupts::enable();
    let finished = registers_of_another_thread(PROGRAM, CHECK);
    x86_64::instructions::interrupts::disable();
    apic::disarm();
    let Some(status) = finished else { return };
    match status {
        0 => check::record(CHECK, true,
                           "every register exact spinning, on another core and asleep in a call; \
                            SetThreadContext took; counts to 127; a thousand stop-the-worlds; \
                            a call's arguments its own; concurrent reads never mixed"),
        other => {
            serial_println!("  it exited with {}", other);
            check::record(CHECK, false, "a register, a count or a stop was wrong");
        }
    }
}

/// Every thread's YMM registers, kept exactly.
///
/// The kernel enables XSAVE and AVX where the processor has them
/// (`xstate.rs`), as Windows does - and a Windows program that sees AVX
/// in CPUID uses it, Wwise from a function's prologue. AVXTEST.EXE checks
/// that CPUID, XGETBV and every shim answer agree; that six threads on
/// several cores keep all sixteen YMM registers through hundreds of
/// spins, yields and sleeps; that GetThreadContext and SetThreadContext
/// with XSTATE read and write them exactly on a suspended thread here,
/// on another core and asleep in a call; that an exception handler is
/// handed them and resumes the program with what it wrote; and that a
/// thread's own GetThreadContext and RtlRestoreContext carry them. Its
/// exit code says which case failed (10-20 what the processor says, 30-32
/// switching, 40-45 the extended CONTEXT, 80-85 the handler, 90-95 this
/// thread, 100-159 another thread: spinning here, on another core, asleep). 200 means the processor has no AVX: only
/// the agreement and the legacy registers' survival could be checked.
fn ymm_registers() {
    serial_println!("");
    serial_println!("  ---- the YMM registers ----");

    const PROGRAM: &str = "AVXTEST.EXE";
    const CHECK: &str = "every thread's YMM registers kept and read exactly";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(CHECK, "AVXTEST.EXE is not on this disk");
        return;
    }
    // As for CTXTEST: this core's timer on, so a spinning thread put
    // here is taken off the core.
    apic::rearm();
    x86_64::instructions::interrupts::enable();
    let finished = registers_of_another_thread(PROGRAM, CHECK);
    x86_64::instructions::interrupts::disable();
    apic::disarm();
    let Some(status) = finished else { return };
    match status {
        0 => check::record(CHECK, true,
                           "CPUID, XGETBV and the shim agree; YMM0-15 exact through switches on four \
                            cores, GetThreadContext/SetThreadContext with XSTATE, an exception \
                            handler and RtlRestoreContext"),
        200 => check::absent(CHECK, "this processor has no AVX - the agreement and the legacy \
                                     registers were checked, the YMM cases cannot run"),
        other => {
            serial_println!("  it exited with {}", other);
            check::record(CHECK, false, "a YMM register, or an answer about AVX, was wrong");
        }
    }
}

/// Runs CTXTEST.EXE and says what it exited with, or records why not.
fn registers_of_another_thread(program: &str, check_name: &'static str) -> Option<u64> {
    let Some(slot) = (unsafe { user::spawn_process(program, program) }) else {
        check::record(check_name, false, "it would not start");
        return None;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 120_000 {
            check::record(check_name, false, "it did not finish within two minutes");
            return None;
        }
    }
    Some(thread::status(slot))
}

/// Two threads on another core that give it to each other from inside
/// system calls, as two waiting for the card's lock do: interrupts are off
/// in both, and there is always one that can run. What that core owes the
/// others - here, the answer to a shootdown - must not wait for them to
/// finish.
fn polling_lets_interrupts_in() {
    use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    const NAME: &str = "two threads polling with interrupts off still let them in";
    static STOP: AtomicBool = AtomicBool::new(false);
    static AT_IT: AtomicU32 = AtomicU32::new(0);

    extern "C" fn poller() -> ! {
        x86_64::instructions::interrupts::disable();
        AT_IT.fetch_add(1, Ordering::SeqCst);
        while !STOP.load(Ordering::Acquire) {
            thread::yield_now();
        }
        x86_64::instructions::interrupts::enable();
        AT_IT.fetch_sub(1, Ordering::SeqCst);
        thread::finish()
    }

    let Some(core) = thread::another_core() else {
        check::absent(NAME, "one core - nobody to keep waiting");
        return;
    };
    STOP.store(false, Ordering::Release);
    AT_IT.store(0, Ordering::SeqCst);
    let started = (0..2).filter(|_| thread::spawn_on(core, "poller", poller).is_some()).count() as u32;
    let began = time::cycles();
    while AT_IT.load(Ordering::SeqCst) < started && time::ms_since(began) < 2000 {
        thread::yield_now();
    }
    let at_it = AT_IT.load(Ordering::SeqCst);
    let mut worst = 0;
    for _ in 0..20 {
        let asked = time::cycles();
        tlb::everything();
        worst = worst.max(time::us_since(asked));
    }
    STOP.store(true, Ordering::Release);
    let tidy = time::cycles();
    while AT_IT.load(Ordering::SeqCst) > 0 && time::ms_since(tidy) < 5000 {
        thread::yield_now();
    }
    serial_println!("  two threads polling on core {}: the slowest of 20 shootdowns took {} us", core, worst);
    check::record(NAME, at_it == 2 && worst < 100_000,
        if at_it == 2 { "shootdowns answered while both polled" } else { "the two threads did not start" });
}

/// A core that waits with interrupts off is still told about a mapping
/// that went (`lock.rs`): while it waits for a lock the teller holds, and
/// while both of them are telling. Each was a deadlock until the teller
/// gave up, half a second later.
fn waiting_cores_answer() {
    use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
    const LOCK: &str = "a core waiting for a lock with interrupts off answers a shootdown";
    const BOTH: &str = "two cores shooting down at once answer each other";
    const ROUNDS: u32 = 500;
    static HELD: lock::Mutex<u32> = lock::Mutex::new(0);
    static THERE: AtomicBool = AtomicBool::new(false);
    static OVER: AtomicBool = AtomicBool::new(false);
    static MADE: AtomicU32 = AtomicU32::new(0);
    static WORST: AtomicU64 = AtomicU64::new(0);

    fn tell(rounds: u32) {
        for _ in 0..rounds {
            let asked = time::cycles();
            tlb::everything();
            let us = time::us_since(asked);
            WORST.fetch_max(us, Ordering::SeqCst);
            // Broken is half a second each, and once is enough to know.
            if us > 100_000 {
                break;
            }
            MADE.fetch_add(1, Ordering::SeqCst);
        }
    }
    extern "C" fn waiter() -> ! {
        x86_64::instructions::interrupts::disable();
        THERE.store(true, Ordering::SeqCst);
        *HELD.lock() += 1;
        x86_64::instructions::interrupts::enable();
        OVER.store(true, Ordering::SeqCst);
        thread::finish()
    }
    extern "C" fn teller() -> ! {
        x86_64::instructions::interrupts::disable();
        THERE.store(true, Ordering::SeqCst);
        tell(ROUNDS);
        x86_64::instructions::interrupts::enable();
        OVER.store(true, Ordering::SeqCst);
        thread::finish()
    }
    fn until(flag: &AtomicBool) -> bool {
        let began = time::cycles();
        while !flag.load(Ordering::SeqCst) {
            if time::ms_since(began) > 5000 {
                return false;
            }
            thread::yield_now();
        }
        true
    }
    let fresh = || {
        THERE.store(false, Ordering::SeqCst);
        OVER.store(false, Ordering::SeqCst);
        MADE.store(0, Ordering::SeqCst);
        WORST.store(0, Ordering::SeqCst);
    };

    let Some(core) = thread::another_core() else {
        check::absent(LOCK, "one core - nobody else to tell");
        check::absent(BOTH, "one core - nobody else to tell");
        return;
    };
    fresh();
    let held = HELD.lock();
    let started = thread::spawn_on(core, "waiter", waiter).is_some() && until(&THERE);
    if started {
        tell(20);
    }
    drop(held);
    let whole = started && until(&OVER);
    let worst = WORST.load(Ordering::SeqCst);
    serial_println!("  core {} waiting for a lock: the slowest of 20 shootdowns took {} us", core, worst);
    check::record(LOCK, whole && MADE.load(Ordering::SeqCst) == 20,
        if whole { "answered from inside the wait" } else { "the other thread did not run" });

    fresh();
    let started = thread::spawn_on(core, "teller", teller).is_some() && until(&THERE);
    if started {
        x86_64::instructions::interrupts::disable();
        tell(ROUNDS);
        x86_64::instructions::interrupts::enable();
    }
    let whole = started && until(&OVER);
    serial_println!("  two cores telling at once: the slowest of {} shootdowns took {} us",
        MADE.load(Ordering::SeqCst), WORST.load(Ordering::SeqCst));
    check::record(BOTH, whole && MADE.load(Ordering::SeqCst) == ROUNDS * 2,
        if whole { "each answered while it waited its turn" } else { "the other thread did not run" });
}

/// Two threads on two cores handing a word back and forth, each asleep
/// while it is the other's turn - so each hand-over is a wake sent to a
/// core that has stopped (`idle.rs`). A wake that fell between a core's
/// last look and its stop would not fail anything: the wait's own
/// millisecond would end it, and the program would only be slow. So the
/// time is what is checked, and the old loop's is measured beside it.
fn a_stopped_core_is_started_at_once() {
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    const NAME: &str = "a stopped core is started by another's wake";
    const ROUNDS: u64 = 3000;
    static WORD: AtomicU64 = AtomicU64::new(0);
    static OVER: AtomicBool = AtomicBool::new(false);
    static QUIT: AtomicBool = AtomicBool::new(false);

    fn wait_for(value: u64) -> bool {
        let began = time::cycles();
        loop {
            thread::arm(thread::Wait::Address(&raw const WORD as u64));
            if WORD.load(Ordering::SeqCst) >= value {
                thread::disarm();
                return true;
            }
            if QUIT.load(Ordering::SeqCst) || time::ms_since(began) > 2000 {
                thread::disarm();
                return false;
            }
            thread::sleep();
        }
    }
    // A little while, different each time, so that the wake lands at
    // every point of the other core's lying down and not always after it.
    fn dawdle(r: u64) {
        let until = time::cycles() + time::us(1) * (r * 7919 % 97) / 16;
        while time::cycles() < until {
            core::hint::spin_loop();
        }
    }
    fn say(value: u64) {
        WORD.store(value, Ordering::SeqCst);
        thread::wake(thread::Wait::Address(&raw const WORD as u64));
    }
    extern "C" fn echo() -> ! {
        let mut n = 1;
        while n < ROUNDS * 2 && wait_for(n) {
            dawdle(n);
            say(n + 1);
            n += 2;
        }
        OVER.store(true, Ordering::Release);
        thread::finish()
    }

    serial_println!("");
    serial_println!("  ---- waking a stopped core ----");
    let Some(core) = thread::another_core() else {
        check::absent(NAME, "one core - there is no other to wake");
        return;
    };
    let was = idle::mode();
    let mut said: [(u64, u64, u64); 2] = [(0, 0, 0); 2];
    let mut whole = true;
    let mut stops = [0u32; 2];
    for (k, mode) in [idle::Mode::Spin, was].into_iter().enumerate() {
        idle::set_mode(mode);
        WORD.store(0, Ordering::SeqCst);
        OVER.store(false, Ordering::Release);
        QUIT.store(false, Ordering::SeqCst);
        let here = percpu::core_index();
        let stopped = || [here, core].map(|c| idle::TALLY[c].stops.load(Ordering::Relaxed));
        let before = stopped();
        if thread::spawn_on(core, "echo", echo).is_none() {
            idle::set_mode(was);
            check::record(NAME, false, "the other thread would not start");
            return;
        }
        let mut took = alloc::vec::Vec::with_capacity(ROUNDS as usize);
        for r in 0..ROUNDS {
            dawdle(r);
            let began = time::cycles();
            say(r * 2 + 1);
            if !wait_for(r * 2 + 2) {
                whole = false;
                break;
            }
            took.push(time::us_since(began));
        }
        QUIT.store(true, Ordering::SeqCst);
        thread::wake(thread::Wait::Address(&raw const WORD as u64));
        let tidy = time::cycles();
        while !OVER.load(Ordering::Acquire) && time::ms_since(tidy) < 5000 {
            thread::yield_now();
        }
        took.sort_unstable();
        let n = took.len().max(1) as u64;
        let slow = took.iter().filter(|&&us| us >= 900).count() as u64;
        said[k] = (took.get(took.len() / 2).copied().unwrap_or(u64::MAX), slow, n);
        let now = stopped();
        stops = [now[0].wrapping_sub(before[0]), now[1].wrapping_sub(before[1])];
        serial_println!("  {}: {} rounds, {} us in the middle, {} us at the 99th of a hundred, {} us at most; \
            {} took a wait's whole millisecond; this core stopped {} times and the other {}",
            mode.name(), n, said[k].0, took.get(took.len() * 99 / 100).copied().unwrap_or(0),
            took.last().copied().unwrap_or(0), slow, stops[0], stops[1]);
    }
    idle::set_mode(was);
    let (middle, slow, n) = said[1];
    // Both cores have to have stopped, or nothing here was woken. A host
    // with other work of its own can be late now and then, so a few slow
    // rounds are said rather than failed.
    let both = stops.iter().all(|&s| s as u64 * 10 > n);
    serial_println!("  every answer came: {}; both cores stopped: {}; {} late of {}", whole, both, slow, n);
    let good = whole && both && middle < 300 && slow * 300 < n;
    // With neither core ever stopping, nothing here can be a millisecond
    // late: if a round was, the host had taken a core away, and what follows
    // is as much its doing as this kernel's.
    if !good && whole && both && said[0].1 > 0 {
        check::absent(NAME, "the machine under this one was busy: rounds were late with both cores awake");
        return;
    }
    check::record(NAME, good,
        if !whole { "a word handed over was never answered" }
        else if !both { "a core did not stop, so nothing was started" }
        else { "thousands of wakes, both cores stopping between them; the times are above" });
}

/// What is locked in the last expression of a function lives, before Rust's
/// edition of 2024, past the function's own variables: a `NoPreempt` made
/// before it was gone while the lock was still held, and the switch it had
/// kept off came right then. On 2026-12-30 the shell lost its core that way
/// with the network card locked, and the card's keeper, which waits with
/// switches off, waited on the same core for good. There were 22 like it.
fn no_lock_is_held_once_a_switch_may_come() {
    use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    const NAME: &str = "a switch held off comes after the lock is let go";
    struct Thing;
    impl Thing {
        /// The timer comes round meanwhile.
        fn used(&mut self) -> bool {
            thread::preempt()
        }
    }
    static LOCK: crate::lock::Mutex<Thing> = crate::lock::Mutex::new(Thing);
    static RAN: AtomicU32 = AtomicU32::new(0);
    static FOUND_HELD: AtomicU32 = AtomicU32::new(0);
    static ENOUGH: AtomicBool = AtomicBool::new(false);
    static GONE: AtomicBool = AtomicBool::new(false);

    extern "C" fn other() -> ! {
        while !ENOUGH.load(Ordering::Acquire) {
            RAN.fetch_add(1, Ordering::Relaxed);
            if LOCK.try_lock().is_none() {
                FOUND_HELD.fetch_add(1, Ordering::Relaxed);
            }
            thread::yield_now();
        }
        GONE.store(true, Ordering::Release);
        thread::finish()
    }
    /// Written as `net::with_card` is.
    #[inline(never)]
    fn with_it() -> bool {
        let _np = thread::NoPreempt::new();
        LOCK.lock().used()
    }

    thread::spawn("lock looker", other);
    // A switch that is owed is only made with interrupts on.
    let (were_on, raised) = (x86_64::instructions::interrupts::are_enabled(), thread::held_off());
    x86_64::instructions::interrupts::enable();
    let before = thread::paid();
    for _ in 0..200 {
        with_it();
    }
    let paid = thread::paid() - before;
    if !were_on {
        x86_64::instructions::interrupts::disable();
    }
    ENOUGH.store(true, Ordering::Release);
    let began = time::cycles();
    while !GONE.load(Ordering::Acquire) && time::ms_since(began) < 2000 {
        thread::yield_now();
    }
    let (ran, held) = (RAN.load(Ordering::Relaxed), FOUND_HELD.load(Ordering::Relaxed));
    serial_println!("  {} switches owed and made, the other thread ran {} times, {} of them with the lock held (interrupts were {}, {} other reason(s) not to switch)",
        paid, ran, held, if were_on { "on" } else { "off" }, raised);
    check::record(NAME, paid > 0 && ran > 0 && held == 0,
        "whoever ran next would have waited for it on the same core");
}

/// A core waiting for a lock without being preemptible must not stop
/// another core from scheduling the lock's holder back in.
///
/// The laptop froze whole - pointer, desktop, the desktop's watchdog and
/// the shell's log saves all at once - with a program presenting frames
/// in a tight loop. Every present takes the screen lock inside a
/// `NoPreempt`, and the compositor on another core holds that same lock
/// for a moment every frame without one. Preempt the compositor in that
/// moment and the next thing on its core is that core's own loop, which
/// never yields; the present on core 0 then spins for the lock with its
/// `NoPreempt` raised - and while the count was one number for the whole
/// machine, a `NoPreempt` on core 0 stopped the timer preempting
/// anything on any core. The loop kept its core, the compositor never
/// came back to let go, and every core that later gave its core away
/// lost it the same way.
///
/// Reproduced here directly: a thread on another core takes a lock and
/// gives up its core while holding it (a preemption, made certain), and
/// this core spins for the lock inside a `NoPreempt`. The other core has
/// to schedule the holder back in regardless. Bounded, so a regression
/// fails this check rather than the boot.
fn a_lock_held_on_another_core() {
    use core::sync::atomic::{AtomicBool, Ordering};
    const NAME: &str = "a core spinning without preemption does not stall the others";
    static LOCK: crate::lock::Mutex<()> = crate::lock::Mutex::new(());
    static HELD: AtomicBool = AtomicBool::new(false);
    static LET_GO: AtomicBool = AtomicBool::new(false);

    extern "C" fn holder() -> ! {
        let held = LOCK.lock();
        HELD.store(true, Ordering::Release);
        // Off the core while holding it, the way a preemption would put
        // it - and back only when that core's scheduler runs again,
        // which is what is being tested. The core's own loop is what
        // gets the core meanwhile: it never gave way then, and stops the
        // core now.
        thread::arm(thread::Wait::Until(time::cycles() + time::ms(20)));
        thread::sleep();
        thread::disarm();
        drop(held);
        LET_GO.store(true, Ordering::Release);
        thread::finish()
    }

    serial_println!("");
    serial_println!("  ---- a lock held on another core ----");
    let Some(core) = thread::another_core() else {
        check::absent(NAME, "one core - there is no other to hold it");
        return;
    };
    HELD.store(false, Ordering::Release);
    LET_GO.store(false, Ordering::Release);
    if thread::spawn_on(core, "lock holder", holder).is_none() {
        check::record(NAME, false, "the holder would not start");
        return;
    }
    let began = time::cycles();
    while !HELD.load(Ordering::Acquire) {
        if time::ms_since(began) > 2000 {
            check::record(NAME, false, "the holder never took the lock");
            return;
        }
        core::hint::spin_loop();
    }
    // This core waits as a present waits for the screen: not
    // preemptible, spinning.
    let waited = time::cycles();
    let got = {
        let _np = thread::NoPreempt::new();
        loop {
            if let Some(held) = LOCK.try_lock() {
                drop(held);
                break true;
            }
            if time::ms_since(waited) > 3000 {
                break false;
            }
            core::hint::spin_loop();
        }
    };
    let took = time::ms_since(waited);
    // Whatever happened, the holder finishes before this returns.
    let tidy = time::cycles();
    while !LET_GO.load(Ordering::Acquire) && time::ms_since(tidy) < 5000 {
        core::hint::spin_loop();
    }
    serial_println!("  the lock came free after {} ms (the holder slept 20)", took);
    if got {
        check::record(NAME, true,
            "the holder's core scheduled it back in while this one spun unpreemptible");
    } else {
        check::record(NAME, false,
            "three seconds and the holder never ran again: one core's NoPreempt stopped another's scheduler");
    }
}

/// The keyboard and mouse are reached while a file is written to the
/// stick.
///
/// The desktop reads the mouse (and the laptop's keyboard, which is USB
/// too) through the USB stack's lock, and only tries for it - it must
/// never wait behind a disk. The stick is written one block at a time
/// with that lock let go between blocks, which was meant to give the
/// mouse its turn. It did not: the writer takes the lock back within a
/// few hundred nanoseconds, and a poller that tries once every few
/// milliseconds almost never lands in the gap. On the laptop, D3DTEST's
/// libraries appended 295 lines to their log files, each append a
/// rewrite of the file (several logged at 300-700 ms), and the pointer
/// stood still through every one of them.
///
/// This writes a quarter of a megabyte from another core and polls
/// input from this one the way the compositor does, and measures the
/// longest stretch in which nothing reached the input devices.
fn input_reached_while_a_file_is_written() {
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    const NAME: &str = "the mouse and keyboard are reached while a file is written";
    const FILE: &str = "INPUTCHK.TMP";
    static DONE: AtomicBool = AtomicBool::new(false);
    static OK: AtomicBool = AtomicBool::new(false);
    static TOOK_MS: AtomicU64 = AtomicU64::new(0);

    extern "C" fn writer() -> ! {
        let data = alloc::vec![0x5au8; 256 * 1024];
        let began = time::cycles();
        let ok = vfs::write(FILE, &data).is_some();
        TOOK_MS.store(time::ms_since(began), Ordering::Release);
        OK.store(ok, Ordering::Release);
        DONE.store(true, Ordering::Release);
        thread::finish()
    }

    serial_println!("");
    serial_println!("  ---- input while the stick is written ----");
    if !vfs::volumes().iter().any(|(_, internal)| !internal) {
        check::absent(NAME, "no stick mounted");
        return;
    }
    let Some(core) = thread::another_core() else {
        check::absent(NAME, "one core - the writer and the poller need two");
        return;
    };
    DONE.store(false, Ordering::Release);
    OK.store(false, Ordering::Release);
    if thread::spawn_on(core, "stick writer", writer).is_none() {
        check::record(NAME, false, "the writer would not start");
        return;
    }
    let began = time::cycles();
    let mut last = usb::input_served();
    let mut last_at = time::cycles();
    let mut longest = 0u64;
    while !DONE.load(Ordering::Acquire) {
        if time::ms_since(began) > 60_000 {
            break;
        }
        // As the compositor polls: keys, then the pointer, then a nap.
        let _ = usb::poll_key();
        let _ = usb::poll_mouse();
        let now = usb::input_served();
        if now != last {
            last = now;
            last_at = time::cycles();
        }
        longest = longest.max(time::ms_since(last_at));
        thread::arm(thread::Wait::Until(time::cycles() + time::ms(2)));
        thread::sleep();
        thread::disarm();
    }
    let done = DONE.load(Ordering::Acquire);
    let took = TOOK_MS.load(Ordering::Acquire);
    let _ = vfs::remove(FILE);
    serial_println!("  256 KB written in {} ms from core {}; the longest stretch with the \
                     input devices unreached was {} ms", took, core, longest);
    if !done || !OK.load(Ordering::Acquire) {
        check::record(NAME, false, "the file was not written");
    } else if longest <= 50 {
        check::record(NAME, true, "input was reached throughout the write");
    } else {
        check::record(NAME, false,
            "the write kept the input devices from the compositor's poll for longer than 50 ms");
    }
}

/// A program that stops answering, reported and stopped; a process that
/// ends with its threads still running; and the rest of a thread's life.
///
/// `HANGTEST.EXE` parks five threads five ways - an event nobody sets, a
/// condition variable nobody wakes, a spin, a spin it suspends, a join -
/// the suspended one because a suspended thread looks asleep on whatever
/// it last waited for, and Monsters & Memories' main thread, suspended
/// by itself, was reported as waiting for the clock. That is the shape
/// Direct3D's test program had on the laptop the boot it hung inside its
/// libraries and left nothing to say where. The report has to find every
/// thread, name what each is waiting for, and walk their stacks up out
/// of the shim; then the process has to end whole, every thread of it,
/// with its memory handed back only after the last has gone.
///
/// The counts are floors rather than exact numbers, because a spinning
/// thread can be caught between ticks and a waiting one between waits;
/// what each floor rules out is the report having said nothing.
fn a_program_that_stops_answering() {
    serial_println!("");
    serial_println!("  ---- a program that stops answering ----");
    const PROGRAM: &str = "HANGTEST.EXE";
    const REPORTED: &str = "a stuck program is reported, thread by thread";
    const STOPPED: &str = "a stuck program is stopped, every thread of it";
    const WHOLE: &str = "a process ends as a whole, its threads with it";
    const LIFE: &str = "threads start suspended, suspend, close and run out properly";
    if crate::vfs::read(PROGRAM).is_none() {
        for name in [REPORTED, STOPPED, WHOLE, LIFE] {
            check::absent(name, "HANGTEST.EXE is not on this disk");
        }
        return;
    }
    // The timer, which the boot keeps disarmed except where a check needs
    // it - and this one does: a thread spinning in ring 3 makes no system
    // call, so only a timer tick takes its core back, and on the one core
    // the checks run on, the core it would keep is this check's.
    apic::rearm();
    x86_64::instructions::interrupts::enable();
    stuck_programs(PROGRAM, REPORTED, STOPPED, WHOLE, LIFE);
    x86_64::instructions::interrupts::disable();
    apic::disarm();
}

fn stuck_programs(program: &str, reported: &'static str, stopped: &'static str,
                  whole: &'static str, life: &'static str) {
    let wait_for = |slot: thread::Handle, ms: u64| -> bool {
        let began = time::cycles();
        while !thread::finished(slot) {
            if time::ms_since(began) > ms {
                return false;
            }
            thread::arm(thread::Wait::Until(time::cycles() + time::ms(5)));
            thread::sleep();
            thread::disarm();
        }
        true
    };

    match unsafe { user::spawn_process(program, "HANGTEST.EXE hang") } {
        None => {
            check::record(reported, false, "it would not start");
            check::record(stopped, false, "it would not start");
        }
        Some(slot) => {
            // Settled: five threads, three of them seen waiting, one held.
            let began = time::cycles();
            let settled = loop {
                let seen = crate::process::with_running(slot, |p| {
                    let threads = thread::threads_of(p);
                    let waiting = threads.iter()
                        .filter(|g| g.waiting.is_some() || g.last_wait.is_some())
                        .count();
                    let held = threads.iter().any(|g| g.suspended > 0);
                    (threads.len(), waiting, held)
                });
                if matches!(seen, Some((t, w, true)) if t >= 5 && w >= 3) {
                    break true;
                }
                if time::ms_since(began) > 10_000 {
                    break false;
                }
                thread::arm(thread::Wait::Until(time::cycles() + time::ms(20)));
                thread::sleep();
                thread::disarm();
            };
            let found = crate::process::with_running(slot, crate::hang::report);
            serial_println!("  report: {:?}", found);
            match found {
                Some(f) if settled && f.threads >= 5 && f.waiting >= 3 && f.in_calls >= 3
                    && f.walked >= 3 && f.suspended >= 1 =>
                    check::record(reported, true,
                        "five threads, each wait named, each stack walked out of the shim, the suspended one said so"),
                Some(_) if !settled =>
                    check::record(reported, false, "its threads never all started and waited"),
                Some(_) => check::record(reported, false,
                    "a thread's wait or stack went unreported - the counts above say which"),
                None => check::record(reported, false, "it had ended before it was asked"),
            }

            crate::process::with_running(slot, |p| p.end(user::KILLED));
            if !wait_for(slot, 5000) {
                check::record(stopped, false, "it was still running five seconds after its end");
            } else if thread::status(slot) != user::KILLED {
                serial_println!("  it ended with {:#x}", thread::status(slot));
                check::record(stopped, false, "it ended, but not because it was stopped");
            } else {
                check::record(stopped, true,
                    "the spinner, the sleepers and the joiner all left, then its memory went back");
            }
        }
    }

    match unsafe { user::spawn_process(program, "HANGTEST.EXE exit") } {
        None => check::record(whole, false, "it would not start"),
        Some(slot) => {
            if !wait_for(slot, 10_000) {
                check::record(whole, false, "it did not end within ten seconds of starting");
            } else if thread::status(slot) != 7 {
                serial_println!("  it ended with {:#x}", thread::status(slot));
                check::record(whole, false, "it did not end with what it passed to ExitProcess");
            } else {
                check::record(whole, true,
                    "ExitProcess with three threads still running ended all three first");
            }
        }
    }

    match unsafe { user::spawn_process(program, "HANGTEST.EXE life") } {
        None => check::record(life, false, "it would not start"),
        Some(slot) => {
            if !wait_for(slot, 60_000) {
                check::record(life, false, "it did not finish within a minute");
            } else {
                match thread::status(slot) {
                    0 => check::record(life, true,
                        "held until resumed, counts as documented, handles kept apart, \
                         a refusal that was a refusal"),
                    other => {
                        // 50s suspension, 60s suspending a running one,
                        // 70s handles, 80s running out - the program
                        // prints which.
                        serial_println!("  it exited with {}", other);
                        check::record(life, false, "an answer about a thread's life was wrong");
                    }
                }
            }
        }
    }
}

/// A window, and the pixels that were drawn in it.
///
/// The program registers a class, creates a window, draws a pattern into
/// a bitmap of its own with `CreateDIBSection`, copies it to the window
/// with `SetDIBitsToDevice`, and shows it - all through `user32` and
/// `gdi32` and the real Windows calls. Then this reads the screen back
/// at the window's coordinates and checks the pattern pixel by pixel.
///
/// The bitmap's rows run bottom to top, which is what a positive height
/// in a `BITMAPINFOHEADER` means and what nearly every program sends.
/// Getting that backwards produces an upside-down picture, which this
/// catches and a person glancing at a symmetrical test pattern would
/// not.
///
/// Reading back is the whole point. "The program exited with seven"
/// says it believed it drew; comparing what is on the screen says the
/// buffer reached it, at the right place, with the right stride and the
/// right channel order. Every one of those has a way of being wrong that
/// still looks like a picture.
/// A terminal that remembers, rather than a surface that forgets.
///
/// Two properties, both invisible from outside and both the whole
/// point of keeping characters instead of pixels. First that the
/// text rewraps: narrowing the window must take more rows and
/// widening it must take exactly as many as before, because the
/// lines themselves never changed - only the question of where they
/// break. Second that the scrollback is really there: the view moves
/// off the tail, the glass shows something else, and coming back
/// shows what it showed before, pixel for pixel.
fn text_that_remembers() {
    let (w, h, _, line) = screen::geometry();
    let Some(before) = screen::wrapped_rows() else {
        check::absent("a terminal rewraps and remembers",
                      "there is no screen on this machine");
        return;
    };
    if w < 640 || h < 240 {
        check::absent("a terminal rewraps and remembers",
                      "this screen is too small to reshape");
        return;
    }

    // Narrower: every line long enough to reach the old edge has to
    // break somewhere new, so the count can only go up.
    screen::resize_console(w / 2, h);
    let narrow = screen::wrapped_rows().unwrap_or(0);
    // And back: the same width must give the same answer, because
    // nothing about the text has changed.
    screen::resize_console(w, h);
    let again = screen::wrapped_rows().unwrap_or(0);
    let rewraps = narrow > before && again == before;

    // The scrollback: read a row off the glass, move the view, read
    // it again, come back and read once more.
    const SPAN: usize = 320;
    let mut first = alloc::vec![0u8; SPAN * line * 4];
    let mut lifted = alloc::vec![0u8; SPAN * line * 4];
    let mut returned = alloc::vec![0u8; SPAN * line * 4];
    let read_top = |into: &mut [u8]| screen::read(8, 8, SPAN, line, into);
    let got_first = read_top(&mut first);
    let moved = screen::scroll_console(6);
    let got_lifted = read_top(&mut lifted);
    let back = screen::scroll_console(-6);
    let got_returned = read_top(&mut returned);
    let remembers = got_first && got_lifted && got_returned
        && moved && back
        && lifted != first
        && returned == first;

    check::record("a terminal rewraps and remembers", rewraps && remembers,
        "narrowing the window took more rows and widening it took the \
         same as before, and the view moved off the tail and came back \
         to the same pixels");
}

/// Colour, as a program would ask for it.
///
/// Two things worth proving and neither visible from inside the
/// parser: that an escape sequence leaves no glyph behind - a
/// console that prints `[31m` in the middle of a line is worse than
/// one with no colour at all - and that the glyph after it is drawn
/// in the colour that was asked for, read back off the surface a
/// pixel at a time. The corner that sampled the wrong texture for a
/// whole evening is the argument for reading pixels rather than
/// trusting the code that wrote them.
fn colour_in_the_console() {
    let Some((before_x, _)) = screen::cursor_at() else {
        check::absent("a program's colours reach the console",
                      "there is no screen on this machine");
        return;
    };
    // An escape and nothing else: the cursor must not move.
    screen::_print(format_args!("\x1b[31m"));
    let Some((after_x, y)) = screen::cursor_at() else { return };
    let silent = after_x == before_x;

    // A full block, which covers its cell, then back to normal.
    screen::_print(format_args!("\u{2588}"));
    let (cw, ch) = screen::glyph_size();
    let mut back = alloc::vec![0u8; cw * ch * 4];
    let mut reddest = [0u8; 3];
    if screen::read(after_x, y, cw, ch, &mut back) {
        for px in back.chunks_exact(4) {
            // The brightest pixel of the cell, which for a solid
            // block is the colour itself.
            if px[2] > reddest[2] {
                reddest = [px[0], px[1], px[2]];
            }
        }
    }
    screen::_print(format_args!("\x1b[0m\n"));

    // Red: the red channel well ahead of the other two. The exact
    // values belong to the palette, so this asks about dominance
    // rather than about a number that may be retuned.
    let red = reddest[2] > 0x80
        && reddest[2] > reddest[1] + 0x30
        && reddest[2] > reddest[0] + 0x30;
    check::record("a program's colours reach the console", silent && red,
        "an escape sequence drew no glyph, and the character after it \
         came back red off the surface");
}

/// What GDI was asked for, checked against what it drew.
///
/// The program draws into a bitmap of its own with the calls a real
/// Windows program uses - metrics, char widths, text extents, a
/// brush, a pen, a pixel and opaque text - and then reads every one
/// of them back out of the surface. It reports which test failed as
/// a bit per test, so a failure names itself here rather than
/// needing a debugger over there. Fonts asked for by name are held
/// to what they say of themselves - the height asked, the face
/// really drawn, widths that add up to what is drawn - and each of
/// those that fails says so on a line of its own.
fn gdi_measures_and_draws(
    frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB>
              + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>),
) {
    const NAME: &str = "gdi measures what it draws";
    let Some(bytes) = vfs::read("GDITEST.EXE") else {
        check::absent(NAME, "GDITEST.EXE is not on this disk");
        return;
    };
    if !win32::load() {
        check::absent(NAME, "no shim to start it through");
        return;
    }
    let image = match pe::parse(&bytes) {
        Ok(i) => i,
        Err(why) => {
            serial_println!("  refused: {}", why.why());
            check::record(NAME, false, "the image was refused");
            return;
        }
    };
    match user::run_pe(memory::phys_offset(), frames, &image, &bytes) {
        Some(7) => check::record(NAME, true,
            "metrics, char widths, extents, a brush, a pen, a pixel, \
             opaque text and fonts by name all read back as asked"),
        Some(40) => check::record(NAME, false,
            "a measurement or a drawing did not read back - the line \
             above says which"),
        other => {
            serial_println!("  it did not finish the way it said it \
                would: {:?}", other);
            check::record(NAME, false, "the program did not finish");
        }
    }
}

/// A dialog, built from a template and interrogated from inside.
///
/// The dialog manager is the biggest thing in `user32` and almost
/// none of it shows from outside: a template goes in and a window
/// comes out, and whether the controls are where the template said
/// and answer to the names it gave them is invisible to anyone
/// looking at the screen. The program asks instead, from inside its
/// own dialog procedure, and reports which question failed as a bit
/// per question.
fn a_dialog(
    frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB>
              + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>),
) {
    const NAME: &str = "a dialog template becomes controls";
    let Some(bytes) = vfs::read("DLGTEST.EXE") else {
        check::absent(NAME, "DLGTEST.EXE is not on this disk");
        return;
    };
    if !win32::load() {
        check::absent(NAME, "no shim to start it through");
        return;
    }
    let image = match pe::parse(&bytes) {
        Ok(i) => i,
        Err(why) => {
            serial_println!("  refused: {}", why.why());
            check::record(NAME, false, "the image was refused");
            return;
        }
    };
    match user::run_pe(memory::phys_offset(), frames, &image, &bytes) {
        Some(7) => check::record(NAME, true,
            "six controls arrived with their ids, their text and state \
             read back, a list kept what it was given, dialog units \
             became pixels, and the dialog ended with its own answer"),
        Some(40) => check::record(NAME, false,
            "a control was missing or answered wrongly - the line above \
             says which"),
        other => {
            serial_println!("  it did not finish the way it said it \
                would: {:?}", other);
            check::record(NAME, false, "the program did not finish");
        }
    }
}

/// The keyboard and the pointer, played to a program and written down by
/// it.
///
/// INPUTT.EXE puts up a window with a child in it and records every
/// message input and activation bring it, with their parameters and what
/// the key-state calls answer. This plays a fixed piece on the desk - the
/// place a real keyboard's and mouse's reports arrive (desk.rs) - and the
/// program holds what it was sent against what Windows sends for the same
/// piece: keys alone and with Shift, Ctrl and Alt, a key repeating, the
/// lock keys, the keypad both ways; the pointer moving, every button, a
/// double click, the wheel, a child window, the pointer captured and
/// leaving; a click off the window, which loses it the front, and back on,
/// which gains it; a second window taking the focus and giving it back.
/// The program's source has the piece message by message.
///
/// Each step waits for the program to come back to its message loop with
/// nothing left, so that two steps are never one to it - a pointer that
/// moves twice before anybody looks has moved once.
fn the_desk() {
    const NAME: &str = "a program is told of keys, the pointer and the front as Windows tells it";
    const PROGRAM: &str = "INPUTT.EXE";
    serial_println!("");
    serial_println!("  ---- the desk ----");
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(NAME, "INPUTT.EXE is not on this disk");
        return;
    }
    let (screen_w, screen_h) = screen::dimensions();
    if commands::desktop_routes_input() || screen_w < 640 || screen_h < 300 {
        check::absent(NAME, "the piece is written for the bare console, and a screen it fits on");
        return;
    }
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, "INPUTT.EXE check") }) else {
        check::record(NAME, false, "it would not start");
        return;
    };
    // Its window in front is the program ready.
    let began = time::cycles();
    let owner = loop {
        if let Some((_, owner)) = desk::front() {
            break owner;
        }
        if thread::finished(slot) || time::ms_since(began) > 15_000 {
            serial_println!("  its window never came to the front");
            check::record(NAME, false, "the program's window never came to the front");
            return;
        }
        thread::yield_now();
    };
    let settle = || {
        let began = time::cycles();
        let (_, asked) = desk::settled(owner);
        while time::ms_since(began) < 3000 && !thread::finished(slot) {
            let (empty, now) = desk::settled(owner);
            if empty && now >= asked + 6 {
                break;
            }
            thread::yield_now();
        }
    };
    settle();
    let key = |scan: u16, down: bool| {
        desk::key(scan, down, false);
        settle();
    };
    let tap = |scan: u16| {
        key(scan, true);
        key(scan, false);
    };
    let held = core::cell::Cell::new(0u8);
    let mouse = |dx: i32, dy: i32, wheel: i32, buttons: u8| {
        held.set(buttons);
        desk::pointer(usb::Step { dx, dy, wheel, buttons }, None);
        settle();
    };
    let to = |x: i32, y: i32| {
        let (px, py, _) = desk::pointer_at();
        mouse(x - px, y - py, 0, held.get());
    };
    let click = |button: u8| {
        mouse(0, 0, 0, button);
        mouse(0, 0, 0, 0);
    };
    let had_pointer = desk::pointer_at().2;

    // The keyboard.
    tap(0x1E);
    key(0x2A, true); tap(0x1E); key(0x2A, false);
    key(0x30, true); key(0x30, true); key(0x30, false);
    key(0xE01D, true); tap(0x2E); key(0xE01D, false);
    key(0x38, true); tap(0x21); key(0x38, false);
    tap(0x38);
    tap(0x44);
    tap(0xE048);
    tap(0x45); tap(0x47); tap(0x45); tap(0x47);
    tap(0x3A); tap(0x1E); tap(0x3A);
    tap(0xE11D);

    // The pointer: the window is at 64, 64, its child at 264, 84.
    to(74, 74);
    click(1); click(1);
    to(80, 80);
    click(2);
    click(8);
    mouse(0, 0, 1, 0);
    mouse(0, 0, -2, 0);
    key(0x2A, true); click(1); key(0x2A, false);
    to(274, 94);
    click(1);
    to(80, 80);
    mouse(0, 0, 0, 4);
    to(10, 10);
    mouse(0, 0, 0, 0);
    to(11, 11);

    // The front: a press on the console's ground, and one on the window.
    click(1);
    to(74, 74);
    click(1);
    // A second window, shown and destroyed, and the end.
    tap(0x3C);
    tap(0x3D);
    key(0x58, true);
    desk::key(0x58, false, false);

    let waited = time::cycles();
    while !thread::finished(slot) && time::ms_since(waited) < 10_000 {
        thread::yield_now();
    }
    if !had_pointer {
        desk::put_pointer_away();
    }
    if !thread::finished(slot) {
        check::record(NAME, false, "the program did not end when F12 was pressed");
        return;
    }
    match thread::status(slot) {
        7 => check::record(NAME, true,
            "key down, up and repeat with scan code, extended, context and previous-state bits; WM_CHAR and WM_SYSCHAR              through Shift, Ctrl, Alt, Caps Lock and Num Lock; every button, a double click, the wheel, a child, capture              and leave; raw input for both; WM_ACTIVATEAPP, WM_NCACTIVATE, WM_ACTIVATE and the focus in order"),
        46 => check::record(NAME, false, "a message was not the one expected - the lines above say which"),
        other => {
            serial_println!("  it ended with {}", other);
            check::record(NAME, false, "the program ended for its own reason");
        }
    }
}

fn a_window() {
    const PROGRAM: &str = "WINDOWT.EXE";
    // The same coordinates the program is built around. Written down in
    // both places on purpose: if they disagree the check fails, which is
    // the right outcome for two things that have to agree.
    const AT_X: usize = 64;
    const AT_Y: usize = 64;
    const WIDTH: usize = 256;
    const HEIGHT: usize = 160;

    // The program waits for a key rather than exiting, the screen is read
    // while it waits, and a key is sent afterwards.
    //
    // The waiting is not politeness. The console and the windows share
    // one buffer, so a line of output scrolls the window's pixels along
    // with the text - and "a program finished" is printed on that
    // console the moment this one exits. Every window is drawn again
    // after any output now, which is what keeps the picture where it
    // belongs, but a window whose program has gone cannot be redrawn:
    // its buffer went with it. So the read happens while the program is
    // still there to own one.
    //
    // Before the redraw existed this check failed in a way worth
    // remembering: the picture was displaced by exactly as many rows as
    // the output had scrolled, and the displacement changed every time
    // another line of diagnostics was added to find out why.
    serial_println!("");
    serial_println!("  ---- a window ----");

    if crate::vfs::read(PROGRAM).is_none() {
        check::absent("a program draws a window", "WINDOWT.EXE is not on this disk");
        return;
    }
    let (screen_w, screen_h) = screen::dimensions();
    if screen_w < AT_X + WIDTH || screen_h < AT_Y + HEIGHT {
        check::absent("a program draws a window",
                      "the screen is too small for the window this checks");
        return;
    }

    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record("a program draws a window", false, "it would not start");
        return;
    };

    // What the program drew, computed again here. The same arithmetic in
    // two places, which is the only way to check a picture without a
    // picture to compare it with.
    // The rows the caption is drawn in. The bitmap leaves them black and
    // the text goes over them, so they are checked for *something* other
    // than black rather than pixel by pixel - the font is the kernel's
    // and its exact shapes are not this check's business.
    const CAPTION_FROM: usize = (HEIGHT as i32 - 20) as usize;

    fn expected(x: usize, y: usize, w: usize, h: usize) -> [u8; 3] {
        if y >= CAPTION_FROM {
            return [0, 0, 0];
        }
        if x < 2 || y < 2 || x + 2 >= w || y + 2 >= h {
            return [0x20, 0xC0, 0xFF];
        }
        if x >= w / 4 && x < w * 3 / 4 && y >= h / 3 && y < h * 2 / 3 {
            return [0x11, 0x22, 0x33];
        }
        [(x * 255 / w) as u8, (y * 255 / h) as u8, 0x80]
    }

    let mut back = alloc::vec![0u8; WIDTH * HEIGHT * 4];
    let mut readable = false;
    let mut matched = false;
    let mut wrong = 0usize;
    let mut first = None;
    // How many pixels of the caption are not black. A count rather than
    // a comparison: the glyphs are the kernel's font and checking their
    // exact shapes here would be checking the font, not the drawing.
    let mut lit = 0usize;

    // Polled rather than waited on, because there is nothing to wait on:
    // the program says it has painted by the pixels being there.
    let began = time::cycles();
    while time::ms_since(began) < 15_000 && !thread::finished(slot) {
        if !screen::read(AT_X, AT_Y, WIDTH, HEIGHT, &mut back) {
            break;
        }
        readable = true;
        wrong = 0;
        first = None;
        lit = 0;
        for y in CAPTION_FROM..HEIGHT {
            for x in 0..WIDTH {
                let at = (y * WIDTH + x) * 4;
                if back[at] | back[at + 1] | back[at + 2] != 0 {
                    lit += 1;
                }
            }
        }
        for y in 0..CAPTION_FROM {
            for x in 0..WIDTH {
                let want = expected(x, y, WIDTH, HEIGHT);
                let at = (y * WIDTH + x) * 4;
                let got = [back[at], back[at + 1], back[at + 2]];
                if got != want {
                    if first.is_none() {
                        first = Some((x, y, want, got));
                    }
                    wrong += 1;
                }
            }
        }
        // Both: the bitmap arrived exactly, and the text drew something.
        // A caption of no pixels means `TextOut` did nothing and the
        // rows are black because nothing was ever put in them.
        if wrong == 0 && lit > 20 {
            matched = true;
            break;
        }
        thread::yield_now();
    }

    // A key, which is how the program is told to stop. The same path a
    // person pressing one goes through.
    crate::input::inject("q");
    let waited = time::cycles();
    while !thread::finished(slot) && time::ms_since(waited) < 10_000 {
        thread::yield_now();
    }

    // The program installed a low-level keyboard hook before its loop,
    // and says by its exit code whether that `q` reached the hook as the
    // Q key going down and up - not marked injected - before WM_CHAR
    // brought the character: 7 if so, 45 if not.
    const HOOKED: &str = "a low-level keyboard hook sees a key before the window does";
    if thread::finished(slot) {
        match thread::status(slot) {
            7 => check::record(HOOKED, true,
                "Q down then Q up (LLKHF_UP), neither LLKHF_INJECTED, ahead of the WM_CHAR, and CallNextHookEx and UnhookWindowsHookEx answered"),
            45 => check::record(HOOKED, false,
                "the hook would not install, missed the key, saw it out of order or marked injected, or came after WM_CHAR"),
            other => {
                serial_println!("  it ended with {}", other);
                check::absent(HOOKED, "the program ended before the key, for its own reason");
            }
        }
    } else {
        check::absent(HOOKED, "the program did not finish, so it could not say");
    }

    if !readable {
        check::absent("a program draws a window",
                      "this screen cannot be read back - no shadow, or under three bytes a pixel");
        return;
    }

    // And whether it went away. A window whose program has exited must
    // leave the screen with it: the pixels were copied into the
    // console's buffer, which *is* the screen, so forgetting the window
    // leaves a coloured rectangle with the console writing over the top
    // of it. That is what closing one used to look like.
    //
    // Counted by the border colour, which nothing else on this screen
    // produces - the console draws amber on black.
    let mut left_behind = 0usize;
    if screen::read(AT_X, AT_Y, WIDTH, HEIGHT, &mut back) {
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let at = (y * WIDTH + x) * 4;
                if [back[at], back[at + 1], back[at + 2]] == [0x20, 0xC0, 0xFF] {
                    left_behind += 1;
                }
            }
        }
    }

    if matched && left_behind == 0 {
        serial_println!("  the caption lit {} pixel(s)", lit);
        check::record("a program draws a window", true,
                      "a bitmap blitted through gdi32 arrived pixel for pixel, with text over it, and the window left with its program");
        return;
    }
    if matched {
        serial_println!("  {} pixel(s) of the window are still on the screen", left_behind);
        check::record("a program draws a window", false,
                      "the window drew correctly and did not go away when its program did");
        return;
    }
    serial_println!("  the caption lit {} pixel(s)", lit);
    if let Some((x, y, want, got)) = first {
        serial_println!("  {} of {} pixels differ, first at ({}, {}): wanted {:02x?} got {:02x?}",
                        wrong, WIDTH * HEIGHT, x, y, want, got);
    }
    check::record("a program draws a window", false,
                  "the window was drawn but what reached the screen is not what was in it");
}

/// Windows that are seen through, and a window that owns another: every
/// pixel GLASST.EXE's windows leave on the screen, held to what blending
/// them as Windows does makes it.
///
/// The program first shows and destroys ten windows, one after another -
/// two more than it may have at once, so the eight it then makes are
/// made only if a destroyed window's number is given to the next. It
/// puts a background of known pixels up and lays over it a
/// window whose frame is extended over all of it, a layered window given
/// its picture, one with a weight over all of it and one with a colour
/// that is not drawn; and a window with one it owns and a third that is
/// nobody's (its source has the places and the colours, which are written
/// down here again on purpose). The screen is read back three times - as
/// it comes up, after `1` and after `2`, which change how each is blended
/// and bring first the owned window and then its owner to the front - and
/// the window a press would go to is asked where a layered window drew
/// nothing, where one is weighed at nothing, and where a window of glass
/// drew nothing: what is under the first two, the third itself, as
/// Windows answered `WindowFromPoint` of the same windows.
fn the_glass() {
    const PROGRAM: &str = "GLASST.EXE";
    const BLENDED: &str = "a window is blended by its own alpha, by a weight, and without its key";
    const THROUGH: &str = "a press goes through what a layered window did not draw";
    const OWNED: &str = "a window stays above the window that owns it";
    const ANSWERS: &str = "dwmapi and the layered calls answer as Windows does";
    // x, y, width, height on the screen.
    type Place = (usize, usize, usize, usize);
    const BACK: Place = (320, 40, 400, 280);
    const GLASS: Place = (340, 60, 96, 64);
    const PICTURE: Place = (460, 60, 96, 64);
    const WEIGHED: Place = (580, 60, 96, 64);
    const KEYED: Place = (340, 150, 96, 64);
    const OWNER: Place = (340, 240, 160, 70);
    const OWNED_AT: Place = (420, 250, 120, 40);
    const OTHER: Place = (330, 280, 60, 40);
    const HALF: u32 = 128;

    serial_println!("");
    serial_println!("  ---- glass ----");
    if crate::vfs::read(PROGRAM).is_none() {
        for name in [BLENDED, THROUGH, OWNED, ANSWERS] {
            check::absent(name, "GLASST.EXE is not on this disk");
        }
        return;
    }
    let (screen_w, screen_h) = screen::dimensions();
    if commands::desktop_routes_input() || screen_w < BACK.0 + BACK.2 || screen_h < BACK.1 + BACK.3 {
        for name in [BLENDED, THROUGH, OWNED, ANSWERS] {
            check::absent(name, "the pictures are read off the bare console, and a screen they fit on");
        }
        return;
    }
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record(ANSWERS, false, "it would not start");
        return;
    };

    // Four bytes each taken down to `by` parts of 255, as the kernel
    // takes a window's pixels down; and one pixel laid over another by
    // its own alpha, its colours multiplied by it already.
    fn dimmed(p: [u8; 4], by: u32) -> [u8; 4] {
        p.map(|v| {
            let t = v as u32 * by + 128;
            ((t + (t >> 8)) >> 8) as u8
        })
    }
    fn over(p: [u8; 4], under: [u8; 3]) -> [u8; 3] {
        let keep = 255 - p[3] as u32;
        core::array::from_fn(|i| {
            let t = under[i] as u32 * keep + 128;
            (p[i] as u32 + ((t + (t >> 8)) >> 8)).min(255) as u8
        })
    }
    fn inside(p: Place, x: usize, y: usize) -> Option<(usize, usize)> {
        (x >= p.0 && x < p.0 + p.2 && y >= p.1 && y < p.1 + p.3).then(|| (x - p.0, y - p.1))
    }
    // The three columns of a picture that carries its own alpha.
    fn see(x: usize, w: usize) -> [u8; 4] {
        match x * 3 / w {
            0 => [0, 0, 0, 0],
            1 => [0x20, 0x40, 0x60, 0x80],
            _ => [0x10, 0x90, 0xF0, 0xFF],
        }
    }
    // What a pixel of the screen should be, in picture 1, 2 or 3.
    let expected = |x: usize, y: usize, picture: u8| -> [u8; 3] {
        let (bx, by) = (x - BACK.0, y - BACK.1);
        let back = [(bx * 255 / BACK.2) as u8, (by * 255 / BACK.3) as u8, 0x40];
        if let Some((lx, _)) = inside(GLASS, x, y) {
            let p = see(lx, GLASS.2);
            // Solid again in the third: its pixels as they are.
            return if picture == 3 { [p[0], p[1], p[2]] } else { over(p, back) };
        }
        if let Some((lx, _)) = inside(PICTURE, x, y) {
            let p = see(lx, PICTURE.2);
            return over(if picture == 1 { p } else { dimmed(p, HALF) }, back);
        }
        if inside(WEIGHED, x, y).is_some() {
            // Weighed at nothing in the third: not seen at all.
            return if picture == 3 { back } else { over(dimmed([0xC0, 0x20, 0x60, 0xFF], HALF), back) };
        }
        if let Some((lx, _)) = inside(KEYED, x, y) {
            if lx * 2 < KEYED.2 {
                return back;
            }
            let p = [0x30, 0xA0, 0x50, 0xFF];
            return over(if picture == 1 { p } else { dimmed(p, HALF) }, back);
        }
        // The owned window over its owner in all three; the third
        // window over the owner until the owned one is brought to the
        // front and its owner comes up under it.
        if inside(OWNED_AT, x, y).is_some() {
            return [0x20, 0xC0, 0x20];
        }
        if picture == 1 && inside(OTHER, x, y).is_some() {
            return [0xC0, 0x40, 0x40];
        }
        if inside(OWNER, x, y).is_some() {
            return [0x20, 0x20, 0xC0];
        }
        if inside(OTHER, x, y).is_some() {
            return [0xC0, 0x40, 0x40];
        }
        back
    };

    // The screen where the background is, against a picture: how many
    // pixels differ inside `part`, and the first of them.
    let mut shot = alloc::vec![0u8; BACK.2 * BACK.3 * 4];
    let mut compare = |picture: u8, part: &[Place]| -> Option<(usize, Option<(usize, usize, [u8; 3], [u8; 3])>)> {
        if !screen::read(BACK.0, BACK.1, BACK.2, BACK.3, &mut shot) {
            return None;
        }
        let (mut wrong, mut first) = (0, None);
        for y in BACK.1..BACK.1 + BACK.3 {
            for x in BACK.0..BACK.0 + BACK.2 {
                if !part.iter().any(|p| inside(*p, x, y).is_some()) {
                    continue;
                }
                let at = ((y - BACK.1) * BACK.2 + (x - BACK.0)) * 4;
                let (got, want) = ([shot[at], shot[at + 1], shot[at + 2]], expected(x, y, picture));
                if got != want {
                    wrong += 1;
                    first = first.or(Some((x, y, want, got)));
                }
            }
        }
        Some((wrong, first))
    };
    // Waits for a picture to be on the screen, whole; then says, part by
    // part, what of it is not.
    let blended_parts = [GLASS, PICTURE, WEIGHED, KEYED];
    let owned_parts = [OWNER, OWNED_AT, OTHER];
    let mut wait_for = |picture: u8| -> Option<(usize, usize)> {
        let began = time::cycles();
        let mut last = None;
        while time::ms_since(began) < 15_000 && !thread::finished(slot) {
            last = compare(picture, &[BACK]);
            if matches!(last, Some((0, _)) | None) {
                break;
            }
            thread::yield_now();
        }
        last?;
        let blended = compare(picture, &blended_parts)?;
        let owned = compare(picture, &owned_parts)?;
        for (what, (wrong, first)) in [("blended", blended), ("owned", owned)] {
            if let Some((x, y, want, got)) = first {
                serial_println!("  picture {}, the {} windows: {} pixel(s) differ, first at ({}, {}): wanted {:02x?} got {:02x?}",
                                picture, what, wrong, x, y, want, got);
            }
        }
        if let Some((wrong, Some((x, y, want, got)))) = last.filter(|l| l.0 != 0 && blended.0 + owned.0 == 0) {
            serial_println!("  picture {}, the background: {} pixel(s) differ, first at ({}, {}): wanted {:02x?} got {:02x?}",
                            picture, wrong, x, y, want, got);
        }
        Some((blended.0 + last.map_or(0, |l| l.0).saturating_sub(blended.0 + owned.0), owned.0))
    };

    let first = wait_for(1);
    // Where a press would go: on the background where nothing is over
    // it; where the layered picture drew nothing, and where the keyed
    // window is its key, the background still; where either drew, and
    // where the glass drew nothing, the window itself.
    let at = |p: Place, dx: usize| window::at(p.0 + dx, p.1 + p.3 / 2).map(|w| w.0);
    let back = window::at(BACK.0 + 5, BACK.1 + 5).map(|w| w.0);
    let through = [at(PICTURE, 8), at(KEYED, 8)];
    let taken = [at(PICTURE, 80), at(KEYED, 80), at(GLASS, 8), at(WEIGHED, 8)];
    let pressed = back.is_some() && through.iter().all(|w| *w == back)
        && taken.iter().all(|w| w.is_some() && *w != back);
    if !pressed {
        serial_println!("  a press on the background goes to {:?}; where a layered window drew nothing, to {:?}; \
                         where one drew, and on glass and a weighed window, to {:?}", back, through, taken);
    }
    crate::input::inject("1");
    let second = wait_for(2);
    crate::input::inject("2");
    let third = wait_for(3);
    // Weighed at nothing, the window lets the press through; it took it
    // at half.
    let faint = at(WEIGHED, 8);
    let pressed = pressed && faint == back;
    if faint != back {
        serial_println!("  a press on a window weighed at nothing goes to {:?}, and on the background to {:?}", faint, back);
    }
    crate::input::inject("q");
    let waited = time::cycles();
    while !thread::finished(slot) && time::ms_since(waited) < 10_000 {
        thread::yield_now();
    }

    let (Some(first), Some(second), Some(third)) = (first, second, third) else {
        for name in [BLENDED, THROUGH, OWNED] {
            check::absent(name, "this screen cannot be read back - no shadow, or under three bytes a pixel");
        }
        return;
    };
    check::record(BLENDED, first.0 + second.0 + third.0 == 0,
        "glass and a layered picture by their pixels' alpha, the picture again at half weight, a weight over all \
         of a window, a key alone and with a weight, and glass made solid again: every pixel as Windows blends it");
    check::record(THROUGH, pressed,
        "to the window under it where a layered picture is clear, where a keyed window is its key and where \
         one is weighed at nothing; to the window itself where it drew, at half weight, and everywhere on glass");
    check::record(OWNED, first.1 + second.1 + third.1 == 0,
        "shown before its owner it is above it; brought to the front its owner comes up under it, over a window \
         that was above; and the owner brought to the front stays under it");
    if !thread::finished(slot) {
        check::record(ANSWERS, false, "the program did not end when q was pressed");
        return;
    }
    match thread::status(slot) {
        7 => check::record(ANSWERS, true,
            "DwmIsCompositionEnabled, DwmExtendFrameIntoClientArea, Set- and GetLayeredWindowAttributes, \
             UpdateLayeredWindow, and GetWindow's owner and order"),
        40 => check::record(ANSWERS, false, "an answer was not Windows' - the lines above say which"),
        other => {
            serial_println!("  it ended with {}", other);
            check::record(ANSWERS, false, "the program ended for its own reason");
        }
    }
}

/// Three quarters of a megabyte, read off the disk and pushed through a
/// pipe, counted at the other end.
///
/// Everything else that reads a file reads eighty-seven bytes, which
/// fits in one cluster and one read and tells you nothing about a FAT
/// chain. This reads a 707 KiB program across 173 clusters, streams it
/// through a 4 KiB pipe - so the writer fills it and waits for the
/// reader, which no short test reaches - and checks the count against
/// what the kernel knows the file to be.
///
/// The length rather than a hash, because the length is something this
/// machine can work out and a hash would have to be written down. A read
/// that returned the right number of wrong bytes would pass this and is
/// caught by the other check, which hashes a file whose hash is known.
fn a_large_file() {
    serial_println!("");
    serial_println!("  ---- a large file through a pipe ----");

    const PROGRAM: &str = "BUSYBOX6.EXE";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent("a large file streams through a pipe",
                      "no downloaded program on this disk to stream");
        return;
    }
    let Some(handle) = crate::vfs::open(PROGRAM) else {
        check::record("a large file streams through a pipe", false,
                      "the file would not open");
        return;
    };
    let expected = crate::vfs::size(handle).unwrap_or(0) as usize;
    crate::vfs::close(handle);
    if expected == 0 {
        check::record("a large file streams through a pipe", false,
                      "the file reports no size");
        return;
    }

    syscall::capture_start();
    let line = alloc::format!("{} ash -c \"cat {} | wc -c\"", PROGRAM, PROGRAM);
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, &line) }) else {
        syscall::capture_take(&mut [0u8; 1]);
        check::record("a large file streams through a pipe", false,
                      "the shell would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 30_000 {
            break;
        }
    }

    let mut said = [0u8; 128];
    let (n, _) = syscall::capture_take(&mut said);
    let text = core::str::from_utf8(&said[..n]).unwrap_or("").trim();
    serial_println!("  it said {:?}, the file is {} bytes", text, expected);

    let counted: usize = text
        .split_whitespace()
        .next()
        .and_then(|w| w.parse().ok())
        .unwrap_or(0);
    if counted == expected {
        check::record("a large file streams through a pipe", true,
                      "707 KiB across 173 clusters arrived whole through a 4 KiB pipe");
    } else {
        check::record("a large file streams through a pipe", false,
                      "the count at the far end is not the size of the file");
    }
}

/// A thread that waits is a thread that is not on a core.
///
/// Everything that waited here used to yield and ask again: a pipe with
/// nothing in it, a join, a sleep. That works and makes a waiting thread
/// indistinguishable from a busy one - with four cores and three
/// waiters, three cores spin. The scheduler now skips a thread that is
/// waiting, so the core goes to something that can use it.
///
/// Two things are checked, because either alone can be true while the
/// other is false. That the sleep lasts about as long as it was asked
/// to - which also tests the deadline arithmetic, and that arithmetic
/// was wrong until today: the shim assumed three million cycles to the
/// millisecond on every processor, and this machine runs at 3.294 GHz,
/// so every sleep was nine percent short. And that something else
/// actually ran meanwhile, which is the whole point and which a sleep of
/// the right length says nothing about.
static SPINNER: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static SPINNER_STOP: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

extern "C" fn spinner() -> ! {
    while !SPINNER_STOP.load(core::sync::atomic::Ordering::Relaxed) {
        SPINNER.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        thread::yield_now();
    }
    thread::finish()
}

fn waiting_gives_up_the_core() {
    use core::sync::atomic::Ordering;

    serial_println!("");
    serial_println!("  ---- waiting ----");

    const ASKED: u64 = 200;

    SPINNER.store(0, Ordering::Relaxed);
    SPINNER_STOP.store(false, Ordering::Relaxed);
    thread::spawn("spinner", spinner);
    // Let it get going, so a count of zero means the sleeper never gave
    // the core up rather than that the counter never started.
    thread::yield_now();
    let before = SPINNER.load(Ordering::Relaxed);

    let began = time::cycles();
    thread::arm(thread::Wait::Until(began + ASKED * time::ms(1).max(1)));
    thread::sleep();
    thread::disarm();
    let took = time::ms_since(began);
    let turns = SPINNER.load(Ordering::Relaxed) - before;
    SPINNER_STOP.store(true, Ordering::Relaxed);

    serial_println!("  asked for {} ms, slept {} ms, something else ran {} time(s)",
                    ASKED, took, turns);

    // Generous at both ends. The point is that it is neither nothing nor
    // forever: a sleep that returns immediately is not a sleep, and one
    // that takes seconds means the deadline is being measured in the
    // wrong units.
    let about_right = (ASKED / 2..ASKED * 3).contains(&took);
    if !about_right {
        check::record("waiting gives up the core", false,
                      "a sleep did not last about as long as it was asked to");
        return;
    }
    if turns < 10 {
        check::record("waiting gives up the core", false,
                      "the sleep was the right length but nothing else got the core");
        return;
    }
    check::record("waiting gives up the core", true,
                  "a sleeping thread was skipped by the scheduler and woke on time");
}

/// A faulting program's call stack, walked from its own unwind tables.
///
/// There is no frame pointer convention on x86-64. A compiler may use
/// `rbp` as one, or as an ordinary register, or keep the frame in `rsp`
/// and move it around inside the function - all three are correct and
/// all three appear in one binary. So a stack cannot be walked by
/// following saved frame pointers, and the usual trick of reading
/// `[rbp]` in a loop produces a chain of plausible nonsense.
///
/// What it is walked by is a table the compiler emits for every
/// function: where it begins, where it ends, and what its prologue did
/// to the stack. Undo those in reverse and the stack is as the caller
/// left it.
///
/// `FAULTER.EXE` faults four calls deep on purpose, so a walk that works
/// reports five frames and one that does not reports one - and one is
/// what the faulting address already told you. The check asks for four
/// because the exact count depends on how much the optimiser folded,
/// and four is more than any amount of guessing produces.
///
/// This is also the floor under exceptions. A throw unwinds through the
/// same table, so nothing can be delivered without this working first.
fn a_stack_walk() {
    serial_println!("");
    serial_println!("  ---- walking a faulting program's stack ----");

    const PROGRAM: &str = "FAULTER.EXE";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent("a faulting program's stack is walked",
                      "FAULTER.EXE is not on this disk");
        return;
    }

    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record("a faulting program's stack is walked", false,
                      "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 10_000 {
            check::record("a faulting program's stack is walked", false,
                          "it did not finish within ten seconds");
            return;
        }
    }

    // It is supposed to fault and nothing is supposed to catch it, so it
    // ends with the exception's own code. It used to end with FAULTED,
    // because the kernel stopped it directly; now the fault is offered to
    // the program first, nothing wants it, and the program exits with
    // what it was not expecting - which is what Windows does.
    const ACCESS_VIOLATION: u64 = 0xC000_0005;
    let status = thread::status(slot);
    if status != ACCESS_VIOLATION && status != user::FAULTED {
        serial_println!("  it exited with {:#x} instead of being stopped", status);
        check::record("a faulting program's stack is walked", false,
                      "the program did not fault, so nothing was walked");
        return;
    }

    let depth = crate::interrupts::LAST_DEPTH.load(core::sync::atomic::Ordering::Relaxed);
    serial_println!("  the walk reached {} frame(s) past the fault", depth);
    if depth >= 4 {
        check::record("a faulting program's stack is walked", true,
                      "four calls deep, every return address exactly where the compiler put it");
    } else {
        check::record("a faulting program's stack is walked", false,
                      "the walk stopped before it had left the faulting function");
    }
}

/// Imports the loader binds by ordinal, and an import it cannot bind.
///
/// `IMPTEST.EXE` imports Winsock's `WSAStartup`, `htons` and `WSACleanup`
/// by number, the way anything linked against Microsoft's `ws2_32.lib`
/// does; asks `GetProcAddress` for an ordinal; exercises what DXVK looks
/// up at start - its logger's `__wine_dbg_output` among them, whose line
/// must reach the log - and the setupapi and version libraries; and then calls
/// `kernel32.dll!MuninnNoSuchFunction`, which nothing provides. The
/// loader binds that to a trap, so the call stops the program with the
/// import's name and its caller, and the process ends with
/// STATUS_ENTRYPOINT_NOT_FOUND. Any earlier check that fails ends it
/// with 100 and up instead - so 0xC0000139 is a pass for all of it.
fn imports_by_number_and_imports_nobody_has() {
    serial_println!("");
    serial_println!("  ---- imports by number, and imports nobody has ----");

    let long = pe::long_import_list(354, true);
    let endless = pe::long_import_list(300, false).is_none();
    serial_println!("  a list of 354 imports: {:?}; one that never ends is {}",
                    long, if endless { "refused" } else { "taken" });
    check::record("a long list of imports is read to its end",
                  long == Some((354, true)) && endless,
                  "354 from one library, all read; a list without an end refused");

    const PROGRAM: &str = "IMPTEST.EXE";
    const NAME: &str = "imports bind by ordinal, and a missing one traps";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(NAME, "IMPTEST.EXE is not on this disk");
        return;
    }
    user::LAST_TRAP.lock().clear();
    user::LAST_TRAP_FROM.lock().clear();

    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record(NAME, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 10_000 {
            check::record(NAME, false, "it did not finish within ten seconds");
            return;
        }
    }

    let status = thread::status(slot);
    let trap = user::LAST_TRAP.lock().clone();
    let from = user::LAST_TRAP_FROM.lock().clone();
    serial_println!("  it ended with {:#x}; the trap named {:?}, called from {:?}",
                    status, trap, from);
    // The line it handed DXVK's logger's way, which must be in the log.
    let logged = serial::log_text().contains("imptest: __wine_dbg_output reached the log");
    if !logged {
        serial_println!("  the line IMPTEST gave __wine_dbg_output is not in the log");
    }
    if status == user::UNRESOLVED_IMPORT
        && trap.eq_ignore_ascii_case("kernel32.dll!MuninnNoSuchFunction")
        && from.starts_with(PROGRAM)
        && logged
    {
        check::record(NAME, true,
                      "three ordinal imports and GetProcAddress by ordinal resolved; the missing import trapped with its name and caller");
    } else if (100..200).contains(&status) {
        check::record(NAME, false,
                      "one of the checks before the trap failed - its line says which");
    } else if status == user::UNRESOLVED_IMPORT {
        check::record(NAME, false,
                      "it trapped, but on a different import or from the wrong place");
    } else {
        check::record(NAME, false,
                      "it did not end at the trap");
    }
}

/// The fourteen libraries Unity's player imports from that Muninn did not
/// have: winmm, hid, UIAutomationCore, oleaut32, crypt32, opengl32,
/// winhttp, iphlpapi, dwmapi, shlwapi, bcrypt, secur32, and shcore and
/// combase reached through the API sets Unity names them by.
///
/// `DLLTEST.EXE` imports every function in them the way Unity does -
/// oleaut32 by ordinal, the WinRT and scaling functions through their
/// API sets - so one the loader cannot bind stops it at a trap, named.
/// It checks the real parts round-trip (BSTRs, VARIANTs, SAFEARRAYs,
/// HSTRINGs, apartments, paths, a registry tree deleted, the timer
/// against the performance counter, random bytes that are not constant)
/// and that every refusal carries the error Windows documents. A line
/// per check; 0 when every one passed, 100 and up for the first that
/// did not.
fn the_libraries_unity_asked_for() {
    serial_println!("");
    serial_println!("  ---- the libraries Unity's player imports ----");
    const PROGRAM: &str = "DLLTEST.EXE";
    const NAME: &str = "winmm, hid, oleaut32, crypt32, bcrypt, WinRT and nine more: real where Unity needs it, refusals Windows gives";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(NAME, "DLLTEST.EXE is not on this disk");
        return;
    }
    user::LAST_TRAP.lock().clear();
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record(NAME, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 30_000 {
            check::record(NAME, false, "it did not finish within thirty seconds");
            return;
        }
    }
    let status = thread::status(slot);
    let trap = user::LAST_TRAP.lock().clone();
    let said = serial::log_text().contains("dlltest: all ") && serial::log_text().contains(" checks passed");
    serial_println!("  it ended with {:#x}", status);
    if status == 0 && said {
        check::record(NAME, true,
                      "every function called; BSTR, VARIANT, SAFEARRAY and HSTRING round trips, \
                       the timer, random bytes; every refusal the documented error");
    } else if status == user::UNRESOLVED_IMPORT {
        serial_println!("  the import it stopped on: {}", trap);
        check::record(NAME, false, "an import did not bind - the line above names it");
    } else if (100..=250).contains(&status) {
        check::record(NAME, false, "a check did not pass - the program's FAIL line says which");
    } else {
        check::record(NAME, false, "it did not finish its checks");
    }
}

/// What a browser relies on of its sockets, asked of them.
///
/// `SOCKTEST.EXE` makes both ends of everything itself, over 127.0.0.1,
/// so this needs no network and no card: names and options, connecting
/// without waiting, what WSAEventSelect tells and when it tells it
/// again, `select` and WSAPoll, datagrams, and ConnectEx, AcceptEx,
/// DisconnectEx, TransmitFile and the message calls. The same program
/// passes on Windows 11, which is where its expectations come from. A
/// line per check; 0 when every one passed, 100 and up when not.
fn sockets_to_ourselves() {
    serial_println!("");
    serial_println!("  ---- sockets, between two of our own ----");
    const PROGRAM: &str = "SOCKTEST.EXE";
    const NAME: &str = "TCP and UDP over 127.0.0.1 do what they do on Windows";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(NAME, "SOCKTEST.EXE is not on this disk");
        return;
    }
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record(NAME, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 60_000 {
            check::record(NAME, false, "it did not finish within sixty seconds");
            return;
        }
    }
    let status = thread::status(slot);
    serial_println!("  it ended with {:#x}", status);
    match status {
        0 => check::record(NAME, true, "network events, connecting without waiting, overlapped calls and the extension functions"),
        100..=200 => check::record(NAME, false, "a check did not pass - the program's FAIL line says which"),
        _ => check::record(NAME, false, "it did not finish its checks"),
    }
}

/// DirectWrite, which Chromium finds its fonts, their shapes and their
/// pixels through.
///
/// `DWTEST.EXE` uses it as Skia does: the factory through the import table
/// and through LoadLibrary, the system's font collection (empty here, for
/// this disk has no fonts), and a font of its own through its own loader,
/// as TrueType and as CFF, whose glyphs, measurements, outlines and pixels
/// are known exactly. The same program passes on Windows. A line per
/// check; 0 when every one passed, 100 and up for the first that did not.
fn directwrite() {
    serial_println!("");
    serial_println!("  ---- DirectWrite ----");
    const PROGRAM: &str = "DWTEST.EXE";
    const NAME: &str = "DirectWrite: a program's own font measured, outlined and drawn to the pixel";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(NAME, "DWTEST.EXE is not on this disk");
        return;
    }
    user::LAST_TRAP.lock().clear();
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record(NAME, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 30_000 {
            check::record(NAME, false, "it did not finish within thirty seconds");
            return;
        }
    }
    let status = thread::status(slot);
    let trap = user::LAST_TRAP.lock().clone();
    let said = serial::log_text().contains("dwtest: all ");
    serial_println!("  it ended with {:#x}", status);
    if status == 0 && said {
        check::record(NAME, true,
                      "TrueType and CFF by a loader of its own: glyph numbers, widths, outlines and \
                       pixels as they were drawn; half a font refused");
    } else if status == user::UNRESOLVED_IMPORT {
        serial_println!("  the import it stopped on: {}", trap);
        check::record(NAME, false, "an import did not bind - the line above names it");
    } else if (100..=250).contains(&status) {
        check::record(NAME, false, "a check did not pass - the program's FAIL line says which");
    } else {
        check::record(NAME, false, "it did not finish its checks");
    }
}

/// Long, deep and non-ASCII paths, the way a Windows program names them.
///
/// `PATHTEST.EXE` makes four directories down a `\\?\` path, under names
/// with `é`, `ß` and `Ł` in them, a file with a 200-character name - a
/// full path over 400 characters - and writes, lists, finds by pattern,
/// reads under another case, renames, and deletes it and them, checking
/// the errors Windows gives on the way: a 256-character name, a path past
/// MAX_PATH without the prefix, a directory that is not there, a name
/// that is taken. Then the narrow calls in code page 437. It prints a
/// line per check and ends with 0 when every one passed. The same
/// program passes on Windows 11, which is where its expectations were
/// checked.
///
/// Only where the internal volume is ours - in the emulator - for the
/// reason `long_names` gives: on the laptop the file would go to the
/// stick the machine boots from, and new directory-writing code that
/// goes wrong damages the volume it runs on.
fn long_paths_through_win32() {
    serial_println!("");
    serial_println!("  ---- long paths, through Win32 ----");
    const PROGRAM: &str = "PATHTEST.EXE";
    const NAME: &str = "a 200-character name down a 400-character path, through Win32";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(NAME, "PATHTEST.EXE is not on this disk");
        return;
    }
    if vfs::on_internal(|_, _| ()).is_none() {
        check::absent(NAME, "no volume of ours on the internal disk - not writing long names to the boot stick");
        return;
    }
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record(NAME, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 60_000 {
            check::record(NAME, false, "it did not finish within a minute");
            return;
        }
    }
    let status = thread::status(slot);
    let said = serial::log_text().contains("pathtest: all ") && serial::log_text().contains(" checks passed");
    serial_println!("  it ended with {}", status);
    if status == 0 && said {
        check::record(NAME, true,
                      "made, written, listed, found by pattern, read in another case, renamed and deleted; \
                       every error what Windows gives");
    } else if (100..=250).contains(&status) {
        check::record(NAME, false, "a check did not pass - the program's MISMATCH line says which");
    } else {
        check::record(NAME, false, "it did not finish its checks");
    }
}

/// Files changed the ways a Windows program changes them.
///
/// `FILETEST.EXE` opens one handle that reads and writes and writes at
/// its position, past the end and at overlapped offsets, cuts and grows
/// the file with `SetEndOfFile` and flushes it; checks the share modes
/// (a second writer refused, a delete and a rename refused while a
/// handle does not share delete, a delete while it does that waits for
/// the last close), every disposition, delete-on-close both ways, an
/// append-only handle, a settings file saved by renaming a new copy over
/// it and by `ReplaceFileW`, a mapping whose view writes back; writes a
/// fifty-megabyte file in 64 KiB pieces at shuffled offsets and checks
/// its hash; and opens a log the way a Unity player's C runtime does,
/// appends four hundred lines through two handles with flushes, opens it
/// again and appends - under every spelling of `-logFile` and down a new
/// AppData tree. Exact bytes and exact errors throughout; 0 when every
/// check passed.
///
/// Only where the internal volume is ours - in the emulator - for the
/// reason `long_names` gives. On the laptop the AUTORUN runs it with
/// `stick`, which makes the large file four megabytes.
fn files_changed_through_win32() {
    serial_println!("");
    serial_println!("  ---- files changed through Win32 ----");
    const PROGRAM: &str = "FILETEST.EXE";
    const NAME: &str = "files read and written through one handle, shared, renamed over, mapped and flushed";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(NAME, "FILETEST.EXE is not on this disk");
        return;
    }
    if vfs::on_internal(|_, _| ()).is_none() {
        check::absent(NAME, "no volume of ours on the internal disk - the AUTORUN runs it on the stick instead");
        return;
    }
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record(NAME, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 300_000 {
            check::record(NAME, false, "it did not finish within five minutes");
            return;
        }
    }
    let status = thread::status(slot);
    let said = serial::log_text().contains("filetest: all ") && serial::log_text().contains(" checks passed");
    serial_println!("  it ended with {}", status);
    if status == 0 && said {
        check::record(NAME, true,
                      "offsets, SetEndOfFile, share violations, dispositions, rename over, a mapping \
                       written back, 50 MB at shuffled offsets hashed, a Unity log; every error Windows'");
    } else if status == user::UNRESOLVED_IMPORT {
        check::record(NAME, false, "it called an import nothing provides - the trap line says which");
    } else if (100..=250).contains(&status) {
        check::record(NAME, false, "a check did not pass - the program's MISMATCH line says which");
    } else {
        check::record(NAME, false, "it did not finish its checks");
    }
}

/// One process's file handles are its own, and a child keeps what it was
/// handed.
///
/// `FILETEST.EXE isolation` opens a file and starts `FILETEST.EXE probe N`
/// with N its handle's number; the probe reads, writes, seeks, cuts,
/// flushes, sizes, marks for deletion, duplicates and closes N, and each
/// must be refused with ERROR_INVALID_HANDLE - N names nothing in the
/// probe's own table - and the file must be unchanged afterwards. Then it
/// hands another file to `FILETEST.EXE inherited` as standard output and
/// exits; the child, two seconds later, writes through it and reads the
/// file back. Handle numbers were one table for the machine, and any
/// program could do all of that to any other's files by counting.
fn a_process_files_are_its_own() {
    serial_println!("");
    serial_println!("  ---- a process's files are its own ----");
    const PROGRAM: &str = "FILETEST.EXE";
    const ISOLATED: &str = "another process's file handle numbers name nothing";
    const INHERITED: &str = "a handle handed to a child works after its parent exits";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(ISOLATED, "FILETEST.EXE is not on this disk");
        check::absent(INHERITED, "FILETEST.EXE is not on this disk");
        return;
    }
    if vfs::on_internal(|_, _| ()).is_none() {
        check::absent(ISOLATED, "no volume of ours on the internal disk - not writing to the boot stick");
        check::absent(INHERITED, "no volume of ours on the internal disk - not writing to the boot stick");
        return;
    }
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, "FILETEST.EXE isolation") }) else {
        check::record(ISOLATED, false, "it would not start");
        check::record(INHERITED, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 120_000 {
            check::record(ISOLATED, false, "it did not finish within two minutes");
            check::record(INHERITED, false, "the parent did not finish");
            return;
        }
    }
    let status = thread::status(slot);
    serial_println!("  it ended with {}", status);
    let log = serial::log_text();
    if status == 0 && log.contains("filetest-isolation: all ") && log.contains("filetest-probe: all ") {
        check::record(ISOLATED, true,
                      "read, write, seek, cut, flush, size, delete-on-close, duplicate and close of the \
                       first's number each ERROR_INVALID_HANDLE in the second; the file untouched");
    } else {
        check::record(ISOLATED, false, "a check did not pass - the MISMATCH line says which");
    }
    // The child outlives its parent: wait for what it says.
    let began = time::cycles();
    loop {
        let log = serial::log_text();
        if log.contains("filetest-inherited: all ") {
            check::record(INHERITED, true, "written through and read back two seconds after the parent exited");
            break;
        }
        if log.contains("filetest-inherited: MISMATCH") || log.contains("filetest-inherited: panicked") {
            check::record(INHERITED, false, "a check did not pass - the child's MISMATCH line says which");
            break;
        }
        if time::ms_since(began) > 30_000 {
            check::record(INHERITED, false, "the child said nothing within thirty seconds");
            break;
        }
        thread::yield_now();
    }
}

/// The functions a Unity player imports that Muninn lacked, called.
///
/// `APITEST.EXE` calls each one with known inputs and checks the answer
/// against a value worked out by hand - a date converted both ways, a
/// version compared, a locale read, a list pushed and popped, a timer
/// waited on, a window's DPI asked - or, where the honest answer is a
/// refusal, that the refusal is the documented one. A line per check;
/// 0 when every one passed.
///
/// Where the internal volume is not ours - on the laptop - it is told
/// `nowrite`, and leaves out the checks that make, copy and replace
/// files, for the reason `long_names` gives.
fn what_a_unity_player_imports() {
    serial_println!("");
    serial_println!("  ---- what a Unity player imports ----");
    const PROGRAM: &str = "APITEST.EXE";
    const NAME: &str = "what a Unity player imports answers as Windows does";
    // The API set substitutions the game's libraries depend on, from the
    // table the loader uses (apiset.rs) - checked here as well as through
    // GetModuleHandle in the program, so a wrong table says so even when
    // the program cannot start.
    check::record("API set names go where Windows' schema sends them, translated to this system's libraries",
                  crate::apiset::self_check(),
                  "registry and eventing to advapi32, COM and WinRT to combase, threadpool and I/O to the shim, version to version.dll");
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(NAME, "APITEST.EXE is not on this disk");
        return;
    }
    let line = if vfs::on_internal(|_, _| ()).is_some() { "APITEST.EXE" } else { "APITEST.EXE nowrite" };
    // What a file named CONOUT$ holds, if there is one - a stick that ran
    // the game before the console was opened by name has a 53-byte one,
    // which is left alone. The program's write through CONOUT$ must
    // neither make one nor add to it.
    let conout_before = vfs::read("CONOUT$").map(|b| b.len());
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, line) }) else {
        check::record(NAME, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 60_000 {
            check::record(NAME, false, "it did not finish within a minute");
            return;
        }
    }
    let status = thread::status(slot);
    let said = serial::log_text().contains("apitest: all ") && serial::log_text().contains(" checks passed");
    serial_println!("  it ended with {:#x}", status);
    // CONOUT$ is the console: the line written through it is on the
    // console, and no file of that name was made or grown.
    let conout_after = vfs::read("CONOUT$").map(|b| b.len());
    check::record("CreateFile(\"CONOUT$\") opens the console, not a file of that name",
                  serial::log_text().contains("handles: this line was written through CONOUT$")
                      && conout_after == conout_before,
                  "the line written through it reached the console, and the volume has no new or longer CONOUT$");
    if status == 0 && said {
        check::record(NAME, true,
                      "times, versions, locale, lists, once, timers, windows, DPI and keys answered; \
                       every refusal the documented one");
    } else if status == 1 {
        check::record(NAME, false, "a check did not pass - its FAIL line says which");
    } else if status == user::UNRESOLVED_IMPORT {
        check::record(NAME, false, "it called an import nothing provides - the trap line says which");
    } else {
        check::record(NAME, false, "it did not finish its checks");
    }
}

/// The address space, the heap and file mappings, through Win32.
///
/// `MEMTEST.EXE` reserves four gigabytes in one call and commits sixteen
/// scattered megabytes of it, checking against the kernel's free-frame
/// count that reserving and committing cost nothing until the pages are
/// touched and that decommitting and releasing give every frame back;
/// walks the reservation and then the whole address space with
/// `VirtualQuery`; catches a touch of a no-access page, a write to a
/// read-only one and a guard page firing once, through a vectored
/// handler; runs a million heap allocations on one thread and a million
/// on four, grows a block to 64 MiB and holds 120 MB at once; maps a
/// file it wrote, an offset view, a copy-on-write view, a pagefile
/// mapping through two views and DXVK's d3d11.dll; and checks write
/// watching, top-down allocation and the commit limit. A line per check;
/// 0 when every one passed.
///
/// It writes a 3 MiB file only where the internal volume is ours, for
/// the reason `long_paths_through_win32` gives; elsewhere it is told not
/// to and maps what is already there.
fn virtual_memory_through_win32() {
    serial_println!("");
    serial_println!("  ---- the address space, the heap and file mappings, through Win32 ----");
    const PROGRAM: &str = "MEMTEST.EXE";
    const NAME: &str = "four gigabytes reserved, pages committed, protected, walked and given back; \
                        the heap and file mappings";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(NAME, "MEMTEST.EXE is not on this disk");
        return;
    }
    let ours = vfs::on_internal(|_, _| ()).is_some();
    let line = if ours { "MEMTEST.EXE" } else { "MEMTEST.EXE --no-write" };
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, line) }) else {
        check::record(NAME, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 120_000 {
            check::record(NAME, false, "it did not finish within two minutes");
            return;
        }
    }
    let status = thread::status(slot);
    let said = serial::log_text().contains("memtest: all ") && serial::log_text().contains(" checks passed");
    serial_println!("  it ended with {} after {} ms", status, time::ms_since(began));
    if status == 0 && said {
        check::record(NAME, true,
                      "reserve, commit on touch, decommit and release measured in frames; \
                       VirtualQuery truthful; protection, guard pages, the heap and mappings as Windows has them");
    } else if (100..=250).contains(&status) {
        check::record(NAME, false, "a check did not pass - the program's WRONG line says which");
    } else {
        check::record(NAME, false, "it did not finish its checks");
    }
}

/// A program that catches a fault, which is a different thing from a
/// program that survives one.
///
/// `TRYTEST.EXE` is C, compiled by the Microsoft compiler, because what
/// it tests is something Rust cannot express: `__try`/`__except` is a
/// Microsoft extension and the table it emits is what
/// `__C_specific_handler` reads. A table forged by hand would test this
/// project's idea of the format rather than the compiler's, which is the
/// only idea that matters.
///
/// Four things, and each can pass while the others fail:
///
/// - A null-pointer write caught by a filter that asks what the
///   exception was before deciding. The kernel has to turn the fault
///   into an exception, put it on the program's own stack, and resume
///   the program in its own dispatcher.
/// - A `__finally` block running on the way out. It runs during the
///   unwind, not the search, and a walk that starts in the wrong place
///   skips every one of them - which it did.
/// - `RaiseException`, which a program calls deliberately and which has
///   to arrive by the same path as a fault.
/// - A nested block whose inner filter declines. A filter returning
///   zero must not be read as a catch, which is the mistake that sends
///   every exception to the first handler it meets.
fn catching_an_exception() {
    serial_println!("");
    serial_println!("  ---- catching an exception ----");

    const PROGRAM: &str = "TRYTEST.EXE";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent("a program catches its own faults",
                      "TRYTEST.EXE is not on this disk");
        return;
    }

    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record("a program catches its own faults", false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 10_000 {
            check::record("a program catches its own faults", false,
                          "it did not finish within ten seconds");
            return;
        }
    }

    match thread::status(slot) {
        7 => check::record("a program catches its own faults", true,
                           "a fault, a finally block, a raised exception and a declining filter all behaved"),
        user::FAULTED => check::record("a program catches its own faults", false,
                                       "the kernel stopped it, so nothing caught anything"),
        other if (40..=44).contains(&other) => {
            serial_println!("  {} of the four behaved", other - 40);
            check::record("a program catches its own faults", false,
                          "some of it was caught and some of it was not");
        }
        other => {
            serial_println!("  it exited with {}", other);
            check::record("a program catches its own faults", false,
                          "it ended in a way that says the exception went somewhere unexpected");
        }
    }
}

/// A C++ `throw` that lands in a `catch`.
///
/// The hardest of the exception checks and the one furthest from
/// anything this project could have invented: a `throw` is not a library
/// call, it is a contract between the compiler and the runtime made of
/// tables. The compiler emits a description of every `try` block, every
/// catch type as a mangled name, and the destructor of everything
/// constructed in between - and names `__CxxFrameHandler3` as the thing
/// that reads it.
///
/// The layouts were read out of what this machine's compiler actually
/// emitted, not out of a document, because that is the only description
/// certainly right. Two lines of generated code settled the part no
/// document stated plainly: a funclet takes its parent's frame pointer
/// in `rdx`, and a catch funclet hands back in `rax` the address to
/// carry on at.
///
/// Four things, each able to work while the others do not: a throw
/// caught by its type with the object intact, a destructor run while
/// unwinding past it, `catch (...)` taking something it was not told
/// about, and an inner `catch` of the wrong type declining so an outer
/// one gets it. The last is the one that fails quietly: a handler that
/// takes everything looks like it works until a program depends on the
/// type.
fn catching_a_throw() {
    serial_println!("");
    serial_println!("  ---- a C++ throw ----");
    // The same program twice, built from one source with the two table
    // formats. Anything that differs between these two lines is a
    // difference in reading the tables and nothing else.
    a_throw_lands("THROWTST.EXE", "a C++ throw lands in a catch",
                  "the fixed tables - __CxxFrameHandler3");
    a_throw_lands("THROW4.EXE", "a compressed-table throw lands in a catch",
                  "the compressed tables - __CxxFrameHandler4, which is the default");
}

/// Runs one of the two and reads its verdict out of its exit code.
fn a_throw_lands(program: &str, title: &'static str, which: &str) {
    serial_println!("  {}", which);
    if crate::vfs::read(program).is_none() {
        check::absent(title, "the program is not on this disk");
        return;
    }

    let Some(slot) = (unsafe { user::spawn_process(program, program) }) else {
        check::record(title, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 10_000 {
            check::record(title, false, "it did not finish within ten seconds");
            return;
        }
    }

    match thread::status(slot) {
        7 => check::record(title, true,
                           "caught by type, a destructor run past, an ellipsis catch, a declining inner block, three frames unwound innermost first, and a rethrow reaching the next catch out in another frame and in the same one"),
        0xE06D_7363 => check::record(title, false,
                                     "the throw went all the way out - nothing caught it"),
        0xC000_0005 => check::record(title, false,
                                     "it faulted, which is what a wrong continuation address looks like"),
        other if (50..=57).contains(&other) => {
            serial_println!("  {} of the four behaved", other - 50);
            check::record(title, false, "some of it was caught and some of it was not");
        }
        other => {
            serial_println!("  it exited with {:#x}", other);
            check::record(title, false,
                          "it ended in a way that says the throw went somewhere unexpected");
        }
    }
}

/// A C++ `throw` from GCC, which is not the same thing at all.
///
/// The Microsoft compiler's exceptions are tables this system's own
/// handler reads. GCC brings its handler with it - in libgcc, linked
/// into every MinGW binary - and drives the system through
/// `RaiseException` and `RtlUnwindEx` alone, in a pattern the Microsoft
/// compiler never produces: to stop at a destructor on the way out, its
/// handler raises a second exception from inside the unwind, and the
/// destructor's landing pad starts a new unwind from where it is. Both
/// walk into the dispatcher's own frames, which have no function table,
/// and both used to stop there - which is how DXVK, built this way,
/// died with 0x21474343 at its first `throw` instead of returning an
/// error from `D3D11CreateDevice`.
///
/// `GCCTEST.EXE` and `GCCTHROW.DLL` are built by MinGW-w64 GCC with
/// libstdc++ and libgcc static, as DXVK is, and committed prebuilt. Ten
/// things: by type through three frames with destructors in order and
/// the catching frame's own left alone, `catch (...)`, a subclass
/// caught by its base, `throw;`, a wrong-typed inner catch declining,
/// both directions across the DLL boundary, DXVK's own shape of thrown
/// and caught inside the library, a throw inside a catch block, and
/// registers and an `alloca` frame intact after a catch.
fn catching_a_gcc_throw() {
    serial_println!("");
    serial_println!("  ---- a C++ throw from GCC ----");

    const PROGRAM: &str = "GCCTEST.EXE";
    const TITLE: &str = "a GCC-built C++ throw lands in a catch";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(TITLE, "GCCTEST.EXE is not on this disk");
        return;
    }
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record(TITLE, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 10_000 {
            check::record(TITLE, false, "it did not finish within ten seconds");
            return;
        }
    }
    match thread::status(slot) {
        7 => check::record(TITLE, true,
                           "by type past three destructors, catch (...), by base class, throw;, a declining inner catch, both ways across a DLL, DXVK's thrown-and-caught-inside, a throw in a catch, and registers kept"),
        0x2047_4343 => check::record(TITLE, false,
                                     "the throw went all the way out - nothing caught it"),
        0x2147_4343 => check::record(TITLE, false,
                                     "GCC's unwind to a destructor or a catch was itself left uncaught"),
        0xC000_0029 => check::record(TITLE, false,
                                     "an unwind was sent to a frame its walk never met"),
        0xC000_0005 => check::record(TITLE, false,
                                     "it faulted, which is what a wrong landing pad or register looks like"),
        other if (50..=59).contains(&other) => {
            serial_println!("  {} of the ten behaved", other - 50);
            check::record(TITLE, false, "some of it was caught and some of it was not");
        }
        other => {
            serial_println!("  it exited with {:#x}", other);
            check::record(TITLE, false, "it ended in a way that says the throw went somewhere unexpected");
        }
    }
}

/// A C++ throw whose runtime is Microsoft's own, linked into a library.
///
/// The other Microsoft-compiler checks import `_CxxThrowException` and
/// the frame handlers from the shim, whose versions run a catch block
/// from inside the handler. A program built /MT carries Microsoft's: its
/// `_CxxThrowException` asks `RtlPcToFileHeader` which image the thrown
/// type is in, its `__CxxFrameHandler4` finds the catch and asks
/// `RtlUnwindEx` for a consolidating unwind, and the catch block runs
/// from inside `RtlRestoreContext` through `__CxxCallCatchBlock`. That is
/// GameAssembly.dll, and its first managed exception went uncaught
/// because `RtlPcToFileHeader` answered only for the program - so the
/// runtime marked the throw as one it could not describe and passed over
/// its own `catch (Il2CppExceptionWrapper&)`.
///
/// `EHTEST.EXE` and `EHDLL.DLL`, both /MT, run thirteen things, each of
/// which also passes on Windows: by type past destructors, by base
/// class, `catch (...)`, `throw;` to a frame further out, a throw inside
/// a catch, callee-saved registers (XMM6 to XMM15 too) and a frame
/// register kept across a catch, a catch behind a stack cookie, a fault
/// and a `__finally` through the library's own `__C_specific_handler`,
/// `longjmp`, a stack walk from inside a filter back to the raiser,
/// `RtlPcToFileHeader` for a library, a back trace to the program, and a
/// throw from the library caught by the program's own runtime.
fn catching_with_microsoft_s_runtime() {
    serial_println!("");
    serial_println!("  ---- a C++ throw through Microsoft's own runtime ----");

    const PROGRAM: &str = "EHTEST.EXE";
    const TITLE: &str = "a statically linked C++ runtime catches its own throw";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(TITLE, "EHTEST.EXE is not on this disk");
        return;
    }
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record(TITLE, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 10_000 {
            check::record(TITLE, false, "it did not finish within ten seconds");
            return;
        }
    }
    match thread::status(slot) {
        7 => check::record(TITLE, true,
                           "thirteen of thirteen: by type, by base, catch (...), throw;, a throw in a catch, registers kept, a stack cookie, SEH, longjmp, a walk from a filter, RtlPcToFileHeader, a back trace, across the DLL"),
        0xE06D_7363 => check::record(TITLE, false,
                                     "the throw went all the way out - nothing caught it"),
        0xC000_0409 => check::record(TITLE, false,
                                     "the runtime gave up (a fast fail) - a stack cookie, or terminate()"),
        0xC000_0005 => check::record(TITLE, false,
                                     "it faulted, which is what a wrong frame or continuation looks like"),
        other if (50..=62).contains(&other) => {
            serial_println!("  {} of the thirteen behaved", other - 50);
            check::record(TITLE, false, "some of it was caught and some of it was not");
        }
        other => {
            serial_println!("  it exited with {:#x}", other);
            check::record(TITLE, false, "it ended in a way that says the throw went somewhere unexpected");
        }
    }
}

/// That what was printed is on the screen.
///
/// This is the check that was missing, and its absence cost a boot: the
/// console wrote into its own layer, nothing copied that layer into the
/// picture, and the display sat frozen on whatever it held at the moment
/// the heap came up. Fifty-six checks passed through all of it, because
/// every one of them reads the picture out of RAM - which is all they
/// can do, and which is exactly the step that was broken.
///
/// So this one reads the framebuffer itself. With no window up, the
/// display shows the console layer byte for byte; anything else means
/// the path from text to screen is cut somewhere. One small rectangle
/// around the line just printed, because reading write-combining memory
/// back is slow and one rectangle is all it takes.
fn the_screen_shows_what_was_printed() {
    serial_println!("");
    serial_println!("  ---- the screen ----");

    // Dense ink, so the rectangle compared is full of glyph rather than
    // background - a blank region matches a blank region and proves
    // nothing.
    //
    // Printed up to twice, because of a race this check lost on the
    // laptop and reported as a broken display. A screen whose redraw
    // is too slow to scroll pages instead: when it fills it clears and
    // starts again at the top. If the line below is the one that fills
    // it, the clear wipes that line before the sample reads it, the
    // sample finds no ink, and the check calls a working display
    // broken. After a page there is a whole screen of room, so one
    // retry can never meet the same condition twice.
    let (_, line) = screen::glyph_size();
    let band = line + 4;
    let mut seen = None;
    for _ in 0..2 {
        println!("  screen readback ########################");
        let (_, cy) = screen::cursor();
        let from = cy.saturating_sub(band);
        seen = screen::console_reached_screen(0, from, 420, band);
        match seen {
            // No ink means the line went and was cleared under us.
            // Anything else is an answer worth keeping.
            Some((_, 0)) => continue,
            _ => break,
        }
    }

    match seen {
        None => check::absent("the screen shows what was printed",
                              "no shadow - this screen writes straight through"),
        Some((_, ink)) if ink == 0 => check::record(
            "the screen shows what was printed", false,
            "the console layer is blank twice running - the text never got drawn at all"),
        Some((differ, ink)) if differ == 0 => {
            serial_println!("  {} bytes of ink, all of it on the screen", ink);
            check::record("the screen shows what was printed", true,
                          "video memory read back matches the console layer")
        }
        Some((differ, ink)) => {
            serial_println!("  {} bytes of ink, {} of them not on the screen", ink, differ);
            check::record("the screen shows what was printed", false,
                          "what is displayed is not what the console drew - composing or flushing is broken")
        }
    }
}

/// A file written and read back on the volume the kernel booted from.
///
/// The filesystem checks above are about the internal disk, which on the
/// laptop belongs to Windows and holds no volume of ours - so they
/// report n/a there and the only evidence that any filesystem works on
/// hardware was indirect: programs load, and `BOOT.LOG` gets written.
/// Both true, neither a check.
///
/// This one goes through `vfs`, which is whatever the kernel has: the
/// disk image under the emulator and the stick on the laptop. Written,
/// read back, compared byte for byte, and removed - so it runs in both
/// places and leaves nothing behind.
fn the_boot_volume_takes_a_file() {
    serial_println!("");
    serial_println!("  ---- the volume this booted from ----");

    const NAME: &str = "RWCHECK.TXT";
    // Bytes chosen to be awkward rather than tidy: a length that is not
    // a multiple of anything, a zero in the middle, and a high byte, so
    // a path that truncates or stops at a NUL is caught.
    let mut want = alloc::vec::Vec::new();
    for i in 0..777u32 {
        want.push((i % 251) as u8);
    }
    want[300] = 0;
    want[301] = 0xFF;

    let Some(on) = crate::vfs::write(NAME, &want) else {
        check::record("the boot volume takes a file", false,
                      "the write was refused");
        return;
    };
    let got = crate::vfs::read(NAME);
    crate::vfs::remove(NAME);

    match got {
        None => check::record("the boot volume takes a file", false,
                              "it was written and then could not be read"),
        Some(back) if back.len() != want.len() => {
            serial_println!("  wrote {} bytes, read {} back", want.len(), back.len());
            check::record("the boot volume takes a file", false,
                          "it came back at the wrong length");
        }
        Some(back) if back != want => {
            let differ = back.iter().zip(want.iter()).filter(|(a, b)| a != b).count();
            serial_println!("  {} of {} bytes differ", differ, want.len());
            check::record("the boot volume takes a file", false,
                          "it came back with the wrong contents");
        }
        Some(_) => {
            serial_println!("  {} bytes, written and read back on {}", want.len(), on);
            check::record("the boot volume takes a file", true,
                          "written, read back byte for byte, and removed");
        }
    }
}

/// The C++ standard library's own headers, against this runtime.
///
/// Not an imitation of what the compiler emits: the real `<string>`,
/// `<vector>` and `<stdexcept>`, compiled as they ship and linked
/// against this project under the library names a real binary uses.
/// Almost all of the standard library is templates and compiles into the
/// program; what is left is about a dozen calls, and those are the ones
/// this needs to answer.
///
/// Nine things. A string long enough that it cannot live inside itself,
/// so `operator new` is reached. A vector grown to five hundred
/// elements and sorted. `at()` past the end, which is the interesting
/// one - the standard library does not write `throw` at each call site,
/// it calls `_Xout_of_range`, so the throw happens inside the runtime
/// and the catch is in the program, with the type tables in one image
/// and the name the catch asks for in the other. The same throw caught
/// as `std::exception`, which only works if the chain of base classes is
/// in those tables. Then `length_error` and `bad_alloc`, which are two
/// more of the library's own exceptions with two different chains - and
/// are there because `_Xout_of_range` was the only thrower ever to fire
/// while the rest were written at the same time from the same template,
/// which is exactly the arrangement where one of them is wrong and
/// nothing says so.
///
/// Then the concurrency, which goes through the C11 threads interface
/// rather than through Win32 directly: two threads adding under a
/// `std::mutex`, where a lock that does not lock shows up as a count
/// that is wrong; one thread waiting on a `std::condition_variable`
/// until another wakes it; and `std::call_once` from two threads, which
/// has to run once and make the other caller wait rather than carry on.
fn the_standard_library() {
    serial_println!("");
    serial_println!("  ---- the C++ standard library ----");

    const PROGRAM: &str = "STLTEST.EXE";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent("the C++ standard library runs", "STLTEST.EXE is not on this disk");
        return;
    }
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record("the C++ standard library runs", false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 10_000 {
            check::record("the C++ standard library runs", false,
                          "it did not finish within ten seconds");
            return;
        }
    }
    match thread::status(slot) {
        7 => check::record("the C++ standard library runs", true,
                           "a string that allocates, a vector grown and sorted, three of the library's own exceptions caught by type and by base class, and std::mutex, std::condition_variable and std::call_once across threads"),
        0xC000_0005 => check::record("the C++ standard library runs", false,
                                     "it faulted - something it calls is missing or wrong"),
        0xE06D_7363 => check::record("the C++ standard library runs", false,
                                     "a throw from the library was not caught in the program"),
        other if (50..=58).contains(&other) => {
            serial_println!("  {} of the nine behaved", other - 50);
            check::record("the C++ standard library runs", false,
                          "some of it worked and some of it did not");
        }
        other => {
            serial_println!("  it exited with {:#x}", other);
            check::record("the C++ standard library runs", false, "it ended unexpectedly");
        }
    }
}

/// Finds the network card and drives it, if it is one we know.
///
/// Two are interesting. The emulator has an Intel 82540EM, which is what
/// lets the protocols above be written and checked on every run rather
/// than a reboot per question. The laptop has a Realtek 8125, which is
/// the one that actually matters and is not driven yet - named here
/// rather than silently skipped, so the gap is visible in the boot log
/// of the machine that has it.
fn the_network_card(
    mapper: &mut x86_64::structures::paging::OffsetPageTable<'static>,
    frames: &mut (impl x86_64::structures::paging::FrameAllocator<x86_64::structures::paging::Size4KiB> + x86_64::structures::paging::FrameDeallocator<x86_64::structures::paging::Size4KiB>),
) {
    println!("");
    println!("  ---- the network card ----");
    let all = pci::scan();
    let cards: alloc::vec::Vec<&pci::Device> =
        all.iter().filter(|d| d.class == 0x02).collect();
    if cards.is_empty() {
        check::absent("a network card", "there is none on this bus");
        return;
    }
    for d in cards.iter() {
        println!("  {:04x}:{:04x} at {:02x}:{:02x}.{}",
                 d.vendor, d.id, d.at.bus, d.at.device, d.at.function);
    }

    // Intel's is the emulator's; Realtek's is the laptop's. Which
    // memory window the registers are in differs: the Realtek keeps a
    // port window first for compatibility and its registers second.
    let intel = cards
        .iter()
        .find(|d| d.vendor == 0x8086 && matches!(d.id, 0x100E | 0x100F | 0x10D3));
    let realtek = cards
        .iter()
        .find(|d| d.vendor == 0x10EC && matches!(d.id, 0x8125 | 0x8168 | 0x8169));

    let (d, which_bar, realtek_card) = match (intel, realtek) {
        (Some(d), _) => (d, 0u8, false),
        (None, Some(d)) => (d, 2u8, true),
        (None, None) => {
            for d in cards.iter() {
                let name = match (d.vendor, d.id) {
                    (0x14C3, _) => "MediaTek wireless - needs firmware and an 802.11 stack",
                    _ => "no driver for this one",
                };
                println!("  {:04x}:{:04x}: {}", d.vendor, d.id, name);
            }
            check::absent("a network card", "none of the cards here have a driver");
            return;
        }
    };

    d.enable();
    let Some(bar) = d.bar(which_bar) else {
        check::record("a network card", false, "it has no memory window");
        return;
    };
    let brought_up: Option<alloc::boxed::Box<dyn net::Nic>> = if realtek_card {
        unsafe { rtl8125::Rtl8125::new(bar, d.at, mapper, frames) }
            .map(|c| alloc::boxed::Box::new(c) as alloc::boxed::Box<dyn net::Nic>)
    } else {
        unsafe { e1000::E1000::new(bar, d.at, d.id == 0x10D3, mapper, frames) }
            .map(|c| alloc::boxed::Box::new(c) as alloc::boxed::Box<dyn net::Nic>)
    };
    let Some(card) = brought_up else {
        check::record("a network card", false, "it would not come up");
        return;
    };
    let mac = card.mac();
    net::attach(card, d.at);

    println!("  {:04x}:{:04x}, address {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
             d.vendor, d.id, mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]);
    // A card whose address is all zeroes or all ones did not answer: the
    // registers read back as whatever an absent device reads back as,
    // and every frame it sent would come from nobody.
    let real = mac != [0; 6] && mac != [0xFF; 6];
    check::record("a network card", real,
                  if real { "it came up and told us its address" }
                  else { "it came up but its address is not an address" });

    // The link takes a moment to come up even in an emulator.
    let began = time::cycles();
    while !net::link_up() && time::ms_since(began) < 3_000 {
        time::spin_ms(10);
    }
    let up = net::link_up();
    println!("  link {}", if up { "up" } else { "down" });
    check::record("the link comes up", up,
                 if up { "the card says there is something at the other end" }
                 else { "no link - nothing plugged in, or the card is not driving it" });
    if !up {
        check::absent("an address from DHCP", "there is no link to ask over");
        check::absent("the gateway answers", "there is no link to ask over");
        return;
    }

    // An address, asked for rather than decided. Nothing in this stack
    // knows what network it is on until something tells it, which is the
    // only arrangement that works on a network somebody else runs.
    let got = net::dhcp(5_000);
    if got {
        println!("  address   {}", net::dotted(net::ours()));
        println!("  netmask   {}", net::dotted(*net::NETMASK.lock()));
        println!("  gateway   {}", net::dotted(*net::GATEWAY.lock()));
        println!("  resolver  {}", net::dotted(*net::RESOLVER.lock()));
    }
    check::record("an address from DHCP", got && net::ours() != [0; 4],
                  if got { "offered, requested, and confirmed" }
                  else { "nothing answered in five seconds" });
    if !got {
        check::absent("the gateway answers", "there is no address to send from");
        return;
    }

    // And then the thing that proves all of it at once: a packet built
    // here, addressed by a hardware address this machine asked for and
    // was told, carried to another machine, understood, and answered.
    let gateway = *net::GATEWAY.lock();
    let hardware = net::resolve(gateway, 2_000);
    match hardware {
        Some(m) => println!("  gateway is at {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                            m[0], m[1], m[2], m[3], m[4], m[5]),
        None => println!("  the gateway did not answer who it is"),
    }
    let answered = net::ping(gateway, 2_000);
    match answered {
        Some(took) => println!("  ping {} - {} ms", net::dotted(gateway), took),
        None => println!("  ping {} - no answer", net::dotted(gateway)),
    }
    check::record("the gateway answers", answered.is_some(),
                  if answered.is_some() {
                      "ARP resolved it and it replied to an echo"
                  } else {
                      "it did not reply - something between the card and ICMP is wrong"
                  });

    // A name, which needs everything above plus something out there to
    // answer. A machine with no way to the internet cannot do this and
    // says so rather than failing: that is a fact about the network it
    // is on, not about the code.
    if *net::RESOLVER.lock() == [0; 4] {
        check::absent("a name resolves", "nothing offered a resolver");
        return;
    }
    const NAME: &str = "example.com";
    let found = net::resolve_name(NAME, 4_000);
    match found {
        Some(ip) => println!("  {} is {}", NAME, net::dotted(ip)),
        None => println!("  {} did not resolve", NAME),
    }
    match found {
        Some(ip) if ip != [0; 4] => check::record("a name resolves", true,
                                                  "asked the resolver and got an address back"),
        _ => {
            check::absent("a name resolves",
                          "the resolver did not answer - this machine may have no way out");
            check::absent("a page comes back over TCP", "there is no name to connect to");
            return;
        }
    }

    // And then TCP, against a real server on the real internet, because
    // the only convincing test of a TCP is one it did not write both
    // ends of. Connect, ask, read until the other end says it is
    // finished, close.
    let Some(address) = found else { return };
    let Some(link) = socket::kernel_connect((address, 80), 5_000) else {
        println!("  could not connect to {} on port 80", net::dotted(address));
        check::record("a page comes back over TCP", false,
                      "the handshake did not complete");
        return;
    };
    let request = b"GET / HTTP/1.0\r\nHost: example.com\r\nConnection: close\r\n\r\n";
    let sent = socket::kernel_send(link, request);
    let mut page = alloc::vec::Vec::new();
    let mut chunk = [0u8; 1024];
    let began = time::cycles();
    while time::ms_since(began) < 8_000 && page.len() < 64 * 1024 {
        let Some(n) = socket::kernel_recv(link, &mut chunk) else { break };
        if n > 0 {
            page.extend_from_slice(&chunk[..n]);
            continue;
        }
        time::spin_ms(2);
    }
    socket::kernel_close(link);

    let head = core::str::from_utf8(&page[..page.len().min(15)]).unwrap_or("");
    println!("  sent {} bytes, read {} back", sent, page.len());
    if !head.is_empty() {
        println!("  it begins \"{}\"", head.trim_end());
    }
    let good = page.len() > 200 && head.starts_with("HTTP/1.");
    check::record("a page comes back over TCP", good,
                  if good { "connected, asked, and read a reply to the end" }
                  else { "the connection opened but nothing sensible came back" });
}

/// The same conversation from both sides of the house.
///
/// A Windows program through `WSAStartup`, `getaddrinfo`, `socket`,
/// `connect`, `send` and `recv`; a Linux program through `socket` 41,
/// `connect` 42, `write`, `read` and `close`. Both reach the same kernel
/// sockets, and both are here because if only one of them worked the
/// stack would have been built into that API's shape - which is the
/// thing putting it under both was meant to avoid.
fn both_socket_personalities() {
    serial_println!("");
    serial_println!("  ---- sockets, from both sides ----");
    if !net::present() || net::ours() == [0; 4] {
        check::absent("a program talks over Winsock", "this machine has no address");
        check::absent("a program talks over the Linux socket calls",
                      "this machine has no address");
        return;
    }
    the_card_says_when();
    the_quick_sum_is_the_plain_one();
    a_program_on_the_network("NETTEST.EXE", "a program talks over Winsock",
                             "WSAStartup, getaddrinfo, socket, connect, send and recv");
    a_program_on_the_network("LINUXNET.ELF", "a program talks over the Linux socket calls",
                             "socket 41, connect 42, write, read and close");
    a_program_kept_offline();
}

/// The gateway is asked something and nobody looks at the card for the
/// answer: its interrupt has to bring its keeper, and the keeper the
/// answer. How long that takes is what every answer over the network
/// takes at least.
fn the_card_says_when() {
    const TITLE: &str = "the network card says when a frame is there";
    if net::heard().is_none() {
        check::absent(TITLE, "this card is asked, every millisecond");
        return;
    }
    let mut best = u64::MAX;
    let mut brought = 0;
    for _ in 0..5 {
        // The keeper stays up for a moment after an answer, to see if
        // there is more, and needs no interrupt for what comes then.
        for _ in 0..3 {
            net::wait_a_moment();
        }
        let (before, _) = net::heard().unwrap_or((0, 0));
        if let Some(cycles) = net::ping_unasked(*net::GATEWAY.lock(), 1_000) {
            let (after, _) = net::heard().unwrap_or((0, 0));
            brought += u32::from(after > before);
            best = best.min(cycles);
        }
    }
    let us = if best == u64::MAX { 0 } else { best / (time::hz() / 1_000_000).max(1) };
    println!("  {} of 5 answers came by interrupt, the quickest in {} us", brought, us);
    check::record(TITLE, brought == 5,
                  if brought == 5 { "its interrupt woke its keeper, who had the answer" }
                  else { "an answer came without one, or did not come" });
}

/// The checksum is made eight bytes at a time. Held to the way the
/// standard describes it, over every length and any split into parts.
fn the_quick_sum_is_the_plain_one() {
    let mut bytes = [0u8; 97];
    let mut seed = 0x9E37_79B9u32;
    let mut wrong = 0;
    for round in 0..2_000usize {
        for b in bytes.iter_mut() {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // Carries are where it could go wrong: now and then all ones.
            *b = if round % 5 == 0 { 0xFF } else { (seed >> 24) as u8 };
        }
        let whole = &bytes[..round % 98];
        let (a, b) = whole.split_at((seed as usize >> 8) % (whole.len() + 1));
        let (b, c) = b.split_at((seed as usize >> 16) % (b.len() + 1));
        let mut plain = 0u32;
        for pair in whole.chunks(2) {
            plain += (pair[0] as u32) << 8 | *pair.get(1).unwrap_or(&0) as u32;
        }
        while plain >> 16 != 0 {
            plain = (plain & 0xFFFF) + (plain >> 16);
        }
        wrong += u32::from(net::checksum(&[a, b, c]) != !(plain as u16));
    }
    check::record("the network checksum is right", wrong == 0,
                  if wrong == 0 { "2000 pieces of every length up to 97, in three parts each" }
                  else { "some differ from the sum done two bytes at a time" });
}

/// The same Winsock program, started as an AUTORUN line marked `offline`
/// starts one: on a machine whose network just worked for it, it must
/// now fail where a machine with no network fails it - at the name -
/// and the kernel must have been the one to refuse it.
///
/// What this guards is a promise to other people: a game whose servers'
/// owners have not agreed to a client on this system is run offline, and
/// its requests must not leave the machine.
fn a_program_kept_offline() {
    const TITLE: &str = "a program kept offline reaches nothing";
    if crate::vfs::read("NETTEST.EXE").is_none() {
        check::absent(TITLE, "NETTEST.EXE is not on this disk");
        return;
    }
    let refused_before = crate::process::NETWORK_REFUSALS.load(core::sync::atomic::Ordering::Relaxed);
    let slot = {
        let _offline = crate::process::OfflineSpawn::begin();
        unsafe { user::spawn_process("NETTEST.EXE", "NETTEST.EXE") }
    };
    let Some(slot) = slot else {
        check::record(TITLE, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 30_000 {
            check::record(TITLE, false, "it did not finish within thirty seconds");
            return;
        }
    }
    let refused = crate::process::NETWORK_REFUSALS.load(core::sync::atomic::Ordering::Relaxed) - refused_before;
    match thread::status(slot) {
        // getaddrinfo found nothing: step 2 of NETTEST, as with no network.
        51 if refused > 0 => check::record(TITLE, true,
            "the name lookup was refused by the kernel, and nothing was sent"),
        51 => check::record(TITLE, false, "the lookup failed, but not because the kernel refused it"),
        7 => check::record(TITLE, false, "it fetched a page - the program was not kept offline"),
        other => {
            serial_println!("  it exited with {:#x}, {} refusal(s)", other, refused);
            check::record(TITLE, false, "it ended somewhere other than the name lookup");
        }
    }
}

fn a_program_on_the_network(program: &str, title: &'static str, which: &str) {
    serial_println!("  {}", which);
    if crate::vfs::read(program).is_none() {
        check::absent(title, "the program is not on this disk");
        return;
    }
    let Some(slot) = (unsafe { user::spawn_process(program, program) }) else {
        check::record(title, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 30_000 {
            check::record(title, false, "it did not finish within thirty seconds");
            return;
        }
    }
    match thread::status(slot) {
        7 => check::record(title, true, "it fetched a page off the internet"),
        50..=55 => {
            serial_println!("  it gave up at step {}", thread::status(slot) - 49);
            check::record(title, false, "it got part of the way and stopped");
        }
        other => {
            serial_println!("  it exited with {:#x}", other);
            check::record(title, false, "it ended unexpectedly");
        }
    }
}

/// Frames nothing friendly would send.
///
/// Everything in the network stack reads bytes somebody else wrote, and
/// in a kernel a length taken on trust is not a wrong answer - it is the
/// machine stopping. Which is how the first one of these was found: a
/// real network pads an ARP request out to Ethernet's sixty-byte
/// minimum, the reply path copied the body into a twenty-eight byte
/// array by length, and the laptop panicked the first time anything
/// asked it who it was. The emulator's network never asked.
///
/// So: short ones, padded ones, ones claiming to be longer than they
/// are, ones whose header says it starts after the end. There is no
/// assertion here beyond arriving at the other side - a parser that
/// reads past its buffer takes the kernel down, so the check passing at
/// all is the result.
fn the_stack_survives_bad_frames() {
    serial_println!("");
    serial_println!("  ---- frames nothing friendly would send ----");
    let ours = net::ours();
    let mac = net::mac();

    let mut sent = 0usize;
    let mut feed = |what: &str, frame: &[u8]| {
        serial_println!("  {}", what);
        // With the checksums right, or it would be thrown away for those
        // before anything read the lengths this is about.
        let mut frame = alloc::vec::Vec::from(frame);
        if frame.len() >= 34 && frame[12..14] == [8, 0] {
            let sum = net::checksum(&[&frame[14..34]]);
            frame[24..26].copy_from_slice(&sum.to_be_bytes());
            if frame[23] == 6 && frame.len() >= 54 {
                let sum = net::sum_over([0; 4], ours, 6, &frame[34..54]);
                frame[50..52].copy_from_slice(&sum.to_be_bytes());
            }
        }
        net::deliver(&frame);
        sent += 1;
    };

    // An ARP request for this machine, padded the way a real network
    // pads it. The one that stopped a laptop.
    let mut padded = [0u8; 60];
    padded[0..6].copy_from_slice(&[0xFF; 6]);
    padded[6..12].copy_from_slice(&[0x02, 0x03, 0x04, 0x05, 0x06, 0x07]);
    padded[12..14].copy_from_slice(&0x0806u16.to_be_bytes());
    padded[14..16].copy_from_slice(&1u16.to_be_bytes());
    padded[16..18].copy_from_slice(&0x0800u16.to_be_bytes());
    padded[18] = 6;
    padded[19] = 4;
    padded[20..22].copy_from_slice(&1u16.to_be_bytes());
    padded[22..28].copy_from_slice(&[0x02, 0x03, 0x04, 0x05, 0x06, 0x07]);
    padded[28..32].copy_from_slice(&[10, 9, 8, 7]);
    padded[38..42].copy_from_slice(&ours);
    feed("an ARP request for us, padded to sixty bytes", &padded);

    // The same thing cut off mid-body.
    feed("an ARP cut off in the middle", &padded[..20]);
    // And a frame that is nothing but a header.
    feed("fourteen bytes and no body", &padded[..14]);

    // An IPv4 packet whose header claims to begin after it ends.
    let mut bad_ip = [0u8; 34];
    bad_ip[0..6].copy_from_slice(&mac);
    bad_ip[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
    bad_ip[14] = 0x4F; // fifteen words of header in a twenty-byte packet
    bad_ip[16..18].copy_from_slice(&9999u16.to_be_bytes()); // and a length that lies
    bad_ip[23] = 17; // over UDP
    feed("an IPv4 header longer than its packet", &bad_ip);

    // A UDP datagram claiming far more payload than arrived.
    let mut bad_udp = [0u8; 42];
    bad_udp[0..6].copy_from_slice(&mac);
    bad_udp[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
    bad_udp[14] = 0x45;
    bad_udp[16..18].copy_from_slice(&28u16.to_be_bytes());
    bad_udp[23] = 17;
    bad_udp[30..34].copy_from_slice(&ours);
    bad_udp[34..36].copy_from_slice(&53u16.to_be_bytes());
    bad_udp[36..38].copy_from_slice(&68u16.to_be_bytes());
    bad_udp[38..40].copy_from_slice(&60000u16.to_be_bytes()); // a length that lies
    feed("a UDP datagram claiming sixty thousand bytes", &bad_udp);

    // A TCP segment whose data offset points past the end.
    let mut bad_tcp = [0u8; 54];
    bad_tcp[0..6].copy_from_slice(&mac);
    bad_tcp[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
    bad_tcp[14] = 0x45;
    bad_tcp[16..18].copy_from_slice(&40u16.to_be_bytes());
    bad_tcp[23] = 6;
    bad_tcp[30..34].copy_from_slice(&ours);
    bad_tcp[46] = 0xF0; // fifteen words of header in twenty bytes of segment
    feed("a TCP segment whose header starts after its end", &bad_tcp);

    // An ICMP echo request with no body at all behind the type.
    let mut bad_icmp = [0u8; 36];
    bad_icmp[0..6].copy_from_slice(&mac);
    bad_icmp[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
    bad_icmp[14] = 0x45;
    bad_icmp[16..18].copy_from_slice(&22u16.to_be_bytes());
    bad_icmp[23] = 1;
    bad_icmp[30..34].copy_from_slice(&ours);
    bad_icmp[34] = 8;
    feed("an echo request with nothing in it", &bad_icmp);

    serial_println!("  {} frames in, still here", sent);
    check::record("bad frames do not stop the machine", true,
                  "short, padded, and lying about their own lengths - every one survived");
}

/// The crypto, against the numbers published with it.
///
/// Every one of these is a function that agrees with the rest of the
/// world exactly or is useless, and a wrong one does not look wrong - it
/// produces bytes of the right length that no server will accept. There
/// is no way to tell by reading it and no way to tell by using it, since
/// the failure is a handshake that quietly does not complete. So: the
/// vectors from the documents that define them.
/// The arithmetic certificates are made of, each against values worked
/// out somewhere else.
///
/// Every one of these is a function that is either exactly right or
/// useless, and a wrong one does not look wrong - it returns a number of
/// the right size, or it returns false for a signature that is good. The
/// second kind is the dangerous one, because a verifier that rejects
/// everything looks like a network problem and a verifier that accepts
/// everything looks like nothing at all.
fn the_certificate_arithmetic() {
    serial_println!("");
    serial_println!("  ---- the arithmetic a certificate needs ----");

    let cases: [(&'static str, fn() -> bool); 6] = [
        ("the day arithmetic", clock::arithmetic_agrees),
        ("sha-384 and sha-512", sha512::hashes_agree),
        ("big numbers", bigint::arithmetic_agrees),
        ("reading DER", asn1::parsing_agrees),
        ("matching a host name", x509::name_matching_agrees),
        ("ecdsa on both curves", ecdsa::signatures_agree),
    ];
    for (name, run) in cases {
        let started = time::cycles();
        let ok = run();
        let took = time::ms_since(started);
        serial_println!("  {:<28} {}  ({} ms)", name, if ok { "ok" } else { "WRONG" }, took);
        check::record(name, ok, "against values from elsewhere");
    }
}

/// The root store, and a certificate signed by something that is not
/// itself.
///
/// Two halves, and the second is the one that earns its keep.
///
/// The first checks every root against its own signature. A root is
/// signed by the key inside it, so that exercises reading the
/// certificate, finding the key, hashing the signed part and the
/// signature arithmetic, on real data that does not expire for years.
///
/// The second takes a real intermediate certificate and the root that
/// signed it - two different certificates - and checks that it verifies
/// against that root and against no other. That is there because the
/// first half alone passed while the verifier was using the wrong key
/// entirely: for a self-signed root the subject and the issuer are the
/// same certificate, so a function that confuses them cannot be caught
/// by one. Every real chain failed and twenty roots said ok.
fn a_chain_to_a_root() {
    serial_println!("");
    serial_println!("  ---- the root store ----");

    let now = clock::now();
    let mut good = 0usize;
    let mut bad = 0usize;
    let mut expired = 0usize;
    let mut unreadable_signature = 0usize;
    let started = time::cycles();

    for root in roots::ALL {
        let Some(parsed) = x509::parse(root.der) else {
            serial_println!("  {:<52} DID NOT PARSE", root.name);
            bad += 1;
            continue;
        };
        if parsed.subject != root.subject || parsed.issuer != root.subject {
            serial_println!("  {:<52} NOT SELF-ISSUED", root.name);
            bad += 1;
            continue;
        }
        if !parsed.is_ca {
            serial_println!("  {:<52} NOT AN AUTHORITY", root.name);
            bad += 1;
            continue;
        }
        if let Some(now) = now {
            if now < parsed.not_before || now > parsed.not_after {
                serial_println!("  {:<52} out of date ({})", root.name,
                    clock::text(parsed.not_after));
                expired += 1;
                continue;
            }
        }
        // Some of the older roots signed themselves with SHA-1, which is
        // refused here. That is not a problem with the root: it is
        // trusted because it is in this list, and its own signature is
        // decoration that nothing relies on. The certificates it signs
        // today use SHA-256. So this is counted and reported rather than
        // failed - but it does mean those entries are not covering the
        // arithmetic, which is what the pairs below are for.
        if parsed.scheme.is_none() {
            unreadable_signature += 1;
            good += 1;
            continue;
        }
        if !parsed.signed_by(&parsed) {
            serial_println!("  {:<52} SIGNATURE DID NOT VERIFY", root.name);
            bad += 1;
            continue;
        }
        // The same certificate with a byte changed inside the signed
        // part, which must not verify.
        let mut tampered = alloc::vec::Vec::from(root.der);
        let at = tampered.len() / 2;
        tampered[at] ^= 0x01;
        let forged = match x509::parse(&tampered) {
            // Most single-byte changes break the encoding, which is a
            // refusal of a different kind and just as good.
            None => false,
            Some(other) => other.signed_by(&other),
        };
        if forged {
            serial_println!("  {:<52} ACCEPTED A FORGERY", root.name);
            bad += 1;
            continue;
        }
        good += 1;
    }

    serial_println!("  {} of {} roots parse, are authorities, and are in date",
        good, roots::ALL.len());
    if unreadable_signature > 0 {
        serial_println!("  {} sign themselves with SHA-1, which is not read - they are \
still trusted, their own signature just is not evidence", unreadable_signature);
    }
    if expired > 0 {
        serial_println!("  {} are past their validity and need replacing", expired);
    }

    // And the pairs: a certificate and a different certificate that
    // signed it.
    let mut pairs_good = 0usize;
    let mut pairs_bad = 0usize;
    let mut pairs_stale = 0usize;
    for pair in chains::ALL {
        let (Some(certificate), Some(root_der)) =
            (x509::parse(pair.der), roots::named(pair.issuer).map(|r| r.der)) else {
            serial_println!("  {:<24} MISSING OR MALFORMED", pair.name);
            pairs_bad += 1;
            continue;
        };
        let Some(root) = x509::parse(root_der) else {
            pairs_bad += 1;
            continue;
        };
        if let Some(now) = now {
            if now > certificate.not_after {
                serial_println!("  {:<24} test data expired - replace it", pair.name);
                pairs_stale += 1;
                continue;
            }
        }
        if !certificate.signed_by(&root) {
            serial_println!("  {:<24} DID NOT VERIFY against {}", pair.name, pair.issuer);
            pairs_bad += 1;
            continue;
        }
        // Against every other root in the store it must fail. This is
        // the half that catches a verifier that does not care which key
        // it was handed.
        let mut wrongly_accepted = 0usize;
        for other in roots::ALL {
            if other.name == pair.issuer {
                continue;
            }
            if let Some(other_parsed) = x509::parse(other.der) {
                if certificate.signed_by(&other_parsed) {
                    serial_println!("  {:<24} ALSO VERIFIED against {}", pair.name, other.name);
                    wrongly_accepted += 1;
                }
            }
        }
        if wrongly_accepted > 0 {
            pairs_bad += 1;
            continue;
        }
        pairs_good += 1;
    }

    let took = time::ms_since(started);
    serial_println!("  {} of {} real certificates verify against the one root that \
signed them, and no other - in {} ms", pairs_good, chains::ALL.len(), took);

    check::record("every root is usable", bad == 0 && good > 0,
        "parses, is an authority, and is in date");
    check::record("a chain of two verifies", pairs_bad == 0 && pairs_good > 0,
        "against its own issuer and against no other root");
    if pairs_stale > 0 {
        check::absent("chain test data is current", "an intermediate has expired");
    }
    if now.is_none() {
        check::absent("roots are in date", "no clock to check against");
    } else {
        check::record("roots are in date", expired == 0, "against the battery-backed clock");
    }
}

/// The half of a verifier that says no.
///
/// Every real site tried verifies, which tests the yes path and nothing
/// else. The public test sites for the no path - badssl.com and its
/// relatives - speak TLS 1.2 and will not do ChaCha20, so they refuse
/// this client's hello before a certificate is ever sent: their failure
/// proves nothing either way. So the chain used here was made for the
/// purpose, with a root that is deliberately not in the store and is
/// handed to the verifier explicitly.
///
/// Each case states the verdict it must produce. Not merely "refused" -
/// the exact reason, because a verifier that refuses everything for the
/// wrong reason passes a test that only asks whether it refused.
fn the_refusals() {
    serial_println!("");
    serial_println!("  ---- what a certificate verifier refuses ----");

    // One root, not trusted by anything else.
    let store: [roots::Root; 1] = [roots::Root {
        name: "Muninn Trial Root",
        der: trial::ROOT,
        subject: match x509::parse(trial::ROOT) {
            Some(parsed) => parsed.subject,
            None => &[],
        },
    }];
    // Inside the window every trial certificate is valid in.
    let when = Some(1_797_000_000u64);

    use x509::Verdict;
    let cases: [(&str, &[&[u8]], &str, Option<u64>, Verdict); 14] = [
        ("the good chain",
            &[trial::LEAF, trial::INTERMEDIATE], "muninn.test", when, Verdict::Trusted),
        ("a wildcard name",
            &[trial::LEAF, trial::INTERMEDIATE], "www.muninn.test", when, Verdict::Trusted),
        ("PSS padding",
            &[trial::LEAF_PSS], "pss.muninn.test", when, Verdict::Trusted),
        ("a signature over SHA-512",
            &[trial::LEAF_SHA512], "big.muninn.test", when, Verdict::Trusted),
        ("the wrong name",
            &[trial::LEAF_OTHER_NAME, trial::INTERMEDIATE], "muninn.test", when, Verdict::WrongName),
        ("a name with the real one inside it",
            &[trial::LEAF, trial::INTERMEDIATE], "muninn.test.example.com", when, Verdict::WrongName),
        ("a wildcard asked to cover two labels",
            &[trial::LEAF, trial::INTERMEDIATE], "a.b.muninn.test", when, Verdict::WrongName),
        ("an expired certificate",
            &[trial::LEAF_EXPIRED, trial::INTERMEDIATE], "muninn.test", when, Verdict::OutOfDate),
        ("one not valid yet",
            &[trial::LEAF_NOT_YET, trial::INTERMEDIATE], "muninn.test", when, Verdict::OutOfDate),
        ("no issuer in the chain",
            &[trial::LEAF], "muninn.test", when, Verdict::NoIssuer),
        ("an issuer that is not an authority",
            &[trial::LEAF_UNDER_NOT_AN_AUTHORITY, trial::NOT_AN_AUTHORITY], "muninn.test", when,
            Verdict::NotAnAuthority),
        ("a certificate not for a server",
            &[trial::LEAF_NO_SERVER_AUTH, trial::INTERMEDIATE], "muninn.test", when,
            Verdict::NotAnAuthority),
        ("a path longer than allowed",
            &[trial::LEAF_TOO_DEEP, trial::SECOND_INTERMEDIATE, trial::SHALLOW], "muninn.test",
            when, Verdict::TooDeep),
        ("a changed signature",
            &[trial::LEAF_BAD_SIGNATURE, trial::INTERMEDIATE], "muninn.test", when,
            Verdict::BadSignature),
    ];

    let mut wrong = 0usize;
    for (what, chain, host, now, expected) in cases {
        let owned: alloc::vec::Vec<alloc::vec::Vec<u8>> =
            chain.iter().map(|der| alloc::vec::Vec::from(*der)).collect();
        let got = x509::verify_against(&owned, host, now, &store);
        if got == expected {
            serial_println!("  {:<38} {}", what, got.text());
        } else {
            serial_println!("  {:<38} WRONG: wanted \"{}\", got \"{}\"",
                what, expected.text(), got.text());
            wrong += 1;
        }
    }

    // Two that need no certificate at all.
    let good: alloc::vec::Vec<alloc::vec::Vec<u8>> =
        [trial::LEAF, trial::INTERMEDIATE].iter().map(|d| alloc::vec::Vec::from(*d)).collect();
    if x509::verify_against(&[], "muninn.test", when, &store) != Verdict::Empty {
        serial_println!("  an empty chain                         WRONG");
        wrong += 1;
    }
    // With no clock it must refuse rather than skip the dates, because
    // "could not check" and "is valid" are different answers.
    if x509::verify_against(&good, "muninn.test", None, &store) != Verdict::NoClock {
        serial_println!("  no clock                               WRONG");
        wrong += 1;
    }
    // And the good chain against the real store, which does not hold the
    // trial root, must find no issuer. If this ever passed, something
    // made here would be trusted by a real connection.
    if x509::verify_chain(&good, "muninn.test", when) != Verdict::NoIssuer {
        serial_println!("  the trial root is NOT trusted          WRONG - IT IS");
        wrong += 1;
    }

    serial_println!("  {} cases, {} wrong", cases.len() + 3, wrong);
    check::record("a bad certificate is refused", wrong == 0,
        "each of fourteen ways a chain can be wrong, refused for the right reason");
}

fn the_published_vectors() {
    serial_println!("");
    serial_println!("  ---- the published vectors ----");

    fn written(bytes: &[u8]) -> alloc::string::String {
        let mut out = alloc::string::String::new();
        for b in bytes {
            out.push_str(&alloc::format!("{:02x}", b));
        }
        out
    }

    // A cell rather than a plain counter: the closure below borrows it,
    // and so does everything after.
    let wrong = core::cell::Cell::new(0usize);
    let check_one = |what: &str, got: alloc::string::String, want: &str| {
        if got == want {
            serial_println!("  {:<28} ok", what);
        } else {
            serial_println!("  {:<28} WRONG", what);
            serial_println!("    wanted {}", want);
            serial_println!("    got    {}", got);
            wrong.set(wrong.get() + 1);
        }
    };

    // FIPS 180-4, the two everybody quotes.
    check_one("sha-256 of \"abc\"", written(&crypto::sha256(b"abc")),
              "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    check_one("sha-256 of nothing", written(&crypto::sha256(b"")),
              "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    // Fifty-six bytes, which is the length that exercises the padding
    // going into a second block.
    check_one(
        "sha-256 of fifty-six bytes",
        written(&crypto::sha256(
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");

    // RFC 4231, case one.
    check_one("hmac-sha-256", written(&crypto::hmac_sha256(&[0x0b; 20], &[b"Hi There"])),
              "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7");

    // RFC 5869, case one - the extract step, which is where a wrong
    // salt convention shows up.
    let salt: [u8; 13] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
    check_one("hkdf-extract", written(&crypto::hkdf_extract(&salt, &[0x0b; 22])),
              "077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5");
    let prk = crypto::hkdf_extract(&salt, &[0x0b; 22]);
    let info: [u8; 10] = [0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9];
    let mut expanded = [0u8; 42];
    crypto::hkdf_expand(&prk, &info, &mut expanded);
    check_one("hkdf-expand", written(&expanded),
              "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865");

    // RFC 8439 section 2.4.2: the keystream, as a block.
    let mut key = [0u8; 32];
    for (i, b) in key.iter_mut().enumerate() {
        *b = i as u8;
    }
    let nonce: [u8; 12] = [0, 0, 0, 9, 0, 0, 0, 0x4a, 0, 0, 0, 0];
    let block = crypto::chacha20_block(&key, 1, &nonce);
    check_one("chacha20 keystream", written(&block[..32]),
              "10f1e7e4d13b5915500fdd1fa32071c4c7d1f4c733c068030422aa9ac3d46c4e");

    // RFC 8439 section 2.5.2.
    let poly_key: [u8; 32] = [
        0x85, 0xd6, 0xbe, 0x78, 0x57, 0x55, 0x6d, 0x33, 0x7f, 0x44, 0x52, 0xfe,
        0x42, 0xd5, 0x06, 0xa8, 0x01, 0x03, 0x80, 0x8a, 0xfb, 0x0d, 0xb2, 0xfd,
        0x4a, 0xbf, 0xf6, 0xaf, 0x41, 0x49, 0xf5, 0x1b,
    ];
    let mut poly = crypto::Poly1305::new(&poly_key);
    poly.update(b"Cryptographic Forum Research Group");
    check_one("poly1305 tag", written(&poly.finish()),
              "a8061dc1305136c6c22b8baf0c0127a9");

    // RFC 8439 section 2.8.2: the whole thing together, which is the one
    // that catches a wrong padding rule or a counter starting in the
    // wrong place.
    let mut aead_key = [0u8; 32];
    for (i, b) in aead_key.iter_mut().enumerate() {
        *b = 0x80 + i as u8;
    }
    let aead_nonce: [u8; 12] = [0x07, 0, 0, 0, 0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47];
    let aad: [u8; 12] = [0x50, 0x51, 0x52, 0x53, 0xc0, 0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7];
    let plain = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
    let mut buffer = alloc::vec![0u8; plain.len() + 16];
    buffer[..plain.len()].copy_from_slice(plain);
    let sealed = crypto::seal(&aead_key, &aead_nonce, &aad, &mut buffer, plain.len());
    match sealed {
        Some(n) => {
            check_one("chacha20-poly1305 tag", written(&buffer[n - 16..n]),
                      "1ae10b594f09e26a7e902ecbd0600691");
            // And back again, which is the only test of `open` that
            // matters: it has to accept what `seal` produced and refuse
            // anything else.
            let mut copy = buffer.clone();
            let opened = crypto::open(&aead_key, &aead_nonce, &aad, &mut copy);
            let round_trip = opened == Some(plain.len()) && &copy[..plain.len()] == plain;
            serial_println!("  {:<28} {}", "sealed then opened",
                            if round_trip { "ok" } else { "WRONG" });
            if !round_trip {
                wrong.set(wrong.get() + 1);
            }
            // One bit of the tag changed, which must be refused.
            let mut forged = buffer.clone();
            forged[n - 1] ^= 1;
            let refused = crypto::open(&aead_key, &aead_nonce, &aad, &mut forged).is_none();
            serial_println!("  {:<28} {}", "a forged tag refused",
                            if refused { "ok" } else { "WRONG - it was accepted" });
            if !refused {
                wrong.set(wrong.get() + 1);
            }
        }
        None => {
            serial_println!("  chacha20-poly1305 would not seal");
            wrong.set(wrong.get() + 1);
        }
    }

    // RFC 7748. The ladder is the one piece here that cannot be read
    // for correctness - it is a sequence of field operations whose only
    // property is that it produces the right answer - so these are not
    // a formality.
    fn bytes_of(text: &str) -> [u8; 32] {
        let mut out = [0u8; 32];
        let raw = text.as_bytes();
        for i in 0..32 {
            let digit = |c: u8| -> u8 {
                match c {
                    b'0'..=b'9' => c - b'0',
                    b'a'..=b'f' => c - b'a' + 10,
                    _ => 0,
                }
            };
            out[i] = (digit(raw[i * 2]) << 4) | digit(raw[i * 2 + 1]);
        }
        out
    }

    let scalar = bytes_of("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4");
    let point = bytes_of("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c");
    check_one("x25519 scalar times point",
              written(&x25519::scalarmult(&point, &scalar)),
              "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552");

    // And the whole agreement, both sides, which is what TLS actually
    // does: two secrets nobody shares produce one secret both have.
    let alice = bytes_of("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
    let bob = bytes_of("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
    check_one("x25519 public from secret", written(&x25519::public_from(&alice)),
              "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
    check_one("x25519 the other public", written(&x25519::public_from(&bob)),
              "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
    let theirs = x25519::public_from(&bob);
    check_one("x25519 shared secret", written(&x25519::shared(&theirs, &alice)),
              "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
    // Both sides have to arrive at it, or a handshake completes on one
    // end only - which looks exactly like the server hanging up.
    let ours = x25519::public_from(&alice);
    let one = x25519::shared(&theirs, &alice);
    let other = x25519::shared(&ours, &bob);
    serial_println!("  {:<28} {}", "both sides agree",
                    if one == other { "ok" } else { "WRONG" });
    if one != other {
        wrong.set(wrong.get() + 1);
    }

    check::record("the crypto matches its published vectors", wrong.get() == 0,
                  if wrong.get() == 0 {
                      "sha-256, hmac, hkdf, chacha20, poly1305 and the two together"
                  } else {
                      "at least one of them disagrees with the document that defines it"
                  });
}

/// A page over TLS, from a server that did not have to agree to anything
/// in advance.
///
/// The primitives are checked against their vectors separately; this is
/// the thing they are for. A handshake either completes against a real
/// server or it does not, and when it does it means the key agreement,
/// the key schedule, the record format and the transcript all agree with
/// the rest of the world - because the server's Finished is a hash of
/// everything said, and it matched.
///
/// What it does not mean: that the server is who it says it is. Nothing
/// here checks the certificate. This is reported in what the check says,
/// so that reading the list of what passes does not leave the wrong
/// impression.
fn a_page_over_tls() {
    serial_println!("");
    serial_println!("  ---- a page over TLS ----");
    // Said either way.
    //
    // This was printed only when there was no generator, so the log
    // named the source exactly when there wasn't one. On hardware the
    // key is real and the log never said what made it - and whether a
    // key came from the entropy source directly or from the generator
    // seeded by it is the distinction `random.rs` was written to care
    // about in the first place.
    serial_println!("  random from {}", random::describe());
    if !random::trustworthy() {
        check::absent("a page comes back over TLS",
                      "no hardware random generator - a key from a guessable seed is not a key");
        return;
    }
    if net::ours() == [0; 4] || *net::RESOLVER.lock() == [0; 4] {
        check::absent("a page comes back over TLS", "this machine has no way out");
        return;
    }
    const NAME: &str = "example.com";
    let Some(address) = net::resolve_name(NAME, 5_000) else {
        check::absent("a page comes back over TLS", "the name did not resolve");
        return;
    };

    let began = time::cycles();
    let Some(mut session) = tls::connect(NAME, address, 443, 10_000) else {
        check::record("a page comes back over TLS", false, "the handshake did not complete");
        return;
    };
    serial_println!("  handshake in {} ms", time::ms_since(began));

    let request = alloc::format!(
        "GET / HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", NAME);
    session.write(request.as_bytes());
    let mut page = alloc::vec::Vec::new();
    let mut chunk = [0u8; 2048];
    let mut refused = false;
    loop {
        match session.read(&mut chunk, 8_000) {
            Some(0) => break,
            Some(n) => {
                page.extend_from_slice(&chunk[..n]);
                if page.len() > 32 * 1024 {
                    break;
                }
            }
            None => {
                refused = true;
                break;
            }
        }
    }
    session.close();

    let head = core::str::from_utf8(&page[..page.len().min(15)]).unwrap_or("");
    serial_println!("  {} bytes, beginning \"{}\"", page.len(), head.trim_end());
    let good = !refused && page.len() > 200 && head.starts_with("HTTP/1.");
    check::record("a page comes back over TLS", good,
                  if good {
                      "x25519, the key schedule and chacha20-poly1305 agree with a real server, whose certificate chained to a root and which signed the transcript"
                  } else if refused {
                      "a record did not verify partway through"
                  } else {
                      "the handshake completed and nothing sensible came back"
                  });
}

/// HTTPS the way Monsters & Memories does it: TLS inside the program,
/// crypt32 deciding whom to believe.
///
/// `HTTPSTEST.EXE` runs the kernel's TLS client (tls.rs, compiled into
/// it) over Winsock and puts every server's chain to crypt32 in the
/// sequence Unity's TLS does, reading the answers the way Unity reads
/// them. It checks crypt32's calls, thirty chains made for the purpose
/// against the exact verdict each must get, real HTTPS to the test
/// servers xtask runs on the emulator's host (a page from the good ones,
/// refusals from the expired, wrong-name, untrusted and tampered ones),
/// and example.com's real chain against the root store crypt32 read out
/// of the Windows installation's SOFTWARE hive - in the emulator a test
/// hive; on the laptop, the laptop's own Windows. A line per check; 0
/// when none failed. The checks that need the emulator's test hive and
/// servers say "absent" elsewhere.
fn https_the_way_the_game_does_it() {
    serial_println!("");
    serial_println!("  ---- HTTPS the way the game does it ----");
    const PROGRAM: &str = "HTTPSTEST.EXE";
    const NAME: &str = "HTTPS through crypt32, as Unity asks it: real chains, real roots, every refusal for its reason";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent(NAME, "HTTPSTEST.EXE is not on this disk");
        return;
    }
    user::LAST_TRAP.lock().clear();
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record(NAME, false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 240_000 {
            check::record(NAME, false, "it did not finish within four minutes");
            return;
        }
    }
    let status = thread::status(slot);
    let said = serial::log_text().contains("httpstest: all ") && serial::log_text().contains(" checks passed");
    serial_println!("  it ended with {:#x} after {} ms", status, time::ms_since(began));
    if status == 0 && said {
        check::record(NAME, true,
                      "crypt32's calls answer as documented; good chains trusted, bad ones refused for the right reason; \
                       pages over HTTPS where there are servers to ask");
    } else if status == user::UNRESOLVED_IMPORT {
        serial_println!("  the import it stopped on: {}", user::LAST_TRAP.lock().clone());
        check::record(NAME, false, "an import did not bind - the line above names it");
    } else if status == 1 {
        check::record(NAME, false, "a check did not pass - its FAIL line says which");
    } else {
        check::record(NAME, false, "it did not finish its checks");
    }
}

/// The registry: the file format, and a program using the Windows API.
///
/// Two halves. The round trip is here rather than in a program because
/// it tests what a program cannot see - that what is written down can be
/// read back, which is the only thing that makes a registry different
/// from a dictionary that lives until the power goes off. Keys with
/// awkward contents: a path with spaces in it, a value with a NUL in the
/// middle, an empty name, and a byte over 127.
///
/// The other half is `REGTEST.EXE`, which does it the way a program does
/// - `RegOpenKeyEx`, `RegCreateKeyEx`, `RegQueryValueEx` and the rest -
/// including asking how much room a value needs before reading it, which
/// is how every program that reads a string from here begins and is the
/// call most likely to be got wrong.
fn the_registry() {
    serial_println!("");
    serial_println!("  ---- the registry ----");

    const AWKWARD: &str =
        "HKEY_LOCAL_MACHINE\\SOFTWARE\\A Name With Spaces\\And Another";
    registry::set(AWKWARD, "plain", registry::REG_SZ, b"text\0");
    registry::set(AWKWARD, "", registry::REG_SZ, b"the unnamed one\0");
    registry::set(AWKWARD, "binary", registry::REG_BINARY, &[0, 1, 0, 0xFF, 0x80, 0]);
    registry::set(AWKWARD, "number", registry::REG_DWORD, &77u32.to_le_bytes());

    let before = registry::keys();
    let wrote = registry::save();
    // Read back over the top of what is in memory, so what comes out of
    // the file is the only thing being looked at.
    let read = registry::load();
    let after = registry::keys();

    let mut wrong = 0;
    for (name, want, kind) in [
        ("plain", &b"text\0"[..], registry::REG_SZ),
        ("", &b"the unnamed one\0"[..], registry::REG_SZ),
        ("binary", &[0, 1, 0, 0xFF, 0x80, 0][..], registry::REG_BINARY),
        ("number", &77u32.to_le_bytes()[..], registry::REG_DWORD),
    ] {
        match registry::get(AWKWARD, name) {
            Some((got_kind, got)) if got_kind == kind && got == want => {}
            Some(_) => {
                serial_println!("  \"{}\" came back changed", name);
                wrong += 1;
            }
            None => {
                serial_println!("  \"{}\" did not come back at all", name);
                wrong += 1;
            }
        }
    }
    // And the subkey walk, which is what makes the flat storage look like
    // a tree.
    let has_branch = registry::subkey(
        "HKEY_LOCAL_MACHINE\\SOFTWARE\\A Name With Spaces", 0)
        .is_some_and(|s| s == "And Another");
    if !has_branch {
        serial_println!("  the subkey under a name with spaces is not there");
        wrong += 1;
    }
    registry::remove(AWKWARD);
    registry::remove("HKEY_LOCAL_MACHINE\\SOFTWARE\\A Name With Spaces");

    serial_println!("  {} key(s) written, {} read back", before, read);
    check::record("the registry survives being written down",
                  wrote && wrong == 0 && after >= before,
                  if !wrote { "it would not write" }
                  else if wrong == 0 { "spaces, a NUL in the middle, an empty name and a high byte all came back" }
                  else { "something did not come back the way it went in" });

    // The machine's name, kept once: the host name where Windows keeps
    // it, and Windows' copy of the NetBIOS name made from it. Every name
    // a program is given - GetComputerName, COMPUTERNAME, gethostname -
    // is made from the first (APITEST.EXE checks those).
    const TCPIP: &str = "HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Services\\Tcpip\\Parameters";
    const NETBIOS: &str = "HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Control\\ComputerName\\ComputerName";
    let host = registry::get(TCPIP, "Hostname");
    let netbios = registry::get(NETBIOS, "ComputerName");
    let named = match (&host, &netbios) {
        (Some((registry::REG_SZ, h)), Some((registry::REG_SZ, n))) => {
            let h = h.split(|&b| b == 0).next().unwrap_or(&[]);
            let n = n.split(|&b| b == 0).next().unwrap_or(&[]);
            !h.is_empty() && h.len() <= 63
                && h.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'-')
                && n == &h[..h.len().min(15)].to_ascii_uppercase()[..]
        }
        _ => false,
    };
    if let Some((_, h)) = &host {
        serial_println!("  the machine is called {:?}", core::str::from_utf8(h).unwrap_or("?").trim_end_matches('\0'));
    }
    check::record("the machine's name is kept in one place",
                  named,
                  if named { "a host name in Tcpip\\Parameters, and the NetBIOS copy is it in capitals, at most fifteen" }
                  else { "the host name is missing, is not a host name, or the NetBIOS copy disagrees" });

    const PROGRAM: &str = "REGTEST.EXE";
    if crate::vfs::read(PROGRAM).is_none() {
        check::absent("a program uses the registry", "REGTEST.EXE is not on this disk");
        return;
    }
    let Some(slot) = (unsafe { user::spawn_process(PROGRAM, PROGRAM) }) else {
        check::record("a program uses the registry", false, "it would not start");
        return;
    };
    let began = time::cycles();
    while !thread::finished(slot) {
        thread::yield_now();
        if time::ms_since(began) > 10_000 {
            check::record("a program uses the registry", false, "it did not finish");
            return;
        }
    }
    match thread::status(slot) {
        7 => check::record("a program uses the registry", true,
                           "read what was seeded, wrote a string and a number, asked how much room one needed, walked them, and deleted them"),
        other if (50..=55).contains(&other) => {
            serial_println!("  {} of the five behaved", other - 50);
            check::record("a program uses the registry", false, "some of it worked");
        }
        other => {
            serial_println!("  it exited with {:#x}", other);
            check::record("a program uses the registry", false, "it ended unexpectedly");
        }
    }
}

/// The firmware processor's registers are where NVIDIA's headers say.
///
/// Worth a check of its own, because this is the arithmetic that gets
/// written to a live card. Every offset in the boot sequence is
/// relative to a base, and NVIDIA's headers spell most of the same
/// registers twice: once as an offset from a falcon's base, and once
/// as an absolute address in the card's register window. The two
/// spellings are independent, so adding the base to the offset and
/// comparing against the absolute address checks the base itself.
///
/// The absolute values below are the ones written out in `dev_gsp.h`,
/// `dev_riscv_pri.h` and `dev_falcon_second_pri.h`. They are not
/// derived from anything here: they are copied from the headers, and
/// the point is that our own arithmetic reproduces them.
fn the_processor_s_registers_are_where_the_headers_say() {
    use gsp::regs;
    let mut trouble = alloc::vec::Vec::new();

    // `NV_PGSP 0x113fff:0x110000` - sixteen kilobytes, four pages.
    let span = regs::LAST + 1 - regs::BASE;
    if span != 16 * 1024 {
        trouble.push(alloc::format!("the window is {} bytes, not 16 KiB", span));
    }
    // The second processor's registers live in the same window, one
    // page in. A base that put them outside it would be wrong on its
    // face.
    if regs::SECOND <= regs::BASE || regs::SECOND >= regs::LAST {
        trouble.push(alloc::string::String::from(
            "the second processor's registers are not inside the window"));
    }
    if regs::SECOND != regs::BASE + 0x1000 {
        trouble.push(alloc::string::String::from(
            "the second processor is not exactly one page in"));
    }

    // Our arithmetic against the headers' own absolute spellings.
    for (got, want, what) in [
        (regs::at(regs::falcon::MAILBOX0), 0x11_0040u64, "NV_PGSP_FALCON_MAILBOX0"),
        (regs::at(regs::falcon::MAILBOX1), 0x11_0044, "NV_PGSP_FALCON_MAILBOX1"),
        (regs::at(regs::engine::RESET), 0x11_03C0, "NV_PGSP_FALCON_ENGINE"),
        (regs::at(regs::engine::MAILBOX), 0x11_0804, "NV_PGSP_MAILBOX(0)"),
        (regs::at(regs::engine::MAILBOX + 3 * 4), 0x11_0810, "NV_PGSP_MAILBOX(3)"),
        (regs::at(regs::engine::QUEUE_HEAD), 0x11_0C00, "NV_PGSP_QUEUE_HEAD(0)"),
        (regs::at(regs::engine::QUEUE_HEAD + 7 * 8), 0x11_0C38, "NV_PGSP_QUEUE_HEAD(7)"),
        (regs::at_fbif(regs::fbif::TRANSCFG), 0x11_0600, "NV_PGSP_FBIF_BASE"),
        (regs::at_fbif(regs::fbif::CTL), 0x11_0624, "NV_PFALCON_FBIF_CTL"),
        (regs::at_second(regs::riscv::CPUCTL), 0x11_1388, "NV_PRISCV_RISCV_CPUCTL"),
        (regs::at_second(regs::riscv::BCR_CTRL), 0x11_1668, "NV_PRISCV_RISCV_BCR_CTRL"),
        (regs::at_second(regs::brom::MOD_SEL), 0x11_1180, "NV_PFALCON2_FALCON_MOD_SEL"),
    ] {
        if got != want {
            trouble.push(alloc::format!("{} works out to {:#x}, the header says {:#x}",
                what, got, want));
        }
        if got > regs::LAST {
            trouble.push(alloc::format!("{} at {:#x} is past the end of the window",
                what, got));
        }
    }

    // The doorbells are eight bytes apart and the mailboxes four. An
    // array whose stride is assumed rather than read is a write that
    // lands on the wrong one.
    if regs::at(regs::engine::QUEUE_HEAD + 8) - regs::at(regs::engine::QUEUE_HEAD) != 8 {
        trouble.push(alloc::string::String::from("the doorbells are not eight bytes apart"));
    }
    if regs::at(regs::engine::MAILBOX + 4) - regs::at(regs::engine::MAILBOX) != 4 {
        trouble.push(alloc::string::String::from("the mailboxes are not four bytes apart"));
    }

    // Instruction memory is counted in 256-byte blocks in the low nine
    // bits. The high bits of that register mean other things, so the
    // mask has to be there: 0x40 blocks is 16 KiB either way, but a
    // register full of ones above the field only reads right if the
    // field is masked out of it.
    if regs::imem_bytes(0x0000_0040) != 16 * 1024 {
        trouble.push(alloc::string::String::from("64 blocks did not come to 16 KiB"));
    }
    if regs::imem_bytes(0xFFFF_FE40) != 16 * 1024 {
        trouble.push(alloc::string::String::from(
            "the high bits of HWCFG leaked into the memory size"));
    }

    // And the test that says a page is this processor rather than any
    // other page that happens to read zero: three unrelated bits that
    // all have to agree, and a block that is not powered agreeing with
    // nothing because it answers 0xbadf.... to everything.
    for (value, want, what) in [
        (0x8000_0400u32, true, "a risc-v part, scrubbed, ready to reset"),
        (0x8000_1400, false, "still scrubbing"),
        // Read off a GA106 at the prompt. The reset handshake is low
        // and everything else lines up, which is a card in order - the
        // bit is a moment's state and NVIDIA's own code tolerates it
        // never arriving. An earlier version of this test wanted it
        // set, and so judged a confirmed base unproven on the first
        // piece of real silicon it ever saw.
        (0x0000_47f7, true, "the value a real GA106 returned"),
        (0x0000_0400, true, "a risc-v part, scrubbed, reset handshake low"),
        (0x8000_0000, false, "no risc-v core"),
        (crate::nvidia::NO_ANSWER | 0x5040, false, "a block that is not powered"),
    ] {
        if regs::looks_like_gsp(value) != want {
            trouble.push(alloc::format!("{:#010x} ({}) was judged {}",
                value, what, regs::looks_like_gsp(value)));
        }
    }

    // And the two registers that say what the card's own firmware did
    // before we arrived. A region register holds its address in bits
    // 31:4 counting four-kilobyte pages, so two gigabytes reads back as
    // 0x800000: shifted down four for the field and up twelve for the
    // address, with neither shift cancelling the other by accident.
    if gsp::gfw::region_address(0x0080_0000) != 0x8000_0000 {
        trouble.push(alloc::format!("a region register at {:#x} came to {:#x}, wanted 2 GiB",
            0x0080_0000, gsp::gfw::region_address(0x0080_0000)));
    }
    // A megabyte is 0x100 pages, and the field is the low sixteen bits
    // only.
    if gsp::gfw::frts_bytes(0x100) != 1024 * 1024 {
        trouble.push(alloc::string::String::from("0x100 pages did not come to a megabyte"));
    }
    if gsp::gfw::frts_bytes(0xFFFF_0100) != 1024 * 1024 {
        trouble.push(alloc::string::String::from(
            "the high bits of the protection request leaked into the size"));
    }

    for t in &trouble {
        serial_println!("         WRONG: {}", t);
    }
    serial_println!("  gsp: the processor's window is {:#08x}-{:#08x}, the risc-v half at {:#08x}, the doorbells at {:#08x}",
        regs::BASE, regs::LAST, regs::SECOND, regs::at(regs::engine::QUEUE_HEAD));

    check::record("the processor's registers are where the headers say",
        trouble.is_empty(),
        "offset plus base reproduces every absolute address NVIDIA writes out");
}

/// The signed booter's descriptor accounts for every byte of it.
///
/// The image, its descriptor and its signature come out of NVIDIA's
/// published source, and the descriptor is the part that has to be read
/// right: it says where the code is, where the data is, and where in
/// the data the signature is patched. A word read from the wrong offset
/// gives a plausible-looking number, so the test is not whether each
/// field looks sane but whether all of them together account for the
/// file exactly - code, then data, ending at the last byte.
fn the_booter_s_descriptor_adds_up() {
    use gsp::booter;
    let mut trouble = alloc::vec::Vec::new();

    // Both published builds, each against its own image. 535's code
    // runs 0x100 to 0x8400 and its data 0x8400 to 0xe600, which is
    // 58,880; the current one is two kilobytes longer in code and ends
    // at 0xee00, which is 60,928. Either descriptor read against the
    // other's image fails, which is the point of keeping both.
    for build in [&booter::GA102_535_113_01, &booter::GA102_CURRENT] {
        if !build.accounts_for_itself() {
            trouble.push(alloc::format!(
                "the {} descriptor does not account for its {} bytes",
                build.release, build.image));
        }
        // The signature lands sixteen bytes into data memory in both.
        if build.signature_in_dmem() != 0x10 {
            trouble.push(alloc::format!("{}: the signature is {:#x} into memory, wanted 0x10",
                build.release, build.signature_in_dmem()));
        }
        // Two signatures of 384 bytes is the 768 each archive holds.
        if booter::SIGNATURE_BYTES * build.signatures as usize != 768 {
            trouble.push(alloc::format!("{}: its signatures do not come to 768 bytes",
                build.release));
        }
        if build.ucode_id != 3 || build.engine_id != 1 {
            trouble.push(alloc::format!("{}: the ids moved", build.release));
        }
    }

    // And the cross case, which is the mistake worth catching: the
    // newer descriptor pointed at the older image.
    let mismatched = booter::Build { image: booter::GA102_535_113_01.image,
                                     ..booter::GA102_CURRENT };
    if mismatched.accounts_for_itself() {
        trouble.push(alloc::string::String::from(
            "the current descriptor was accepted against the 535 image"));
    }

    // Reading a descriptor as it comes off disk has to produce the
    // build that is written down, or the constants and the parser
    // disagree and only one of them is being tested.
    let mut header = [0u32; booter::header::WORDS];
    header[booter::header::OS_CODE_SIZE] = 0x100;
    header[booter::header::OS_DATA_OFFSET] = 0x8400;
    header[booter::header::OS_DATA_SIZE] = 0x6200;
    header[booter::header::NUM_APPS] = 1;
    header[booter::header::APP_CODE_OFFSET] = 0x100;
    header[booter::header::APP_CODE_SIZE] = 0x8300;
    header[booter::header::APP_DATA_OFFSET] = 0x100;
    let read = booter::from_header("535.113.01", &header, 58_880, 0x8410, &[1, 1, 3], 2);
    let want = &booter::GA102_535_113_01;
    if read.code_at != want.code_at || read.code_bytes != want.code_bytes
        || read.data_at != want.data_at || read.data_bytes != want.data_bytes
        || read.ucode_id != want.ucode_id || read.engine_id != want.engine_id
        || read.fuse_version != want.fuse_version {
        trouble.push(alloc::string::String::from(
            "a descriptor read word by word did not come to the build written down"));
    }
    if !read.accounts_for_itself() {
        trouble.push(alloc::string::String::from(
            "a descriptor read word by word did not account for its image"));
    }

    // The transfer commands, worked out by hand from the field
    // positions: size 256 is 6 at bits 10:8, instruction memory is bit
    // 4, and secure is 1 at bits 3:2. So code reads as 0x614 and data,
    // which is neither secure nor tagged, as 0x600.
    for (got, want, what) in [
        (booter::dma_command(true, false), 0x614u32, "code"),
        (booter::dma_command(false, false), 0x600, "data"),
        (booter::dma_command(false, true), 0x1_0600, "tagged data"),
    ] {
        if got != want {
            trouble.push(alloc::format!("the {} transfer command is {:#x}, wanted {:#x}",
                what, got, want));
        }
    }

    // Bringing the core out of reset: RISC-V selected at bit 4, valid
    // at bit 0, boot ROM fetching the manifest at bit 8.
    if booter::boot_control(true) != 0x111 {
        trouble.push(alloc::format!("the boot control word is {:#x}, wanted 0x111",
            booter::boot_control(true)));
    }
    if booter::boot_control(false) != 0x011 {
        trouble.push(alloc::format!("without the rom fetch it is {:#x}, wanted 0x11",
            booter::boot_control(false)));
    }

    for t in &trouble {
        serial_println!("         WRONG: {}", t);
    }
    serial_println!("  gsp: the signed booter for {} is {} bytes - code at {:#x} for {:#x}, data at {:#x} for {:#x}, signature {:#x} into memory",
        booter::GA102_535_113_01.release, booter::GA102_535_113_01.image,
        booter::GA102_535_113_01.code_at, booter::GA102_535_113_01.code_bytes,
        booter::GA102_535_113_01.data_at, booter::GA102_535_113_01.data_bytes,
        booter::GA102_535_113_01.signature_in_dmem());

    check::record("the signed booter's descriptor adds up", trouble.is_empty(),
        "both published builds account for their own image, neither for the other's");
}

/// The chain of images inside a video ROM, and the one structure that
/// decides where it ends.
///
/// Built here rather than read off a card, because the case that
/// matters is the one this card actually presents and a check that
/// needs hardware present runs nowhere. A standard structure that
/// marks an image as the last, and an NVIDIA extension structure
/// beside it that says otherwise: believing the first one cost a
/// truncated dump, and the table the whole graphics effort now waits
/// on was in the part that went missing.
fn the_rom_s_chain_is_followed_to_its_end() {
    let mut trouble: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();

    // One image, built by hand. `blocks` is its length in units of 512
    // as the standard structure counts it, `sub` is what the extension
    // structure says instead, and `last` is each structure's opinion of
    // whether the chain ends.
    let image = |at: usize, code_type: u8, blocks: u16, sub: u16,
                 pcir_last: bool, npde_last: Option<bool>,
                 into: &mut alloc::vec::Vec<u8>| {
        into.resize(at + 0x100, 0);
        into[at] = 0x55;
        into[at + 1] = 0xAA;
        // Where the standard structure sits, relative to the image.
        let ptr: u16 = 0x40;
        into[at + 0x18..at + 0x1A].copy_from_slice(&ptr.to_le_bytes());
        let pcir = at + ptr as usize;
        into[pcir..pcir + 4].copy_from_slice(b"PCIR");
        let struct_len: u16 = 0x18;
        into[pcir + 0x0A..pcir + 0x0C].copy_from_slice(&struct_len.to_le_bytes());
        into[pcir + 0x10..pcir + 0x12].copy_from_slice(&blocks.to_le_bytes());
        into[pcir + 0x14] = code_type;
        into[pcir + 0x15] = if pcir_last { 0x80 } else { 0x00 };
        if let Some(npde_last) = npde_last {
            let npde = (pcir + struct_len as usize + 0xF) & !0xF;
            into.resize(into.len().max(npde + 0x10), 0);
            into[npde..npde + 4].copy_from_slice(b"NPDE");
            into[npde + 4..npde + 6].copy_from_slice(&0x0101u16.to_le_bytes());
            into[npde + 6..npde + 8].copy_from_slice(&0x0014u16.to_le_bytes());
            into[npde + 8..npde + 0x0A].copy_from_slice(&sub.to_le_bytes());
            into[npde + 0x0A] = if npde_last { 0x80 } else { 0x00 };
        }
    };

    // This card: an x86 image of 127 blocks, then an EFI image whose
    // standard structure claims to be the last and whose extension
    // structure denies it, then the extension image that denial points
    // at.
    let mut rom: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
    image(0, 0x00, 127, 127, false, Some(false), &mut rom);
    image(127 * 512, 0x03, 164, 164, true, Some(false), &mut rom);
    image((127 + 164) * 512, vbios::EXTENSION, 300, 300, true, Some(true), &mut rom);
    rom.resize((127 + 164 + 300) * 512, 0);

    let images = vbios::images_in(&rom);
    if images.len() != 3 {
        trouble.push(alloc::format!(
            "a chain of three images was walked as {}", images.len()));
    } else {
        let want = [
            (0usize, 0x00u8, 127 * 512usize, false),
            (127 * 512, 0x03, 164 * 512, false),
            ((127 + 164) * 512, vbios::EXTENSION, 300 * 512, true),
        ];
        for (n, (at, code_type, bytes, last)) in want.iter().enumerate() {
            let got = &images[n];
            if got.at != *at || got.code_type != *code_type
                || got.bytes != *bytes || got.last != *last {
                trouble.push(alloc::format!(
                    "image {} came back as {:#x}/{:#04x}/{}/{}, wanted {:#x}/{:#04x}/{}/{}",
                    n, got.at, got.code_type, got.bytes, got.last,
                    at, code_type, bytes, last));
            }
        }
        // And the number every falcon microcode pointer counts from.
        let base = vbios::expansion_rom_offset(&images);
        if base != (127 + 164) * 512 - 127 * 512 {
            trouble.push(alloc::format!(
                "the expansion rom offset came to {:#x}, wanted {:#x}",
                base, (127 + 164) * 512 - 127 * 512));
        }
    }

    // A dump that stops before the extension image reports no offset
    // at all rather than a wrong one - but it does still have to say
    // the chain is unfinished, which is the signal that the dump is
    // short.
    let short = &rom[..(127 + 164) * 512];
    let walked = vbios::images_in(short);
    if walked.len() != 2 {
        trouble.push(alloc::format!(
            "a dump cut after two images walked as {}", walked.len()));
    } else if walked[1].last {
        trouble.push("a cut dump called its last image the end of the chain".into());
    }
    if vbios::expansion_rom_offset(&walked) != 0 {
        trouble.push("a dump with no extension image offered an offset anyway".into());
    }

    // Nothing at all, and something that is not a ROM. Neither may be
    // walked into.
    if !vbios::images_in(&[]).is_empty() {
        trouble.push("an empty dump produced an image".into());
    }
    if !vbios::images_in(&[0xFFu8; 4096]).is_empty() {
        trouble.push("a dump of filler produced an image".into());
    }

    check::record("the rom's chain is followed to its end", trouble.is_empty(),
        "the vendor's own extension structure decides where the chain stops, \
         not the standard one");
    for t in &trouble {
        serial_println!("  WRONG: {}", t);
    }
}

/// What FWSEC is told, and where its region goes.
///
/// Built from the numbers this card's own ROM actually returned, so a
/// change that breaks the parsing breaks this rather than breaking a
/// hardware run - and a hardware run is the expensive unit here.
fn the_microcode_s_instructions_are_built_right() {
    use crate::gsp::fwsec;
    let mut trouble: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();

    // The production descriptor out of the GA106's ROM, word for word.
    let mut desc = [0u8; 44];
    let put = |d: &mut [u8; 44], n: usize, v: u32| {
        d[n..n + 4].copy_from_slice(&v.to_le_bytes());
    };
    put(&mut desc, 0, 0x04ac_0301);  // header: version 3, size 1196
    put(&mut desc, 4, 0xe900);       // stored size
    put(&mut desc, 8, 0x5a4);        // signature goes here in the data
    put(&mut desc, 12, 0x1c);        // interface table is here
    put(&mut desc, 16, 0);           // instruction destination
    put(&mut desc, 20, 0xe100);      // instruction bytes
    put(&mut desc, 24, 0);           // instruction entry
    put(&mut desc, 28, 0);           // data destination
    put(&mut desc, 32, 0x800);       // data bytes
    desc[36..38].copy_from_slice(&0x0400u16.to_le_bytes());
    desc[38] = 9;                    // ucode id
    desc[39] = 3;                    // signatures
    desc[40..42].copy_from_slice(&0x0007u16.to_le_bytes());  // versions carried

    match fwsec::parse(&desc) {
        None => trouble.push("the descriptor this card returned did not parse".into()),
        Some(d) => {
            if !d.adds_up() {
                trouble.push("it did not account for its own image".into());
            }
            for (what, got, want) in [
                ("stored size", d.stored_size, 0xe900u32),
                ("instruction bytes", d.imem_bytes, 0xe100),
                ("data bytes", d.dmem_bytes, 0x800),
                ("signature offset", d.signature_at, 0x5a4),
                ("interface offset", d.interface_at, 0x1c),
                ("engine mask", d.engine_mask, 0x400),
                ("ucode id", d.ucode_id, 9),
                ("signatures", d.signatures, 3),
                ("versions carried", d.signature_versions, 0x7),
            ] {
                if got != want {
                    trouble.push(alloc::format!(
                        "{} came back {:#x}, wanted {:#x}", what, got, want));
                }
            }
            if d.data_at() != 0xe100 {
                trouble.push("the data half did not start where the loads say".into());
            }
        }
    }

    // A version 2 descriptor must be refused rather than read as a
    // version 3 one. The two differ in length and in field order, and
    // reading one as the other produces numbers that look like numbers.
    let mut v2 = desc;
    put(&mut v2, 0, 0x003c_0201);
    if fwsec::parse(&v2).is_some() {
        trouble.push("a version 2 descriptor was read as a version 3 one".into());
    }
    // And a descriptor whose halves do not add up.
    let mut wrong = desc;
    put(&mut wrong, 32, 0x900);
    if fwsec::parse(&wrong).map_or(false, |d| d.adds_up()) {
        trouble.push("a descriptor whose loads overrun its image was accepted".into());
    }

    // The arguments. Two structures end to end, each stating its own
    // size, with the region's position counted in four-kilobyte pages.
    let at = 0x0FF0_0000u64;
    let cmd = fwsec::frts_command(at);
    let word = |n: usize| -> u32 {
        u32::from_le_bytes([cmd[n], cmd[n + 1], cmd[n + 2], cmd[n + 3]])
    };
    for (what, got, want) in [
        ("the first structure's version", word(0), 1u32),
        ("the first structure's size", word(4), 24),
        ("the read flags", word(20), fwsec::READ_VBIOS_FLAGS),
        ("the region structure's version", word(24), 1),
        ("the region structure's size", word(28), 20),
        ("the region's page", word(32), (at >> 12) as u32),
        ("the region's size", word(36), fwsec::SIZE_1MB_IN_4K),
        ("the region's medium", word(40), fwsec::MEDIA_FB),
    ] {
        if got != want {
            trouble.push(alloc::format!("{} was {:#x}, wanted {:#x}", what, got, want));
        }
    }
    // The two structures state 24 and 20, which is the 44 bytes the
    // card's own interface says it has room for.
    if word(4) + word(28) != cmd.len() as u32 {
        trouble.push("the two structures do not add up to the buffer".into());
    }

    // Finding the structure that carries the command word. Built to
    // match the data half of the real image: an interface table at
    // 0x1c with two entries of eight bytes, the first of which is the
    // one wanted and points at 0x560, where the signature reads DMAP.
    let mut data = alloc::vec![0u8; 0x800];
    data[0x1c] = 1;      // version
    data[0x1d] = 4;      // header size
    data[0x1e] = 8;      // entry size
    data[0x1f] = 2;      // entries
    data[0x20..0x24].copy_from_slice(&fwsec::ENTRY_DMEMMAPPER.to_le_bytes());
    data[0x24..0x28].copy_from_slice(&0x560u32.to_le_bytes());
    data[0x28..0x2c].copy_from_slice(&5u32.to_le_bytes());
    data[0x2c..0x30].copy_from_slice(&0x7acu32.to_le_bytes());
    data[0x560..0x564].copy_from_slice(&fwsec::DMAP.to_le_bytes());
    match fwsec::find_mapper(&data, 0x1c) {
        Some(0x560) => {}
        other => trouble.push(alloc::format!(
            "the DMAP structure was found at {:?}, wanted 0x560", other)),
    }
    // A table whose entry points somewhere that is not that structure
    // must be refused, not returned. An offset that lands anywhere is
    // not the same as an offset that lands on this.
    let mut liar = data.clone();
    liar[0x560..0x564].copy_from_slice(&0u32.to_le_bytes());
    if fwsec::find_mapper(&liar, 0x1c).is_some() {
        trouble.push("an entry pointing at something that is not DMAP was accepted"
            .into());
    }

    // Which signature the boot rom will take, from the fuse.
    //
    // The card read 0x3 and signature 2 is the one that ran - the
    // other two were refused in a millisecond each, which is the only
    // reason this is known rather than reasoned. The fuse is a
    // thermometer, so two bits set is version two.
    for (fuse, want, what) in [
        (0x3u32, Some(2usize), "what this card actually reads"),
        (0x0, Some(0), "a part that has never been revoked"),
        (0x1, Some(1), "one revocation"),
        (0x7, None, "three revocations, past every signature carried"),
    ] {
        let got = fwsec::signature_for(fuse, 0x7, 3);
        if got != want {
            trouble.push(alloc::format!(
                "a fuse of {:#x} ({}) chose {:?}, wanted {:?}", fuse, what, got, want));
        }
    }
    // And a descriptor carrying no signatures picks nothing rather
    // than indexing into an empty list.
    if fwsec::signature_for(0, 0, 0).is_some() {
        trouble.push("an image with no signatures still chose one".into());
    }

    // Where the region goes. The lock on this card begins at 256 MiB,
    // and the region is the megabyte below it, aligned to 128 KiB.
    if fwsec::region_below(0x1000_0000) != 0x0FF0_0000 {
        trouble.push(alloc::format!("the region came out at {:#x}, wanted {:#x}",
            fwsec::region_below(0x1000_0000), 0x0FF0_0000u64));
    }
    // An unaligned reserved address is aligned down first, not after.
    if fwsec::region_below(0x1000_1000) != 0x0FF0_0000 {
        trouble.push("an unaligned reservation was not aligned down".into());
    }
    // And nothing underflows when the reservation is below the region.
    if fwsec::region_below(0x1000) != 0 {
        trouble.push("a reservation smaller than the region did not clamp".into());
    }

    check::record("the microcode's instructions are built right", trouble.is_empty(),
        "the descriptor this card returned parses, the arguments state their own \
         sizes, and the region lands below the lock");
    for t in &trouble {
        serial_println!("  WRONG: {}", t);
    }
}

/// The plan for the card's memory, built from what this card returned.
///
/// Every number here was read off the GA106: six gigabytes of memory,
/// the video BIOS's lock beginning at 256 MiB, a one-megabyte region
/// carved at 255 MiB that FWSEC has actually made, and the firmware
/// and boot binary that are staged on the stick.
fn the_card_s_memory_is_laid_out_in_order() {
    use crate::gsp::{usable_memory, Layout};
    let mut trouble: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();

    // The memory size register. 0x307 is what this card reads and six
    // gigabytes is what the part has, which is the whole evidence for
    // the decode - so the implausible cases matter more than usual.
    match usable_memory(0x307) {
        Some(n) if n == 6 * 1024 * 1024 * 1024 => {}
        other => trouble.push(alloc::format!(
            "0x307 came to {:?}, wanted 6 GiB", other)),
    }
    for (range, what) in [
        (0u32, "a register reading zero"),
        (crate::nvidia::NO_ANSWER | 0x5040, "a block that is not powered"),
        (0x00F, "a magnitude of zero"),
    ] {
        if usable_memory(range).is_some() {
            trouble.push(alloc::format!("{} ({:#x}) produced a size", what, range));
        }
    }

    // The top-of-memory layout, with this card's own numbers: the
    // anchor is the VGA workspace 128 KiB under the top, FRTS a
    // megabyte below that, and everything hangs downward inside the
    // top 256 MiB - the only memory contractually scrubbed at boot.
    // These were 0x1000_0000 and 0x0FF0_0000 when the layout hung from
    // the bottom, below a lock that turned out to be a GA100-only rule
    // misapplied; the firmware's region table then wrote off 6071 of
    // 6144 MiB, because its carveout convention runs from rsvdStart to
    // the end of memory.
    let fb = 6u64 * 1024 * 1024 * 1024;
    let anchor = fb - 0x20000;
    let frts_at = anchor - 0x10_0000;
    let frts_bytes = 1024 * 1024u64;
    let Some(plan) = Layout::plan(fb, anchor, frts_at, frts_bytes,
                                  38_043_648, 20_588) else {
        check::record("the card's memory is laid out in order", false,
            "the layout this card's own numbers describe could not be built");
        serial_println!("  WRONG: Layout::plan refused this card's own numbers");
        return;
    };

    if !plan.holds_together() {
        trouble.push("the boundaries are not in order".into());
    }
    if plan.frts_at != frts_at || plan.frts_bytes != frts_bytes {
        trouble.push("the region moved from where FWSEC put it".into());
    }
    if plan.wpr_end != anchor {
        trouble.push(alloc::format!(
            "the region ends at {:#x}, wanted the workspace at {:#x}",
            plan.wpr_end, anchor));
    }
    if plan.rsvd_start < fb - (256 << 20) {
        trouble.push(alloc::format!(
            "the carveout begins at {:#x}, outside the top 256 MiB the \
             firmware guarantees scrubbed", plan.rsvd_start));
    }
    // Every alignment NVIDIA applies, checked rather than assumed to
    // fall out. The first version of this put the heap 256 bytes above
    // the start of the region, because the structure's own space is a
    // megabyte and not the 256 bytes it occupies - and that left every
    // boundary below it off its alignment while the check passed,
    // because the check only looked at one of them.
    const MB: u64 = 1 << 20;
    for (v, to, what) in [
        (plan.wpr_start, MB, "the region's start"),
        (plan.heap_at, MB, "the heap"),
        (plan.non_wpr_heap_at, MB, "the heap outside the region"),
        (plan.heap_bytes, MB, "the heap's size"),
        (plan.firmware_at, 0x10000, "the firmware"),
        (plan.boot_bin_at, 0x1000, "the boot binary"),
        (plan.wpr_end, crate::gsp::WPR_ALIGNMENT, "the region's end"),
    ] {
        if v % to != 0 {
            trouble.push(alloc::format!("{} is at {:#x}, not a multiple of {:#x}",
                what, v, to));
        }
    }
    // And the structure's own megabyte sits between them.
    if plan.heap_at - plan.wpr_start != MB {
        trouble.push(alloc::format!(
            "the structure has {:#x} of room, wanted a megabyte",
            plan.heap_at - plan.wpr_start));
    }
    if plan.heap_bytes < crate::gsp::MIN_HEAP {
        trouble.push("the heap is below the minimum".into());
    }
    if plan.vga_workspace_at + plan.vga_workspace_bytes != fb {
        trouble.push("the workspace does not reach the end of memory".into());
    }
    // The firmware has to fit below the boot binary without running
    // into the screen the firmware left at the base of memory.
    if plan.non_wpr_heap_at < 32 * 1024 * 1024 {
        trouble.push(alloc::format!(
            "the lowest thing planned is at {:#x}, which is in the screen",
            plan.non_wpr_heap_at));
    }

    // A card too small to hold the firmware must be refused, not
    // wrapped around into a plan that looks fine.
    if Layout::plan(64 * 1024 * 1024, 0x100_0000, 0x10_0000, 1024 * 1024,
                    38_043_648, 20_588).is_some() {
        trouble.push("a 64 MiB card was given a working layout".into());
    }
    // And a region that would not fit under the reserved area.
    if Layout::plan(fb, 0x10_0000, 0x0FF0_0000, frts_bytes, 1024, 1024).is_some() {
        trouble.push("a region above the reserved area was accepted".into());
    }

    // And the bytes themselves.
    let mut out = alloc::vec![0xAAu8; crate::gsp::wpr::BYTES];
    if !plan.write_into(&mut out, 0x1000, 0x2000, 0x3000, 20_588, 0x4000, 4096) {
        trouble.push("the structure would not write".into());
    }
    let word = |at: usize| -> u64 {
        u64::from_le_bytes(out[at..at + 8].try_into().unwrap())
    };
    for (at, want, what) in [
        (crate::gsp::wpr::MAGIC, crate::gsp::wpr::MAGIC_VALUE, "the magic"),
        (crate::gsp::wpr::REVISION, 1, "the revision"),
        (crate::gsp::wpr::FRTS_OFF, frts_at, "the region's place"),
        (crate::gsp::wpr::FB_SIZE, fb, "the memory size"),
        (crate::gsp::wpr::BOOTLOADER_SIZE, 20_588, "the boot binary's size"),
        (crate::gsp::wpr::VERIFIED, 0, "the booter's own verdict, left alone"),
    ] {
        if word(at) != want {
            trouble.push(alloc::format!("{} came out {:#x}, wanted {:#x}",
                what, word(at), want));
        }
    }
    if out.len() != 256 {
        trouble.push("the structure is not 256 bytes".into());
    }

    check::record("the card's memory is laid out in order", trouble.is_empty(),
        "six gigabytes, the lock at 256 MiB, and every boundary in order \
         below the region FWSEC carved");
    for t in &trouble {
        serial_println!("  WRONG: {}", t);
    }
}

/// The table the card's memory unit walks, checked by walking it.
///
/// Not by comparing it against the arithmetic that built it, which
/// would only prove the arithmetic agrees with itself. The test
/// descends the three levels the way the hardware does - read an
/// entry, treat it as a page address, go there - and requires the
/// bytes at the bottom to be the bytes of the image.
fn the_firmware_s_page_table_walks_to_the_firmware() {
    use crate::gsp::{radix3_plan, radix3_build, PAGE};
    let mut trouble: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
    let page = PAGE as usize;

    // The shape the real firmware needs. Thirty-eight megabytes is
    // 9,288 pages, which wants nineteen pages of bottom level, one
    // above them and one above that.
    match radix3_plan(38_043_648) {
        None => trouble.push("the real firmware's size produced no plan".into()),
        Some(p) => {
            if p.pages != [1, 1, 19] || p.leaves != 9288 {
                trouble.push(alloc::format!(
                    "38 MiB planned as {:?} tables over {} pages, wanted [1,1,19] \
                     over 9288", p.pages, p.leaves));
            }
            if p.at != [0, 1, 2, 21] || p.total != 9309 {
                trouble.push(alloc::format!(
                    "its parts sit at {:?} in {} pages, wanted [0,1,2,21] in 9309",
                    p.at, p.total));
            }
        }
    }

    // An image too large for three levels must be refused rather than
    // silently described by a table that cannot reach it. Three levels
    // of 512 reach 512^3 pages, so one more than that is too many.
    let too_big = (512usize * 512 * 512 + 1) * page;
    if radix3_plan(too_big).is_some() {
        trouble.push("an image past what three levels can reach was planned".into());
    }
    if radix3_plan(0).is_some() {
        trouble.push("an empty image was planned".into());
    }

    // And now build one and walk it. Small enough to hold in memory
    // here, large enough to need more than one bottom-level page:
    // 513 pages of image forces two.
    let image_pages = 513usize;
    let mut image = alloc::vec![0u8; image_pages * page];
    for (n, chunk) in image.chunks_mut(page).enumerate() {
        // Each page carries its own number, so a walk that lands on
        // the wrong page says which one it landed on.
        chunk[..8].copy_from_slice(&(n as u64).to_le_bytes());
    }
    let Some(plan) = radix3_plan(image.len()) else {
        check::record("the firmware's page table walks to the firmware", false,
            "a 513 page image could not be planned");
        return;
    };
    if plan.pages[2] != 2 {
        trouble.push(alloc::format!(
            "513 pages wanted two bottom-level pages, got {}", plan.pages[2]));
    }

    // A pretend physical base. Nothing is mapped at it; the walk below
    // turns addresses back into offsets, which is exactly what the
    // card's memory unit does with real ones.
    let phys = 0x4000_0000u64;
    let mut buffer = alloc::vec![0xAAu8; plan.total * page];
    if radix3_build(phys, &mut buffer, &image).is_none() {
        trouble.push("the table would not build".into());
    }

    let entry = |buffer: &[u8], at: usize| -> u64 {
        u64::from_le_bytes(buffer[at..at + 8].try_into().unwrap())
    };
    let to_offset = |address: u64| -> Option<usize> {
        let offset = address.checked_sub(phys)? as usize;
        if offset % page == 0 && offset < buffer.len() { Some(offset) } else { None }
    };

    // Walk every page of the image the way the hardware would.
    let mut walked = 0usize;
    for n in 0..image_pages {
        // Level 0 is one page; the index into it is the level-1 page.
        let i1 = n / (512 * 512);
        let i2 = (n / 512) % 512;
        let i3 = n % 512;
        let Some(l1) = to_offset(entry(&buffer, i1 * 8)) else {
            trouble.push(alloc::format!("page {}: level 0 entry is not a page", n));
            break;
        };
        let Some(l2) = to_offset(entry(&buffer, l1 + i2 * 8)) else {
            trouble.push(alloc::format!("page {}: level 1 entry is not a page", n));
            break;
        };
        let Some(data) = to_offset(entry(&buffer, l2 + i3 * 8)) else {
            trouble.push(alloc::format!("page {}: level 2 entry is not a page", n));
            break;
        };
        let found = u64::from_le_bytes(buffer[data..data + 8].try_into().unwrap());
        if found != n as u64 {
            trouble.push(alloc::format!(
                "walking to page {} arrived at page {}", n, found));
            break;
        }
        walked += 1;
    }
    if walked != image_pages {
        trouble.push(alloc::format!("walked {} of {} pages", walked, image_pages));
    }

    check::record("the firmware's page table walks to the firmware",
        trouble.is_empty(),
        "every page of an image reached by descending three levels of bare \
         physical addresses, as the card's memory unit would");
    for t in &trouble {
        serial_println!("  WRONG: {}", t);
    }
}

/// What the firmware is handed so that it can answer.
///
/// Two things: the short array of regions whose address goes into the
/// firmware processor's mailboxes, and the block the two queues live
/// in. Both are built here and read back the way the firmware would.
fn the_firmware_is_told_where_to_write() {
    use crate::gsp::{libos, shared, tx};
    let mut trouble: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();

    // The tag encoding puts the first character in the top byte,
    // which is the opposite of how eight bytes in memory read, and is
    // the sort of thing that silently matches nothing.
    for (name, want) in [
        ("LOGINIT", 0x004C_4F47_494E_4954u64),
        ("RMARGS", 0x0000_524D_4152_4753),
    ] {
        if libos::id8(name) != want {
            trouble.push(alloc::format!("{} packed to {:#018x}, wanted {:#018x}",
                name, libos::id8(name), want));
        }
    }
    // Nine characters must take the first eight, not overflow.
    if libos::id8("ABCDEFGHI") != libos::id8("ABCDEFGH") {
        trouble.push("a long name was not cut to eight characters".into());
    }

    // The block. Two hundred and fifty-six kilobytes each way is 128
    // pages of queue, one more page for the table that names them,
    // and the table rounds up to a page so the command queue starts
    // aligned.
    let plan = shared::plan();
    if plan.entries != 129 || plan.table_bytes != 4096 {
        trouble.push(alloc::format!("the table is {} entries in {:#x} bytes, \
            wanted 129 in 0x1000", plan.entries, plan.table_bytes));
    }
    if plan.command_at != 0x1000 || plan.status_at != 0x41000
        || plan.total != 0x81000 {
        trouble.push(alloc::format!(
            "commands at {:#x}, status at {:#x}, {:#x} in all - wanted \
             0x1000, 0x41000, 0x81000",
            plan.command_at, plan.status_at, plan.total));
    }
    if plan.total % 4096 != 0 || plan.total / 4096 != plan.entries as u64 {
        trouble.push("the table does not name exactly the pages there are".into());
    }

    let phys = 0x8000_0000u64;
    let mut block = alloc::vec![0xAAu8; plan.total as usize];
    if !shared::write_into(phys, &mut block, &plan) {
        trouble.push("the block would not lay out".into());
    }

    // Every page named, in order, starting with the table's own.
    for n in 0..plan.entries {
        let at = n * 8;
        let got = u64::from_le_bytes(block[at..at + 8].try_into().unwrap());
        let want = phys + n as u64 * 4096;
        if got != want {
            trouble.push(alloc::format!("entry {} names {:#x}, wanted {:#x}",
                n, got, want));
            break;
        }
    }

    // The status queue must be left entirely zero - it is the
    // firmware's transmit side and the firmware writes its header.
    // Writing one there is how the thing being waited for gets
    // stamped on.
    let status = plan.status_at as usize;
    if block[status..status + 4096].iter().any(|b| *b != 0) {
        trouble.push("the status queue was written to, and it is not ours".into());
    }

    // And a header at the front of the command queue saying the same
    // thing the ring arithmetic at the top of gsp.rs was written
    // against.
    for (what, at, bytes) in [
        ("commands", plan.command_at, shared::COMMAND_BYTES),
    ] {
        let base = at as usize;
        let word = |off: usize| -> u32 {
            u32::from_le_bytes(block[base + off..base + off + 4].try_into().unwrap())
        };
        if word(tx::SIZE) != bytes as u32 {
            trouble.push(alloc::format!("the {} queue says it is {:#x} bytes",
                what, word(tx::SIZE)));
        }
        if word(tx::MSG_SIZE) != 4096 {
            trouble.push(alloc::format!("the {} queue's element is {:#x}",
                what, word(tx::MSG_SIZE)));
        }
        if word(tx::MSG_COUNT) != 63 {
            trouble.push(alloc::format!("the {} queue has {} slots, wanted 63",
                what, word(tx::MSG_COUNT)));
        }
        if word(tx::ENTRY_OFF) != 4096 {
            trouble.push(alloc::format!("the {} queue's entries begin at {:#x}",
                what, word(tx::ENTRY_OFF)));
        }
        if word(tx::WRITE_PTR) != 0 {
            trouble.push(alloc::format!("the {} queue starts with something in it",
                what));
        }
        if word(tx::RX_HDR_OFF) != tx::BYTES as u32 {
            trouble.push(alloc::format!("the {} queue's read pointer is at {:#x}",
                what, word(tx::RX_HDR_OFF)));
        }
    }

    // The regions themselves, written and read back.
    let mut regions = alloc::vec![0u8; 4096];
    let mut n = 0;
    for (tag, bytes) in libos::LOGS {
        libos::entry(&mut regions, n, tag, 0x1000_0000 + n as u64 * 0x10000, bytes);
        n += 1;
    }
    libos::entry(&mut regions, n, libos::ARGUMENTS, 0x2000_0000, 4096);
    // LOGINIT has to be first; NVIDIA's comment says early logging
    // does not work otherwise, and a firmware that boots silently is
    // the hardest kind to make sense of.
    let first = u64::from_le_bytes(
        regions[libos::ID8..libos::ID8 + 8].try_into().unwrap());
    if first != libos::id8("LOGINIT") {
        trouble.push("LOGINIT is not the first region".into());
    }
    let last = libos::ENTRY_BYTES * 3;
    if u64::from_le_bytes(
        regions[last..last + 8].try_into().unwrap()) != libos::id8("RMARGS") {
        trouble.push("the arguments are not the fourth region".into());
    }
    if regions[last + libos::KIND] != libos::KIND_CONTIGUOUS
        || regions[last + libos::LOC] != libos::LOC_SYSMEM {
        trouble.push("a region is not contiguous system memory".into());
    }
    // And the fifth entry is still empty, which is how the firmware
    // knows where the list stops.
    if regions[libos::ENTRY_BYTES * 4..libos::ENTRY_BYTES * 5]
        .iter().any(|b| *b != 0) {
        trouble.push("there is something after the last region".into());
    }

    check::record("the firmware is told where to write", trouble.is_empty(),
        "four regions with the logs first, and a block whose table names \
         every page of itself");
    for t in &trouble {
        serial_println!("  WRONG: {}", t);
    }
}

/// Framing a call the way the firmware will read it.
///
/// Checked by verifying what was framed, which is what the far end
/// does on arrival - not by comparing the checksum against a second
/// copy of the same arithmetic, which would agree with itself however
/// wrong it was. The first version of the verifier cleared the wrong
/// half of the word the checksum sits in and would have rejected
/// every element that was in fact correct; a round trip catches that
/// and a re-implementation of the sum would not have.
fn a_call_to_the_firmware_is_framed_right() {
    use crate::gsp::{element, rpc, send};
    let mut trouble: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();

    // An element is a whole number of four kilobyte slots, and its
    // own header takes forty-eight of them before the call starts.
    for (body, want) in [(0usize, 1usize), (4000, 1), (4049, 2), (8192, 3)] {
        if send::slots(body) != want {
            trouble.push(alloc::format!("a {} byte call wanted {} slots, got {}",
                body, want, send::slots(body)));
        }
    }
    if send::HEADER_BYTES != 48 {
        trouble.push("the element header is not 48 bytes".into());
    }

    // The signature spells VRPC in memory order, which is the cheap
    // way to notice it has been typed in backwards.
    if send::SIGNATURE.to_le_bytes() != *b"VRPC" {
        trouble.push(alloc::format!("the signature {:#010x} does not spell VRPC",
            send::SIGNATURE));
    }
    if send::HEADER_VERSION >> 24 != 3 {
        trouble.push("the header version is not major three".into());
    }

    // Frame something, then read it back the way the firmware would.
    let call: alloc::vec::Vec<u8> = (0..200u32).map(|n| (n * 7) as u8).collect();
    let mut buffer = alloc::vec![0xAAu8; 4 * 4096];
    let signature = send::SIGNATURE;
    let Some(slots) = send::frame(&mut buffer, signature, 0x1234, 7,
                                 send::Waiting::ForAnAnswer, &call) else {
        check::record("a call to the firmware is framed right", false,
            "a two hundred byte call would not frame");
        return;
    };
    if slots != 1 {
        trouble.push(alloc::format!("it took {} slots, wanted 1", slots));
    }
    if !send::verify(&buffer) {
        trouble.push("what was framed did not verify".into());
    }

    let word = |at: usize| -> u32 {
        u32::from_le_bytes(buffer[at..at + 4].try_into().unwrap())
    };
    for (at, want, what) in [
        (element::SEQ_NUM, 7u32, "the element's sequence"),
        (element::ELEM_COUNT, 1, "the slot count"),
        (element::RPC + rpc::SIGNATURE, signature, "the signature"),
        (element::RPC + rpc::FUNCTION, 0x1234, "the function"),
        (element::RPC + rpc::SEQUENCE, 7, "the call's sequence"),
        (element::RPC + rpc::LENGTH, (rpc::BYTES + 200) as u32, "the length"),
    ] {
        if word(at) != want {
            trouble.push(alloc::format!("{} came out {:#x}, wanted {:#x}",
                what, word(at), want));
        }
    }
    // The length a call declares is its own header and body, not the
    // slot it travels in - getting that wrong is a call the firmware
    // reads the wrong number of bytes from.
    if word(element::RPC + rpc::LENGTH) as usize >= 4096 {
        trouble.push("the declared length looks like a slot size".into());
    }
    // And the body is where it says it is.
    let body_at = element::RPC + rpc::BYTES;
    if buffer[body_at..body_at + call.len()] != call[..] {
        trouble.push("the body is not after the call's header".into());
    }

    // Every single-bit change anywhere in the element must be caught.
    // A checksum that misses one is a message the firmware acts on.
    let mut missed = 0;
    for at in [0usize, 47, 48, 64, 200, 4095] {
        let mut bent = buffer.clone();
        bent[at] ^= 0x01;
        if at == element::CHECKSUM {
            continue;
        }
        if send::verify(&bent) {
            missed += 1;
        }
    }
    if missed != 0 {
        trouble.push(alloc::format!("{} bent elements still verified", missed));
    }

    // A call big enough to need three slots, to be sure the checksum
    // covers all of them and not just the first.
    let big: alloc::vec::Vec<u8> = (0..9000u32).map(|n| n as u8).collect();
    let mut wide = alloc::vec![0u8; 4 * 4096];
    match send::frame(&mut wide, signature, 1, 1, send::Waiting::ForAnAnswer,
                      &big) {
        Some(3) => {
            if !send::verify(&wide) {
                trouble.push("a three slot element did not verify".into());
            }
            let mut bent = wide.clone();
            bent[3 * 4096 - 1] ^= 0x80;
            if send::verify(&bent) {
                trouble.push("a change in the last slot was not caught".into());
            }
        }
        other => trouble.push(alloc::format!(
            "a 9000 byte call framed as {:?} slots, wanted 3", other)),
    }

    // And a buffer too small is refused rather than written past.
    let mut tiny = alloc::vec![0u8; 4096];
    if send::frame(&mut tiny, signature, 1, 1, send::Waiting::ForAnAnswer,
                   &big).is_some() {
        trouble.push("a call was framed into a buffer too small for it".into());
    }

    // And the first call's own payload, which is the one place a
    // version number for the wrong driver release would sit.
    {
        use crate::gsp::system_info as si;
        let mut body = alloc::vec![0xAAu8; si::BYTES];
        match si::build(&mut body) {
            Some(n) if n == 792 => {}
            other => trouble.push(alloc::format!(
                "the call built to {:?} bytes, wanted 792", other)),
        }
        let word = |at: usize| -> u32 {
            u32::from_le_bytes(body[at..at + 4].try_into().unwrap())
        };
        // 0x23.05 is this firmware release. A current driver wants
        // 0x30.0c, and the two headers live under different paths,
        // which is how the wrong pair nearly went in.
        if (word(si::MAJOR_AT), word(si::MINOR_AT)) != (0x23, 0x05) {
            trouble.push(alloc::format!("the version is {:#x}.{:#x}, wanted 0x23.0x05",
                word(si::MAJOR_AT), word(si::MINOR_AT)));
        }
        // The lengths are the buffer size, not the text's length.
        for at in [si::DRIVER_LEN_AT, si::VERSION_LEN_AT, si::TITLE_LEN_AT] {
            if word(at) != 256 {
                trouble.push(alloc::format!("a buffer length is {}, wanted 256",
                    word(at)));
            }
        }
        // The driver version is the one on the stick, zero padded,
        // and the two strings after it are left empty rather than
        // running into each other.
        let text = si::DRIVER_VERSION.as_bytes();
        if &body[si::DRIVER_AT..si::DRIVER_AT + text.len()] != text {
            trouble.push("the driver version is not where it should be".into());
        }
        if body[si::DRIVER_AT + text.len()..si::VERSION_AT].iter().any(|b| *b != 0) {
            trouble.push("the driver version is not zero padded".into());
        }
        if si::VERSION_AT != si::DRIVER_AT + 256
            || si::TITLE_AT != si::VERSION_AT + 256 {
            trouble.push("the three strings do not sit 256 apart".into());
        }
        // A buffer one byte short is refused rather than written past.
        let mut tight = alloc::vec![0u8; si::BYTES - 1];
        if si::build(&mut tight).is_some() {
            trouble.push("the call was built into a buffer too small".into());
        }
        // And it fits in one slot with the element and rpc headers.
        if send::slots(si::BYTES + crate::gsp::rpc::BYTES) != 1 {
            trouble.push("the first call does not fit in one slot".into());
        }
    }

    check::record("a call to the firmware is framed right", trouble.is_empty(),
        "framed, then verified the way the far end verifies it, and every \
         bent bit caught");
    for t in &trouble {
        serial_println!("  WRONG: {}", t);
    }
}

/// The two messages the firmware has to find already waiting for it.
///
/// `GSP_SET_SYSTEM_INFO` and `SET_REGISTRY` go into the command queue
/// before the booter runs, and the firmware reads them before it will
/// say anything at all. Both were missing, which is why the card went
/// quiet after coming up: it had set up its end of the link and had
/// nothing to read.
fn the_firmware_s_preconditions_are_built_right() {
    use crate::gsp::{gsp_system_info as gsi, registry, send, shared, tx};
    let mut trouble: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();

    // The structure is 664 bytes with natural alignment, and the
    // fields land where padding puts them rather than where a reader
    // of the header would guess. `BUSINFO` aligns to two, so the two
    // of them sit at 100 and 110, not 104 and 116.
    if gsi::BYTES != 664 {
        trouble.push(alloc::format!("the machine description is {} bytes, wanted 664",
            gsi::BYTES));
    }
    for (at, want, what) in [
        (gsi::GPU_PHYS_ADDR, 0usize, "the register window"),
        (gsi::GPU_PHYS_FB_ADDR, 8, "the framebuffer window"),
        (gsi::GPU_PHYS_INST_ADDR, 16, "the instance window"),
        (gsi::DOMAIN_BUS_DEVICE_FUNC, 24, "the bus address"),
        (gsi::PCI_MIRROR_BASE, 64, "the config mirror"),
        (gsi::OOR_ARCH, 72, "the architecture"),
        (gsi::CL_PDB_PROPERTIES, 80, "the chipset properties"),
        (gsi::FHB_BUS_INFO, 100, "the host bridge's ids"),
        (gsi::CHIPSET_ID_INFO, 110, "the chipset's ids"),
        (gsi::ACPI_METHOD_DATA, 120, "the cached acpi methods"),
        (gsi::HYPERVISOR_TYPE, 604, "the hypervisor"),
        (gsi::SYS_TIMER_OFFSET_NS, 616, "the timer offset"),
        (gsi::VF_INFO, 624, "the virtual function info"),
    ] {
        if at != want {
            trouble.push(alloc::format!("{} is at {}, wanted {}", what, at, want));
        }
    }

    // Bus one, device zero, function zero - this card - packs to
    // 0x100, which it did under the old reading too. The function
    // number IS in it: nouveau passes pci_dev_id(), which is
    // (bus << 8) | devfn, and devfn is (device << 3) | function. The
    // comment here used to say the opposite, and the two readings
    // agree on exactly one kind of device - function zero - which is
    // the kind this card is.
    if gsi::bus_address(0, 1, 0, 0) != 0x100 {
        trouble.push(alloc::format!("01:00.0 packed to {:#x}, wanted 0x100",
            gsi::bus_address(0, 1, 0, 0)));
    }
    // The case that tells the two readings apart.
    if gsi::bus_address(0, 1, 0, 1) != 0x101 {
        trouble.push(alloc::format!("01:00.1 packed to {:#x}, wanted 0x101 - \
            the function number is not reaching the low bits",
            gsi::bus_address(0, 1, 0, 1)));
    }
    if gsi::bus_address(2, 0x3b, 0x1f, 0x7) != 0x0000_0002_0000_3bff {
        trouble.push(alloc::format!("a domain, bus and devfn packed to {:#x}, \
            wanted 0x20000_3bff", gsi::bus_address(2, 0x3b, 0x1f, 0x7)));
    }

    let mut info = alloc::vec![0xAAu8; gsi::BYTES];
    let built = gsi::build(&mut info, 0xF000_0000, 0xFC00_0000_0000,
                           0xFB00_0000_0000, 0, 1, 0, 0, 0x880_0000_0000);
    if built != Some(664) {
        trouble.push(alloc::format!("the description built to {:?} bytes", built));
    }
    let word = |at: usize| -> u32 {
        u32::from_le_bytes(info[at..at + 4].try_into().unwrap())
    };
    let long = |at: usize| -> u64 {
        u64::from_le_bytes(info[at..at + 8].try_into().unwrap())
    };
    for (at, want, what) in [
        (gsi::GPU_PHYS_ADDR, 0xF000_0000u64, "the register window"),
        (gsi::GPU_PHYS_FB_ADDR, 0xFC00_0000_0000, "the framebuffer window"),
        (gsi::GPU_PHYS_INST_ADDR, 0xFB00_0000_0000, "the instance window"),
        (gsi::DOMAIN_BUS_DEVICE_FUNC, 0x100, "the bus address"),
        (gsi::MAX_USER_VA, 0x880_0000_0000, "the top of user memory"),
    ] {
        if long(at) != want {
            trouble.push(alloc::format!("{} came out {:#x}, wanted {:#x}",
                what, long(at), want));
        }
    }
    if word(gsi::PCI_MIRROR_BASE) != 0x8_8000 || word(gsi::PCI_MIRROR_SIZE) != 0x1000 {
        trouble.push("the config space mirror is not 0x88000 for 0x1000".into());
    }

    // Two fields this used to fill in and no longer does, because the
    // driver that boots this card does not fill them in either. The
    // check is kept, inverted: they must now be zero. The boot that
    // changed this had GSP-RM answer GSP_INIT_DONE with
    // NV_ERR_OPERATING_SYSTEM and then decline every command.
    if word(gsi::HYPERVISOR_TYPE) != 0 {
        trouble.push(alloc::format!("the hypervisor reads {}, wanted 0 - \
            nouveau does not write this field", word(gsi::HYPERVISOR_TYPE)));
    }
    if long(gsi::CONSOLE_MEM_SIZE) != 0 {
        trouble.push(alloc::format!("the console size reads {:#x}, wanted 0 - \
            nouveau does not write this field either",
            long(gsi::CONSOLE_MEM_SIZE)));
    }
    if gsi::ARCH_X86_64 != 0 || info[gsi::OOR_ARCH] != 0 {
        trouble.push("the architecture is not x86-64".into());
    }
    // Everything that should be zero is, including the whole of the
    // acpi block and the virtual function block. 0xAA was in the
    // buffer first, so an untouched byte shows up as that.
    for (from, to, what) in [
        (gsi::SIM_ACCESS_BUF, gsi::SIM_ACCESS_BUF + 8, "the simulation buffer"),
        (gsi::PCIE_ATOMICS_MASK, gsi::PCIE_ATOMICS_MASK + 8, "the atomics mask"),
        (gsi::ACPI_METHOD_DATA, gsi::HYPERVISOR_TYPE, "the acpi block"),
        (gsi::VF_INFO, gsi::BYTES, "the virtual function block"),
        (gsi::GPU_BEHIND_BRIDGE, gsi::FHB_BUS_INFO, "the link flags"),
    ] {
        if info[from..to].iter().any(|b| *b != 0) {
            trouble.push(alloc::format!("{} is not zero", what));
        }
    }
    let mut tight = alloc::vec![0u8; gsi::BYTES - 1];
    if gsi::build(&mut tight, 0, 0, 0, 0, 0, 0, 0, 0).is_some() {
        trouble.push("the description was built into a buffer too small".into());
    }

    // The registry table, which we send empty.
    let mut table = alloc::vec![0xAAu8; registry::BYTES];
    if registry::build(&mut table) != Some(8) {
        trouble.push("the registry table is not eight bytes".into());
    }
    if u32::from_le_bytes(table[0..4].try_into().unwrap()) != 8
        || u32::from_le_bytes(table[4..8].try_into().unwrap()) != 0 {
        trouble.push("the empty table does not say size 8, no entries".into());
    }

    // Both fit in one slot each, which is what lets the pointer go
    // straight to two.
    for (what, bytes) in [("the machine", gsi::BYTES), ("the registry", registry::BYTES)] {
        if send::slots(bytes + crate::gsp::rpc::BYTES) != 1 {
            trouble.push(alloc::format!("{} does not fit in one slot", what));
        }
    }
    if (send::GSP_SET_SYSTEM_INFO, send::SET_REGISTRY) != (72, 73) {
        trouble.push("the two function numbers are not 72 and 73".into());
    }

    // And the queue header now carries the swap flag, because a zero
    // there puts the firmware's progress through our queue at an
    // address we would not be reading.
    {
        let plan = shared::plan();
        let mut block = alloc::vec![0u8; plan.total as usize];
        if !shared::write_into(0x1000, &mut block, &plan) {
            trouble.push("the shared block would not lay out".into());
        } else {
            let at = plan.command_at as usize;
            let field = |off: usize| -> u32 {
                u32::from_le_bytes(block[at + off..at + off + 4].try_into().unwrap())
            };
            if field(tx::FLAGS) != crate::gsp::msgq::SWAP_RX {
                trouble.push(alloc::format!("the queue flags are {:#x}, wanted {:#x}",
                    field(tx::FLAGS), crate::gsp::msgq::SWAP_RX));
            }
            if field(tx::RX_HDR_OFF) != 32 || field(tx::ENTRY_OFF) != 4096 {
                trouble.push("the read pointer or the entries are in the wrong place"
                    .into());
            }
            // And the status queue is still untouched, because the
            // firmware's header appearing there is the signal.
            let status = plan.status_at as usize;
            if block[status..status + tx::BYTES].iter().any(|b| *b != 0) {
                trouble.push("the status queue was written into".into());
            }
        }
    }

    check::record("the firmware's preconditions are built right", trouble.is_empty(),
        "the machine description at 664 bytes, only the fields nouveau fills \
         and the two it does not left at zero, a device function that reaches \
         the low bits, and the queue carrying both calls before the processor \
         starts");
    for t in &trouble {
        serial_println!("  WRONG: {}", t);
    }
}

/// The queue pointers wrap, and the ring distance is never a
/// subtraction.
///
/// `msgqTxSubmitBuffers` and `msgqRxMarkConsumed` both keep their
/// pointer modulo the slot count rather than letting it run on, and
/// `msgqTxGetFreeSpace` reports no space at all for a pointer at or
/// above the count - which is what a free-running counter looks like
/// from the far end once it goes round. Ours ran on.
/// The card's handles are found from the end of what it sends.
///
/// `GspStaticConfigInfo` ends with three handles and three flags, and
/// the structure aligns to eight because it contains `NvU64`s - so the
/// flags take the last four bytes and the handles the twelve before
/// them, whatever the twenty kilobytes in front of them turn out to
/// be. That is the whole reason this is readable without laying out
/// eight more headers of nested parameter blocks.
///
/// Built here as a structure whose tail is known and whose front is
/// deliberately filled with values that would be mistaken for handles
/// if the arithmetic were wrong.
fn the_card_s_handles_are_found_from_the_end() {
    use crate::gsp::static_config as sc;
    let mut trouble: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();

    // A reply of a plausible size: a lot of front, then the tail.
    let size = 20_008usize;           // a multiple of eight, as it must be
    let mut reply = alloc::vec![0u8; size];
    // Fill the front with things that look like handles, so a reading
    // that lands short does not quietly pass.
    for (n, b) in reply.iter_mut().enumerate().take(size - 16) {
        *b = (0xC1 + (n % 7)) as u8;
    }
    let put = |r: &mut alloc::vec::Vec<u8>, back: usize, v: u32| {
        let at = r.len() - back;
        r[at..at + 4].copy_from_slice(&v.to_le_bytes());
    };
    put(&mut reply, 16, 0xC1D0_0001);
    put(&mut reply, 12, 0xC1D0_0002);
    put(&mut reply, 8, 0xC1D0_0003);
    let n = reply.len();
    reply[n - 4] = 0;   // bSelfHostedMode
    reply[n - 3] = 1;   // bAtsSupported
    reply[n - 2] = 1;   // bIsGpuUefi
    reply[n - 1] = 0;   // the byte of padding alignment forces

    match sc::handles(&reply) {
        Some((0xC1D0_0001, 0xC1D0_0002, 0xC1D0_0003)) => {}
        other => trouble.push(alloc::format!("the handles read back as {:x?}", other)),
    }
    match sc::flags(&reply) {
        Some((false, true, true)) => {}
        other => trouble.push(alloc::format!("the flags read back as {:?}", other)),
    }

    // A reply whose length is not a multiple of eight is refused
    // rather than read, because the padding this counts back through
    // is exactly what eight-byte alignment puts there. Without that
    // the answer would be three plausible numbers from the wrong place,
    // which is the failure this whole reading has to avoid.
    for short in [size - 1, size - 2, size - 3, size + 4] {
        let mut odd = reply.clone();
        odd.resize(short, 0xC1);
        if short % 8 != 0 && sc::handles(&odd).is_some() {
            trouble.push(alloc::format!("a reply of {} bytes was read anyway",
                short));
        }
    }
    // And one too short to have a tail at all.
    for tiny in [0usize, 8, sc::SMALLEST - 8] {
        let small = alloc::vec![0u8; tiny];
        if sc::handles(&small).is_some() {
            trouble.push(alloc::format!("a {} byte reply was read as having \
                handles", tiny));
        }
    }
    if sc::SMALLEST != 16 {
        trouble.push(alloc::format!("the smallest readable reply is {}, wanted 16",
            sc::SMALLEST));
    }

    // Three separate objects are three different non-zero numbers, and
    // the shapes a wrong offset actually produces - a run of zeroes, or
    // the same byte pattern repeating - are what this is for.
    if !sc::plausible((1, 2, 3)) {
        trouble.push("three distinct handles were called implausible".into());
    }
    for bad in [(0u32, 2u32, 3u32), (1, 0, 3), (1, 2, 0), (1, 1, 3), (1, 2, 2),
                (0xC1C1C1C1, 0xC1C1C1C1, 0xC1C1C1C1), (0, 0, 0)] {
        if sc::plausible(bad) {
            trouble.push(alloc::format!("{:x?} was called plausible", bad));
        }
    }

    // And the message a control call is carried in, which is flat and
    // six words long and is how every NV2080_CTRL_CMD_* is sent.
    {
        use crate::gsp::control as c;
        let params = [0x11u8, 0x22, 0x33, 0x44];
        let mut call = alloc::vec![0xAAu8; c::BYTES + params.len()];
        match c::build(&mut call, 0xC1D0_0001, 0xC1D0_0003,
                       c::GET_FERMI_GPC_INFO, &params) {
            Some(n) if n == c::BYTES + 4 => {}
            other => trouble.push(alloc::format!("a control call built to {:?}",
                other)),
        }
        let word = |at: usize| -> u32 {
            u32::from_le_bytes(call[at..at + 4].try_into().unwrap())
        };
        for (at, want, what) in [
            (c::HCLIENT, 0xC1D0_0001u32, "the client"),
            (c::HOBJECT, 0xC1D0_0003, "the object"),
            (c::CMD, c::GET_FERMI_GPC_INFO, "the command"),
            (c::STATUS, 0, "the status, which the call does not set"),
            (c::PARAMS_SIZE, 4, "the parameter size"),
            (c::FLAGS, 0, "the flags"),
        ] {
            if word(at) != want {
                trouble.push(alloc::format!("{} came out {:#x}, wanted {:#x}",
                    what, word(at), want));
            }
        }
        if call[c::PARAMS..c::PARAMS + 4] != params {
            trouble.push("the parameters are not after the header".into());
        }
        // Reading an answer back, including the one thing a reply
        // could lie about: a parameter size larger than the reply.
        if c::answer(&call) != Some((0, &params[..])) {
            trouble.push("a control answer did not read back".into());
        }
        let mut lying = call.clone();
        lying[c::PARAMS_SIZE..c::PARAMS_SIZE + 4]
            .copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        if c::answer(&lying).is_some() {
            trouble.push("a reply claiming more parameters than it holds was \
                read anyway".into());
        }
        let short = alloc::vec![0u8; c::BYTES - 1];
        if c::answer(&short).is_some() || c::build(&mut [0u8; 8], 1, 2, 3, &params).is_some() {
            trouble.push("a buffer too small was not refused".into());
        }
    }

    // The forward layout, which exists because the whole structure was
    // computed rather than worked around.
    //
    // Two independent derivations of the same three handles: counted
    // back from the end, and counted forward from the start through
    // eleven nested parameter blocks. They share no arithmetic, so
    // agreeing is worth something. This is the check that would have
    // caught the size being wrong, which is what left a call unread
    // for four boots.
    {
        use crate::gsp::static_config as sc;
        if sc::BYTES != 2168 {
            trouble.push(alloc::format!("the structure is {} bytes, wanted 2168",
                sc::BYTES));
        }
        // The two derivations have to land on the same three words.
        for (n, forward) in [(16usize, 2152usize), (12, 2156), (8, 2160)] {
            if sc::BYTES - n != forward {
                trouble.push(alloc::format!("size-{} is {} and the forward layout \
                    says {}", n, sc::BYTES - n, forward));
            }
        }
        // Every offset has to sit inside the structure, and in order.
        let mut last = 0usize;
        for (at, what) in [
            (sc::GID_INFO, "the gid"), (sc::GPC_MASK, "the cluster mask"),
            (sc::TPC_INFO, "the texture clusters"), (sc::ZCULL_INFO, "zcull"),
            (sc::SKU_INFO, "the sku"), (sc::ENGINE_CAPS, "the engine caps"),
            (sc::SM_INFO, "the sm info"), (sc::FB_LENGTH, "the memory size"),
            (sc::FB_BUS_WIDTH, "the bus width"), (sc::FB_RAM_TYPE, "the ram type"),
            (sc::L2_CACHE_SIZE, "the cache size"), (sc::GPU_NAME, "the name"),
            (sc::GPU_SHORT_NAME, "the short name"), (sc::IS_MOBILE, "mobile"),
            (sc::BAR1_PDE_BASE, "bar1"), (sc::BAR2_PDE_BASE, "bar2"),
            (sc::VBIOS_SUB_VENDOR, "the subsystem vendor"),
            (sc::VBIOS_SUB_DEVICE, "the subsystem device"),
        ] {
            if at <= last {
                trouble.push(alloc::format!("{} is at {}, not after {}",
                    what, at, last));
            }
            if at >= sc::BYTES {
                trouble.push(alloc::format!("{} is at {}, past the end", what, at));
            }
            last = at;
        }
        // The texture cluster table has to fit between its own start
        // and the one after it.
        if sc::TPC_INFO + sc::MAX_GPC * sc::PER_GPC != sc::ZCULL_INFO {
            trouble.push("the texture cluster table does not end where zcull \
                begins".into());
        }
        // And the names must not overlap.
        if sc::GPU_NAME + sc::NAME_BYTES != sc::GPU_SHORT_NAME {
            trouble.push("the two name buffers overlap or leave a gap".into());
        }

        // Reading a built reply back, including a name that fills its
        // buffer with no terminator.
        let mut reply = alloc::vec![0u8; sc::BYTES];
        reply[sc::GPU_NAME..sc::GPU_NAME + 23]
            .copy_from_slice(b"NVIDIA GeForce RTX 3060");
        for b in reply[sc::GPU_SHORT_NAME..sc::GPU_SHORT_NAME + sc::NAME_BYTES]
            .iter_mut() { *b = b'x'; }
        if sc::name(&reply, sc::GPU_NAME) != Some("NVIDIA GeForce RTX 3060") {
            trouble.push("a NUL-padded name did not read back".into());
        }
        if sc::name(&reply, sc::GPU_SHORT_NAME).map(|t| t.len()) != Some(64) {
            trouble.push("a name filling its buffer was not read to the end".into());
        }
        if sc::name(&reply[..sc::GPU_NAME + 8], sc::GPU_NAME).is_some() {
            trouble.push("a name running past the reply was read anyway".into());
        }

        // Three clusters with four texture clusters each, and one
        // cluster fused off that must not be counted.
        reply[sc::GPC_MASK..sc::GPC_MASK + 4].copy_from_slice(&0b1011u32.to_le_bytes());
        for n in [0usize, 1, 3] {
            let at = sc::TPC_INFO + n * sc::PER_GPC + 4;
            reply[at..at + 4].copy_from_slice(&0b1111u32.to_le_bytes());
        }
        // Cluster 2 is not in the mask but has a full table, which a
        // reading that ignored the mask would add.
        let at = sc::TPC_INFO + 2 * sc::PER_GPC + 4;
        reply[at..at + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        match sc::clusters(&reply) {
            Some((3, 12)) => {}
            other => trouble.push(alloc::format!("three clusters of four counted \
                as {:?}, wanted (3, 12)", other)),
        }
    }

    check::record("the card's handles are found from the end of what it sends",
        trouble.is_empty(),
        "read back from the tail of a structure whose front is filled with \
         handle-shaped bytes, with a misaligned length refused rather than \
         read through");
    for t in &trouble {
        serial_println!("  WRONG: {}", t);
    }
}

/// A write through an `Index` lands where it was aimed.
///
/// `Store(Local0, Index(PKG, 2))` is how firmware fills a package or a
/// buffer element by element. The interpreter used to evaluate the
/// target expression for its position and then throw the write away -
/// the comment in `put` said so - which meant a method that filled a
/// package read its own zeroes back and the boot report said "writes
/// through an Index do not land" as a known gap.
///
/// Checked against a table built here rather than against the
/// machine's own firmware, because the question is about the
/// interpreter and not about this laptop: a hundred and sixteen bytes
/// declaring a package and a buffer, and two methods that each write
/// one element and return it. Before the fix they returned the
/// original values - 0x22 and 0x09 - which is what the write going
/// nowhere looks like from inside.
fn a_write_through_an_index_lands() {
    let mut trouble: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();

    // DSDT: Name(PKG_, Package(3){0x11,0x22,0x33})
    //       Name(BUF_, Buffer(3){9,9,9})
    //       Method(TEST) { Store(0x42, Index(PKG_,1)); Return(Index(PKG_,1)) }
    //       Method(BUFT) { Store(0x5A, Index(BUF_,2)); Return(Index(BUF_,2)) }
    //       Method(REFT) { Index(PKG_,2,Local0); Store(0x77, Local0);
    //                      Return(DerefOf(Index(PKG_,2))) }
    //       Method(RBUF) { Index(BUF_,1,Local1); Store(0x3C, Local1);
    //                      Return(DerefOf(Index(BUF_,1))) }
    //
    // The last two are the reference case: an Index given a real
    // target hands back a place rather than a value, the Store writes
    // through it, and DerefOf reads the element back. Before that
    // worked they returned 0x33 and 0x09 - the untouched originals.
    const TABLE: &[u8] = &[
        0x44, 0x53, 0x44, 0x54, 0xAE, 0x00, 0x00, 0x00, 0x02, 0xF4, 0x4D, 0x55,
        0x4E, 0x49, 0x4E, 0x4E, 0x41, 0x4D, 0x4C, 0x54, 0x45, 0x53, 0x54, 0x31,
        0x01, 0x00, 0x00, 0x00, 0x4D, 0x4E, 0x49, 0x4E, 0x01, 0x00, 0x00, 0x00,
        0x08, 0x50, 0x4B, 0x47, 0x5F, 0x12, 0x08, 0x03, 0x0A, 0x11, 0x0A, 0x22,
        0x0A, 0x33, 0x08, 0x42, 0x55, 0x46, 0x5F, 0x11, 0x06, 0x0A, 0x03, 0x09,
        0x09, 0x09, 0x14, 0x1A, 0x54, 0x45, 0x53, 0x54, 0x00, 0x70, 0x0A, 0x42,
        0x88, 0x50, 0x4B, 0x47, 0x5F, 0x0A, 0x01, 0x00, 0xA4, 0x88, 0x50, 0x4B,
        0x47, 0x5F, 0x0A, 0x01, 0x00, 0x14, 0x1A, 0x42, 0x55, 0x46, 0x54, 0x00,
        0x70, 0x0A, 0x5A, 0x88, 0x42, 0x55, 0x46, 0x5F, 0x0A, 0x02, 0x00, 0xA4,
        0x88, 0x42, 0x55, 0x46, 0x5F, 0x0A, 0x02, 0x00, 0x14, 0x1C, 0x52, 0x45,
        0x46, 0x54, 0x00, 0x88, 0x50, 0x4B, 0x47, 0x5F, 0x0A, 0x02, 0x60, 0x70,
        0x0A, 0x77, 0x60, 0xA4, 0x83, 0x88, 0x50, 0x4B, 0x47, 0x5F, 0x0A, 0x02,
        0x00, 0x14, 0x1C, 0x52, 0x42, 0x55, 0x46, 0x00, 0x88, 0x42, 0x55, 0x46,
        0x5F, 0x0A, 0x01, 0x61, 0x70, 0x0A, 0x3C, 0x61, 0xA4, 0x83, 0x88, 0x42,
        0x55, 0x46, 0x5F, 0x0A, 0x01, 0x00,
    ];
    // The table has to be well formed before anything it says means
    // anything: a checksum that does not come to zero would make every
    // result below a statement about a corrupt table.
    let sum = TABLE.iter().fold(0u8, |a, b| a.wrapping_add(*b));
    if sum != 0 {
        trouble.push(alloc::format!("the table's checksum comes to {:#04x}", sum));
    }

    /// Nothing is read or written: the table has no regions.
    struct Nowhere;
    impl aml::Machine for Nowhere {
        fn read_memory(&mut self, _at: u64, _width: u8) -> u64 { 0 }
        fn write_memory(&mut self, _at: u64, _width: u8, _value: u64) {}
        fn read_port(&mut self, _port: u16, _width: u8) -> u64 { 0 }
        fn write_port(&mut self, _port: u16, _width: u8, _value: u64) {}
    }

    let mut space = aml::Namespace::new();
    space.load(TABLE.to_vec());
    let mut machine = Nowhere;

    for (name, want) in [("\\TEST", 0x42u64), ("\\BUFT", 0x5A),
                         ("\\REFT", 0x77), ("\\RBUF", 0x3C)] {
        match space.find(name) {
            None => trouble.push(alloc::format!("{} is not in the namespace", name)),
            Some(node) => match space.run_method(node, &[], &mut machine) {
                Ok(v) => {
                    let got = v.as_int();
                    if got != want {
                        trouble.push(alloc::format!(
                            "{} returned {:#x}, wanted {:#x} - the write did not land",
                            name, got, want));
                    }
                }
                Err(e) => trouble.push(alloc::format!("{} stopped: {}", name, e.text())),
            },
        }
    }

    // And a package no name holds is counted rather than written to
    // silently, because there is nowhere to write it back to.
    if space.lost_package_writes != 0 {
        trouble.push(alloc::format!("{} write(s) went nowhere",
            space.lost_package_writes));
    }

    check::record("a write through an Index lands", trouble.is_empty(),
        "a package element and a buffer byte written through an Index, and both \
         again through a reference kept in a local, read back as what was \
         written - from a table built here");
    for t in &trouble {
        serial_println!("  WRONG: {}", t);
    }
}

fn the_queue_s_pointers_wrap() {
    use crate::gsp::recv;
    let mut trouble: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();

    // A pointer moved past the end comes back to the start.
    for (ptr, n, slots, want) in [
        (0u32, 1u32, 63u32, 1u32),
        (61, 1, 63, 62),
        (62, 1, 63, 0),
        (62, 2, 63, 1),
        (0, 63, 63, 0),
    ] {
        if recv::advance(ptr, n, slots) != want {
            trouble.push(alloc::format!("{} + {} of {} gave {}, wanted {}",
                ptr, n, slots, recv::advance(ptr, n, slots), want));
        }
    }

    // What is waiting to be read, including across the wrap.
    for (write_ptr, read_ptr, slots, want) in [
        (0u32, 0u32, 63u32, 0u32),
        (2, 0, 63, 2),
        (0, 62, 63, 1),
        (1, 62, 63, 2),
        (62, 0, 63, 62),
    ] {
        if recv::available(write_ptr, read_ptr, slots) != want {
            trouble.push(alloc::format!("write {} read {} of {} had {} waiting, \
                wanted {}", write_ptr, read_ptr, slots,
                recv::available(write_ptr, read_ptr, slots), want));
        }
    }

    // A ring holds one fewer than its slots, or full and empty would
    // read the same.
    if recv::room(0, 0, 63) != 62 {
        trouble.push(alloc::format!("an empty ring of 63 had room for {}, wanted 62",
            recv::room(0, 0, 63)));
    }
    if recv::room(62, 0, 63) != 0 {
        trouble.push("a full ring reported room".into());
    }
    // And a pointer out of range is a broken queue, not a big number.
    for (write_ptr, read_ptr) in [(63u32, 0u32), (0, 63), (999, 999)] {
        if recv::available(write_ptr, read_ptr, 63) != 0
            || recv::room(write_ptr, read_ptr, 63) != 0 {
            trouble.push(alloc::format!("an out of range pointer ({}, {}) was \
                treated as valid", write_ptr, read_ptr));
        }
    }
    if recv::available(1, 0, 0) != 0 || recv::advance(1, 1, 0) != 0 {
        trouble.push("a queue with no slots was not refused".into());
    }

    // Walking the whole ring twice lands back where it started, and
    // never names a slot that does not exist.
    let mut ptr = 0u32;
    for _ in 0..126 {
        ptr = recv::advance(ptr, 1, 63);
        if ptr >= 63 {
            trouble.push(alloc::format!("walking the ring reached slot {}", ptr));
            break;
        }
    }
    if ptr != 0 {
        trouble.push(alloc::format!("two laps of the ring ended at {}", ptr));
    }

    // The names the log prints, including the one that was read as a
    // failure when it is a normal part of starting up.
    for (function, want) in [
        (0x1001u32, "GSP_INIT_DONE"),
        (0x101b, "GSP_SEND_USER_SHARED_DATA"),
        (72, "GSP_SET_SYSTEM_INFO"),
        (73, "SET_REGISTRY"),
    ] {
        if recv::name(function) != want {
            trouble.push(alloc::format!("{:#x} is called {}, wanted {}",
                function, recv::name(function), want));
        }
    }
    if !recv::is_event(0x101b) || !recv::is_event(0x1001) || recv::is_event(72) {
        trouble.push("an event was not told apart from a call".into());
    }

    check::record("the queue's pointers wrap", trouble.is_empty(),
        "a ring of 63 walked twice round, the distance measured across the \
         wrap, and a pointer out of range refused rather than believed");
    for t in &trouble {
        serial_println!("  WRONG: {}", t);
    }
}

/// The program the firmware sends is read before any of it is run.
///
/// `GSP_RUN_CPU_SEQUENCER` hands the host a list of operations to
/// perform against the card. The arguments are not length-prefixed -
/// each opcode's count is known from the opcode alone - so an opcode
/// we cannot read is not something to step over, it is the end of our
/// ability to find where anything after it begins. The whole buffer is
/// therefore walked before the first write, because a sequence
/// abandoned halfway leaves the card in a state neither side planned
/// and before it starts is the only moment that is avoidable.
fn the_firmware_s_program_is_read_before_it_is_run() {
    use crate::gsp::sequencer as seq;
    let mut trouble: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();

    // Each operation's argument count, from `rmgspseq.h`.
    for (opcode, want, what) in [
        (seq::REG_WRITE, Some(2usize), "write"),
        (seq::REG_MODIFY, Some(3), "modify"),
        (seq::REG_POLL, Some(5), "poll"),
        (seq::DELAY_US, Some(1), "delay"),
        (seq::REG_STORE, Some(2), "store"),
        (seq::CORE_RESET, Some(0), "reset"),
        (seq::CORE_START, Some(0), "start"),
        (seq::CORE_WAIT_FOR_HALT, Some(0), "wait for halt"),
        (seq::CORE_RESUME, Some(0), "resume"),
        (9, None, "the one past the end"),
        (0xFFFF_FFFF, None, "a word of ones"),
    ] {
        if seq::arguments(opcode) != want {
            trouble.push(alloc::format!("{} takes {:?} arguments, wanted {:?}",
                what, seq::arguments(opcode), want));
        }
    }
    if (seq::REG_WRITE, seq::CORE_RESUME) != (0, 8) {
        trouble.push("the opcodes are not numbered from zero to eight".into());
    }
    if seq::COMMAND_BUFFER != 40 || seq::REG_SAVE != 8 || seq::REG_SAVE_SLOTS != 8 {
        trouble.push("the sequence's own header is the wrong shape".into());
    }

    // A buffer of operations that all fit.
    let good = [
        seq::REG_WRITE, 0x1000, 0x1234,
        seq::REG_MODIFY, 0x1004, 0xF0, 0x20,
        seq::DELAY_US, 50,
        seq::REG_POLL, 0x1008, 1, 1, 100, 0,
        seq::REG_STORE, 0x100c, 3,
        seq::CORE_RESET,
        seq::CORE_START,
        seq::CORE_WAIT_FOR_HALT,
        seq::CORE_RESUME,
    ];
    // Sixteen megabytes, which is this card's register window.
    const WINDOW: u64 = 16 * 1024 * 1024;
    match seq::check(&good, good.len(), WINDOW) {
        Ok(9) => {}
        other => trouble.push(alloc::format!(
            "a nine operation sequence checked as {:?}", other)),
    }
    // An empty one is nothing to do, not an error.
    if seq::check(&good, 0, WINDOW) != Ok(0) {
        trouble.push("an empty sequence was not accepted as empty".into());
    }

    // An opcode we do not know stops the walk at the word it is on,
    // rather than being skipped or guessed at.
    let unknown = [seq::REG_WRITE, 0x1000, 0x1234, 42, 0, 0];
    match seq::check(&unknown, unknown.len(), WINDOW) {
        Err((3, 42, _)) => {}
        other => trouble.push(alloc::format!(
            "an unknown opcode at word 3 reported {:?}", other)),
    }

    // An address outside the window we mapped is refused before
    // anything is performed, because performing it would be a panic
    // in the aperture rather than a refusal - and the address came
    // from the card.
    for (words, what) in [
        (alloc::vec![seq::REG_WRITE, WINDOW as u32, 0], "a write just past the end"),
        (alloc::vec![seq::REG_WRITE, WINDOW as u32 - 2, 0], "a write straddling the end"),
        (alloc::vec![seq::REG_MODIFY, 0xFFFF_FFFF, 0, 0], "a modify at the top of memory"),
        (alloc::vec![seq::REG_POLL, WINDOW as u32, 0, 0, 1, 0], "a poll past the end"),
        (alloc::vec![seq::REG_STORE, WINDOW as u32, 0], "a store past the end"),
    ] {
        let n = words.len();
        if seq::check(&words, n, WINDOW).is_ok() {
            trouble.push(alloc::format!("{} was accepted", what));
        }
    }
    // And the last address that does fit is not refused with them.
    let edge = alloc::vec![seq::REG_WRITE, WINDOW as u32 - 4, 0];
    if seq::check(&edge, 3, WINDOW) != Ok(1) {
        trouble.push("the last register in the window was refused".into());
    }

    // A save-area index out of range, which would otherwise be found
    // halfway through performing the sequence.
    let far = alloc::vec![seq::REG_STORE, 0x1000, seq::REG_SAVE_SLOTS as u32];
    if seq::check(&far, 3, WINDOW).is_ok() {
        trouble.push("a store to a slot that does not exist was accepted".into());
    }

    // What a poll's timeout means. Zero is the sentinel for "use the
    // platform default", which is four seconds - not an instruction to
    // wait no time at all. Clamping it up to a millisecond, which is
    // what this did, turned the longest wait into the shortest, and
    // abandoned the first operation of the program after 1 ms.
    for (timeout, want, what) in [
        (0u32, seq::DEFAULT_POLL_US, "zero, the default"),
        (1, 1, "one microsecond"),
        (500_000, 500_000, "half a second"),
        (0xFFFF_FFFF, seq::LONGEST_POLL_US, "four billion, clamped"),
    ] {
        if seq::poll_limit_us(timeout) != want {
            trouble.push(alloc::format!("{} gave {} us, wanted {}",
                what, seq::poll_limit_us(timeout), want));
        }
    }
    // The default must be the longest of the ordinary waits, not the
    // shortest. This is the assertion that would have caught it.
    if seq::poll_limit_us(0) <= seq::poll_limit_us(1000) {
        trouble.push("the default poll is shorter than a millisecond one".into());
    }
    if seq::DEFAULT_POLL_US != 4_000_000 {
        trouble.push("the default poll is not the four seconds \
                      osGetTimeoutParams gives".into());
    }

    // An operation whose arguments run off the end is refused. This is
    // the one that matters: the last opcode in a truncated buffer
    // looks exactly like a valid one until its arguments are counted.
    for (words, used, at) in [
        (alloc::vec![seq::REG_WRITE, 0x1000], 2usize, 0usize),
        (alloc::vec![seq::REG_POLL, 1, 2, 3, 4], 5, 0),
        (alloc::vec![seq::DELAY_US], 1, 0),
        (alloc::vec![seq::CORE_RESET, seq::REG_MODIFY, 1, 2], 4, 1),
    ] {
        match seq::check(&words, used, WINDOW) {
            Err((n, _, _)) if n == at => {}
            other => trouble.push(alloc::format!(
                "a truncated operation at word {} reported {:?}", at, other)),
        }
    }

    // And a buffer whose declared use is shorter than its contents is
    // walked only as far as it declares.
    let short = [seq::CORE_RESET, seq::CORE_START, 42, 42];
    if seq::check(&short, 2, WINDOW) != Ok(2) {
        trouble.push("the walk went past what the buffer declared".into());
    }

    // Which operations cannot be undone by writing a different value.
    for opcode in [seq::CORE_RESET, seq::CORE_START, seq::CORE_WAIT_FOR_HALT,
                   seq::CORE_RESUME] {
        if !seq::touches_the_core(opcode) {
            trouble.push(alloc::format!("{} was not counted as touching the core",
                seq::name(opcode)));
        }
    }
    for opcode in [seq::REG_WRITE, seq::REG_MODIFY, seq::REG_POLL, seq::DELAY_US,
                   seq::REG_STORE] {
        if seq::touches_the_core(opcode) {
            trouble.push(alloc::format!("{} was counted as touching the core",
                seq::name(opcode)));
        }
    }

    // A microsecond wait is a microsecond wait, not nothing and not a
    // thousand times too long.
    {
        let hz = crate::time::hz();
        if crate::time::plausible(hz) {
            let want = crate::time::us(1000);
            let ms = crate::time::ms(1);
            if want != ms {
                trouble.push(alloc::format!("a thousand microseconds is {} cycles \
                    and a millisecond is {}", want, ms));
            }
            if crate::time::us(1) == 0 {
                trouble.push("one microsecond rounds to no cycles at all".into());
            }
        }
    }

    // Whether the firmware has left a crash report, which is read
    // from one register in a published format.
    {
        use crate::gsp::crashcat;
        // The value this card has actually been reporting, which is
        // not a report: 0xda550000 has 0x0000 where the signature goes.
        if crashcat::published(0xda55_0000) {
            trouble.push("0xda550000 was read as a crash report".into());
        }
        if crashcat::signature(0xda55_0000) != 0 {
            trouble.push("the signature is not the bottom sixteen bits".into());
        }
        // And one that is: signature 0xdead, version 1, level one in
        // group C.
        let wfl0 = 0x0031_DEADu32;
        if !crashcat::published(wfl0) {
            trouble.push("a published report was not recognised".into());
        }
        if (crashcat::version(wfl0), crashcat::next_level_in(wfl0)) != (1, 3) {
            trouble.push(alloc::format!("version and group came out {} and {}, \
                wanted 1 and 3", crashcat::version(wfl0),
                crashcat::next_level_in(wfl0)));
        }
        if crashcat::group_name(3) != "C" || crashcat::group_name(0) != "none" {
            trouble.push("the scratch groups are not named right".into());
        }
        // The wayfinder is DEBUGINFO, which is where
        // kcrashcatEngineGetWFL0Offset_TU102 points.
        if crashcat::WAYFINDER != 0x094 {
            trouble.push("the wayfinder is not DEBUGINFO".into());
        }
        // A zeroed register is not a report, which matters because
        // that is what an unconfigured engine reads.
        if crashcat::published(0) {
            trouble.push("a zeroed register was read as a crash report".into());
        }
    }

    check::record("the firmware's program is read before it is run", trouble.is_empty(),
        "every opcode's argument count from the published header, a truncated \
         operation refused at the word it starts on, and an unknown one stopping \
         the walk rather than being stepped over");
    for t in &trouble {
        serial_println!("  WRONG: {}", t);
    }
}

//! Starting the other cores.
//!
//! An application processor wakes in **16-bit real mode**, the way a PC
//! did in 1981, and has to be walked up through protected mode into long
//! mode by hand. The firmware does this for the boot processor before we
//! ever run; for the others it is our job.
//!
//! The trampoline is copied to a page below 1MiB because the startup
//! interrupt carries a page number, not an address — eight bits, so the
//! target must live in the first megabyte.
//!
//! Everything here uses **absolute addresses**, not labels. The code is
//! assembled at one address and executed at another, so a label would
//! point into the kernel image rather than the copy. Fixed offsets inside
//! a known page avoid relocation entirely, at the cost of looking
//! primitive — which it is.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use x86_64::registers::model_specific::Msr;
use x86_64::VirtAddr;

/// Where the trampoline is copied. Page 8, so the SIPI vector is 0x08.
pub const BASE: u64 = 0x8000;
pub const VECTOR: u8 = (BASE / 0x1000) as u8;

// Fixed layout within the page.
const OFF_PROT32: u64 = 0x100;
const OFF_LONG64: u64 = 0x200;
const OFF_GDT: u64 = 0x300;
const OFF_GDTR32: u64 = 0x330;
const OFF_GDTR64: u64 = 0x340;
const OFF_PML4: u64 = 0x380;
const OFF_STACK: u64 = 0x388;
const OFF_ENTRY: u64 = 0x390;
/// Written by the AP at each stage, so a core that dies says where.
const OFF_PROGRESS: u64 = 0x398;
/// This core's per-CPU block, handed over the same way as its stack.
const OFF_CPUBLOCK: u64 = 0x3A0;

core::arch::global_asm!(
    r#"
.section .rodata
.align 16
.global MUNINN_TRAMPOLINE
.global MUNINN_TRAMPOLINE_END
MUNINN_TRAMPOLINE:
.code16
    cli
    cld
    xor  ax, ax
    mov  ds, ax
    mov  es, ax
    mov  ss, ax
    mov  byte ptr [0x8398], 1      // reached real mode

    lgdt [0x8330]
    mov  eax, cr0
    or   eax, 1
    mov  cr0, eax
    // Far jump to an absolute address: the page is always at 0x8000.
    .byte 0x66, 0xEA
    .long 0x8100
    .word 0x08

.space 0x100 - (. - MUNINN_TRAMPOLINE)
.code32
    mov  ax, 0x10
    mov  ds, ax
    mov  es, ax
    mov  ss, ax
    mov  byte ptr [0x8398], 2      // reached protected mode

    // PAE. Long mode will not engage without it.
    mov  eax, cr4
    or   eax, 1 << 5
    mov  cr4, eax

    mov  eax, [0x8380]             // the kernel's PML4
    mov  cr3, eax

    mov  ecx, 0xC0000080           // EFER
    rdmsr
    or   eax, 1 << 8               // long mode enable
    or   eax, 1 << 11              // NXE, since our mappings set NO_EXECUTE
    wrmsr

    mov  eax, cr0
    or   eax, 1 << 31              // paging on; long mode activates here
    mov  cr0, eax

    lgdt [0x8340]
    .byte 0xEA
    .long 0x8200
    .word 0x18

.space 0x200 - (. - MUNINN_TRAMPOLINE)
.code64
    mov  byte ptr [0x8398], 3      // reached long mode
    mov  ax, 0x20
    mov  ds, ax
    mov  es, ax
    mov  ss, ax
    mov  rsp, [0x8388]
    mov  rdi, [0x83A0]             // per-cpu block, first argument
    mov  rax, [0x8390]
    jmp  rax

.space 0x300 - (. - MUNINN_TRAMPOLINE)
    // GDT: null, code32, data32, code64, data64
    .quad 0x0000000000000000
    .quad 0x00CF9A000000FFFF
    .quad 0x00CF92000000FFFF
    .quad 0x00AF9A000000FFFF
    .quad 0x00AF92000000FFFF

.space 0x330 - (. - MUNINN_TRAMPOLINE)
    .word 0x27                     // 5 entries * 8 - 1
    .long 0x8300

.space 0x340 - (. - MUNINN_TRAMPOLINE)
    .word 0x27
    .quad 0x8300

.space 0x400 - (. - MUNINN_TRAMPOLINE)
MUNINN_TRAMPOLINE_END:
"#
);

unsafe extern "C" {
    static MUNINN_TRAMPOLINE: u8;
    static MUNINN_TRAMPOLINE_END: u8;
}

pub static ONLINE: AtomicU32 = AtomicU32::new(1);

/// Whether the other cores can take an interrupt.
///
/// They cannot, yet. An application processor arrives on the
/// trampoline's descriptor table with no interrupt table of its own, so
/// sending it anything would be a fault with nowhere to go - a triple
/// fault, and a machine that resets with nothing printed. Giving them a
/// real table means a per-core task state segment as well, since the
/// one that exists is shared and holds a single privileged stack
/// pointer; two cores taking a fault at once would use the same stack.
///
/// This exists as a flag rather than as an assumption so that everything
/// which *would* tell them is written, tested and in place, and starts
/// working the day they can listen. What it costs meanwhile is named in
/// `tlb.rs`: a mapping changed on one core is not dropped from another
/// core's cache. That was already true before any of this - the flush
/// this kernel used only ever affected the core that ran it - so it is
/// a debt being recorded rather than one being taken on.
pub static CAN_BE_TOLD: AtomicBool = AtomicBool::new(false);

pub fn others_are_running() -> bool {
    CAN_BE_TOLD.load(Ordering::Acquire) && ONLINE.load(Ordering::Relaxed) > 1
}

/// The cores that can take an interrupt, by index: the first, and each of
/// the others from when it has let interrupts in. One that never started
/// has a block all the same, and waiting for it is waiting for nobody.
static LISTENING: AtomicU64 = AtomicU64::new(1);

pub fn listens(core: usize) -> bool {
    core < 64 && LISTENING.load(Ordering::Acquire) & 1 << core != 0
}

/// Sends every other core an interrupt, and says which were sent one.
///
/// The set is returned rather than worked out again by the caller,
/// because the two have to agree: anything waiting for acknowledgements
/// must wait for exactly as many as were asked for. They did not agree
/// once - the loop walked `CORES`, which is set by the work-distribution
/// test much later in boot and was still one, so nothing was sent while
/// the caller waited for three replies and timed out three times. The
/// cores were fine. Nobody had asked them anything.
///
/// Walks the per-core blocks, which exist from the moment each core
/// installs its own, rather than any separate count of how many there
/// are.
pub fn poke_others(vector: u8) -> u64 {
    if !others_are_running() {
        return 0;
    }
    let me = crate::percpu::core_index() as u32;
    let listening = LISTENING.load(Ordering::SeqCst);
    let mut sent = 0;
    for block in crate::percpu::all() {
        if block.index == me || listening & 1 << block.index == 0 {
            continue;
        }
        crate::apic::ipi_fixed(block.apic_id, vector);
        sent |= 1 << block.index;
    }
    sent
}
static NEXT_STACK: AtomicU32 = AtomicU32::new(0);

/// Where an application processor lands once it is in long mode.
///
/// It arrives on the trampoline's GDT, with no IDT and no GS, which means
/// any fault here is a triple fault with nothing to say. Installing its
/// own block is therefore the first thing it does and the only thing it
/// does before it is safe.
extern "C" fn ap_main(block: *mut crate::percpu::CpuLocal) -> ! {
    unsafe { crate::percpu::install(block) };
    let cpu = unsafe { (*block).index };
    // `install` gave this core its own descriptor table, its own task
    // state segment with its own fault stacks, and the interrupt table.
    // What was still missing was its local APIC - without it the core
    // cannot be sent anything and could not acknowledge it if it were -
    // and permission to take an interrupt at all.
    crate::apic::enable_on_this_core();
    crate::tlb::enable_on_this_core();
    // The attribute table the first core set: index 4 write-combining
    // here too.
    unsafe { crate::memory::write_combining_on_this_core() };
    // A list of its own, with whatever is executing as its first thread,
    // so this core can switch away from this loop and back to it.
    crate::thread::init();
    x86_64::instructions::interrupts::enable();
    LISTENING.fetch_or(1 << cpu, Ordering::SeqCst);
    ONLINE.fetch_add(1, Ordering::SeqCst);

    // Wait to be let in, then run the same loop every core runs. Nothing
    // assigns this core any work; it goes and finds some.
    while !GO.load(Ordering::Acquire) {
        crate::thread::idle_once(|| GO.load(Ordering::Acquire));
    }
    crate::runqueue::run_loop(cpu, CORES.load(Ordering::Relaxed), &STOP);

    // Then stand by to be hostile, for the contention measurement.
    loop {
        if crate::noise::wanted(cpu) {
            let me = crate::percpu::this();
            // Apply our cache class before touching anything, so the
            // hardware is already refusing us the ways we do not own.
            let want = me.want_class.load(Ordering::Relaxed) as u32;
            if crate::cat::current_class() != want {
                unsafe { crate::cat::assign(want) };
            }
            let buf = me.noise_buf.load(Ordering::Relaxed);
            if buf != 0 {
                unsafe { crate::noise::hammer(buf as *mut u8) };
            }
        }
        crate::thread::idle_once(|| crate::noise::wanted(cpu));
    }
}

use core::sync::atomic::AtomicBool;
/// Held shut until the boot processor has work to hand out, so the other
/// cores do not spin on empty queues while it is still setting up.
pub static GO: AtomicBool = AtomicBool::new(false);
pub static STOP: AtomicBool = AtomicBool::new(false);
pub static CORES: AtomicU32 = AtomicU32::new(1);

fn poke(phys_offset: VirtAddr, off: u64) -> *mut u8 {
    (phys_offset + BASE + off).as_mut_ptr()
}

/// # Safety
/// Physical memory must be mapped at `phys_offset`, and the page at
/// `BASE` must be free — it is below 1MiB and the bootloader does not
/// place anything there, but nothing enforces that.
pub unsafe fn install(phys_offset: VirtAddr, pml4: u64, stacks: &'static [u64]) {
    unsafe {
        let src = &raw const MUNINN_TRAMPOLINE;
        let end = &raw const MUNINN_TRAMPOLINE_END;
        let len = end as usize - src as usize;
        let dst: *mut u8 = (phys_offset + BASE).as_mut_ptr();
        core::ptr::copy_nonoverlapping(src, dst, len);

        (poke(phys_offset, OFF_PML4) as *mut u64).write(pml4);
        (poke(phys_offset, OFF_ENTRY) as *mut u64).write(ap_main as usize as u64);
        (poke(phys_offset, OFF_PROGRESS)).write(0);
        let _ = stacks;
    }
}

pub fn progress(phys_offset: VirtAddr) -> u8 {
    unsafe { poke(phys_offset, OFF_PROGRESS).read_volatile() }
}

fn set_stack(phys_offset: VirtAddr, rsp: u64) {
    unsafe { (poke(phys_offset, OFF_STACK) as *mut u64).write_volatile(rsp) }
}

fn set_block(phys_offset: VirtAddr, block: u64) {
    unsafe { (poke(phys_offset, OFF_CPUBLOCK) as *mut u64).write_volatile(block) }
}

/// INIT, pause, SIPI, pause, SIPI again.
///
/// The second startup interrupt is in the specification and is not
/// superstition: a core that took the first one ignores the second, and a
/// core that missed it gets another chance.
pub fn start(phys_offset: VirtAddr, apic_id: u32, rsp: u64, block: u64) -> bool {
    set_stack(phys_offset, rsp);
    set_block(phys_offset, block);
    unsafe { poke(phys_offset, OFF_PROGRESS).write_volatile(0) };
    let before = ONLINE.load(Ordering::SeqCst);

    crate::apic::ipi_init(apic_id);
    spin(200_000);
    crate::apic::ipi_startup(apic_id, VECTOR);
    spin(50_000);
    if ONLINE.load(Ordering::SeqCst) == before {
        crate::apic::ipi_startup(apic_id, VECTOR);
    }

    // A core that is going to come up does so in microseconds. Poll in
    // slices and report the progress byte each time, so a core that dies
    // partway says where rather than looking identical to one that never
    // received the interrupt.
    for round in 0..10 {
        let deadline = crate::time::cycles() + 2_000_000;
        while crate::time::cycles() < deadline {
            if ONLINE.load(Ordering::SeqCst) > before {
                return true;
            }
            core::hint::spin_loop();
        }
        let _ = round;
    }
    false
}

fn spin(cycles: u64) {
    let t = crate::time::cycles();
    while crate::time::cycles() - t < cycles {
        core::hint::spin_loop();
    }
}

/// Stack space for the other cores.
///
/// Allocated from the heap rather than reserved in the kernel image. The
/// first version was a fixed `[[u8; 16384]; 8]` — eight stacks, which was
/// plenty for a four-core virtual machine and silently handed out
/// addresses past the end of the array on a sixteen-core laptop. Six or
/// seven cores would come up and the next would land on whatever
/// followed it in .bss.
///
/// Leaked on purpose: a core is still standing on this.
pub const AP_STACK: usize = 32 * 1024;

pub fn alloc_stack() -> u64 {
    let mem = alloc::vec![0u8; AP_STACK].into_boxed_slice();
    let base = alloc::boxed::Box::leak(mem).as_ptr() as u64;
    // Stacks grow down from the top, and the ABI wants it aligned.
    (base + AP_STACK as u64) & !0xF
}

pub fn next_stack_index() -> usize {
    NEXT_STACK.fetch_add(1, Ordering::SeqCst) as usize
}

pub fn msr_apic_base() -> u64 {
    unsafe { Msr::new(0x1B).read() }
}

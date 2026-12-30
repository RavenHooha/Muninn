//! Per-core state.
//!
//! The design's first rule is that nothing fights anything else, and the
//! cheapest way to achieve that is for there to be nothing shared to
//! fight over. Everything a core needs to make a scheduling decision
//! lives in its own block, read without a lock, written by nobody else.
//!
//! Found through GS. The segment base holds a pointer to this core's
//! block, so reaching it is a single `gs:` prefixed load rather than
//! reading an APIC id — which on xAPIC is an uncached MMIO access, and
//! would be paid on every scheduling decision forever.
//!
//! Aligned to a cache line, because two cores writing adjacent bytes that
//! share a line is the same contention as sharing a lock, costs the same
//! 66x on every bounce, and is invisible in a profile.

use alloc::boxed::Box;
use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Lazy;
use x86_64::instructions::segmentation::{Segment, CS, SS};
use x86_64::instructions::tables::load_tss;
use x86_64::registers::model_specific::{GsBase, Msr};
use x86_64::structures::gdt::{Descriptor, GlobalDescriptorTable, SegmentSelector};
use x86_64::structures::tss::TaskStateSegment;
use x86_64::VirtAddr;

pub const MAX_CPUS: usize = 64;
const IST_STACK: usize = 4096 * 5;

/// Offsets the system call stub reaches through GS. It is written in
/// assembly and cannot ask Rust where a field is, so the numbers are
/// here and checked below rather than guessed at the call site.
pub const OFF_KERNEL_RSP: usize = 8;
pub const OFF_USER_RSP: usize = 16;

const _: () = {
    assert!(core::mem::offset_of!(CpuLocal, self_ptr) == 0);
    assert!(core::mem::offset_of!(CpuLocal, kernel_rsp) == OFF_KERNEL_RSP);
    assert!(core::mem::offset_of!(CpuLocal, user_rsp) == OFF_USER_RSP);
};

#[repr(C, align(64))]
pub struct CpuLocal {
    /// Must stay at offset zero: `gs:[0]` is how a core finds itself.
    pub self_ptr: u64,
    /// The stack the system call stub switches to, at offset 8.
    pub kernel_rsp: u64,
    /// Where it parks the caller's stack pointer, at offset 16.
    pub user_rsp: u64,
    pub index: u32,
    pub apic_id: u32,
    /// Timer interrupts taken on this core.
    pub ticks: AtomicU64,
    /// Work stolen from this core by others, and by this core from others.
    pub stolen_from: AtomicU64,
    pub stolen_by: AtomicU64,
    /// Items this core actually executed.
    pub ran: AtomicU64,
    /// Cycles spent with nothing to do *while work existed somewhere*.
    /// The measure of whether stealing is working; items-per-core is not.
    pub starved: AtomicU64,
    /// A buffer this core thrashes when asked to be a noisy neighbour.
    pub noise_buf: AtomicU64,
    /// Cache class this core should put itself in. Set by whoever grants
    /// the lease; applied by the core itself, because the register that
    /// carries it is per core and cannot be written from outside.
    pub want_class: AtomicU64,

    gdt: GlobalDescriptorTable,
    code: SegmentSelector,
    data: SegmentSelector,
    user_code: SegmentSelector,
    user_data: SegmentSelector,
    tss_sel: SegmentSelector,
    tss: TaskStateSegment,
    _ist: Box<[u8]>,
    /// Where this core lands when it comes back from ring 3. Separate
    /// from the IST stack, which is for the fault that happens when the
    /// stack itself is the problem.
    _privilege: Box<[u8]>,
}

/// Big enough for a fault handler and whatever it calls to report.
const PRIVILEGE_STACK: usize = 4096 * 5;

static COUNT: AtomicU64 = AtomicU64::new(0);
static mut BLOCKS: [*mut CpuLocal; MAX_CPUS] = [core::ptr::null_mut(); MAX_CPUS];

/// Builds a block for one core. Leaked on purpose: the GDT's address is
/// recorded in the CPU when it is loaded, so it can never move.
pub fn alloc(index: u32, apic_id: u32) -> *mut CpuLocal {
    let ist = alloc::vec![0u8; IST_STACK].into_boxed_slice();
    let ist_top = VirtAddr::from_ptr(ist.as_ptr()) + IST_STACK as u64;

    let privilege = alloc::vec![0u8; PRIVILEGE_STACK].into_boxed_slice();
    let privilege_top =
        VirtAddr::from_ptr(privilege.as_ptr()) + PRIVILEGE_STACK as u64;

    let mut tss = TaskStateSegment::new();
    tss.interrupt_stack_table[crate::gdt::DOUBLE_FAULT_IST as usize] = ist_top;
    // Kept for as long as the block is, which is for good.
    let unmaskable = alloc::vec![0u8; crate::gdt::UNMASKABLE_STACK].into_boxed_slice();
    tss.interrupt_stack_table[crate::gdt::UNMASKABLE_IST as usize] =
        VirtAddr::from_ptr(Box::leak(unmaskable).as_ptr()) + crate::gdt::UNMASKABLE_STACK as u64;
    // An interrupt that arrives while this core is in ring 3 takes its
    // stack from here. Without it the first one is fatal.
    tss.privilege_stack_table[0] = privilege_top;

    let b = Box::new(CpuLocal {
        self_ptr: 0,
        kernel_rsp: privilege_top.as_u64() & !0xF,
        user_rsp: 0,
        index,
        apic_id,
        ticks: AtomicU64::new(0),
        stolen_from: AtomicU64::new(0),
        stolen_by: AtomicU64::new(0),
        ran: AtomicU64::new(0),
        starved: AtomicU64::new(0),
        noise_buf: AtomicU64::new(0),
        want_class: AtomicU64::new(0),
        gdt: GlobalDescriptorTable::new(),
        code: SegmentSelector(0),
        data: SegmentSelector(0),
        user_code: SegmentSelector(0),
        user_data: SegmentSelector(0),
        tss_sel: SegmentSelector(0),
        tss,
        _ist: ist,
        _privilege: privilege,
    });
    let p = Box::into_raw(b);

    unsafe {
        (*p).self_ptr = p as u64;
        // The TSS descriptor records an address, so the TSS has to be at
        // its final location before the descriptor is built.
        let tss_ref: &'static TaskStateSegment = &*(&raw const (*p).tss);
        // The same five, in the same order, as the table in `gdt`.
        // This one is what actually ends up in the register - it is
        // loaded after that one and replaces it - so anything missing
        // here is missing everywhere, however carefully the other table
        // was built. Ring 3 was unreachable for exactly that reason:
        // the user descriptors existed in a GDT no core had loaded.
        (*p).code = (*p).gdt.append(Descriptor::kernel_code_segment());
        (*p).data = (*p).gdt.append(Descriptor::kernel_data_segment());
        (*p).user_data = (*p).gdt.append(Descriptor::user_data_segment());
        (*p).user_code = (*p).gdt.append(Descriptor::user_code_segment());
        (*p).tss_sel = (*p).gdt.append(Descriptor::tss_segment(tss_ref));
        if (index as usize) < MAX_CPUS {
            (*(&raw mut BLOCKS))[index as usize] = p;
        }
    }
    p
}

/// Loads this core's descriptors and points GS at its block.
///
/// # Safety
/// `block` must have come from `alloc` and belong to the calling core.
/// Lets this core execute SSE instructions, and AVX ones where the
/// processor has them.
///
/// Not needed by the kernel, which is built soft-float and never
/// touches a vector register. Needed by everything else: SSE2 is part
/// of the base x86-64 instruction set, and a compiler targeting
/// Windows uses it to move a pair of integers around. With OSFXSR
/// clear the processor treats every one of those as an invalid
/// opcode, which is a confusing way to be told the operating system
/// never said it could handle the registers.
///
/// Per core, because these are per-core registers.
pub fn enable_vector_instructions() {
    use x86_64::registers::control::{Cr0, Cr0Flags, Cr4, Cr4Flags};
    unsafe {
        Cr0::update(|f| {
            // Not emulated, and the processor should trap on a task
            // switch so that whoever adds one later has to think about
            // saving these registers.
            f.remove(Cr0Flags::EMULATE_COPROCESSOR);
            f.insert(Cr0Flags::MONITOR_COPROCESSOR);
        });
        Cr4::update(|f| {
            // The operating system will save and restore the vector
            // registers, and will handle the exceptions they raise.
            // Both are claims, and the second one is honest - an
            // unmasked exception arrives as a fault with a register
            // dump. The first is true only because nothing is
            // preempted while it holds vector state, which stops being
            // true the moment two programs run at once.
            f.insert(Cr4Flags::OSFXSR);
            f.insert(Cr4Flags::OSXMMEXCPT_ENABLE);
        });
    }
    // And XSAVE with AVX where the processor has them, because a
    // processor whose CPUID advertises AVX runs Windows with it on, and
    // every program built for Windows may use it (`xstate.rs`).
    crate::xstate::enable_here();
}

pub unsafe fn install(block: *mut CpuLocal) {
    unsafe {
        let b = &*block;
        b.gdt.load();
        CS::set_reg(b.code);
        SS::set_reg(b.data);
        load_tss(b.tss_sel);
        BLOCK.store(block as u64, Ordering::Release);
        // Which core this is, in a register the processor hands back
        // without being asked nicely.
        //
        // GS cannot answer that question everywhere. It holds this block
        // while the kernel runs *from a system call*, because the stub
        // swaps it - but an interrupt handler does not swap anything, so
        // kernel code reached from the timer while a program was running
        // sees the program's GS. Reading the core index out of it there
        // gives whatever the program put in GS, which for a program with
        // no thread block is zero - and the index lives at offset 0x18,
        // so it faults reading address 0x18. It did exactly that.
        //
        // IA32_TSC_AUX exists for this. `rdtscp` and `rdpid` return it
        // alongside the clock, it is per-core, nothing else uses it, and
        // no segment base is involved.
        Msr::new(0xC000_0103).write(b.index as u64);
        GsBase::write(VirtAddr::new(block as u64));
        // KERNEL_GS_BASE too, so a future swapgs from user mode finds the
        // same block rather than whatever was left there.
        Msr::new(0xC000_0102).write(block as u64);
        crate::interrupts::init();
        enable_vector_instructions();
        crate::mca::enable_here();
        // STAR, LSTAR and the SCE bit are per-core registers, so every
        // core has to be told again. A core that skipped this treats
        // `syscall` as an invalid opcode.
        crate::syscall::init_for_this_core(b.user_code, b.user_data, b.code, b.data);
        COUNT.fetch_add(1, Ordering::SeqCst);
    }
}

/// This core's block, kept somewhere that does not depend on GS.
///
/// Reading it out of GS works for exactly as long as GS holds it,
/// which stops being true the moment ring 3 has a thread block of its
/// own. The scheduler then wrote a kernel stack pointer into offset
/// eight of whatever GS pointed at - which was a Windows program's
/// thread block, and offset eight of that is where the program keeps
/// the top of its stack.
///
/// One core writes user code today. This becomes an array when more
/// do, indexed the way `BLOCKS` already is.
static BLOCK: AtomicU64 = AtomicU64::new(0);

/// This core's block, found without asking GS and without a single
/// machine-wide static.
///
/// `BLOCK` held one pointer for the whole machine, with a comment saying
/// it "becomes an array when more [cores] do" write user code. They do
/// now: a thread on core two that leaves ring 3 has to land on core
/// two's stack, and every setter below reached for core zero's block
/// whichever core called it. The array has existed all along - `alloc`
/// files each block in `BLOCKS` by index - so this is only a matter of
/// knowing the index, which `core_index` answers in one instruction.
fn mine() -> *mut CpuLocal {
    let cpu = core_index();
    if cpu >= MAX_CPUS {
        // Nothing sensible to return, and returning core zero's would be
        // worse than nothing: it would silently write another core's
        // stack pointer.
        return core::ptr::null_mut();
    }
    let p = unsafe { (*(&raw const BLOCKS))[cpu] };
    if p.is_null() {
        // Before this core installed its block. During bring-up the one
        // pointer is right, because there is only one core.
        return BLOCK.load(Ordering::Relaxed) as *mut CpuLocal;
    }
    p
}

/// Where the system call stub will switch to next time.
///
/// Lives in the per-core block because that is what the stub can
/// reach, and is written per thread because that is what it has to
/// describe. The two are not in conflict: the block belongs to the
/// core, and this field of it belongs to whoever is running on the
/// core right now.
pub fn set_syscall_stack(top: u64) {
    let p = mine();
    if !p.is_null() {
        unsafe { (*p).kernel_rsp = top & !0xF };
    }
}

/// The stack ring 3 lands on when an *interrupt* takes it, written into
/// the task state segment this core is actually using.
///
/// Which is the whole point of this function existing. `gdt.rs` also has
/// a task state segment and a setter for this field, and the processor
/// has never looked at either: `init` below builds a second one inside
/// this block and `load_tss` loads that. So every call to the other
/// setter was a write to a structure nothing reads, and RSP0 stayed at
/// the single privilege stack allocated with the block.
///
/// One shared stack is correct while only one thread can be in ring 3.
/// With two, both of their timer interrupts land on the same stack, each
/// overwrites the other's saved frame, and a program gets resumed onto
/// another program's stack - under its own page tables, so the registers
/// and the instruction pointer belong to a different program than the
/// memory does. That is a long way from "RSP0 was never updated", which
/// is why it took a trace to see rather than an argument.
pub fn set_privilege_stack(top: u64) {
    let p = mine();
    if !p.is_null() {
        unsafe { (*p).tss.privilege_stack_table[0] = VirtAddr::new(top & !0xF) };
    }
}

/// What ring 3 currently lands on, from the loaded task state segment.
pub fn privilege_stack() -> u64 {
    let p = mine() as *const CpuLocal;
    if p.is_null() {
        return 0;
    }
    unsafe { (*p).tss.privilege_stack_table[0].as_u64() }
}

/// What the system call stub will switch to, and where it parked the
/// caller's stack pointer last time. Read through the block's address
/// rather than through GS, so that asking does not depend on the thing
/// being asked about.
pub fn syscall_stacks() -> (u64, u64) {
    let p = mine() as *const CpuLocal;
    if p.is_null() {
        return (0, 0);
    }
    unsafe { ((*p).kernel_rsp, (*p).user_rsp) }
}

/// This core's block, as an address. For the places that have to put
/// it back after somebody else has had GS.
pub fn block_address() -> u64 {
    let p = mine();
    if p.is_null() {
        BLOCK.load(Ordering::Relaxed)
    } else {
        p as u64
    }
}

/// This core's block. One load, no lock, no contention.
#[inline(always)]
pub fn this() -> &'static CpuLocal {
    unsafe {
        let p: u64;
        asm!("mov {}, gs:[0]", out(reg) p, options(nostack, preserves_flags, readonly));
        &*(p as *const CpuLocal)
    }
}

/// Puts this core into the cache class it has been assigned.
///
/// PQR_ASSOC is per core and cannot be written from outside, so a grant
/// can only record an intent — the core has to pick it up. The other
/// cores do that in their work loop; the one calling `grant` has to be
/// told explicitly, and forgetting that left the victim in class 0 with
/// the *neighbours'* narrow mask. It got three ways instead of nine and
/// came out worse than sharing.
pub fn apply_class() {
    let want = this().want_class.load(Ordering::Relaxed) as u32;
    if crate::cat::current_class() != want {
        unsafe { crate::cat::assign(want) };
    }
}

/// Which core this is, without going through GS.
///
/// One instruction and no assumptions about what any segment register
/// currently holds. See `install` for why that matters.
#[inline(always)]
pub fn core_index() -> usize {
    // RDPID reads the same register RDTSCP leaves in ECX (TSC_AUX, the
    // core's index, written at install) without also reading the clock.
    // Every NoPreempt asks this since preemption became per core, and the
    // clock read made the heap and frame allocators about four times
    // slower (design/SYSTEM-PERF.md). Taken only where CPUID says the
    // instruction exists (leaf 7, ECX bit 22); RDTSCP otherwise.
    let aux: u64;
    if has_rdpid() {
        unsafe {
            core::arch::asm!("rdpid {}", out(reg) aux, options(nomem, nostack, preserves_flags));
        }
        return aux as u32 as usize;
    }
    let ecx: u32;
    unsafe {
        core::arch::asm!(
            "rdtscp",
            out("ecx") ecx,
            out("eax") _,
            out("edx") _,
            options(nomem, nostack, preserves_flags),
        );
    }
    ecx as usize
}

/// Whether RDPID exists, asked of CPUID once. 0 not yet asked, 1 yes, 2 no.
static RDPID: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

#[inline(always)]
fn has_rdpid() -> bool {
    match RDPID.load(Ordering::Relaxed) {
        1 => true,
        2 => false,
        _ => {
            let max = unsafe { core::arch::x86_64::__cpuid_count(0, 0) }.eax;
            let yes = max >= 7
                && unsafe { core::arch::x86_64::__cpuid_count(7, 0) }.ecx & (1 << 22) != 0;
            RDPID.store(if yes { 1 } else { 2 }, Ordering::Relaxed);
            yes
        }
    }
}

pub fn installed() -> u64 {
    COUNT.load(Ordering::SeqCst)
}

pub fn get(index: usize) -> Option<&'static CpuLocal> {
    unsafe {
        let p = (*(&raw const BLOCKS))[index];
        if p.is_null() { None } else { Some(&*p) }
    }
}

/// Every block that has been built, in index order.
pub fn all() -> impl Iterator<Item = &'static CpuLocal> {
    (0..MAX_CPUS).filter_map(get)
}

static _ASSERT: Lazy<()> = Lazy::new(|| {
    assert_eq!(core::mem::offset_of!(CpuLocal, self_ptr), 0);
});

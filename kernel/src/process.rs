//! An address space of its own.
//!
//! Up to now ring 3 lived in a hole in the kernel's page tables. The
//! processor stopped it reading kernel memory, which is most of what
//! isolation means and not all of it: one program, at one fixed set of
//! addresses, visible in every page table there was. Two programs could
//! not both exist, and neither could be put anywhere but there.
//!
//! So each process gets its own top-level table. The kernel's entries
//! are copied into it - every one of them, because interrupts, system
//! calls and faults all execute with the process's tables loaded and
//! would fault on the first instruction otherwise. One slot is left
//! out of that copy and built fresh, and that slot is the process.
//!
//! Sharing the kernel's entries by copying the top level means the
//! kernel's mappings are the same physical tables in every address
//! space, so a change the kernel makes to its own memory is seen
//! everywhere without walking a list of processes. It also means a
//! process cannot be given anything outside its own slot, which is the
//! property that matters.

use x86_64::registers::control::Cr3;
use x86_64::structures::paging::{
    FrameAllocator, FrameDeallocator, OffsetPageTable, PageTable, PageTableFlags,
    PhysFrame, Size4KiB,
};
use x86_64::VirtAddr;

use crate::memory::FrameAlloc;

/// Which of the 512 top-level slots belongs to user space.
///
/// Each covers 512 GiB. Everything the kernel has - its image, its
/// stacks, its heap and the window onto physical memory - is in slot 0
/// on this machine, so a process cannot be given a private slice of
/// that one without splitting it. It gets a different slot entirely.
pub const USER_SLOT: usize = 16;

/// How much one top-level slot covers.
pub const SLOT_SIZE: u64 = 1 << 39;

/// The first address in that slot: slot number times 512 GiB.
pub const USER_BASE: u64 = (USER_SLOT as u64) << 39;

pub struct AddressSpace {
    pml4: PhysFrame,
    phys_offset: VirtAddr,
    /// The tag the processor files this space's cached translations
    /// under. Zero when there was none to be had, which is correct and
    /// merely means the old behaviour - the buffer is emptied on every
    /// switch into and out of it.
    tag: u16,
}

impl AddressSpace {
    /// Builds one, sharing the kernel and owning nothing else.
    pub fn new(
        phys_offset: VirtAddr,
        frames: &mut (impl FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>),
    ) -> Option<Self> {
        let pml4 = frames.allocate_frame()?;
        let table = unsafe { &mut *table_at(phys_offset, pml4) };
        table.zero();

        // The kernel's own tables, not whatever happens to be loaded.
        //
        // Reading the live CR3 is correct only while this is called from
        // the kernel's own startup, where the kernel's tables are what is
        // active. Called from a system call it is not: the loaded tables
        // belong to the program that asked, and that program's user slot
        // is occupied by definition - by the program itself. The symptom
        // was "slot 16 is not free", which reads like a kernel
        // configuration problem and is really a program being used as the
        // template for its own child.
        //
        // Falling back to the live tables keeps bring-up working for the
        // moment before the kernel's tables have been recorded.
        let source = kernel_tables().unwrap_or_else(|| Cr3::read().0);
        let kernel = unsafe { &*table_at(phys_offset, source) };

        for (i, entry) in kernel.iter().enumerate() {
            if i == USER_SLOT {
                // Whatever the kernel has here, the process does not
                // inherit it. If the kernel ever starts using this
                // slot, that is a collision and silently sharing it
                // would be the worst possible way to find out.
                if !entry.is_unused() {
                    crate::serial_println!(
                        "  slot {} is not free - user space has nowhere to live",
                        USER_SLOT
                    );
                    return None;
                }
                continue;
            }
            table[i] = entry.clone();
        }

        Some(Self {
            pml4,
            phys_offset,
            tag: crate::tlb::claim(),
        })
    }

    /// A mapper onto this space rather than the running one.
    ///
    /// # Safety
    /// The returned mapper writes page tables for an address space that
    /// may not be loaded. Mapping something into it is fine; reading
    /// through those mappings is not, until it is.
    pub unsafe fn mapper(&mut self) -> OffsetPageTable<'_> {
        let table = unsafe { &mut *table_at(self.phys_offset, self.pml4) };
        unsafe { OffsetPageTable::new(table, self.phys_offset) }
    }

    /// The flags every level of a user mapping needs.
    ///
    /// The processor ANDs the user bit down the hierarchy, so a page
    /// marked user-accessible underneath a table that is not might as
    /// well not be - and the fault says "protection violation" without
    /// a hint that the entry three levels up is the problem.
    pub fn parent_flags() -> PageTableFlags {
        PageTableFlags::PRESENT
            | PageTableFlags::WRITABLE
            | PageTableFlags::USER_ACCESSIBLE
    }

    /// Loads it. Returns the one that was loaded before, to put back.
    ///
    /// # Safety
    /// Everything executing at the moment of the switch has to be
    /// mapped in the new space too, which for this kernel means its
    /// slot 0 entries were copied - they are, in `new`.
    pub unsafe fn activate(&self) -> crate::tlb::Loaded {
        let (frame, tag) = Cr3::read_pcid();
        let was = crate::tlb::Loaded { frame, tag: tag.value() };
        unsafe { crate::tlb::load(self.loaded()) };
        was
    }

    /// What this space looks like to the processor.
    pub fn loaded(&self) -> crate::tlb::Loaded {
        crate::tlb::Loaded {
            frame: self.pml4,
            tag: self.tag,
        }
    }

    pub fn tag(&self) -> u16 {
        self.tag
    }

    /// # Safety
    /// `frame` must be a top-level table that maps the code about to
    /// run - in practice, whatever `activate` handed back.
    pub unsafe fn restore(was: crate::tlb::Loaded) {
        unsafe { crate::tlb::load(was) };
    }

    /// Hands the frames back. Only the ones this space owns: the
    /// kernel's tables are shared and freeing those would take the
    /// machine down with every other address space.
    ///
    /// # Safety
    /// The space must not be loaded on any core.
    pub unsafe fn release(
        self,
        frames: &mut (impl FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>),
    ) {
        // The tag goes back *before* the frames do. Anything still
        // cached under it describes memory that is about to belong to
        // somebody else, and a core that used a stale entry would be
        // reading another program's memory through this one's map.
        crate::tlb::release(self.tag);

        let table = unsafe { &*table_at(self.phys_offset, self.pml4) };
        let slot = &table[USER_SLOT];
        if !slot.is_unused() {
            unsafe { self.free_below(slot.frame().ok(), 3, frames) };
        }
        unsafe { frames.deallocate_frame(self.pml4) };
    }

    /// Walks down the process's own subtree, freeing as it goes.
    ///
    /// `level` is how many levels of table are still below this frame:
    /// 3 at the page-directory-pointer, 0 at a leaf.
    unsafe fn free_below(
        &self,
        frame: Option<PhysFrame>,
        level: u8,
        frames: &mut (impl FrameAllocator<Size4KiB> + FrameDeallocator<Size4KiB>),
    ) {
        let Some(frame) = frame else { return };
        if level > 0 {
            let table = unsafe { &*table_at(self.phys_offset, frame) };
            for entry in table.iter() {
                if entry.is_unused() {
                    continue;
                }
                // A leaf this process does not own.
                //
                // Three bits of a page table entry are the operating
                // system's to use, and this is what one of them is for:
                // the frame belongs to a shared region, another process
                // has it mapped too, and whoever ends last is not the
                // one who decides it is free. Handing them back here
                // gave the next allocation a page the other side was
                // still writing to - the parent of the shared-memory
                // test read its child's answer as a page table.
                //
                // Marked rather than recognised by address, so moving
                // where views land cannot quietly reintroduce it.
                if level == 1 && entry.flags().contains(SHARED) {
                    continue;
                }
                if entry.flags().contains(PageTableFlags::HUGE_PAGE) {
                    unsafe { frames.deallocate_frame(entry.frame().unwrap()) };
                    continue;
                }
                unsafe { self.free_below(entry.frame().ok(), level - 1, frames) };
            }
            crate::thread::give_way();
        }
        unsafe { frames.deallocate_frame(frame) };
    }
}

/// The bit that says "this frame is shared, and not this process's to
/// free". Bit 9, one of the three the processor ignores and leaves to
/// the operating system.
pub const SHARED: PageTableFlags = PageTableFlags::BIT_9;

fn table_at(phys_offset: VirtAddr, frame: PhysFrame<Size4KiB>) -> *mut PageTable {
    (phys_offset + frame.start_address().as_u64()).as_mut_ptr()
}


// ---- a process, and which one is running ----------------------------

use core::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

/// Everything that belongs to one running program.
///
/// All of this was static until now, one copy of each, which works
/// exactly as long as there is one program. It is also the shape of
/// three separate bugs in one day: a heap cursor that did not reset, a
/// return path shared between programs, and a GS base left pointing at
/// a dead program's thread block for the next one to pick up. None of
/// those are mistakes you make twice if the state has an owner.
/// Which interface a program expects to call the kernel through.
///
/// The registers barely differ - both put the call number in `rax` and
/// the first three arguments in `rdi`, `rsi`, `rdx`, and Linux's fourth
/// is `r10` only because `syscall` destroys `rcx`. What differs is the
/// numbering, and the numbering is not something that can be guessed
/// from a call: write is 1 in Linux and 1 here by coincidence, open is 2
/// there and 5 here, and exit is 60 or 231 there and 0 here. A program
/// asking for the wrong table gets a plausible answer to a question it
/// did not ask, which is worse than a refusal.
///
/// So each process records what it is, decided by the loader that
/// accepted it, and the dispatcher reads the table that belongs to it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Abi {
    /// This kernel's own numbering, used by its own programs and by the
    /// Windows shim, which is compiled against it.
    Native,
    /// The Linux x86-64 numbering.
    Linux,
}

/// One mapped image: where it is and where its function table is.
#[derive(Clone, Copy)]
pub struct Module {
    pub base: u64,
    pub size: u32,
    pub functions_rva: u32,
    pub functions_size: u32,
}

/// A library this process has, by name, with what it exports - kept so
/// that a program can ask for a library again by name and for a
/// function in it by name, which is what `LoadLibrary` and
/// `GetProcAddress` are.
pub struct Loaded {
    pub name: alloc::string::String,
    /// Where it was read from, as a rooted kernel path (`\msvcrt.dll`,
    /// `\Games\MnM\UnityPlayer.dll`) - what `GetModuleFileName`
    /// reports for it, with the drive in front.
    pub path: alloc::string::String,
    pub base: u64,
    pub exports: alloc::vec::Vec<crate::pe::Export>,
    /// Those of its exports that are another library's functions.
    pub forwarders: alloc::vec::Vec<crate::pe::Forwarder>,
}

impl Module {
    pub const NONE: Module = Module {
        base: 0,
        size: 0,
        functions_rva: 0,
        functions_size: 0,
    };

    /// Whether an address falls inside this image.
    pub fn holds(&self, at: u64) -> bool {
        self.base != 0 && at >= self.base && at < self.base + self.size as u64
    }
}

/// Sixty-four, which is the same limit the shim's own table uses.
///
/// It was sixteen, which a program with a C runtime and a window already
/// half-fills - and DXVK brings its own two libraries plus everything they
/// import from. A table that silently stops recording is a library whose
/// faults cannot be walked, which is worse than a larger table.
pub const MAX_MODULES: usize = 64;

/// A handle on a shared region: which, or zero for a free place, and what
/// it may be used for (`shm::QUERY` and the rest).
#[derive(Clone, Copy, Default)]
pub struct Held {
    pub region: u64,
    pub access: u32,
}

/// The first free place in a table of them, plus one.
fn place(table: &mut alloc::vec::Vec<Held>, held: Held) -> u64 {
    let i = table.iter().position(|h| h.region == 0).unwrap_or_else(|| {
        table.push(Held::default());
        table.len() - 1
    });
    table[i] = held;
    i as u64 + 1
}

/// Which image an address is in, for the process that is running.
///
/// The program first, then its libraries. Returns the image's base and
/// its function table, which together are everything a walk needs - and
/// which differ per image, so asking this per frame is the whole point.
pub fn module_at(at: u64) -> Option<Module> {
    current()?.module_at(at)
}

impl Process {
    /// A region of `shm`, given a place in this process's table. The
    /// handle a program gets is the place plus one.
    pub fn add_mapping(&self, held: Held) -> u64 {
        place(&mut self.mappings.lock(), held)
    }

    /// What a program's handle names, if it names anything.
    pub fn mapping(&self, handle: u64) -> Option<Held> {
        let i = handle.checked_sub(1)? as usize;
        self.mappings.lock().get(i).copied().filter(|h| h.region != 0)
    }

    /// What a handle names, what that was made as and its frames, with a
    /// hold taken on it for a view - all under this table's lock, so a
    /// close racing on another thread cannot free the region (and its
    /// number be given to somebody else's) between the lookup and the hold.
    pub fn hold_mapping(&self, handle: u64)
        -> Option<(Held, crate::shm::Made, alloc::vec::Vec<x86_64::structures::paging::PhysFrame>)>
    {
        let i = handle.checked_sub(1)? as usize;
        let table = self.mappings.lock();
        let held = table.get(i).copied().filter(|h| h.region != 0)?;
        let (made, frames) = crate::shm::frames_and_hold(held.region)?;
        Some((held, made, frames))
    }

    /// What one of this process's handles names, with a hold taken on the
    /// region for a second handle - under the table's lock, so a close
    /// racing on another thread cannot let the region go between the
    /// lookup and the hold.
    ///
    /// The second one is to allow `access`, or with None what the first
    /// does. Asking for less is always allowed; for more, only as far as
    /// the region's descriptor grants all that is asked.
    pub fn hold_section(&self, handle: u64, access: Option<u32>) -> Result<Held, u32> {
        use crate::shm::{ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE};
        let i = handle.checked_sub(1).ok_or(ERROR_INVALID_HANDLE)? as usize;
        let table = self.mappings.lock();
        let held = table.get(i).copied().filter(|h| h.region != 0).ok_or(ERROR_INVALID_HANDLE)?;
        let access = access.unwrap_or(held.access);
        let (made, _) = crate::shm::made(held.region).ok_or(ERROR_INVALID_HANDLE)?;
        if access & !held.access != 0 && access & !made.grant != 0 {
            return Err(ERROR_ACCESS_DENIED);
        }
        if !crate::shm::hold(held.region) {
            return Err(ERROR_INVALID_HANDLE);
        }
        Ok(Held { access, ..held })
    }

    /// Puts a region, already held for it, at a number of its parent's in
    /// a child that has not run. False, and the hold let go, if the number
    /// is taken.
    pub fn put_mapping(&self, handle: u64, held: Held) -> bool {
        let Some(i) = handle.checked_sub(1).map(|i| i as usize) else { return false };
        {
            let mut table = self.mappings.lock();
            if table.len() <= i {
                // At most a number the parent's own table goes up to.
                table.resize(i + 1, Held::default());
            }
            if table[i].region == 0 {
                table[i] = held;
                return true;
            }
        }
        crate::shm::close(held.region);
        false
    }

    /// Settles what a region this process has just filled is to be, and
    /// what the handle it filled it by still allows. Only whoever can
    /// write it may, and only downwards.
    pub fn settle_mapping(&self, handle: u64, how: u32, access: u32) -> Result<(), u32> {
        use crate::shm::{ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE, MAP_WRITE};
        let i = handle.checked_sub(1).ok_or(ERROR_INVALID_HANDLE)? as usize;
        let mut table = self.mappings.lock();
        let held = table.get_mut(i).filter(|h| h.region != 0).ok_or(ERROR_INVALID_HANDLE)?;
        if held.access & MAP_WRITE == 0 {
            return Err(ERROR_ACCESS_DENIED);
        }
        crate::shm::narrow(held.region, how)?;
        held.access &= access;
        Ok(())
    }

    /// Takes a handle out of the table, giving back the region it named -
    /// once: a second close of the same handle finds nothing.
    pub fn take_mapping(&self, handle: u64) -> Option<u64> {
        let i = handle.checked_sub(1)? as usize;
        let mut table = self.mappings.lock();
        let slot = table.get_mut(i)?;
        let held = core::mem::take(slot);
        (held.region != 0).then_some(held.region)
    }

    /// How deep the running thread is in exceptions delivered to itself.
    pub fn dispatch_depth(&self) -> u64 {
        let me = crate::thread::current_handle().as_u64();
        let _np = crate::thread::NoPreempt::new();
        self.dispatching_threads.lock().iter().find(|e| e.0 == me).map_or(0, |e| e.1)
    }

    /// Sets it; zero drops the thread's entry.
    pub fn set_dispatch_depth(&self, depth: u64) {
        let me = crate::thread::current_handle().as_u64();
        let _np = crate::thread::NoPreempt::new();
        let mut list = self.dispatching_threads.lock();
        match list.iter().position(|e| e.0 == me) {
            Some(i) if depth == 0 => {
                list.swap_remove(i);
            }
            Some(i) => list[i].1 = depth,
            None if depth != 0 => list.push((me, depth)),
            None => {}
        }
    }
}

impl Process {
    /// Which image an address is in, for this process - which need not
    /// be the one running. A report on a stuck program is made from
    /// another thread, and has to ask the program's own list.
    pub fn module_at(&self, at: u64) -> Option<Module> {
        let process = self;
        let program = Module {
        base: crate::user::PE_PROGRAM,
        size: process.image_size,
        functions_rva: process.functions_rva,
        functions_size: process.functions_size,
    };
        if program.holds(at) {
            return Some(program);
        }
        let modules = process.modules.lock();
        modules.iter().find(|m| m.holds(at)).copied()
    }

    /// Whether any image of this process overlaps `from..to`: what an
    /// unmap or a reprotect must count as a change to the images.
    pub fn images_overlap(&self, from: u64, to: u64) -> bool {
        let program = (crate::user::PE_PROGRAM, crate::user::PE_PROGRAM + self.image_size as u64);
        if from < program.1 && program.0 < to {
            return true;
        }
        // Unknown counts as overlapping.
        let Some(modules) = self.modules.try_lock() else { return true };
        modules.iter().any(|m| m.base != 0 && from < m.base + m.size as u64 && m.base < to)
    }

    /// The image an address is in, as the three things a walk needs of
    /// it: its bytes, where its function table is in them, and its base.
    /// None for an address in no image, or in one without a table.
    ///
    /// Read through whichever tables are loaded, so the caller must have
    /// this process's loaded - its own thread does; a report from
    /// another borrows them first.
    pub fn image_for(&self, at: u64) -> Option<crate::unwind::Image<'static>> {
        let Some(m) = self.module_at(at) else {
            return self.made_code_at(at);
        };
        if m.functions_size < 12 || m.size == 0 {
            return None;
        }
        // Checked whole once, and again only after memory over an image
        // was unmapped or reprotected. `try_lock`: a report on a stuck
        // program may ask while the program holds it, and checking
        // again is only slower.
        let changed = self.images_changed.load(core::sync::atomic::Ordering::Acquire);
        let known = self.images_checked.try_lock()
            .is_some_and(|c| c.iter().any(|&(base, at)| base == m.base && at == changed));
        if !known {
            if !crate::user::readable(m.base, m.size as u64) {
                return None;
            }
            if let Some(mut c) = self.images_checked.try_lock() {
                let slot = c.iter().position(|e| e.0 == m.base).or_else(|| c.iter().position(|e| e.0 == 0));
                if let Some(i) = slot {
                    c[i] = (m.base, changed);
                }
            }
        }
        let image = unsafe { core::slice::from_raw_parts(m.base as *const u8, m.size as usize) };
        let table = m.functions_rva as usize..(m.functions_rva + m.functions_size) as usize;
        Some((image, table, m.base))
    }

    /// Takes a function table for code the program made: `count` entries of
    /// twelve bytes at `table`, their offsets from `base`, as
    /// `RtlAddFunctionTable` is given them. A JavaScript engine registers
    /// one for the memory it compiles into.
    ///
    /// The walk reads an image as one run of bytes from its base, so what
    /// it needs - the table, and each entry's unwind description - has to
    /// lie above the base and be readable from there up. False if it does
    /// not, or if the entries are not in order, which the search relies on.
    pub fn add_functions(&self, table: u64, count: u32, base: u64) -> bool {
        let Some((from, to, need)) = described(table, 0..count, base, 0) else { return false };
        count != 0 && self.keep_functions(MadeFunctions { table, count, most: count, grows: false, base, from, to, need })
    }

    /// The same for a table that is not full yet: `count` entries now and
    /// `most` in the end, for code from `base` to `end`
    /// (`RtlAddGrowableFunctionTable`). An address in that range that no
    /// entry covers is a function that saves nothing, as on Windows.
    pub fn add_growable(&self, table: u64, count: u32, most: u32, base: u64, end: u64) -> bool {
        if count > most || end <= base {
            return false;
        }
        let Some((_, _, need)) = described(table, 0..count, base, 0) else { return false };
        self.keep_functions(MadeFunctions { table, count, most, grows: true, base, from: base, to: end, need })
    }

    /// More entries of a growable table are filled in: `count` in all.
    /// Fewer than before changes nothing.
    pub fn grow_functions(&self, table: u64, count: u32) -> bool {
        let find = |t: &MadeFunctions| t.grows && t.table == table;
        let Some(old) = crate::thread::hold(&self.function_tables).iter().find(|t| find(t)).copied() else {
            return false;
        };
        if count > old.most {
            return false;
        }
        if count <= old.count {
            return true;
        }
        // The program's memory is read with the lock let go. Another
        // thread growing the same table meanwhile is the larger count's.
        let Some((_, _, need)) = described(table, old.count..count, old.base, old.need) else { return false };
        let mut tables = crate::thread::hold(&self.function_tables);
        let Some(t) = tables.iter_mut().find(|t| find(t)) else { return false };
        t.count = t.count.max(count);
        t.need = t.need.max(need);
        true
    }

    /// Two tables that grow cannot be for the same code. Others can. Which
    /// of them speaks for it is not settled on Windows, where it depends on
    /// what was looked up before; here it is the newest, and a full one
    /// before one that grows.
    fn keep_functions(&self, made: MadeFunctions) -> bool {
        const MOST_TABLES: usize = 4096;
        let mut tables = crate::thread::hold(&self.function_tables);
        if tables.len() >= MOST_TABLES
            || (made.grows && tables.iter().any(|t| t.grows && made.from < t.to && t.from < made.to))
        {
            return false;
        }
        tables.push(made);
        true
    }

    /// Forgets the table at this address. False if there was none.
    pub fn drop_functions(&self, table: u64) -> bool {
        let mut tables = crate::thread::hold(&self.function_tables);
        // The newest, if it was given more than once.
        let found = tables.iter().rposition(|t| t.table == table);
        if let Some(i) = found {
            tables.remove(i);
        }
        found.is_some()
    }

    /// `image_for` for code the program made. The bytes end where the
    /// unwind descriptions do, so a frame stopped in the middle of an
    /// epilogue is not recognised as one: the code itself may be beyond
    /// what is readable in one run - a region reserved whole and committed
    /// in pieces.
    fn made_code_at(&self, at: u64) -> Option<crate::unwind::Image<'static>> {
        let tables = self.function_tables.try_lock()?;
        let covers = |grows: bool| tables.iter().rfind(|t| t.grows == grows && at >= t.from && at < t.to);
        let t = *covers(false).or_else(|| covers(true))?;
        drop(tables);
        let whole = t.to - t.base;
        let len = if whole > t.need && crate::user::readable(t.base, whole) { whole } else { t.need };
        if !crate::user::readable(t.base, len) {
            return None;
        }
        let image = unsafe { core::slice::from_raw_parts(t.base as *const u8, len as usize) };
        let table = (t.table - t.base) as usize;
        Some((image, table..table + t.count as usize * 12, t.base))
    }

    /// Ends the process: records what it ended with, unless something
    /// already did, and tells every thread of it to leave.
    ///
    /// The first status stands. A program that calls `exit` while a
    /// stop from outside is landing, or that faults on one thread while
    /// another is exiting, ended for the first reason; the second is
    /// only the process finding out.
    ///
    /// Threads leave on their own way back to ring 3 - a system call
    /// returning, a timer tick that interrupted the program - because
    /// that is the one point where a thread holds nothing of the
    /// kernel's. Ones asleep are woken so that they get there. Ones
    /// running the program on another core are nudged there - only the
    /// cores that hold one, so a leased core is not disturbed - since a core
    /// whose timer is disarmed would otherwise leave a spinning thread
    /// spinning for ever, and a program can put a thread on any core
    /// (`PROC_THREAD_ATTRIBUTE_IDEAL_PROCESSOR`).
    pub fn end(&self, status: u64) {
        let _ = self.exited.compare_exchange(u64::MAX, status, Ordering::AcqRel,
                                             Ordering::Acquire);
        self.ending.store(true, Ordering::Release);
        crate::thread::wake(self.fewer());
        crate::thread::rouse(self);
        crate::thread::nudge_cores_of(self);
    }

    /// What its first thread waits for once it has left, for as long as the
    /// program goes on without it: another thread gone, or the end.
    pub fn fewer(&self) -> crate::thread::Wait {
        crate::thread::Wait::Object(self.threads_used.address())
    }

    /// What the program was started as: the first word of its command
    /// line, which is the name it was typed as.
    pub fn name(&self) -> &str {
        let line = self.command_line.trim();
        match line.split_whitespace().next() {
            Some(first) => first,
            None => "(no name)",
        }
    }

    /// An address said as a place a person can look up: which image it
    /// is in and how far into it, and the nearest exported name at or
    /// before it when there is one close enough to mean something.
    ///
    /// The offset is the part that matters - it is what a disassembly
    /// of that image is read at. The name is a convenience, and only
    /// offered within a few kilobytes of the export: a library's
    /// internal functions lie between its exports, and naming one of
    /// them after whichever export happens to precede it by a megabyte
    /// is a wrong answer that looks like a right one.
    pub fn place(&self, at: u64) -> alloc::string::String {
        self.place_as(at, at)
    }

    /// The same for a return address, which is named by the call before
    /// it: a call that never returns is often the last instruction of
    /// its function, so the address after it is the first of the next
    /// function, and naming that would name the wrong one. The offset
    /// printed is still the address's own.
    pub fn place_returning(&self, at: u64) -> alloc::string::String {
        self.place_as(at, at.wrapping_sub(1))
    }

    fn place_as(&self, at: u64, named: u64) -> alloc::string::String {
        use alloc::format;
        const NEAR: u64 = 0x2000;
        // "Nearest name", said as such: the shim's own internal
        // functions are not exported, so the export before an address
        // is the function it is in only most of the time.
        let near = |exports: &mut dyn Iterator<Item = (&str, u64)>| {
            exports
                .filter(|(_, address)| *address <= named && named - *address < NEAR)
                .max_by_key(|(_, address)| *address)
                .map(|(name, address)| format!(" (nearest name {} + {:#x})", name, at - address))
                .unwrap_or_default()
        };
        if at >= crate::user::PE_PROGRAM && at < crate::user::PE_PROGRAM + self.image_size as u64 {
            return format!("{} + {:#x}", self.name(), at - crate::user::PE_PROGRAM);
        }
        if at >= crate::user::PE_SHIM && at < crate::user::HEAP {
            let hint = crate::win32::with(|shim| {
                near(&mut shim.exports.iter().map(|e| (e.name.as_str(), e.address)))
            })
            .unwrap_or_default();
            return format!("kernel32 shim + {:#x}{}", at - crate::user::PE_SHIM, hint);
        }
        let module = self.modules.try_lock().and_then(|m| m.iter().find(|m| m.holds(at)).copied());
        if let Some(m) = module {
            // `try_lock`, because this can be asked from a report about a
            // program that is stuck - possibly stuck holding this.
            if let Some(libraries) = self.libraries.try_lock() {
                if let Some(lib) = libraries.iter().find(|l| l.base == m.base) {
                    let hint = near(&mut lib.exports.iter()
                        .map(|e| (e.name.as_str(), m.base + e.rva as u64)));
                    return format!("{} + {:#x}{}", lib.name, at - m.base, hint);
                }
            }
            return format!("a library at {:#x} + {:#x}", m.base, at - m.base);
        }
        format!("{:#x}, in no image", at)
    }
}

/// What the entries `which` of a function table at `table` cover, from the
/// first's start to the last's end, and how many bytes from `base` a walk
/// reads to use them - at least `need`. None if they are not in order, or
/// something they name is not readable from the base up.
fn described(table: u64, which: core::ops::Range<u32>, base: u64, need: u64) -> Option<(u64, u64, u64)> {
    const MOST_ENTRIES: u32 = 1 << 20;
    let bytes = which.end as u64 * 12;
    if which.end > MOST_ENTRIES || table % 4 != 0 || table < base || !crate::user::readable(table, bytes.max(1)) {
        return None;
    }
    let word = |i: u32, at: u64| unsafe { ((table + i as u64 * 12 + at) as *const u32).read_volatile() };
    let mut need = need.max(table + bytes - base);
    let mut last = if which.start > 0 { word(which.start - 1, 4) } else { 0 };
    let first = if which.is_empty() { 0 } else { word(which.start, 0) };
    for i in which {
        let (begin, end, info) = (word(i, 0), word(i, 4), word(i, 8));
        if end <= begin || begin < last {
            return None;
        }
        last = end;
        // A header, 255 codes of two bytes, and what follows them: a
        // handler's address or a chained entry.
        let at = base + info as u64;
        if !crate::user::readable(at, 4) {
            return None;
        }
        let codes = unsafe { ((at + 2) as *const u8).read_volatile() } as u64;
        need = need.max(info as u64 + 4 + (codes + 1) / 2 * 4 + 12);
    }
    if need > u32::MAX as u64 || !crate::user::readable(base, need) {
        return None;
    }
    Some((base + first as u64, base + last as u64, need))
}

/// A function table a program gave for code it made: see
/// `Process::add_functions`. All addresses the program's.
#[derive(Clone, Copy)]
pub struct MadeFunctions {
    pub table: u64,
    pub count: u32,
    /// How many there may come to be, if it `grows`.
    pub most: u32,
    pub grows: bool,
    pub base: u64,
    /// The code the entries cover, first to last - or are going to.
    pub from: u64,
    pub to: u64,
    /// How many bytes from the base a walk reads.
    pub need: u64,
}

pub struct Process {
    pub id: u64,
    /// Which system call table this program is asking for.
    pub abi: Abi,
    /// What it was started with, written into its own memory once its
    /// tables are active. Empty for a program the kernel started itself.
    pub command_line: alloc::string::String,
    /// The same as the program is told it, and all else it is started
    /// with: see `start.rs`. Its line is empty until it is started, for a
    /// program that is only given `command_line`.
    pub start: crate::start::Start,
    /// How many bytes at `user::PE_START` are mapped for that.
    pub start_room: usize,
    /// The file its image was read from, as a rooted kernel path - what
    /// `GetModuleFileName(NULL)` reports, with the drive in front. Not
    /// the command line's first word, which is whatever the parent said
    /// and may be relative or have no extension.
    pub image_path: alloc::string::String,
    /// Its own page tables. The kernel's slots are shared; this slot
    /// is the process, and it goes back to the frame pool when the
    /// process does.
    pub space: AddressSpace,
    /// How much of its heap it has been handed.
    pub heap_used: AtomicU64,
    /// Which thread slots are in use, one bit each: bit zero is the main
    /// thread and the rest are threads the program created. A slot is a
    /// thread block, its thread-local storage and its stack - see
    /// `user::PE_THREADS`.
    pub threads_used: crate::user::SlotSet,
    /// What a handle to it names, which outlives it.
    pub body: alloc::sync::Arc<crate::life::Body>,
    /// The same for its first thread.
    pub strand: alloc::sync::Arc<crate::life::Strand>,
    /// How many `Pinned` there are.
    pins: AtomicU64,
    /// Whether what it is started with is in its memory.
    pub start_written: core::sync::atomic::AtomicBool,
    /// The exit code of whichever thread left last: the program's, if it
    /// ends by running out of threads.
    pub left_with: AtomicU64,
    /// Cycles its first thread ran, once that has left.
    pub first_ran: AtomicU64,
    /// Cycles spent by its threads that have ended (`thread::detach_process`).
    pub spent: AtomicU64,
    /// Function tables for code the program made itself, which is in no
    /// image: see `add_functions`.
    pub function_tables: crate::lock::Mutex<alloc::vec::Vec<MadeFunctions>>,
    /// What every thread slot has mapped and what implicit thread-local
    /// storage the process's modules ask for. Behind one lock because a
    /// library loaded at run time has to add a block to every live
    /// thread, and a thread being created at the same moment has to come
    /// out with that block too, not without it.
    pub thread_slots: crate::lock::Mutex<crate::user::ThreadSlots>,
    /// How much stack the program's image asks for, which is what a
    /// thread created with a stack size of zero gets.
    pub stack_reserve: u64,
    /// How much of the library region has been handed out. Libraries
    /// placed at startup take the first run of it and libraries loaded
    /// later take what follows, so every library is in the one region
    /// and nothing a library needs comes out of the program's heap.
    pub dll_used: AtomicU64,
    /// Its handles' flags, and the handles no other table has
    /// (handles.rs).
    pub handles: crate::lock::Mutex<crate::handles::Table>,
    /// Its own events, semaphores and mutexes, which are in its memory.
    pub signals: crate::signals::Tables,
    /// Where this program's own exception dispatcher is, if it has
    /// registered one.
    ///
    /// A fault is delivered there instead of ending the program - which
    /// is the whole of `__try`/`__except` from the kernel's side. Zero
    /// for a program that has not asked, and for the one that is
    /// currently handling a fault: a fault inside the dispatcher is not
    /// something the dispatcher can be asked to handle, and sending it
    /// there would loop.
    pub dispatcher: AtomicU64,
    /// Where this program's function table is, and how big.
    ///
    /// Kept so a fault can be reported with a call stack. The table is
    /// inside the mapped image, so walking it needs no file and no
    /// second copy - only knowing where to look, which is this.
    ///
    /// Zero for a program that has none: an ELF binary, or a PE built
    /// without one, which cannot be walked and says so rather than
    /// producing a plausible chain.
    pub functions_rva: u32,
    pub functions_size: u32,
    /// How much of the image is mapped, which bounds every read the walk
    /// makes into it.
    pub image_size: u32,
    /// Every image in this process after the program: its libraries.
    ///
    /// Unwinding needs to know which image an address belongs to,
    /// because the table that describes a function is the table of *that*
    /// image and the offsets in it are relative to *that* base. Without
    /// this, a fault or a throw anywhere inside a library could not be
    /// walked at all: the address was looked up in the program's table,
    /// found nothing, and the walk stopped at the first frame.
    ///
    /// It is why `_CxxThrowException` had to be naked and describe its
    /// caller instead of itself - the shim it lives in was invisible to
    /// the walk. That workaround is still right, because a throw really
    /// does come from the program, but it was standing in for this.
    pub modules: crate::lock::Mutex<[Module; MAX_MODULES]>,
    /// The images `image_for` has found readable whole, by base, each
    /// with the `images_changed` count it was checked at. Checking is a
    /// walk of every page - UnityPlayer.dll's 7,700, GameAssembly.dll's
    /// more - and an unwind asks it of every frame: Unity's main thread
    /// spent 83% of its time there, capturing a stack for each line its
    /// log wrote (2026-12-27).
    pub images_checked: crate::lock::Mutex<[(u64, u64); MAX_MODULES]>,
    /// Bumped whenever memory is unmapped or reprotected over an image
    /// (vm.rs `tell_everyone`), or an image is placed: what makes a
    /// check above stale.
    pub images_changed: AtomicU64,
    /// The same libraries by name, with their exports, for lookups at
    /// run time. `modules` is what the unwinder walks; this is what
    /// `GetProcAddress` reads.
    pub libraries: crate::lock::Mutex<alloc::vec::Vec<Loaded>>,
    /// Imports nothing provided, as `library!function`, in the order
    /// they were bound to trap addresses: the index is the trap's
    /// (see `user::PE_TRAPS`).
    pub unresolved: crate::lock::Mutex<alloc::vec::Vec<alloc::string::String>>,
    /// Which shared regions this process holds a handle on.
    ///
    /// It is this process's own table: the handle a program is given is
    /// an index into it (plus one), and the entry is the region's number
    /// in `shm`, or zero for a closed slot. A program could once pass any
    /// number and reach whichever region had it - another process's
    /// mapping, read-write. Now a number means something only if this
    /// table says so.
    pub mappings: crate::lock::Mutex<alloc::vec::Vec<Held>>,
    /// The regions this process's views hold open, one entry per view.
    /// A view keeps its region alive after the handle closes, as on
    /// Windows; these go when the views are unmapped or the process ends.
    pub view_holds: crate::lock::Mutex<alloc::vec::Vec<u64>>,
    /// The images it has pages of that are not its own (`imgcache.rs`): they
    /// go after its tables do.
    pub image_holds: crate::lock::Mutex<alloc::vec::Vec<alloc::sync::Arc<crate::imgcache::Template>>>,
    /// How deep each thread is in delivering an exception to itself:
    /// (thread handle, depth). Per thread, because two threads of one
    /// program faulting at once are two deliveries, not one nested in
    /// the other.
    pub dispatching_threads: crate::lock::Mutex<alloc::vec::Vec<(u64, u64)>>,
    /// Where this program's standard input, output and error go.
    ///
    /// Its handles' numbers, or zero for none. A number says nothing of
    /// whether the handle is there: a parent can name one it did not pass
    /// on, and the program finds out when it writes.
    pub std_in: u64,
    pub std_out: u64,
    pub std_err: u64,
    /// Its address space as `VirtualAlloc` sees it: which ranges are
    /// reserved, which pages committed and how protected (`vm.rs`). It
    /// replaced a bump through a quarter of a gigabyte that never gave
    /// anything back, which Unity's first four-gigabyte reservation
    /// overran on its own.
    pub vm: crate::lock::Mutex<crate::vm::Vm>,
    /// Pages it has committed and not yet touched, which the machine has
    /// promised to find frames for (see `vm::charge`).
    pub vm_unbacked: AtomicU64,
    /// How much of the shared-mapping window has been used for views.
    ///
    /// A bump, never reused: unmapping a view leaves its address spent
    /// for the life of the process. That is wasteful and it is bounded -
    /// the window is large and a program maps a handful - and the
    /// alternative is a free list whose only purpose would be to let a
    /// program that maps and unmaps in a loop keep going.
    pub views_used: AtomicU64,
    /// What it passed to exit, or `u64::MAX` while it still runs.
    pub exited: AtomicU64,
    /// Set once the process is over: it called exit, or it was stopped
    /// from outside. Every thread of it reads this on its way back to
    /// ring 3 and leaves instead - see `syscall::dispatch` and the
    /// timer - so a process ends as a whole rather than one thread at a
    /// time, which is what `ExitProcess` means on Windows.
    pub ending: core::sync::atomic::AtomicBool,
    /// The kernel stack pointer to go back to when it is finished. The
    /// word it points at is the address to resume at, so returning is
    /// a `ret`.
    pub return_rsp: AtomicU64,
    /// Where its thread block is, for the GS base.
    pub teb: u64,
    /// Where its thread-local storage is, for the FS base.
    ///
    /// Linux keeps thread-local storage behind FS where Windows keeps
    /// its thread block behind GS, and a static C runtime sets this
    /// through `arch_prctl` before it does anything else. It has to be
    /// remembered rather than only written, because a thread switch
    /// puts another program's registers in place and this one has to
    /// get its own back.
    pub fs_base: AtomicU64,
    /// Where it starts, and on what stack. Recorded when the program
    /// is laid out, used when something decides to run it - which may
    /// be a different thread at a later moment.
    pub entry: u64,
    /// What to hand the entry point.
    ///
    /// For a Windows program this is the program's own entry, because
    /// `entry` above is the shim's startup function - it runs every
    /// library's `DllMain` and then jumps here. The indirection exists
    /// because `DllMain` is a Win64 call taking three arguments and the
    /// kernel's way into ring 3 passes one.
    pub entry_arg: u64,
    pub stack: u64,
    /// The top-level page table it ran under, for saying so afterwards.
    pub cr3: u64,
    /// Whether this program is kept off the network: it can make no
    /// socket and resolve no name, and is told so the way a machine
    /// with no network tells it. Set when it is created - by the shell
    /// for an AUTORUN line marked `offline`, or by inheritance from the
    /// process that started it - and never changed after, so there is
    /// no moment at which it could have reached anything.
    ///
    /// For a game whose servers' owners have not yet been asked whether
    /// a client on this system may connect (Monsters & Memories,
    /// 2026-12-24): its requests fail as they would on a machine with
    /// no network, rather than reaching servers nobody agreed to.
    pub offline: bool,
    /// Whether the first refusal has been said in the log.
    pub offline_noted: core::sync::atomic::AtomicBool,
}

/// Set by the shell for exactly as long as it is starting a program
/// from an AUTORUN line marked `offline` (`OfflineSpawn`). Read only
/// when a process is created with no process behind it - the shell's
/// own starts; one program starting another passes its own flag on.
static SHELL_OFFLINE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Every network call refused to an offline program, for the boot check
/// to tell a refusal from a network that simply failed.
pub static NETWORK_REFUSALS: AtomicU64 = AtomicU64::new(0);

/// The shell's `offline` for the program it is about to start, for as
/// long as this lives.
pub struct OfflineSpawn;

impl OfflineSpawn {
    pub fn begin() -> Self {
        SHELL_OFFLINE.store(true, Ordering::SeqCst);
        OfflineSpawn
    }
}

impl Drop for OfflineSpawn {
    fn drop(&mut self) {
        SHELL_OFFLINE.store(false, Ordering::SeqCst);
    }
}

/// Whether the program making this call is kept off the network - and,
/// the first time it is refused, a line in the log saying so, so a
/// program's network errors are not mistaken for the network's.
pub fn refuse_network(what: &str) -> bool {
    let Some(p) = current() else { return false };
    if !p.offline {
        return false;
    }
    NETWORK_REFUSALS.fetch_add(1, Ordering::Relaxed);
    if !p.offline_noted.swap(true, Ordering::AcqRel) {
        crate::serial_println!("  network refused ({}): this program runs offline - every socket and name \
                                lookup it asks for fails as on a machine with no network", what);
    }
    true
}

impl Process {
    pub fn new(id: u64, space: AddressSpace, teb: u64) -> Self {
        let body = crate::life::Body::new(id);
        Self {
            id,
            space,
            abi: Abi::Native,
            command_line: alloc::string::String::new(),
            start: crate::start::Start::default(),
            start_room: 0,
            image_path: alloc::string::String::new(),
            fs_base: AtomicU64::new(0),
            entry_arg: 0,
            heap_used: AtomicU64::new(0),
            threads_used: crate::user::SlotSet::new(),
            strand: crate::life::Strand::new(body.clone()),
            body,
            pins: AtomicU64::new(0),
            start_written: core::sync::atomic::AtomicBool::new(false),
            left_with: AtomicU64::new(0),
            first_ran: AtomicU64::new(0),
            spent: AtomicU64::new(0),
            function_tables: crate::lock::Mutex::new(alloc::vec::Vec::new()),
            thread_slots: crate::lock::Mutex::new(crate::user::ThreadSlots::new()),
            stack_reserve: 0,
            dll_used: AtomicU64::new(0),
            views_used: AtomicU64::new(0),
            vm: crate::lock::Mutex::new(crate::vm::Vm::new()),
            vm_unbacked: AtomicU64::new(0),
            std_in: 0,
            std_out: 0,
            std_err: 0,
            mappings: crate::lock::Mutex::new(alloc::vec::Vec::new()),
            view_holds: crate::lock::Mutex::new(alloc::vec::Vec::new()),
            image_holds: crate::lock::Mutex::new(alloc::vec::Vec::new()),
            dispatching_threads: crate::lock::Mutex::new(alloc::vec::Vec::new()),
            handles: crate::lock::Mutex::new(crate::handles::Table::default()),
            signals: crate::signals::Tables::none(),
            modules: crate::lock::Mutex::new([Module::NONE; MAX_MODULES]),
            images_checked: crate::lock::Mutex::new([(0, 0); MAX_MODULES]),
            images_changed: AtomicU64::new(0),
            libraries: crate::lock::Mutex::new(alloc::vec::Vec::new()),
            unresolved: crate::lock::Mutex::new(alloc::vec::Vec::new()),
            dispatcher: AtomicU64::new(0),
            functions_rva: 0,
            functions_size: 0,
            image_size: 0,
            exited: AtomicU64::new(u64::MAX),
            ending: core::sync::atomic::AtomicBool::new(false),
            return_rsp: AtomicU64::new(0),
            teb,
            entry: 0,
            stack: 0,
            cr3: 0,
            // A process started by another is offline if that one is;
            // one the shell starts, if its AUTORUN line said so.
            offline: match current() {
                Some(creator) => creator.offline,
                None => SHELL_OFFLINE.load(Ordering::SeqCst),
            },
            offline_noted: core::sync::atomic::AtomicBool::new(false),
        }
    }
}

/// The one holding the core.
///
/// A raw pointer, because the system call path reaches it from ring 3
/// with no borrow of anything and cannot wait on a lock the program it
/// is serving might be holding. Null means the kernel has the core.
///
/// One per core, because which process holds a core is a fact about
/// that core.
///
/// This was one pointer for the whole machine, with a comment saying it
/// "becomes per-CPU at the same time as the run queues do, and the
/// comment is here so that whoever does that finds this". The run queues
/// became per-CPU and whoever did that did not find this.
///
/// What it cost: core zero running a program, core two running its
/// child, and core two writing null here when the child finished. Core
/// zero's program then asked which process it was and was told none -
/// so it concluded it had nowhere to return to and halted the core. On
/// four cores the timing hid it; on sixteen it did not.
static CURRENT: [AtomicPtr<Process>; crate::percpu::MAX_CPUS] =
    [const { AtomicPtr::new(core::ptr::null_mut()) }; crate::percpu::MAX_CPUS];

/// This core's entry. Found without GS, so it is the same answer from a
/// system call and from an interrupt handler.
fn here() -> &'static AtomicPtr<Process> {
    let cpu = crate::percpu::core_index();
    &CURRENT[if cpu < crate::percpu::MAX_CPUS { cpu } else { 0 }]
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// Makes this process the running one. Returns the previous, which is
/// null unless something has gone wrong.
///
/// # Safety
/// `p` must outlive the time it is current.
pub unsafe fn become_current(p: *mut Process) -> *mut Process {
    here().swap(p, Ordering::AcqRel)
}

/// The running process as a raw pointer, for the places that have to
/// hand it to something else rather than read it.
pub fn current_ptr() -> *mut Process {
    here().load(core::sync::atomic::Ordering::Acquire)
}

pub fn current() -> Option<&'static Process> {
    let p = here().load(Ordering::Acquire);
    if p.is_null() {
        None
    } else {
        Some(unsafe { &*p })
    }
}

pub fn running() -> bool {
    !here().load(Ordering::Acquire).is_null()
}

/// Whether the process this core is running has been told to end.
///
/// Asked by the thread itself, at the points where it could leave: on
/// the way back to ring 3, and inside the kernel's longer waits on a
/// program's behalf, which give up early rather than finish a wait for
/// a program that is no longer there to be told the answer.
pub fn ending() -> bool {
    current().is_some_and(|p| p.ending.load(Ordering::Acquire))
}

/// Every process that has been laid out and not yet released.
///
/// Kept so that something other than a process's own threads can find
/// it - the shell asking what a program is stuck on, or stopping it -
/// and, as much, so that it can be found *safely*. A process is freed by
/// whichever thread ran it, the moment it ends; anything holding a bare
/// pointer to one from a thread list could be reading freed memory a
/// moment later. Releasing takes this lock to leave the list, so a
/// reader holding it holds every process in it alive.
static LIVE: crate::lock::Mutex<alloc::vec::Vec<usize>> = crate::lock::Mutex::new(alloc::vec::Vec::new());

/// Puts a freshly laid out process on the list.
pub fn register(p: *mut Process) {
    let mut held = crate::thread::hold(&LIVE);
    unsafe { &*p }.body.running.store(p, Ordering::Release);
    held.push(p as usize);
}

/// A process that is not freed while this is held. For another's: one's
/// own is not freed while its threads are in the kernel.
pub struct Pinned(*const Process);

impl core::ops::Deref for Pinned {
    type Target = Process;
    fn deref(&self) -> &Process {
        unsafe { &*self.0 }
    }
}

impl Drop for Pinned {
    fn drop(&mut self) {
        self.pins.fetch_sub(1, Ordering::Release);
    }
}

/// The process behind what a handle names, if it has not been taken apart.
/// It may have been told to end.
pub fn pin(body: &crate::life::Body) -> Option<Pinned> {
    let _held = crate::thread::hold(&LIVE);
    let p = body.running.load(Ordering::Acquire);
    if p.is_null() {
        return None;
    }
    unsafe { &*p }.pins.fetch_add(1, Ordering::Acquire);
    Some(Pinned(p))
}

/// Takes a process off the list, before it is freed. Waits for anybody
/// still looking at it.
pub fn unregister(p: *mut Process) {
    {
        let mut held = crate::thread::hold(&LIVE);
        unsafe { &*p }.body.running.store(core::ptr::null_mut(), Ordering::Release);
        held.retain(|&q| q != p as usize);
    }
    while unsafe { &*p }.pins.load(Ordering::Acquire) != 0 {
        crate::thread::yield_now();
    }
}

/// Cycles a live process's threads have spent in it, the ended ones'
/// included. None if it is not live.
pub fn spent_in(p: *const Process) -> Option<u64> {
    let ended = {
        let held = crate::thread::hold(&LIVE);
        let found = held.iter().find(|&&q| q as *const Process == p)?;
        unsafe { &*(*found as *const Process) }.spent.load(Ordering::Relaxed)
    };
    Some(ended + crate::thread::threads_of(p).iter()
        .filter_map(|g| crate::thread::ran(g.handle)).sum::<u64>())
}

/// Runs `f` on a live process, found by id or by name (the first word
/// of its command line, any case, `.EXE` optional), with the list held
/// so it cannot be freed meanwhile. `f` must not wait on the process.
pub fn with_live<T>(which: &str, f: impl FnOnce(&Process) -> T) -> Option<T> {
    let held = crate::thread::hold(&LIVE);
    let want = which.to_ascii_uppercase();
    let id: Option<u64> = which.parse().ok();
    let found = held.iter().map(|&p| unsafe { &*(p as *const Process) }).find(|p| {
        if id == Some(p.id) {
            return true;
        }
        let name = p.name().to_ascii_uppercase();
        name == want || name.strip_suffix(".EXE") == Some(want.as_str())
    });
    let answer = found.map(f);
    drop(held);
    answer
}

/// Runs `f` on the process a thread is running, if it is still live -
/// for the shell, which knows a program it started by the thread it
/// started it on.
pub fn with_running<T>(thread: crate::thread::Handle, f: impl FnOnce(&Process) -> T)
    -> Option<T>
{
    let held = crate::thread::hold(&LIVE);
    let p = crate::thread::process_of(thread) as usize;
    let answer = if p != 0 && held.contains(&p) {
        Some(f(unsafe { &*(p as *const Process) }))
    } else {
        None
    };
    drop(held);
    answer
}

/// Every live process, as (id, name, threads in it).
pub fn live() -> alloc::vec::Vec<(u64, alloc::string::String, usize)> {
    let held = crate::thread::hold(&LIVE);
    held.iter()
        .map(|&p| {
            let p = unsafe { &*(p as *const Process) };
            (p.id, alloc::string::String::from(p.name()),
             crate::thread::threads_of(p).len())
        })
        .collect()
}

/// The page tables the kernel runs under when no process does.
///
/// Recorded once, at boot, before anything has switched away from
/// them. A scheduler leaving a process has to put something back and
/// this is the only correct answer.
static KERNEL_TABLES: AtomicU64 = AtomicU64::new(0);

pub fn remember_kernel_tables() {
    let (frame, _) = Cr3::read();
    KERNEL_TABLES.store(frame.start_address().as_u64(), Ordering::Release);
}

pub fn kernel_tables() -> Option<PhysFrame> {
    let at = KERNEL_TABLES.load(Ordering::Acquire);
    if at == 0 {
        return None;
    }
    Some(PhysFrame::containing_address(x86_64::PhysAddr::new(at)))
}

/// The kernel's own tables, with the tag every core agrees they are
/// cached under.
pub fn kernel_loaded() -> Option<crate::tlb::Loaded> {
    Some(crate::tlb::Loaded {
        frame: kernel_tables()?,
        tag: if crate::tlb::active() { crate::tlb::KERNEL } else { 0 },
    })
}

impl AddressSpace {
    /// The frame its top-level table is in, for loading into CR3.
    pub fn frame(&self) -> PhysFrame {
        self.pml4
    }
}

/// Records where the running program keeps its thread-local storage.
pub fn set_fs_base(at: u64) {
    if let Some(p) = current() {
        p.fs_base.store(at, core::sync::atomic::Ordering::Relaxed);
    }
}

/// What the running program last asked for, or zero.
pub fn fs_base() -> u64 {
    current().map_or(0, |p| p.fs_base.load(core::sync::atomic::Ordering::Relaxed))
}

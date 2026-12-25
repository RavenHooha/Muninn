//! The shared memory check's driver half (the compiler's is
//! userland/shader/src/compile/shared_check.rs): a small buffer per
//! device that a checked compute shader writes a record into when one of
//! its threads is about to access shared memory past the end, and the
//! reading of it - after a submission's fence passes, and when the
//! device is lost, which is when a record matters most: the access that
//! wrote it then faulted, and the record says which thread, which
//! workgroup and which address.
//!
//! Every dispatch's slot 0 carries the buffer's card address and the
//! pipeline's dump number at `shader::SHARED_CHECK_AT` (cmd.rs
//! `record_dispatch`), so a record names the dump whose code and SPIR-V
//! the log already holds, and its site is an instruction of that code
//! (the table `create_compute` logs).

use crate::device::card_memory;
use crate::{log, Lock};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Whether compute pipelines are compiled with the check. On while the
/// game this driver is for faults with "address out of range" at a
/// shared memory load whose index the build machine cannot reproduce:
/// the check costs a comparison, a few loads and two predicated stores
/// per shared access, which nothing here is yet fast enough to notice.
/// Off, every compute shader is the plain compile, byte for byte.
pub const ON: bool = true;

/// The record buffer's bytes: the record is the first
/// `shader::SHARED_RECORD_WORDS` words; a page, the least the kernel
/// gives.
const BYTES: u64 = 4096;

/// Each live device's record buffer, as the program sees it (zero: a
/// free slot). A fence wait knows no device, so the waits read every
/// buffer there is; VKCOMPUTE has made six devices one after another.
static BUFFERS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

/// Held while a record is read and cleared, so two threads that both see
/// it do not both say it.
static READING: Lock = Lock::new();

/// A record buffer for a new device, cleared: (program address, card
/// address), or zeros when the check is off, or there is no memory for
/// one or no room to remember it - the device's shaders are then
/// compiled without the check.
pub fn allocate() -> (u64, u64) {
    if !ON {
        return (0, 0);
    }
    let Some((cpu, gpu)) = card_memory(BYTES) else { return (0, 0) };
    for w in 0..shader::SHARED_RECORD_WORDS {
        unsafe { core::ptr::write_volatile((cpu as *mut u32).add(w), 0) };
    }
    for slot in &BUFFERS {
        if slot.compare_exchange(0, cpu, Relaxed, Relaxed).is_ok() {
            return (cpu, gpu);
        }
    }
    unsafe { crate::muninn_gpu(crate::op::FREE, cpu, 0) };
    (0, 0)
}

/// A device's buffer (its program address) forgotten as the device goes
/// - read one last time first.
pub fn release(cpu: u64) {
    if cpu == 0 {
        return;
    }
    report();
    for slot in &BUFFERS {
        let _ = slot.compare_exchange(cpu, 0, Relaxed, Relaxed);
    }
}

/// Every record buffer read: a record found is said in the log, once,
/// and cleared. Cheap when there is none - one word read a buffer - so
/// it can follow every fence that passes.
pub fn report() {
    if !ON {
        return;
    }
    for slot in &BUFFERS {
        let cpu = slot.load(Relaxed);
        if cpu == 0 {
            continue;
        }
        let at = cpu as *mut u32;
        if unsafe { core::ptr::read_volatile(at) } & 0xffff_0000 != shader::SHARED_RECORD_MAGIC {
            continue;
        }
        let _held = READING.hold();
        let words: [u32; shader::SHARED_RECORD_WORDS] =
            core::array::from_fn(|k| unsafe { core::ptr::read_volatile(at.add(k)) });
        let Some(r) = shader::read_shared_record(&words) else { continue };
        for k in 0..shader::SHARED_RECORD_WORDS {
            unsafe { core::ptr::write_volatile(at.add(k), 0) };
        }
        let whole = match (r.group, r.limit) {
            (Some([x, y, z]), Some(limit)) => {
                alloc::format!("past its {limit} bytes, thread {} of workgroup ({x},{y},{z})", r.thread)
            }
            _ => alloc::format!("thread {}; the workgroup and the limit are unknown - another thread's \
                                 record overlapped this one", r.thread),
        };
        log!("vulkan: shared memory out of range in dump {}: site {}, byte address {} + size {}, {whole}",
             r.tag, r.site, r.address, r.size);
    }
}

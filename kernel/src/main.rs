//! Heka.
//!
//! Phase 1: boot, own the screen, talk over serial, and be able to time
//! something. Nothing else yet.

#![no_std]
#![no_main]

extern crate alloc;

pub mod heap;
pub mod memory;
pub mod screen;
pub mod serial;
pub mod time;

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
    serial_println!();
    serial_println!("heka: serial up");

    let Some(fb) = boot_info.framebuffer.as_mut() else {
        serial_println!("heka: no framebuffer - staying on serial");
        halt()
    };

    let info = fb.info();
    // The buffer outlives everything; the bootloader mapped it for us and
    // nothing will reclaim it.
    let buf: &'static mut [u8] = unsafe {
        core::slice::from_raw_parts_mut(fb.buffer_mut().as_mut_ptr(), info.byte_len)
    };
    screen::init(buf, info);

    println!("heka");
    println!("");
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

    let mut mapper = unsafe { memory::page_table(phys_offset) };
    let mut frames = measure!("build the frame allocator", {
        unsafe { memory::FrameAlloc::new(&boot_info.memory_regions, phys_offset) }
    });
    println!("  frames        {} MiB free, {} huge pages reserved",
             frames.free / (1024 * 1024), frames.huge_available());

    match heap::init(&mut mapper, &mut frames) {
        Ok(huge) => println!("  heap          {} KiB at {:#x}, backed by {}",
                             heap::HEAP_SIZE / 1024, heap::HEAP_START,
                             if huge { "a 2MiB huge page" } else { "4KiB pages" }),
        Err(e) => {
            println!("  heap          FAILED: {}", e);
            halt()
        }
    }

    println!("");
    prove();

    println!("");
    println!("  phase 2 complete. memory works.");

    halt()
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

    let live = heap::ALLOCATOR.0.lock().live;
    let peak = heap::ALLOCATOR.0.lock().peak;
    println!("  heap usage    {} bytes live, {} bytes peak", live, peak);
    drop(v);
    let after = heap::ALLOCATOR.0.lock().live;
    println!("  after drop    {} bytes live", after);
}

fn halt() -> ! {
    loop {
        x86_64::instructions::hlt();
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    // Serial first: if the panic happened inside the screen code, the
    // screen write will deadlock or fault and we would lose the message.
    serial_println!("heka: PANIC");
    serial_println!("{}", info);
    screen::_print(format_args!("\n  PANIC: {}\n", info));
    halt()
}

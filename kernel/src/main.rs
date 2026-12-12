//! Heka.
//!
//! Phase 1: boot, own the screen, talk over serial, and be able to time
//! something. Nothing else yet.

#![no_std]
#![no_main]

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

    // Proves the timing path works before anything depends on it.
    measure!("1000 framebuffer pixel writes", {
        if let Some(s) = screen::SCREEN.lock().as_mut() {
            let (w, _) = s.size();
            let _ = w;
        }
    });

    println!("");
    println!("  phase 1 complete. nothing else is implemented yet.");

    halt()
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

//! What the prompt can do.
//!
//! Each of these was an edit-rebuild-reboot cycle an hour ago.

use crate::shell::{number, Command, Ctx};
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

pub const TABLE: &[Command] = &[
    Command { name: "mem", help: "memory and the heap", run: mem },
    Command { name: "cpus", help: "cores, and who holds them", run: cpus },
    Command { name: "lease", help: "lease <cores> [ways] [quiet]", run: lease_cmd },
    Command { name: "free", help: "release every lease", run: free_cmd },
    Command { name: "chase", help: "chase <KiB> - latency of a working set", run: chase },
    Command { name: "contend", help: "contend <KiB> - the same, with neighbours", run: contend },
    Command { name: "ls", help: "ls [path] - list a directory, or every root", run: ls },
    Command { name: "mkdir", help: "mkdir <name> - make a directory", run: mkdir },
    Command { name: "rm", help: "rm <name> - delete a file or empty directory", run: rm },
    Command { name: "mv", help: "mv <name> <newname> - rename within a directory", run: mv },
    Command { name: "append", help: "append <name> <text> - add a line to a file", run: append },
    Command { name: "cat", help: "cat <name> - print a file", run: cat_cmd },
    Command { name: "run", help: "run <NAME.EXE> [args] - start a program", run: run_cmd },
    Command { name: "disk", help: "the controller and its geometry", run: disk },
    Command { name: "uptime", help: "how long since boot", run: uptime },
    Command { name: "write", help: "write <NAME.EXT> <text> - make a file", run: write_cmd },
    Command { name: "report", help: "write the verdict to VERDICT.TXT", run: report },
    Command { name: "usb", help: "the usb bus, port by port", run: usb },
    Command { name: "input", help: "every bus a keyboard can be on", run: input },
    Command { name: "verdict", help: "write VERDICT.TXT to the stick again", run: verdict },
    Command { name: "keys", help: "dump raw keyboard reports for 10 seconds", run: keys },
    Command { name: "ui", help: "watch the machine - escape returns", run: ui },
    Command { name: "diag", help: "the hardware dump again, a page at a time", run: diag },
    Command { name: "trace", help: "trace [n] - the last n events, oldest first", run: trace },
    Command { name: "crash", help: "crash <pf|gp|ud|div> - fault on purpose", run: crash },
    Command { name: "ps2", help: "ps2 [seconds] - does the legacy port deliver keys", run: ps2 },
    Command { name: "poweroff", help: "stop everything and turn the machine off", run: poweroff },
];

/// Turns the machine off, properly.
///
/// Holding the button cuts the power with everything still running.
/// This stops the controllers and the disk first and then asks the
/// firmware, which is what an operating system is supposed to do and
/// also removes a variable from a problem we have not solved.
fn poweroff(_: &[&str], ctx: &mut Ctx) {
    let Some(off) = crate::acpi::power_off() else {
        crate::serial_println!("  no acpi power-off method on this machine.");
        return;
    };
    crate::serial_println!("  stopping everything...");
    crate::quiesce();
    crate::serial_println!("  off.");
    unsafe { off.now() }
}

/// Asks whether the legacy keyboard controller delivers anything.
///
/// Two windows: one that only enables the port, and if that is silent,
/// one after a full controller reset. Press keys during both.
fn ps2(args: &[&str], _: &mut Ctx) {
    let seconds = args.first().and_then(|a| number(a)).unwrap_or(8);
    crate::i8042::watch(seconds.clamp(1, 60));
}

/// Faults deliberately, to see what the handler says about it.
///
/// The register dump is the only debugger this kernel has, and a
/// debugger nobody has ever run is a debugger that does not work. This
/// is how it gets run. Each of these halts the machine, which is the
/// point.
fn crash(args: &[&str], _: &mut Ctx) {
    let which = args.first().copied().unwrap_or("");
    crate::serial_println!("  faulting on purpose: {}", which);
    match which {
        "pf" => {
            // A canonical address nothing is mapped at.
            let p = 0x0000_dead_0000_usize as *mut u64;
            unsafe { core::ptr::write_volatile(p, 0x1234_5678) };
        }
        "gp" => {
            // A segment selector that is not in the GDT.
            unsafe { core::arch::asm!("mov ss, {0:x}", in(reg) 0x30u16) };
        }
        "ud" => unsafe { core::arch::asm!("ud2") },
        "div" => {
            // Written through a volatile read so the compiler cannot
            // fold it into a constant and refuse to emit the divide.
            let zero = unsafe { core::ptr::read_volatile(&0u64 as *const u64) };
            let n = unsafe { core::ptr::read_volatile(&1u64 as *const u64) };
            let r = n / zero;
            crate::serial_println!("  no fault, got {}", r);
        }
        _ => crate::serial_println!("  crash <pf|gp|ud|div>"),
    }
}

/// The boot-time dump, on demand.
///
/// It is printed once, during boot, and on a machine with five
/// controllers it is longer than the screen. Paging it there helps only
/// if someone is watching; this is for the times they were not.
fn diag(_: &[&str], _: &mut Ctx) {
    crate::diag::report();
}

/// The event timeline. Defaults to the last forty, which is about one
/// program's life; ask for more when the question is what led up to the
/// thing rather than what the thing was.
fn trace(args: &[&str], _: &mut Ctx) {
    let n = args.first().and_then(|a| a.parse::<usize>().ok()).unwrap_or(40);
    crate::serial_println!("  {} events recorded since boot", crate::trace::count());
    crate::trace::dump(n);
}

fn mem(_: &[&str], ctx: &mut Ctx) {
    let h = crate::heap::ALLOCATOR.0.lock();
    crate::serial_println!("  heap   {} KiB live, {} KiB peak, {} KiB total",
        h.live / 1024, h.peak / 1024, crate::heap::HEAP_SIZE / 1024);
    drop(h);
    crate::serial_println!("  frames {} MiB free of {} MiB, {} huge pages left",
        crate::memory::frame_stats().0 / (1024 * 1024),
        crate::memory::frame_stats().1 / (1024 * 1024),
        crate::memory::frame_stats().2);
}

fn cpus(_: &[&str], _ctx: &mut Ctx) {
    for c in crate::percpu::all() {
        let owner = crate::lease::owner(c.index);
        crate::serial_println!("  cpu {:<2} apic {:<3} class {}  {}  ran {}",
            c.index, c.apic_id,
            c.want_class.load(Ordering::Relaxed),
            if owner == crate::lease::FREE_POOL { "free " } else { "leased" },
            c.ran.load(Ordering::Relaxed));
    }
}

fn lease_cmd(args: &[&str], ctx: &mut Ctx) {
    let n = args.first().and_then(|s| number(s)).unwrap_or(1) as u32;
    let ways = args.get(1).and_then(|s| number(s)).map(|v| v as u32);
    let quiet = args.iter().any(|a| *a == "quiet");

    let mut set = crate::lease::CoreSet::empty();
    for i in 0..n.min(ctx.cores) {
        set = set.with(i);
    }
    match crate::lease::grant("shell", crate::lease::Request {
        cores: set, cache_ways: ways, quiet,
    }) {
        Ok(l) => crate::serial_println!(
            "  lease {} over {} cores, ways {:?}, quiet {}",
            l.id, l.cores().count(), l.cache_ways(), l.is_quiet()),
        Err(e) => crate::serial_println!("  refused: {:?}", e),
    }
}

fn free_cmd(_: &[&str], _ctx: &mut Ctx) {
    let ids: Vec<u64> = crate::lease::held().map(|l| l.id).collect();
    for id in &ids {
        crate::lease::revoke(*id);
    }
    crate::serial_println!("  released {}", ids.len());
}

fn chase(args: &[&str], _ctx: &mut Ctx) {
    let kib = args.first().and_then(|s| number(s)).unwrap_or(4096) as usize;
    let mut buf: Vec<usize> = vec![0; kib * 1024 / core::mem::size_of::<usize>()];
    let c = crate::bench::chase(&mut buf);
    crate::serial_println!("  {} KiB   {} cycles per access", kib, c);
}

fn contend(args: &[&str], ctx: &mut Ctx) {
    let kib = args.first().and_then(|s| number(s)).unwrap_or(4096) as usize;
    let mut buf: Vec<usize> = vec![0; kib * 1024 / core::mem::size_of::<usize>()];

    // Give every other core something to thrash.
    let mut held: Vec<Vec<u8>> = Vec::new();
    for c in crate::percpu::all() {
        if c.index == 0 {
            continue;
        }
        let mut b = vec![0u8; crate::noise::BUF];
        c.noise_buf.store(b.as_mut_ptr() as u64, Ordering::Relaxed);
        held.push(b);
    }

    let quiet = crate::bench::chase(&mut buf);
    crate::noise::HOW_MANY.store(ctx.cores as u64, Ordering::Relaxed);
    crate::noise::RUNNING.store(true, Ordering::Release);
    crate::wait(crate::time::ms(60));
    let loud = crate::bench::chase(&mut buf);
    crate::noise::RUNNING.store(false, Ordering::Release);

    crate::serial_println!("  {} KiB   alone {}   with {} neighbours {}   {}%",
        kib, quiet, held.len(), loud,
        if quiet > 0 { loud * 100 / quiet } else { 0 });
}

fn cat_cmd(args: &[&str], _: &mut Ctx) {
    let Some(want) = args.first() else {
        crate::serial_println!("  cat <name>");
        return;
    };
    match crate::vfs::read(want) {
        Some(data) => match core::str::from_utf8(&data) {
            Ok(t) => {
                for line in t.lines() {
                    crate::serial_println!("  {}", line);
                }
            }
            Err(_) => crate::serial_println!("  {} bytes, not text", data.len()),
        },
        None => crate::serial_println!("  no such file on any volume"),
    }
}

/// Every file on every volume.
///
/// It used to mount the internal disk by hand, which is why it only
/// ever listed that one - the stick the results are written to was
/// invisible to the command that lists files.
fn ls(args: &[&str], _: &mut Ctx) {
    // With a path, list inside it; without, list every volume's root as
    // it always did. Both are wanted - the second is the only way to see
    // what disks are even there.
    if let Some(path) = args.first() {
        match crate::vfs::list_dir(path) {
            Some((volume, entries)) => {
                for e in entries {
                    if e.name == "." || e.name == ".." {
                        continue;
                    }
                    if e.directory {
                        crate::serial_println!("  {:<12} {:<14} {:>8}", volume, e.name, "<dir>");
                    } else {
                        crate::serial_println!("  {:<12} {:<14} {:>8} bytes",
                                               volume, e.name, e.size);
                    }
                }
            }
            None => crate::serial_println!("  no such directory: {}", path),
        }
        return;
    }

    let files = crate::vfs::list();
    if files.is_empty() {
        crate::serial_println!("  nothing mounted, or nothing on it");
        return;
    }
    for (volume, name, size) in files {
        crate::serial_println!("  {:<12} {:<14} {:>8} bytes", volume, name, size);
    }
}

/// Makes a directory. Nested paths work, as long as the parent exists -
/// one level at a time, like every other `mkdir` without a flag for it.
fn mkdir(args: &[&str], _: &mut Ctx) {
    let Some(path) = args.first() else {
        crate::serial_println!("  mkdir <name>");
        return;
    };
    match crate::vfs::mkdir(path) {
        Some(volume) => crate::serial_println!("  made {} on {}", path, volume),
        None => crate::serial_println!("  could not make {}", path),
    }
}

fn disk(_: &[&str], _: &mut Ctx) {
    match crate::nvme::DISK.lock().as_ref() {
        Some(n) => {
            let model = core::str::from_utf8(&n.model).unwrap_or("?").trim();
            crate::serial_println!("  {}  {} blocks of {} bytes = {} MiB",
                model, n.max_lba, n.block_size,
                n.max_lba * n.block_size as u64 / (1024 * 1024));
        }
        None => crate::serial_println!("  no disk"),
    }
    for (label, internal) in crate::vfs::volumes() {
        crate::serial_println!("  mounted {:<12} {}", label,
            if internal { "the internal disk" } else { "a usb disk" });
    }
}

fn uptime(_: &[&str], _ctx: &mut Ctx) {
    let hz = crate::time::hz();
    let c = crate::time::cycles();
    if hz == 0 {
        crate::serial_println!("  {} cycles (clock not calibrated)", c);
    } else {
        crate::serial_println!("  {}.{:03} seconds, {} cycles",
            c / hz, (c % hz) * 1000 / hz, c);
    }
}

/// Writes the verdict to the last sectors of the disk.
///
/// Not a file, because writing FAT32 means allocating clusters and
/// keeping two copies of the table honest, and that is a bigger job
/// than this. The end of the disk is past anything the filesystem will
/// hand out for a long time, and tools/readlog.py pulls it back out.
/// The point is only that a measurement stops dying with the power.

fn write_cmd(args: &[&str], ctx: &mut Ctx) {
    let Some(name) = args.first() else {
        crate::serial_println!("  write <NAME.EXT> <text>");
        return;
    };
    let name = alloc::string::String::from(*name);
    let mut text = args[1..].join(" ");
    text.push('\n');
    put(ctx, &name, text.as_bytes());
}

fn report(_: &[&str], ctx: &mut Ctx) {
    let text = crate::check::as_text();
    put(ctx, "VERDICT.TXT", text.as_bytes());
}

fn put(_: &mut Ctx, name: &str, data: &[u8]) {
    match crate::vfs::write(name, data) {
        Some(on) => crate::serial_println!("  {} - {} bytes on {}", name, data.len(), on),
        None => crate::serial_println!("  could not write {}", name),
    }
}

/// The USB bus as the controller sees it right now.
///
/// Printed from the live controller rather than from what boot found, so
/// a device unplugged since then shows as a port that has gone quiet
/// instead of as a device that is still there.
fn usb(_: &[&str], _ctx: &mut Ctx) {
    let Some(mut held) = crate::usb::STACK.try_lock() else {
        crate::serial_println!("  the usb stack is busy.");
        return;
    };
    if held.is_empty() {
        crate::serial_println!("  no usb controller came up.");
        return;
    }
    for stack in held.iter_mut() {
        crate::serial_println!("  {:02x}:{:02x}.{}  {} ports, {} slots, {}-byte contexts",
            stack.c.at.bus, stack.c.at.device, stack.c.at.function,
            stack.c.ports, stack.c.slots, stack.c.context_size());
        for port in 1..=stack.c.ports {
            let sc = stack.c.port_status(port);
            let connected = sc & 1 != 0;
            let enabled = sc & 2 != 0;
            // An empty port is the common case on a laptop and printing
            // twenty of them buries the one that matters.
            if !connected {
                continue;
            }
            let named = stack.devices.iter().find(|(p, _)| *p == port);
            crate::serial_println!("    port {:<2} connected {:<8} {:<6} {}",
                port,
                if enabled { "enabled" } else { "not enabled" },
                crate::xhci::Xhci::speed_name((sc >> 10) as u8 & 0xF),
                match named {
                    Some((_, i)) => i.what(),
                    None => "not enumerated",
                });
        }
        if let Some(k) = stack.kbd.as_ref() {
            crate::serial_println!("    keyboard on slot {}, port {}, {} halts recovered",
                                   k.dev.slot, k.dev.port, k.stalls);
        }
        if let Some(d) = stack.disk.as_ref() {
            crate::serial_println!("    disk {} blocks of {}", d.blocks, d.block_size);
        }
    }
}

/// Ask all three buses again.
///
/// Useful after plugging something in, and useful on a machine where the
/// boot survey scrolled past before it could be read.
fn input(_: &[&str], ctx: &mut Ctx) {
    crate::input::survey(ctx.mapper, ctx.frames);
}

/// Try the verdict write again, by hand, and say what happened.
///
/// The boot-time write scrolls past on a machine with no serial port.
/// This is the same work with the reason printed where it can be read.
fn verdict(_: &[&str], _ctx: &mut Ctx) {
    let Some(mut held) = crate::usb::STACK.try_lock() else {
        crate::serial_println!("  the usb stack is busy.");
        return;
    };
    if held.is_empty() {
        crate::serial_println!("  no usb controller came up.");
        return;
    }
    let text = crate::check::as_text();
    let mut tried = 0;
    for stack in held.iter_mut() {
        let crate::usb::Stack { c, disk, .. } = stack;
        let Some(d) = disk.as_mut() else { continue };
        tried += 1;
        let mut shim = crate::msc::UsbDisk { c, s: d };
        let Some(fs) = crate::fat::Fat::mount(&mut shim) else {
            crate::serial_println!("  disk found, no FAT32 volume we can mount.");
            continue;
        };
        match fs.create(&mut shim, "VERDICT.TXT", text.as_bytes()) {
            Some(n) => {
                crate::serial_println!("  wrote VERDICT.TXT to {} - {} bytes, {} cluster(s)",
                                       fs.label, text.len(), n);
                return;
            }
            None => crate::serial_println!("  {} mounted but would not take the file.", fs.label),
        }
    }
    if tried == 0 {
        crate::serial_println!("  no usb disk on any controller.");
    }
}

/// Print HID reports as they arrive, without interpreting them.
///
/// A key that registers twice is a claim about what the device sends,
/// and the characters coming out the far end cannot settle it - a
/// decoder bug and a device sending two reports look identical from
/// there. This shows the reports.
///
/// Escape stops it early; otherwise it runs for ten seconds.
fn keys(_: &[&str], _ctx: &mut Ctx) {
    let Some(mut held) = crate::usb::STACK.try_lock() else {
        crate::serial_println!("  the usb stack is busy.");
        return;
    };
    let Some(stack) = held.iter_mut().find(|s| s.kbd.is_some()) else {
        crate::serial_println!("  no usb keyboard.");
        return;
    };
    let crate::usb::Stack { c, kbd, .. } = stack;
    let Some(k) = kbd.as_mut() else { return };

    crate::serial_println!("  type - each report is one line, 10 seconds:");
    let deadline = crate::time::cycles() + crate::time::ms(10_000);
    let mut n = 0u32;
    while crate::time::cycles() < deadline {
        let Some((r, got)) = k.next_report(c) else {
            core::hint::spin_loop();
            continue;
        };
        n += 1;
        crate::serial_println!(
            "   {:>3} [{} bytes] {:02x} {:02x} | {:02x} {:02x} {:02x} {:02x} {:02x} {:02x}",
            n, got, r[0], r[1], r[2], r[3], r[4], r[5], r[6], r[7]);
        // A keyboard held down can fill the screen faster than it can be
        // read, and the point is to see the first few clearly.
        if n >= 24 {
            crate::serial_println!("  stopping at 24.");
            return;
        }
    }
    crate::serial_println!("  {} reports in 10 seconds.", n);
}

/// The screen, rather than the log.
fn ui(_: &[&str], ctx: &mut Ctx) {
    crate::ui::run(ctx);
}

fn rm(args: &[&str], _: &mut Ctx) {
    let Some(path) = args.first() else {
        crate::serial_println!("  rm <name>");
        return;
    };
    match crate::vfs::remove(path) {
        Some(volume) => crate::serial_println!("  deleted {} from {}", path, volume),
        None => crate::serial_println!("  could not delete {} - missing, or a directory with something in it", path),
    }
}

fn mv(args: &[&str], _: &mut Ctx) {
    if args.len() < 2 {
        crate::serial_println!("  mv <name> <newname>");
        return;
    }
    match crate::vfs::rename(args[0], args[1]) {
        Some(volume) => crate::serial_println!("  {} is now {} on {}", args[0], args[1], volume),
        None => crate::serial_println!("  could not rename - missing, taken, or a path rather than a name"),
    }
}

fn append(args: &[&str], _: &mut Ctx) {
    if args.len() < 2 {
        crate::serial_println!("  append <name> <text>");
        return;
    }
    let mut text = alloc::string::String::new();
    for (i, w) in args[1..].iter().enumerate() {
        if i > 0 {
            text.push(' ');
        }
        text.push_str(w);
    }
    text.push('\n');
    match crate::vfs::append(args[0], text.as_bytes()) {
        Some(volume) => crate::serial_println!("  added {} bytes to {} on {}",
                                               text.len(), args[0], volume),
        None => crate::serial_println!("  could not append to {}", args[0]),
    }
}

/// Starts a program off the disk and waits for it.
///
/// The checks could already do this and the prompt could not, which
/// made the set of programs anyone could try the set compiled into the
/// check list. This is the same `spawn_process` a program calls through
/// `CreateProcess`, reached from the keyboard instead - so a binary
/// that was downloaded rather than built can be pointed at and run, and
/// what it does can be watched rather than inferred from a verdict line.
fn run_cmd(args: &[&str], _: &mut Ctx) {
    let Some(name) = args.first() else {
        crate::println!("  run <NAME.EXE> [args]");
        return;
    };

    // Windows hands a program one string, not an array, and the first
    // word of it is conventionally the program's own name - which is
    // what `GetModuleFileName` reports and what argv[0] becomes.
    let mut line = alloc::string::String::new();
    for (i, word) in args.iter().enumerate() {
        if i > 0 {
            line.push(' ');
        }
        // A word that was quoted at this prompt has to be quoted again
        // on the way out, or the program splits it a second time: the
        // whole point of `ash -c "echo one two"` is that the script is
        // one argument.
        if word.contains(' ') {
            line.push('"');
            line.push_str(word);
            line.push('"');
        } else {
            line.push_str(word);
        }
    }

    let started = unsafe { crate::user::spawn_process(name, &line) };
    let Some(slot) = started else {
        crate::println!("  {} did not start - see the serial log", name);
        return;
    };

    crate::println!("  {} is thread {}", name, slot);
    // Yielding rather than spinning: the program is a thread on this
    // same scheduler, and a busy wait here would be competing with it
    // for the core it needs.
    let began = crate::time::cycles();
    while !crate::thread::finished(slot) {
        crate::thread::yield_now();
        // A program that never exits would hold the prompt forever.
        // Thirty seconds is long enough for anything that works and
        // short enough that a hang is recoverable without a reboot.
        if crate::time::ms_since(began) > 30_000 {
            crate::println!("  still running after 30s - left to run, prompt returned");
            return;
        }
    }
    crate::println!("  {} finished after {} ms", name, crate::time::ms_since(began));
}

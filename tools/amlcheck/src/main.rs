//! Runs the kernel's namespace walker on this computer.
//!
//! The walker is in `kernel/src/aml.rs` and this builds *that file* -
//! not a copy of it, not a second implementation of the same idea. A
//! copy would drift, and a parser bug that only exists in the copy is
//! worse than no harness at all.
//!
//! Why it exists: finding a parser bug by booting the laptop costs
//! several minutes and a reboot, and the first version of the walker
//! had a bug that left ninety-five per cent of the firmware unread.
//! Finding the next one should cost a second.
//!
//!     cargo run -p amlcheck -- aml/*.AML '\_SB.ATKD.WMNB'
//!
//! The files come from `acpi dump` on the machine itself, so this is
//! the same bytes the kernel sees, read by the same code.
extern crate alloc;

#[path = "../../../kernel/src/aml.rs"]
mod aml;

#[path = "../../../kernel/src/wmi.rs"]
mod wmi;

#[path = "../../../kernel/src/bmof.rs"]
mod bmof;

#[path = "../../../kernel/src/asus.rs"]
mod asus;

#[path = "../../../kernel/src/fan.rs"]
#[allow(dead_code)]
mod fan;

#[path = "../../../kernel/src/cppc.rs"]
#[allow(dead_code)]
mod cppc;

#[path = "../../../kernel/src/cooling.rs"]
#[allow(dead_code)]
mod cooling;

#[path = "../../../kernel/src/cardpower.rs"]
#[allow(dead_code)]
mod cardpower;

#[path = "../../../kernel/src/cstates.rs"]
#[allow(dead_code)]
mod cstates;

#[path = "../../../kernel/src/soundpower.rs"]
#[allow(dead_code)]
mod soundpower;

#[cfg(test)]
mod fantest;

#[cfg(test)]
mod soundtest;

/// A machine that does nothing and remembers everything.
///
/// Running firmware methods for real writes to chipset registers. Doing
/// it here cannot, because there is nothing behind these addresses -
/// which makes it possible to run every method a table offers and see
/// what each one *would* have touched, at no risk to the laptop.
///
/// Reads return zero. That is not the truth the firmware expects, so a
/// method may take a branch it never takes on the machine; the point is
/// not to get the right answer, it is to find out which opcodes the
/// executor still cannot handle.
#[derive(Default)]
struct Watcher {
    /// What a read gives back. There is nothing behind these addresses,
    /// so this is a choice - and it is the choice that decides whether
    /// a method polling for a status bit ever finishes.
    answer: u64,
    reads: usize,
    writes: usize,
    ports: Vec<u16>,
    addresses: Vec<u64>,
    slept: u64,
}

impl aml::Machine for Watcher {
    fn read_memory(&mut self, at: u64, _w: u8) -> u64 {
        self.reads += 1;
        if !self.addresses.contains(&at) {
            self.addresses.push(at);
        }
        self.answer
    }
    fn write_memory(&mut self, at: u64, _w: u8, _v: u64) {
        self.writes += 1;
        if !self.addresses.contains(&at) {
            self.addresses.push(at);
        }
    }
    fn read_port(&mut self, port: u16, _w: u8) -> u64 {
        self.reads += 1;
        if !self.ports.contains(&port) {
            self.ports.push(port);
        }
        self.answer
    }
    fn write_port(&mut self, port: u16, _w: u8, _v: u64) {
        self.writes += 1;
        if !self.ports.contains(&port) {
            self.ports.push(port);
        }
    }
    fn sleep(&mut self, ms: u64) {
        self.slept += ms;
    }
    fn stall(&mut self, _us: u64) {}
    fn say(&mut self, text: &str) {
        println!("{}", text);
    }
}

/// Runs every method that takes no arguments, and reports what stopped.
///
/// This is the executor's coverage test. One run exercises a thousand
/// method bodies written by four different vendors, and anything the
/// executor cannot do shows up as a named opcode and a count rather
/// than as a mystery months later on the machine.
/// Runs every no-argument method once, answering each read the same way.
fn once(space: &mut aml::Namespace, answer: u64) -> (usize, Vec<(String, String)>, Watcher) {
    let mut names: Vec<(usize, String)> = (0..space.nodes.len())
        .filter(|&i| matches!(space.nodes[i].kind, aml::Kind::Method { args: 0, .. }))
        .map(|i| (i, space.full_name(i)))
        .collect();
    names.sort_by(|a, b| a.1.cmp(&b.1));

    let mut ran = 0;
    let mut trouble = Vec::new();
    let mut watcher = Watcher { answer, ..Default::default() };
    for (node, name) in &names {
        match space.run_method(*node, &[], &mut watcher) {
            Ok(_) => ran += 1,
            Err(e) => trouble.push((name.clone(), e.text())),
        }
    }
    (ran, trouble, watcher)
}

fn sweep(space: &mut aml::Namespace) {
    // Firmware times its own waits out by counting, and the counts are
    // real: one loop in here is given 0x13BB - five thousand and
    // fifty-one - turns before it gives up on a status bit. A limit
    // below that cuts off a loop that would have ended on its own and
    // reports it as stuck, which is a lie about the interpreter rather
    // than a fact about the firmware. So the limit has to clear the
    // largest timeout any table sets, with room over.
    space.turn_limit = 100_000;

    let total = (0..space.nodes.len())
        .filter(|&i| matches!(space.nodes[i].kind, aml::Kind::Method { args: 0, .. }))
        .count();

    let (ran, trouble, watcher) = once(space, 0);

    // The same sweep again, answering every read with ones instead of
    // zeroes. A method waiting for a status bit finishes under one
    // answer and not the other; a method the executor genuinely cannot
    // run is stuck under both. Without this the two look identical, and
    // "a loop did not end" reads like an interpreter bug when it is the
    // absence of hardware.
    let (ran_ones, trouble_ones, _) = once(space, u64::MAX);
    let both: Vec<&String> = trouble
        .iter()
        .map(|(n, _)| n)
        .filter(|n| trouble_ones.iter().any(|(o, _)| &o == n))
        .collect();

    println!("
--- ran {} of {} methods that take no arguments ---", ran, total);
    println!(
        "    answering reads with ones instead: {} ran, {} stopped, {} stuck either way",
        ran_ones,
        trouble_ones.len(),
        both.len()
    );
    if !both.is_empty() {
        println!("    stuck either way:");
        for n in &both {
            println!("      {}", n);
        }
    }
    println!(
        "    {} reads, {} writes, {} ports touched, {} distinct addresses, {} ms of sleeping",
        watcher.reads,
        watcher.writes,
        watcher.ports.len(),
        watcher.addresses.len(),
        watcher.slept
    );
    if !watcher.ports.is_empty() {
        let mut ports = watcher.ports.clone();
        ports.sort();
        print!("    ports:");
        for p in ports.iter().take(24) {
            print!(" {:#x}", p);
        }
        println!();
    }

    // Grouped by what went wrong, because one missing opcode shows up
    // as a hundred failures and is still one thing to fix.
    let mut kinds: Vec<(String, usize, String)> = Vec::new();
    for (name, why) in &trouble {
        match kinds.iter_mut().find(|(w, _, _)| w == why) {
            Some((_, n, _)) => *n += 1,
            None => kinds.push((why.clone(), 1, name.clone())),
        }
    }
    kinds.sort_by(|a, b| b.1.cmp(&a.1));
    if kinds.is_empty() {
        println!("    nothing stopped");
    } else {
        println!("    {} stopped, by reason:", trouble.len());
        for (why, n, first) in kinds.iter().take(20) {
            println!("      {:>4}x  {}   (first: {})", n, why, first);
        }
    }
}

/// Runs every `_CRS` there is and decodes what comes back.
///
/// This is the test that matters for the resource reader: not a
/// hand-written buffer, but every descriptor list a real firmware
/// actually produces - 172 devices on this laptop, written by people
/// who were targeting Windows and never expected anyone else to look.
fn survey_resources(space: &mut aml::Namespace) {
    let devices: Vec<usize> = (0..space.nodes.len())
        .filter(|&i| matches!(space.nodes[i].kind, aml::Kind::Device))
        .collect();
    let mut with = 0usize;
    let mut items = 0usize;
    let mut unknown: Vec<(u8, usize)> = Vec::new();
    let mut truncated = 0usize;
    let mut implicit = 0usize;
    println!("\n--- resources, from {} devices ---", devices.len());
    for d in devices {
        let name = space.full_name(d);
        space.turn_limit = 100_000;
        let mut watcher = Watcher::default();
        let Some((list, ending)) = space.resources_of(d, &mut watcher) else {
            continue;
        };
        with += 1;
        items += list.len();
        match ending {
            aml::Ending::Truncated => truncated += 1,
            aml::Ending::Implicit => implicit += 1,
            aml::Ending::Proper => {}
        }
        let mut parts: Vec<String> = Vec::new();
        for r in &list {
            parts.push(match r {
                aml::Resource::Memory { base, len, writable } => format!(
                    "mem {:#x}+{:#x}{}", base, len, if *writable { " rw" } else { "" }),
                aml::Resource::Io { min, max, len, .. } if min == max =>
                    format!("io {:#x}+{:#x}", min, len),
                aml::Resource::Io { min, max, len, .. } =>
                    format!("io {:#x}..{:#x}+{:#x}", min, max, len),
                aml::Resource::FixedIo { base, len } =>
                    format!("io {:#x}+{:#x}", base, len),
                aml::Resource::Irq { mask, .. } => format!(
                    "irq {:?}", (0..16).filter(|b| mask & (1 << b) != 0)
                        .collect::<Vec<u32>>()),
                aml::Resource::Interrupts { numbers, .. } =>
                    format!("int {:?}", numbers),
                aml::Resource::Window { kind, min, max, len, .. } => format!(
                    "{} {:#x}..{:#x}+{:#x}",
                    match kind { 0 => "win-mem", 1 => "win-io", 2 => "win-bus", _ => "win-?" },
                    min, max, len),
                aml::Resource::Dma { mask, .. } => format!("dma {:#x}", mask),
                aml::Resource::FixedDma { channel, .. } => format!("dma ch{}", channel),
                aml::Resource::Gpio { kind } => format!("gpio {}", kind),
                aml::Resource::SerialBus { kind } => format!("serial {}", kind),
                aml::Resource::Vendor => "vendor".to_string(),
                aml::Resource::Unknown { tag, len } => {
                    if !unknown.iter().any(|&(t, _)| t == *tag) {
                        unknown.push((*tag, *len));
                    }
                    format!("?{:#04x}+{}", tag, len)
                }
            });
        }
        let note = match ending {
            aml::Ending::Proper => "",
            aml::Ending::Implicit => "   (no end tag)",
            aml::Ending::Truncated => "   (TRUNCATED)",
        };
        if !parts.is_empty() || !note.is_empty() {
            println!("{:<28} {}{}", name, parts.join(", "), note);
        }
    }
    println!(
        "\n{} of the devices answered, {} descriptors, {} truncated, {} without an end tag",
        with, items, truncated, implicit);
    if unknown.is_empty() {
        println!("every descriptor decoded");
    } else {
        println!("tags not decoded: {:?}", unknown);
    }
}

/// Decode every `_WDG` and check what it promises against what exists.
fn survey_wmi(space: &mut aml::Namespace) {
    let found = wmi::tables(space);
    println!("\n--- WMI, from {} _WDG table(s) ---", found.len());
    for (device, blocks) in &found {
        println!("\n{}  ({} entries, {} bytes)",
            space.full_name(*device), blocks.len(), blocks.len() * 20);
        for b in blocks {
            let mut what: Vec<String> = Vec::new();
            if b.is_method() { what.push("method".into()); }
            if b.is_event() { what.push("event".into()); }
            if b.is_expensive() { what.push("expensive".into()); }
            if b.is_string() { what.push("string".into()); }
            if what.is_empty() { what.push("data block".into()); }
            println!("  {}  {}", b.guid_text(), what.join(", "));
            if let Some(k) = b.known() {
                println!("      known as: {}", k);
            }
            if let Some(n) = b.notify_id() {
                println!("      notification id {:#04x}, delivered through _WED", n);
            } else {
                println!("      object id {:?}, {} instance(s)",
                    core::str::from_utf8(&b.object_id).unwrap_or("??"), b.instances);
            }
            for bound in wmi::bind(space, *device, b) {
                let name = core::str::from_utf8(&bound.name).unwrap_or("????");
                match bound.node {
                    Some(_) if bound.is_method =>
                        println!("      {} -> {}, {} args, {} bytes of body",
                            bound.purpose, name, bound.args, bound.body),
                    Some(_) => println!("      {} -> {}, a value of {} bytes",
                        bound.purpose, name, bound.size),
                    None => println!("      {} -> {}  MISSING - the table names it, \
                                      the firmware does not define it",
                        bound.purpose, name),
                }
            }
            if !b.sane() {
                println!("      this entry does not describe anything callable");
            }
        }
        // The event handler is named by the standard, not by the table.
        match space.child_named(*device, b"_WED") {
            Some(_) if blocks.iter().any(|b| b.is_event()) =>
                println!("  _WED is defined, and there is an event to deliver"),
            Some(_) => println!("  _WED is defined but no entry is an event"),
            None if blocks.iter().any(|b| b.is_event()) =>
                println!("  an entry is an event and there is no _WED to receive it"),
            None => {}
        }
    }
}

/// Try to break the decompressor. A blob out of firmware is untrusted
/// input, so "it decoded the one I have" is not evidence of anything.
fn abuse_bmof(good: &[u8]) {
    println!("\n--- trying to break the MOF decoder ---");
    let mut bad = 0usize;
    let mut ok = 0usize;

    // What the undamaged blob gives, to compare against. "It produced
    // the right number of bytes" means nothing on its own - the
    // decoder stops at the promised size, so the size is guaranteed by
    // construction rather than earned.
    let reference = bmof::unpack(good).map(|(v, _)| v).unwrap_or_default();

    let mut check = |what: &str, bytes: &[u8]| {
        match bmof::unpack(bytes) {
            Ok((v, signed)) => {
                ok += 1;
                let same = v.len() == reference.len()
                    && v.iter().zip(reference.iter()).all(|(a, b)| a == b);
                let differs = v.iter().zip(reference.iter()).filter(|(a, b)| a != b).count();
                println!("  {:<34} decoded {} bytes{}{}", what, v.len(),
                    if signed { "" } else { " (unsigned)" },
                    if same { ", identical to the good one".to_string() }
                    else { format!(", {} bytes differ", differs) });
            }
            Err(e) => {
                bad += 1;
                println!("  {:<34} refused: {}", what, e.text());
            }
        }
    };

    check("empty", &[]);
    check("four bytes of nothing", &[0, 0, 0, 0]);
    check("FOMB and nothing else", b"FOMB");
    check("the real thing", good);

    // Every truncation point. None may panic and none may hang.
    for cut in [1usize, 15, 16, 17, 100, 1000, 2000, 2623] {
        if cut < good.len() {
            check(&format!("truncated to {}", cut), &good[..cut]);
        }
    }

    // A header that claims an absurd expansion.
    let mut huge = good.to_vec();
    huge[12..16].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    check("claims 4 GB expanded", &huge);

    // A header that lies small, so the decoder stops early.
    let mut small = good.to_vec();
    small[12..16].copy_from_slice(&64u32.to_le_bytes());
    check("claims 64 bytes expanded", &small);

    // Corruption at several depths. Flipping bits in an LZ stream
    // should be caught by the length coding or the offset check well
    // before it produces 13,774 plausible bytes.
    for at in [20usize, 64, 256, 1024, 2000] {
        let mut c = good.to_vec();
        if at < c.len() {
            c[at] ^= 0xFF;
            check(&format!("byte {} inverted", at), &c);
        }
    }

    // The signature itself.
    let mut nosig = good.to_vec();
    nosig[16] = b'X';
    check("DS signature broken", &nosig);

    println!("\n  {} refused, {} decoded - and nothing panicked or hung", bad, ok);
}

/// A deterministic pseudo-random source, so a failing case can be
/// reproduced from its name alone.
struct Noise(u64);
impl Noise {
    fn next(&mut self) -> u8 {
        // An ordinary linear congruential generator. Nothing here
        // needs randomness to be good, only to be repeatable.
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as u8
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next()).collect()
    }
    /// Bytes drawn from a small alphabet, which is what makes matches
    /// common - uniform random data is incompressible and exercises
    /// only the literal path.
    fn narrow(&mut self, n: usize, alphabet: u8) -> Vec<u8> {
        (0..n).map(|_| self.next() % alphabet).collect()
    }
}

/// Compress, decompress, compare. The whole point of having written a
/// compressor.
fn roundtrip(name: &str, data: &[u8], loud: bool) -> bool {
    let packed = bmof::pack(data);
    match bmof::unpack(&packed) {
        Ok((back, signed)) => {
            if back == data && signed {
                if loud {
                    let ratio = if data.is_empty() { 0 }
                        else { packed.len() * 100 / data.len() };
                    println!("  {:<44} {:>6} -> {:>6} bytes ({}%)",
                        name, data.len(), packed.len(), ratio);
                }
                true
            } else {
                let first = data.iter().zip(back.iter()).position(|(a, b)| a != b);
                println!("  {:<44} FAILED: {} bytes in, {} out{}{}",
                    name, data.len(), back.len(),
                    match first { Some(i) => format!(", first difference at {}", i),
                                  None => String::new() },
                    if signed { "" } else { ", no trailer" });
                false
            }
        }
        Err(e) => {
            println!("  {:<44} FAILED to decode: {}", name, e.text());
            false
        }
    }
}

/// Data that forces a match at exactly `offset`, to put every boundary
/// in the encoding under test.
///
/// A random prefix of the right length, then a copy of its first bytes.
/// Random because the prefix must contain the repeated run nowhere
/// else, or the match would be found at some nearer offset instead and
/// the case would not test what it claims to.
fn at_offset(offset: usize, len: usize, seed: u64) -> Vec<u8> {
    let mut n = Noise(seed);
    let mut d = n.bytes(offset);
    for i in 0..len {
        d.push(d[i]);
    }
    d
}

fn exercise_bmof(real: Option<&[u8]>) {
    println!("\n--- compress, decompress, compare ---");
    let mut pass = 0usize;
    let mut fail = 0usize;
    let mut run = |name: String, data: Vec<u8>, loud: bool| {
        if roundtrip(&name, &data, loud) { pass += 1 } else { fail += 1 }
    };

    // The degenerate ones first. A codec that cannot round-trip
    // nothing is usually wrong about something else too.
    run("empty".into(), Vec::new(), true);
    run("one byte".into(), vec![0x41], true);
    run("one byte, high bit set".into(), vec![0xC3], true);
    run("two identical bytes".into(), vec![7, 7], true);
    run("every byte value".into(), (0..=255u8).collect(), true);

    // Literals: the format splits them on the top bit, so each path
    // needs its own run.
    run("1000 bytes of ASCII".into(), b"The quick brown fox. ".iter().cycle()
        .take(1000).copied().collect(), true);
    run("1000 bytes all above 0x7F".into(), (0..1000).map(|i| 0x80 | (i % 128) as u8)
        .collect(), true);
    run("random, incompressible".into(), Noise(1).bytes(4096), true);

    // A run is a self-overlapping copy: offset 1, reading bytes the
    // copy is itself writing. The likeliest thing for a decoder to get
    // wrong, and invisible in any sample that has no long runs.
    for n in [3usize, 100, 512, 513, 5000] {
        run(format!("{} of the same byte", n), vec![0xABu8; n], true);
    }
    run("two bytes repeated 4000 times".into(),
        [0x12u8, 0x34].iter().cycle().take(8000).copied().collect(), true);

    // Every offset boundary in the encoding: the tag changes at 64 and
    // the long form begins at 320, so those edges and their neighbours
    // all matter. 4414 is the last legal offset - 4415 is the sync
    // mark and must never be emitted as a match.
    println!("\n  offset boundaries:");
    for offset in [1usize, 2, 62, 63, 64, 65, 318, 319, 320, 321, 4413, 4414] {
        run(format!("match at offset {}", offset),
            at_offset(offset, 32, 0x5EED + offset as u64), true);
    }

    // Every length band. The code doubles its range at each step, so
    // the first and last length of each band are where an off-by-one
    // lives.
    println!("\n  length bands:");
    for len in [2usize, 3, 4, 5, 8, 9, 16, 17, 32, 33, 64, 65,
                128, 129, 256, 257, 511, 512] {
        run(format!("match of length {}", len),
            at_offset(600, len, 0xC0FFEE + len as u64), true);
    }
    // Longer than the longest match, so the compressor must split it.
    run("match of length 513, which must split".into(),
        at_offset(600, 513, 7), true);
    run("match of length 2000, which must split".into(),
        at_offset(600, 2000, 8), true);

    // Narrow alphabets make matches everywhere; wide ones make none.
    println!("\n  alphabets and sizes:");
    for alphabet in [2u8, 3, 16, 64] {
        for size in [37usize, 1021, 9973] {
            run(format!("{} bytes from {} distinct values", size, alphabet),
                Noise(alphabet as u64 * 31 + size as u64).narrow(size, alphabet), false);
        }
    }

    // And the one that matters: the laptop's own MOF, recompressed by
    // this and read back. Real data, not constructed.
    if let Some(plain) = real {
        println!("\n  the real thing:");
        run("the laptop's decompressed MOF".into(), plain.to_vec(), true);
    }

    // A spread of sizes and shapes, to catch anything the named cases
    // did not think of.
    let mut n = Noise(0xDEADBEEF);
    for i in 0..300 {
        let size = (n.next() as usize) << 4 | n.next() as usize;
        let alphabet = 1 + n.next() % 32;
        let data = if i % 3 == 0 { n.bytes(size) } else { n.narrow(size, alphabet) };
        run(format!("case {} ({} bytes)", i, size), data, false);
    }

    println!("\n  {} passed, {} failed", pass, fail);
    if fail > 0 {
        std::process::exit(1);
    }
}

fn main() {
    let mut files: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut list = false;
    let mut run = false;
    let mut crs = false;
    let mut want_wmi = false;
    let mut want_round = false;
    let mut want_asus = false;
    let mut finds: Vec<String> = Vec::new();
    let mut dump: Vec<String> = Vec::new();
    let mut want_dump = false;
    let mut trace: Vec<String> = Vec::new();
    let mut want_trace = false;
    let mut answer = 0u64;
    let mut want_answer = false;
    for arg in std::env::args().skip(1) {
        if want_dump {
            dump.push(arg);
            want_dump = false;
        } else if want_trace {
            trace.push(arg);
            want_trace = false;
        } else if want_answer {
            answer = u64::from_str_radix(arg.trim_start_matches("0x"), 16).unwrap_or(0);
            want_answer = false;
        } else if arg == "--answer" {
            want_answer = true;
        } else if arg == "--methods" {
            list = true;
        } else if arg == "--trace" {
            want_trace = true;
        } else if arg == "--run" {
            run = true;
        } else if arg == "--crs" {
            crs = true;
        } else if arg == "--wmi" {
            want_wmi = true;
        } else if arg == "--roundtrip" {
            want_round = true;
        } else if arg == "--asus" {
            want_asus = true;
        } else if let Some(leaf) = arg.strip_prefix("--find=") {
            finds.push(leaf.to_string());
        } else if arg == "--dump" {
            want_dump = true;
        } else if arg.starts_with('\\') || arg.starts_with('^') {
            names.push(arg);
        } else {
            files.push(arg);
        }
    }
    // The codec tests need no firmware at all - they are about the
    // format, not about any one machine's blob - so they run before
    // anything is loaded and can run alone.
    if want_round && files.is_empty() {
        exercise_bmof(None);
        return;
    }

    if files.is_empty() {
        eprintln!("usage: amlcheck [--methods] [--run] [--roundtrip]                    <table.aml>... [\\NAME.PATH]...");
        std::process::exit(2);
    }

    // The DSDT first, then the SSDTs in order, which is the order the
    // firmware itself loads them in. A name declared in one table and
    // defined in another resolves either way, but the order is free to
    // get right and costs nothing.
    files.sort();
    files.sort_by_key(|f| !f.to_uppercase().contains("DSDT"));

    let mut space = aml::Namespace::new();
    space.provide();
    for path in &files {
        match std::fs::read(path) {
            Ok(bytes) => {
                println!("loaded {:<24} {:>7} bytes", path, bytes.len());
                space.load(bytes);
            }
            Err(e) => eprintln!("could not read {}: {}", path, e),
        }
    }
    space.settle();

    println!();
    print!("{}", space.report());

    if !names.is_empty() {
        println!();
        for name in &names {
            println!("{}", space.describe(name));
            if let Some(node) = space.find(name) {
                for &child in &space.nodes[node].children {
                    println!("    {}", space.describe(&space.full_name(child)));
                }
            }
        }
    }

    if crs {
        survey_resources(&mut space);
    }

    if want_wmi {
        survey_wmi(&mut space);
    }

    // Every node whose last segment matches, with its full path -
    // for when a field is known by name and not by where it lives.
    for leaf in &finds {
        println!("
--- names ending in {} ---", leaf);
        let mut hits = 0;
        for i in 0..space.nodes.len() {
            let n = space.full_name(i);
            if n.trim_end_matches('_').ends_with(leaf.trim_end_matches('_')) {
                println!("  {}", space.describe(&n));
                hits += 1;
            }
        }
        if hits == 0 { println!("  nothing"); }
    }

    if want_asus {
        let readable = asus::devices(&space, asus::DSTS);
        let writable = asus::devices(&space, asus::DEVS);
        println!("
--- the vendor interface ---");
        println!("{} devices readable through DSTS, {} writable through DEVS",
            readable.len(), writable.len());
        for (label, id) in [("GPU_MUX", asus::GPU_MUX),
                            ("DGPU_DISABLE", asus::DGPU_DISABLE),
                            ("EGPU_ENABLE", asus::EGPU_ENABLE)] {
            println!("  {:<13} {:#010x}  read={:<5} write={}",
                label, id, readable.contains(&id), writable.contains(&id));
        }
        // Running it is the other half: with every hardware read
        // answering zero this cannot give true states, but it does say
        // whether the call itself works.
        space.turn_limit = 100_000;
        let mut w = Watcher::default();
        match asus::read(&mut space, &mut w, asus::DGPU_DISABLE) {
            Ok(a) => println!("  a DSTS call ran and returned {:#010x} against a stub machine", a.raw),
            Err(e) => println!("  the call did not run: {}", e.text()),
        }
    }

    // With tables loaded, the laptop's own MOF joins the test set -
    // real data the format was actually used on.
    if want_round {
        let real = space.find("\\_SB.ATKD.WQMO").and_then(|n| {
            match &space.nodes[n].kind {
                aml::Kind::Named(v) => bmof::unpack(&space.bytes_of(v)).ok().map(|(p, _)| p),
                _ => None,
            }
        });
        exercise_bmof(real.as_deref());
    }

    // Writing a buffer out through the interpreter rather than cutting
    // it from the table by hand - which also means the bytes have been
    // through the buffer handling, so a bug there shows up as a file
    // that does not decode.
    for spec in &dump {
        let (name, path) = match spec.split_once('=') {
            Some((n, p)) => (n, p.to_string()),
            None => (spec.as_str(), format!("{}.bin", spec.trim_start_matches('\\'))),
        };
        let Some(node) = space.find(name) else {
            println!("no such name: {}", name);
            continue;
        };
        let bytes = match &space.nodes[node].kind {
            aml::Kind::Named(v) => space.bytes_of(v),
            _ => {
                let mut w = Watcher::default();
                match space.run_method(node, &[], &mut w) {
                    Ok(v) => space.bytes_of(&v),
                    Err(e) => { println!("{} stopped: {}", name, e.text()); continue; }
                }
            }
        };
        match std::fs::write(&path, &bytes) {
            Ok(()) => println!("wrote {} bytes of {} to {}", bytes.len(), name, path),
            Err(e) => println!("could not write {}: {}", path, e),
        }

        // If it is a binary MOF, unpack it too - the compressed form
        // is of no use to anybody and the decompressor needs the test.
        if bytes.len() > 16 && &bytes[0..4] == b"FOMB" {
            match bmof::Mof::read(&bytes) {
                Ok(h) => {
                    println!("  FOMB version {}, {} compressed, {} expanded",
                        h.version, h.compressed, h.expanded);
                    if std::env::args().any(|a| a == "--abuse") {
                        abuse_bmof(&bytes);
                    }
                    match bmof::unpack(&bytes) {
                        Ok((plain, signed)) => {
                            println!("  unpacked {} bytes{}", plain.len(),
                                if signed { "" } else { " (no final sync mark)" });
                            let out = format!("{}.mof", path);
                            let _ = std::fs::write(&out, &plain);
                            println!("  wrote {}", out);
                        }
                        Err(e) => println!("  could not unpack: {}", e.text()),
                    }
                }
                Err(e) => println!("  bad FOMB header: {}", e.text()),
            }
        }
    }

    if run {
        sweep(&mut space);
    }

    // Watching one method run, which is the only way to find out what
    // firmware actually does - there is no source for any of it.
    for name in &trace {
        let Some(node) = space.find(name) else {
            println!("no such method: {}", name);
            continue;
        };
        println!("\n--- running {} ---", name);
        space.trace = true;
        space.turn_limit = 200_000;
        let mut watcher = Watcher {
            answer,
            ..Default::default()
        };
        match space.run_method(node, &[], &mut watcher) {
            Ok(v) => {
                let mut text = String::new();
                space.show(&mut text, &v);
                println!("--- returned {} ---", text);
            }
            Err(e) => println!("--- stopped: {} ---", e.text()),
        }
        space.trace = false;
    }

    if run {
        // The same check the kernel makes on the machine, so a change
        // to it is tested here before it is trusted there.
        space.turn_limit = 100_000;
        let mut watcher = Watcher { answer, ..Default::default() };
        let st = space.status_of_everything(&mut watcher);
        println!(
            "\n--- _STA: {} run, {} present, {} absent, {} illegal, {} stopped ---",
            st.tried, st.present, st.absent, st.illegal, st.stopped
        );
        if !st.worst.is_empty() {
            println!("    illegal: {}", st.worst);
        }
        if !st.why.is_empty() {
            println!("    stopped: {}", st.why);
        }
    }

    if list {
        let mut methods = space.every(|k| matches!(k, aml::Kind::Method { .. }));
        methods.sort();
        println!("\n--- {} methods ---", methods.len());
        for m in &methods {
            println!("{}", m);
        }
    }

    // A walk that gave up anywhere is a failure, whatever else it
    // found, and the exit status says so - so this can sit in a script
    // and not need reading.
    if !space.stops.is_empty() || !space.unknown.is_empty() {
        std::process::exit(1);
    }
}

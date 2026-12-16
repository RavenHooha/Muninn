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

fn main() {
    let mut files: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut list = false;
    let mut run = false;
    let mut trace: Vec<String> = Vec::new();
    let mut want_trace = false;
    let mut answer = 0u64;
    let mut want_answer = false;
    for arg in std::env::args().skip(1) {
        if want_trace {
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
        } else if arg.starts_with('\\') || arg.starts_with('^') {
            names.push(arg);
        } else {
            files.push(arg);
        }
    }
    if files.is_empty() {
        eprintln!("usage: amlcheck [--methods] [--run] <table.aml>... [\\NAME.PATH]...");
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

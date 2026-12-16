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

fn main() {
    let mut files: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut list = false;
    for arg in std::env::args().skip(1) {
        if arg == "--methods" {
            list = true;
        } else if arg.starts_with('\\') || arg.starts_with('^') {
            names.push(arg);
        } else {
            files.push(arg);
        }
    }
    if files.is_empty() {
        eprintln!("usage: amlcheck [--methods] <table.aml>... [\\NAME.PATH]...");
        std::process::exit(2);
    }

    // The DSDT first, then the SSDTs in order, which is the order the
    // firmware itself loads them in. A name declared in one table and
    // defined in another resolves either way, but the order is free to
    // get right and costs nothing.
    files.sort();
    files.sort_by_key(|f| !f.to_uppercase().contains("DSDT"));

    let mut space = aml::Namespace::new();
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

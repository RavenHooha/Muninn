//! An ordinary Linux program, built by an ordinary Linux toolchain.
//!
//! Nothing in here knows about Muninn. It is `std` Rust against musl,
//! statically linked, which means the whole C runtime comes with it -
//! startup code, a heap, thread-local storage, the lot - exactly as
//! `userland/realwin` does for the Windows side.
//!
//! This is the honest test of the ELF work. `userland/linux` proves the
//! loader and the system call numbers with a program written to need
//! almost nothing; this one proves them against a binary that was linked
//! for somewhere else entirely and expects a working runtime underneath
//! it before `main` is even reached.

fn main() {
    println!("hello from a static musl binary");

    // A heap, which means `brk` or `mmap` answered.
    let mut v: Vec<u64> = (1..=10).collect();
    v.push(5);
    let sum: u64 = v.iter().sum();
    println!("it allocated a vector and summed it: {sum}");

    // Formatting, which drags in a good deal of the runtime.
    println!("and formatted this: {:>8.3}", 1.0_f64 / 3.0);

    std::process::exit(42);
}

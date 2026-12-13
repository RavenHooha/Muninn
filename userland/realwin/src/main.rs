//! An ordinary Rust program. Nothing about it is aware of Heka.
//!
//! Built with std, so it drags in the whole Windows C runtime: real
//! startup code, thread-local storage, structured exception handling,
//! a heap, and whatever else the runtime decides it wants before it
//! reaches main. The point is to find out what that actually demands
//! rather than to guess.

fn main() {
    println!("hello from a real msvc binary");
    let v: Vec<u32> = (1..=5).collect();
    let total: u32 = v.iter().sum();
    println!("it allocated a vector and summed it: {total}");
    std::process::exit(7);
}

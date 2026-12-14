//! An ordinary Rust program. Nothing about it is aware of Muninn.
//!
//! Built with std, so it drags in the whole Windows C runtime: real
//! startup code, thread-local storage, structured exception handling,
//! a heap, and whatever else the runtime decides it wants before it
//! reaches main.
//!
//! It opens a file through `std::fs`, which on Windows goes through
//! CreateFileW, GetFileSize, ReadFile and CloseHandle - four functions
//! of the shim that had been written and never once executed.

use std::io::Read;

fn main() {
    println!("hello from a real msvc binary");

    let v: Vec<u32> = (1..=5).collect();
    let total: u32 = v.iter().sum();
    println!("it allocated a vector and summed it: {total}");

    // Formatting, which reaches a good way into the standard library.
    let name = String::from("HELLO.TXT");
    println!("it is about to open {} through std::fs", name);

    match std::fs::File::open(&name) {
        Ok(mut f) => {
            let mut text = String::new();
            match f.read_to_string(&mut text) {
                Ok(n) => {
                    println!("it read {n} bytes:");
                    for line in text.lines() {
                        println!("    {line}");
                    }
                    std::process::exit(7);
                }
                Err(e) => println!("it opened the file and could not read it: {e}"),
            }
        }
        Err(e) => println!("it could not open the file: {e}"),
    }
    std::process::exit(1);
}

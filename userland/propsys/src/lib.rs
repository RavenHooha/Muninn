//! `propsys.dll`: the property system's two pure pieces - a property
//! store in memory (`store.rs`) and the order of two variants
//! (`compare.rs`). Both are real. The rest of the property system is
//! about files' properties and their schema, and is not here.

#![no_std]
#![allow(non_snake_case)]

extern crate alloc;

#[path = "../../common/bare.rs"]
mod bare;
#[path = "../../common/com.rs"]
mod com;
mod compare;
#[path = "../../common/heap.rs"]
mod heap;
mod store;

/// The linker wants this from anything that touches a float.
#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

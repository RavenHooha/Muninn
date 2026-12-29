//! A library with nothing in it: every export is passed on to another
//! (build.rs), which is what this is here to test.

#![no_std]

#[path = "../../common/bare.rs"]
mod bare;

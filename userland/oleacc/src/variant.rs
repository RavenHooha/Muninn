//! The three kinds of VARIANT an accessible object deals in: nothing, a
//! number that names a child, and an object.

use core::ffi::c_void;

const VT_I4: u16 = 3;
const VT_DISPATCH: u16 = 9;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Variant {
    kind: u16,
    reserved: [u16; 3],
    value: [u64; 2],
}

const _: () = assert!(size_of::<Variant>() == 24);

impl Variant {
    pub const EMPTY: Variant = Variant { kind: 0, reserved: [0; 3], value: [0; 2] };

    pub fn number(n: i32) -> Variant {
        Variant { kind: VT_I4, value: [n as u32 as u64, 0], ..Variant::EMPTY }
    }

    pub fn object(o: *mut c_void) -> Variant {
        Variant { kind: VT_DISPATCH, value: [o as u64, 0], ..Variant::EMPTY }
    }

    /// The child it names. Nothing at all is the object itself, as 0 is.
    pub fn as_number(&self) -> Option<i32> {
        match self.kind {
            0 => Some(0),
            VT_I4 => Some(self.value[0] as i32),
            _ => None,
        }
    }
}

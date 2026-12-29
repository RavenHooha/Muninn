//! `cfgmgr32.dll`: the device tree, which here is a root with nothing
//! under it.
//!
//! Windows' tree always has the root, `HTREE\ROOT\0`, as node 1, and every
//! device hangs from it. Muninn's drivers are the kernel's own and no
//! program is shown them (setupapi lists none either), so the root is
//! found, any other device id is of no device, and the root has no parent
//! and no properties.

#![no_std]
#![allow(non_snake_case)]

#[path = "../../common/bare.rs"]
mod bare;

const CR_SUCCESS: u32 = 0x00;
const CR_INVALID_POINTER: u32 = 0x03;
const CR_INVALID_FLAG: u32 = 0x04;
const CR_INVALID_DEVNODE: u32 = 0x05;
const CR_NO_SUCH_DEVNODE: u32 = 0x0D;
const CR_FAILURE: u32 = 0x13;
const CR_INVALID_DEVICE_ID: u32 = 0x1E;
const CR_NO_SUCH_VALUE: u32 = 0x25;

const ROOT: u32 = 1;

/// The longest a device id may be, its NUL not counted.
const LONGEST: usize = 199;

/// Three parts, none empty, of printing ASCII other than the space and
/// the comma. Whether it is one at all, and whether it is the root's.
fn device_id(id: &[u16]) -> (bool, bool) {
    let mut parts = 1;
    let mut empty = true;
    for &c in id {
        if c == b'\\' as u16 {
            if empty {
                return (false, false);
            }
            parts += 1;
            empty = true;
        } else if c <= b' ' as u16 || c > b'~' as u16 || c == b',' as u16 {
            return (false, false);
        } else {
            empty = false;
        }
    }
    let root = b"HTREE\\ROOT\\0";
    let is_root = id.len() == root.len() && id.iter().zip(root).all(|(&a, b)| (a as u8).eq_ignore_ascii_case(b));
    (parts == 3 && !empty, is_root)
}

/// No id, or an empty one, is the root's.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CM_Locate_DevNodeW(out: *mut u32, id: *const u16, flags: u32) -> u32 {
    const CM_LOCATE_DEVNODE_BITS: u32 = 7;
    unsafe {
        if out.is_null() {
            return CR_INVALID_POINTER;
        }
        if flags & !CM_LOCATE_DEVNODE_BITS != 0 {
            return CR_INVALID_FLAG;
        }
        out.write_unaligned(0);
        if id.is_null() || id.read_unaligned() == 0 {
            out.write_unaligned(ROOT);
            return CR_SUCCESS;
        }
        let mut text = [0u16; LONGEST];
        let mut n = 0;
        loop {
            let c = id.add(n).read_unaligned();
            if c == 0 {
                break;
            }
            if n == LONGEST {
                return CR_INVALID_DEVICE_ID;
            }
            text[n] = c;
            n += 1;
        }
        match device_id(&text[..n]) {
            (false, _) => CR_INVALID_DEVICE_ID,
            (true, true) => {
                out.write_unaligned(ROOT);
                CR_SUCCESS
            }
            (true, false) => CR_NO_SUCH_DEVNODE,
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CM_Get_Parent(out: *mut u32, node: u32, flags: u32) -> u32 {
    if out.is_null() {
        return CR_INVALID_POINTER;
    }
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    unsafe { out.write_unaligned(0) };
    if node == ROOT { CR_NO_SUCH_DEVNODE } else { CR_INVALID_DEVNODE }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CM_Get_DevNode_PropertyW(
    node: u32, key: *const u8, kind: *mut u32, _buffer: *mut u8, size: *mut u32, flags: u32,
) -> u32 {
    if kind.is_null() || size.is_null() {
        return CR_INVALID_POINTER;
    }
    if key.is_null() {
        return CR_FAILURE;
    }
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    if node != ROOT {
        return CR_INVALID_DEVNODE;
    }
    unsafe {
        kind.write_unaligned(0);
        size.write_unaligned(0);
    }
    CR_NO_SUCH_VALUE
}

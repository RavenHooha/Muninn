//! Service discovery records, as Bluetooth Core volume 3 part B writes
//! them down: each element a byte of type and size, perhaps a length, and
//! the data, numbers with their high byte first.
//!
//! A record came over the air from whoever is near. Every length in it is
//! held against how much there is before anything behind it is read.

use core::ffi::c_void;

const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NO_MORE_ITEMS: u32 = 259;

/// The types, by the number both the record and SDP_TYPE have.
const NIL: u8 = 0;
const UINT: u8 = 1;
const INT: u8 = 2;
const UUID: u8 = 3;
const STRING: u8 = 4;
const BOOLEAN: u8 = 5;
const SEQUENCE: u8 = 6;
const ALTERNATIVE: u8 = 7;
const URL: u8 = 8;

/// SDP_ELEMENT_DATA. The value is a number, a GUID, or for what has a
/// length where it is in the record and how long.
#[repr(C)]
pub struct ElementData {
    kind: u32,
    /// SDP_SPECIFICTYPE: the kind and the size of a number or UUID.
    specific: u32,
    value: [u8; 16],
}

const _: () = assert!(size_of::<ElementData>() == 24);

/// One element: its type, how long its type and length are, and how long
/// its data.
#[derive(Clone, Copy)]
struct Element {
    kind: u8,
    /// The base-2 logarithm of a number's bytes.
    power: u8,
    head: usize,
    data: usize,
}

/// The element at the start of the bytes, if it is one and is all there.
fn element(bytes: &[u8]) -> Option<Element> {
    head(bytes).filter(|e| bytes.len() - e.head >= e.data)
}

/// The same, whether or not its data is there.
fn head(bytes: &[u8]) -> Option<Element> {
    let first = *bytes.first()?;
    let (kind, index) = (first >> 3, first & 7);
    let sized = matches!(kind, STRING | SEQUENCE | ALTERNATIVE | URL);
    let (head, data) = match (kind, index) {
        (NIL, 0) => (1, 0),
        (UINT | INT, 0..=4) | (UUID, 1 | 2 | 4) | (BOOLEAN, 0) => (1, 1 << index),
        (_, 5) if sized => (2, *bytes.get(1)? as usize),
        (_, 6) if sized => (3, u16::from_be_bytes(bytes.get(1..3)?.try_into().ok()?) as usize),
        (_, 7) if sized => (5, u32::from_be_bytes(bytes.get(1..5)?.try_into().ok()?) as usize),
        _ => return None,
    };
    Some(Element { kind, power: index, head, data })
}

/// What a program is told of an element that starts the bytes.
fn describe(element: Element, bytes: &[u8]) -> ElementData {
    let data = &bytes[element.head..element.head + element.data];
    let mut value = [0u8; 16];
    let mut specific = 0;
    match element.kind {
        UINT | INT => {
            specific = (element.kind as u32) << 4 | (element.power as u32) << 8;
            for (to, from) in value.iter_mut().zip(data.iter().rev()) {
                *to = *from;
            }
        }
        UUID => {
            // By a UUID's own sizes: 16, 32 and 128 bits.
            specific = match element.power {
                1 => 0x130,
                2 => 0x220,
                _ => 0x430,
            };
            value[..data.len()].copy_from_slice(data);
            // The first number is 16 or 32 bits; a whole one is a GUID,
            // whose first three numbers are in the machine's order.
            value[..data.len().min(4)].reverse();
            if data.len() == 16 {
                value[4..6].reverse();
                value[6..8].reverse();
            }
        }
        BOOLEAN => value[0] = data[0],
        STRING | URL | SEQUENCE | ALTERNATIVE => {
            // A sequence is given with its own head, to be taken apart by
            // the call for that.
            let whole = matches!(element.kind, SEQUENCE | ALTERNATIVE);
            let (at, length) = if whole { (0, element.head + element.data) } else { (element.head, element.data) };
            value[..8].copy_from_slice(&(bytes[at..].as_ptr() as u64).to_le_bytes());
            value[8..12].copy_from_slice(&(length as u32).to_le_bytes());
        }
        _ => {}
    }
    ElementData { kind: element.kind as u32, specific, value }
}

/// The value of an attribute of a record: a sequence of ids, each a
/// 16-bit number, and values.
///
/// As on Windows, how long the record says it is does not matter, only how
/// long it was said to be here: one that was cut short still has the
/// attributes that are whole.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn BluetoothSdpGetAttributeValue(
    record: *const u8, length: u32, attribute: u16, out: *mut ElementData,
) -> u32 {
    if record.is_null() || length == 0 || out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let bytes = unsafe { core::slice::from_raw_parts(record, length as usize) };
    let Some(record) = head(bytes).filter(|e| e.kind == SEQUENCE) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut left = if record.data == 0 { &[] } else { &bytes[record.head..] };
    while let [kind, high, low, rest @ ..] = left {
        if *kind != UINT << 3 | 1 {
            return ERROR_INVALID_PARAMETER;
        }
        let Some(value) = element(rest) else {
            return ERROR_INVALID_PARAMETER;
        };
        if u16::from_be_bytes([*high, *low]) == attribute {
            unsafe { out.write_unaligned(describe(value, rest)) };
            return ERROR_SUCCESS;
        }
        left = &rest[value.head + value.data..];
    }
    ERROR_FILE_NOT_FOUND
}

/// The next element of a sequence, or the first when `place` is NULL;
/// `place` then says which it was.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn BluetoothSdpGetContainerElementData(
    container: *const u8, length: u32, place: *mut *const c_void, out: *mut ElementData,
) -> u32 {
    if container.is_null() || length == 0 || place.is_null() || out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe {
        let bytes = core::slice::from_raw_parts(container, length as usize);
        let Some(whole) = element(bytes).filter(|e| matches!(e.kind, SEQUENCE | ALTERNATIVE)) else {
            return ERROR_INVALID_PARAMETER;
        };
        let end = whole.head + whole.data;
        let last = place.read_unaligned();
        let next = if last.is_null() {
            whole.head
        } else {
            // It came from the program, so it is held to be inside.
            let at = (last as usize).wrapping_sub(container as usize);
            if at < whole.head || at >= end {
                return ERROR_INVALID_PARAMETER;
            }
            match element(&bytes[at..end]) {
                Some(last) => at + last.head + last.data,
                None => return ERROR_INVALID_PARAMETER,
            }
        };
        if next == end {
            place.write_unaligned(core::ptr::null());
            return ERROR_NO_MORE_ITEMS;
        }
        let bytes = &bytes[next..end];
        let Some(found) = element(bytes) else {
            return ERROR_INVALID_PARAMETER;
        };
        place.write_unaligned(bytes.as_ptr() as *const c_void);
        out.write_unaligned(describe(found, bytes));
        ERROR_SUCCESS
    }
}

//! `cfgmgr32.dll`: the device tree, which here is a root with nothing
//! under it.
//!
//! Windows' tree always has the root, `HTREE\ROOT\0`, as node 1, and every
//! device hangs from it. Muninn's drivers are the kernel's own and no
//! program is shown them (setupapi lists none either), so the root is
//! found, any other device id is of no device, and the root has no parent,
//! no child and nothing beside it. What it says of itself - started, no
//! problem, of the enumerator HTREE - is what Windows' root says.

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
const CR_BUFFER_SMALL: u32 = 0x1A;
const CR_INVALID_DEVICE_ID: u32 = 0x1E;
const CR_INVALID_DATA: u32 = 0x1F;
const CR_NO_SUCH_VALUE: u32 = 0x25;
const CR_NO_SUCH_REGISTRY_KEY: u32 = 0x2E;
const CR_INVALID_PROPERTY: u32 = 0x35;

const ROOT: u32 = 1;
const ROOT_ID: &[u8] = b"HTREE\\ROOT\\0";
/// DN_DRIVER_LOADED, DN_STARTED, DN_NT_ENUMERATOR, DN_NT_DRIVER and
/// DN_SILENT_INSTALL: the root as Windows has it.
const ROOT_STATUS: u32 = 0x4180_000A;
/// The container of what is the machine itself.
const ROOT_CONTAINER: &[u8] = b"{00000000-0000-0000-ffff-ffffffffffff}";

/// The longest a device id may be, its NUL not counted.
const LONGEST: usize = 199;

/// Whether a text is this one, in whatever case.
fn is(text: &[u16], what: &[u8]) -> bool {
    text.len() == what.len() && text.iter().zip(what).all(|(&a, b)| a < 0x80 && (a as u8).eq_ignore_ascii_case(b))
}

/// Reads a text of up to `LONGEST` characters; none for a longer one.
unsafe fn read(text: *const u16, into: &mut [u16; LONGEST]) -> Option<usize> {
    let mut n = 0;
    loop {
        let c = unsafe { text.add(n).read_unaligned() };
        if c == 0 {
            return Some(n);
        }
        *into.get_mut(n)? = c;
        n += 1;
    }
}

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
    (parts == 3 && !empty, is(id, ROOT_ID))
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
        let Some(n) = read(id, &mut text) else { return CR_INVALID_DEVICE_ID };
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

/// The root has no relatives of any kind.
unsafe fn relative(out: *mut u32, node: u32, flags: u32) -> u32 {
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
pub unsafe extern "system" fn CM_Get_Parent(out: *mut u32, node: u32, flags: u32) -> u32 {
    unsafe { relative(out, node, flags) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CM_Get_Child(out: *mut u32, node: u32, flags: u32) -> u32 {
    unsafe { relative(out, node, flags) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CM_Get_Sibling(out: *mut u32, node: u32, flags: u32) -> u32 {
    unsafe { relative(out, node, flags) }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CM_Get_DevNode_Status(status: *mut u32, problem: *mut u32, node: u32, flags: u32) -> u32 {
    if status.is_null() || problem.is_null() {
        return CR_INVALID_POINTER;
    }
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    if node != ROOT {
        return CR_INVALID_DEVNODE;
    }
    unsafe {
        status.write_unaligned(ROOT_STATUS);
        problem.write_unaligned(0);
    }
    CR_SUCCESS
}

/// The id of a node, with a NUL if there is room for one. Of an id that
/// does not fit, as much as does.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CM_Get_Device_IDW(node: u32, buffer: *mut u16, room: u32, flags: u32) -> u32 {
    if buffer.is_null() || room == 0 {
        return CR_INVALID_POINTER;
    }
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    if node != ROOT {
        unsafe { buffer.write_unaligned(0) };
        return CR_INVALID_DEVNODE;
    }
    for (i, &c) in ROOT_ID.iter().chain(&[0]).take(room as usize).enumerate() {
        unsafe { buffer.add(i).write_unaligned(c as u16) };
    }
    if (room as usize) < ROOT_ID.len() { CR_BUFFER_SMALL } else { CR_SUCCESS }
}

// ---- lists of ids ------------------------------------------------------

/// Whether the root is in a list of ids: by all, by its enumerator, by a
/// service, by a class, and by its relation to a device.
unsafe fn listed(filter: *const u16, flags: u32) -> Result<bool, u32> {
    const ENUMERATOR: u32 = 0x1;
    const SERVICE: u32 = 0x2;
    /// Ejection, removal, power, bus and transport.
    const RELATIONS: u32 = 0x4 | 0x8 | 0x10 | 0x20 | 0x80;
    const BUS: u32 = 0x20;
    const CLASS: u32 = 0x200;
    if flags & (ENUMERATOR | SERVICE | RELATIONS | CLASS) == 0 {
        // All, or all that is present, which the root is.
        return Ok(true);
    }
    if filter.is_null() {
        return Err(CR_INVALID_POINTER);
    }
    let mut text = [0u16; LONGEST];
    let Some(n) = (unsafe { read(filter, &mut text) }) else { return Err(CR_INVALID_DATA) };
    let text = &text[..n];
    if flags & CLASS != 0 {
        // `{8-4-4-4-12}`, and no device is of any class.
        let is_class = n == 38
            && text.iter().enumerate().all(|(i, &c)| match i {
                0 => c == b'{' as u16,
                37 => c == b'}' as u16,
                9 | 14 | 19 | 24 => c == b'-' as u16,
                _ => c < 0x80 && (c as u8).is_ascii_hexdigit(),
            });
        return if is_class { Ok(false) } else { Err(CR_INVALID_DATA) };
    }
    if flags & RELATIONS != 0 {
        // The root has nothing on its bus, and no other relations; other
        // devices there are not.
        return if flags & RELATIONS == BUS && is(text, ROOT_ID) { Ok(false) } else { Err(CR_NO_SUCH_VALUE) };
    }
    if flags & SERVICE != 0 {
        // An empty name filters nothing.
        return Ok(n == 0);
    }
    // An enumerator, or an enumerator and a device.
    let slashes = text.iter().filter(|&&c| c == b'\\' as u16).count();
    if n == 0 || slashes > 1 || text[0] == b'\\' as u16 || text[n - 1] == b'\\' as u16 {
        return Err(CR_NO_SUCH_VALUE);
    }
    Ok(is(text, &ROOT_ID[..5]) || is(text, &ROOT_ID[..10]))
}

const LIST_BITS: u32 = 0x1000_03FF;

/// How many characters the list takes: each id with its NUL, and one more.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CM_Get_Device_ID_List_SizeW(size: *mut u32, filter: *const u16, flags: u32) -> u32 {
    if size.is_null() {
        return CR_INVALID_POINTER;
    }
    if flags & !LIST_BITS != 0 {
        return CR_INVALID_FLAG;
    }
    let (answer, characters) = match unsafe { listed(filter, flags) } {
        Ok(true) => (CR_SUCCESS, ROOT_ID.len() as u32 + 2),
        Ok(false) => (CR_SUCCESS, 1),
        Err(error) => (error, 0),
    };
    unsafe { size.write_unaligned(characters) };
    answer
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CM_Get_Device_ID_ListW(
    filter: *const u16, buffer: *mut u16, room: u32, flags: u32,
) -> u32 {
    if buffer.is_null() || room == 0 {
        return CR_INVALID_POINTER;
    }
    if flags & !LIST_BITS != 0 {
        return CR_INVALID_FLAG;
    }
    unsafe {
        buffer.write_unaligned(0);
        match listed(filter, flags) {
            Ok(true) if (room as usize) < ROOT_ID.len() + 2 => CR_BUFFER_SMALL,
            Ok(true) => {
                for (i, &c) in ROOT_ID.iter().chain(&[0, 0]).enumerate() {
                    buffer.add(i).write_unaligned(c as u16);
                }
                CR_SUCCESS
            }
            Ok(false) => CR_SUCCESS,
            Err(error) => error,
        }
    }
}

// ---- properties --------------------------------------------------------

/// A thing the root says of itself.
#[derive(Clone, Copy)]
enum Value {
    Number(u32),
    Text(&'static [u8]),
    /// A GUID, as it is in memory.
    Id([u8; 16]),
}

impl Value {
    fn size(self) -> u32 {
        match self {
            Value::Number(_) => 4,
            Value::Text(text) => (text.len() as u32 + 1) * 2,
            Value::Id(_) => 16,
        }
    }

    /// Puts it in a buffer, if there is room; the size is told either way.
    unsafe fn give(self, buffer: *mut u8, size: *mut u32) -> u32 {
        unsafe {
            let room = size.read_unaligned();
            size.write_unaligned(self.size());
            if room < self.size() || buffer.is_null() {
                return CR_BUFFER_SMALL;
            }
            match self {
                Value::Number(n) => (buffer as *mut u32).write_unaligned(n),
                Value::Text(text) => {
                    for (i, &c) in text.iter().chain(&[0]).enumerate() {
                        (buffer as *mut u16).add(i).write_unaligned(c as u16);
                    }
                }
                Value::Id(id) => (buffer as *mut [u8; 16]).write_unaligned(id),
            }
        }
        CR_SUCCESS
    }
}

/// By the numbers of CM_DRP_*, from which those of `Device`'s keys differ
/// by one. The root was made by no driver and is of no class; of what it
/// has on Windows, the states of its power are left out, because Muninn
/// has no such states.
fn registered(property: u32) -> Option<Value> {
    Some(match property {
        0x0B => Value::Number(0),    // CONFIGFLAGS
        0x0F => Value::Text(b""),    // PHYSICAL_DEVICE_OBJECT_NAME
        0x10 => Value::Number(0x70), // CAPABILITIES
        0x11 => Value::Number(0),    // UI_NUMBER
        0x17 => Value::Text(&ROOT_ID[..5]), // ENUMERATOR_NAME
        0x20 | 0x21 => Value::Number(1), // REMOVAL_POLICY: expect no removal
        0x23 => Value::Number(0),    // INSTALL_STATE: installed
        0x25 => Value::Text(ROOT_CONTAINER), // BASE_CONTAINERID
        _ => return None,
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CM_Get_DevNode_Registry_PropertyW(
    node: u32, property: u32, kind: *mut u32, buffer: *mut u8, size: *mut u32, flags: u32,
) -> u32 {
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;
    unsafe {
        if size.is_null() || buffer.is_null() && size.read_unaligned() != 0 {
            return CR_INVALID_POINTER;
        }
        if flags != 0 {
            return CR_INVALID_FLAG;
        }
        if !(1..=0x25).contains(&property) {
            return CR_INVALID_PROPERTY;
        }
        if node != ROOT {
            return CR_INVALID_DEVNODE;
        }
        let Some(value) = registered(property) else {
            size.write_unaligned(0);
            return CR_NO_SUCH_VALUE;
        };
        if !kind.is_null() {
            kind.write_unaligned(if let Value::Number(_) = value { REG_DWORD } else { REG_SZ });
        }
        value.give(buffer, size)
    }
}

/// The sets of keys that say something of the root: `Device`, the one of
/// its id, that of its state, and that of its container.
const DEVICE: [u8; 16] = [0x4E, 0x25, 0x5C, 0xA4, 0x1C, 0xDF, 0xFD, 0x4E, 0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0];
const INSTANCE: [u8; 16] = [0xC8, 0x4F, 0xC3, 0x78, 0x4A, 0x10, 0xCA, 0x4A, 0x9E, 0xA4, 0x52, 0x4D, 0x52, 0x99, 0x6E, 0x57];
const STATE: [u8; 16] = [0xC5, 0xA6, 0x40, 0x43, 0xFA, 0x93, 0x06, 0x47, 0x97, 0x2C, 0x7B, 0x64, 0x80, 0x08, 0xA5, 0xA7];
const CONTAINER: [u8; 16] = [0x06, 0xD2, 0x7E, 0x8C, 0x8A, 0x3F, 0x27, 0x48, 0xB3, 0xAB, 0xAE, 0x9E, 0x1F, 0xAE, 0xFC, 0x6C];

fn keyed(set: [u8; 16], id: u32) -> Option<Value> {
    const NO_CONTAINER: Value = Value::Id([0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    match (set, id) {
        (DEVICE, 38) | (CONTAINER, 2) => Some(NO_CONTAINER),
        // The name of its object is a key's only for a device with one.
        (DEVICE, 16) => None,
        (DEVICE, 2..) => registered(id - 1),
        (INSTANCE, 256) => Some(Value::Text(ROOT_ID)),
        (STATE, 2) => Some(Value::Number(ROOT_STATUS)),
        (STATE, 3) => Some(Value::Number(0)),
        _ => None,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn CM_Get_DevNode_PropertyW(
    node: u32, key: *const u8, kind: *mut u32, buffer: *mut u8, size: *mut u32, flags: u32,
) -> u32 {
    const DEVPROP_TYPE_UINT32: u32 = 7;
    const DEVPROP_TYPE_GUID: u32 = 0xD;
    const DEVPROP_TYPE_STRING: u32 = 0x12;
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
        let (set, id) = (key as *const [u8; 16], key.add(16) as *const u32);
        let Some(value) = keyed(set.read_unaligned(), id.read_unaligned()) else {
            kind.write_unaligned(0);
            size.write_unaligned(0);
            return CR_NO_SUCH_VALUE;
        };
        kind.write_unaligned(match value {
            Value::Number(_) => DEVPROP_TYPE_UINT32,
            Value::Text(_) => DEVPROP_TYPE_STRING,
            Value::Id(_) => DEVPROP_TYPE_GUID,
        });
        value.give(buffer, size)
    }
}

/// The root has no key, of its hardware or its driver, and none is made.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn CM_Open_DevNode_Key(
    node: u32, _access: u32, _profile: u32, disposition: u32, key: *mut usize, flags: u32,
) -> u32 {
    /// CM_REGISTRY_SOFTWARE, _USER and _CONFIG.
    const KEY_BITS: u32 = 0x301;
    const OPEN_EXISTING: u32 = 1;
    if key.is_null() {
        return CR_INVALID_POINTER;
    }
    unsafe { key.write_unaligned(0) };
    if flags & !KEY_BITS != 0 {
        return CR_INVALID_FLAG;
    }
    if disposition > OPEN_EXISTING {
        return CR_INVALID_DATA;
    }
    if node == ROOT { CR_NO_SUCH_REGISTRY_KEY } else { CR_INVALID_DEVNODE }
}

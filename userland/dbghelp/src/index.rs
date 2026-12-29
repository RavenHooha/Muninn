//! `SymSrvGetFileIndexInfo`: what a symbol server files a program, a
//! library or a PDB under - the time and size in an image's header, the
//! GUID and age of a PDB - read from the file itself.
//!
//! The file may be anything, so what it says of itself is only ever used
//! as a place to read next, and a read past the end is an end. The
//! answers for broken files are Windows' own, down to one curiosity: an
//! image without a debug directory is ERROR_BAD_EXE_FORMAT, with its time
//! and size told all the same.

use core::ffi::c_void;

use crate::set_error;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateFileW(
        name: *const u16, access: u32, share: u32, security: *const c_void, how: u32, flags: u32, template: *mut c_void,
    ) -> *mut c_void;
    fn ReadFile(file: *mut c_void, into: *mut u8, count: u32, got: *mut u32, overlapped: *mut c_void) -> i32;
    fn SetFilePointerEx(file: *mut c_void, to: i64, now: *mut i64, how: u32) -> i32;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn GetLastError() -> u32;
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, n: i32, to: *mut u16, room: i32) -> i32;
    fn WideCharToMultiByte(
        page: u32, flags: u32, from: *const u16, n: i32, to: *mut u8, room: i32, instead: *const u8, used: *mut i32,
    ) -> i32;
}

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_BAD_EXE_FORMAT: u32 = 193;

/// MAX_PATH and the NUL.
const NAME: usize = 261;

/// SYMSRV_INDEX_INFOW.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Info {
    size: u32,
    file: [u16; NAME],
    stripped: u32,
    time: u32,
    image: u32,
    dbg: [u16; NAME],
    pdb: [u16; NAME],
    guid: [u32; 4],
    signature: u32,
    age: u32,
}

/// SYMSRV_INDEX_INFO.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InfoA {
    size: u32,
    file: [u8; NAME],
    stripped: u32,
    time: u32,
    image: u32,
    dbg: [u8; NAME],
    pdb: [u8; NAME],
    guid: [u32; 4],
    signature: u32,
    age: u32,
}

const _: () = assert!(size_of::<Info>() == 1608 && size_of::<InfoA>() == 828);

struct File(*mut c_void);

impl Drop for File {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

impl File {
    unsafe fn open(path: *const u16) -> Result<File, u32> {
        const GENERIC_READ: u32 = 0x8000_0000;
        const SHARE_READ_WRITE_DELETE: u32 = 7;
        const OPEN_EXISTING: u32 = 3;
        let file = unsafe {
            CreateFileW(path, GENERIC_READ, SHARE_READ_WRITE_DELETE, core::ptr::null(), OPEN_EXISTING, 0,
                        core::ptr::null_mut())
        };
        if file as isize == -1 { Err(unsafe { GetLastError() }) } else { Ok(File(file)) }
    }

    /// Reads as much as there is, up to all of it.
    fn some(&self, at: u64, into: &mut [u8]) -> usize {
        let Ok(at) = i64::try_from(at) else { return 0 };
        let mut done = 0;
        unsafe {
            if SetFilePointerEx(self.0, at, core::ptr::null_mut(), 0) == 0 {
                return 0;
            }
            while done < into.len() {
                let mut got = 0;
                let rest = &mut into[done..];
                let ok = ReadFile(self.0, rest.as_mut_ptr(), rest.len() as u32, &mut got, core::ptr::null_mut());
                if ok == 0 || got == 0 {
                    break;
                }
                done += got as usize;
            }
        }
        done
    }

    fn read<const N: usize>(&self, at: u64) -> Option<[u8; N]> {
        let mut bytes = [0; N];
        (self.some(at, &mut bytes) == N).then_some(bytes)
    }

    fn u32(&self, at: u64) -> Option<u32> {
        self.read(at).map(u32::from_le_bytes)
    }

    fn u16(&self, at: u64) -> Option<u16> {
        self.read(at).map(u16::from_le_bytes)
    }

    /// A name in UTF-8, up to a NUL or the end of the file. False if it had
    /// to be cut.
    fn name(&self, at: u64, into: &mut [u16; NAME]) -> bool {
        const CP_UTF8: u32 = 65001;
        // Four bytes to a character at the most.
        let mut bytes = [0u8; NAME * 4];
        let n = self.some(at, &mut bytes);
        let n = bytes[..n].iter().position(|&b| b == 0).unwrap_or(n);
        let mut wide = [0u16; NAME * 4];
        let got = unsafe {
            MultiByteToWideChar(CP_UTF8, 0, bytes.as_ptr(), n as i32, wide.as_mut_ptr(), wide.len() as i32)
        };
        let n = if n == 0 { 0 } else { got.max(0) as usize };
        let fits = n.min(NAME - 1);
        into[..fits].copy_from_slice(&wide[..fits]);
        n == fits
    }
}

/// The file is not what it seemed.
const BAD: u32 = ERROR_BAD_EXE_FORMAT;

/// Reads what the debug directory names. `count` entries at `at`.
fn debug(file: &File, at: u64, count: u32, info: &mut Info) -> Result<bool, u32> {
    const CODEVIEW: u32 = 2;
    const MISC: u32 = 4;
    let mut whole = true;
    let mut misc = false;
    for i in 0..count as u64 {
        // A file that ends before its directory says nothing more.
        let Some(entry) = file.read::<28>(at + i * 28) else { break };
        let number = |at: usize| u32::from_le_bytes([entry[at], entry[at + 1], entry[at + 2], entry[at + 3]]);
        let data = number(24) as u64;
        match number(12) {
            CODEVIEW => {
                let start: [u8; 16] = file.read(data).filter(|_| data != 0).ok_or(BAD)?;
                let number = |i: usize| u32::from_le_bytes([start[i], start[i + 1], start[i + 2], start[i + 3]]);
                match &start[..4] {
                    b"RSDS" => {
                        let rest: [u8; 8] = file.read(data + 16).ok_or(BAD)?;
                        let last = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]);
                        info.guid = [number(4), number(8), number(12), last];
                        info.age = u32::from_le_bytes([rest[4], rest[5], rest[6], rest[7]]);
                        whole &= file.name(data + 24, &mut info.pdb);
                    }
                    b"NB10" => {
                        info.signature = number(8);
                        info.age = number(12);
                        whole &= file.name(data + 16, &mut info.pdb);
                    }
                    _ => return Err(BAD),
                }
            }
            MISC if info.stripped != 0 => {
                // The kind, the length and whether it is wide, then the name.
                const NAME_OF_DBG: u32 = 1;
                if file.u32(data) == Some(NAME_OF_DBG) {
                    whole &= file.name(data + 12, &mut info.dbg);
                    misc = true;
                }
            }
            _ => {}
        }
    }
    // What was stripped away should be somewhere.
    if info.stripped != 0 && !misc { Err(BAD) } else { Ok(whole) }
}

/// A program or library.
fn image(file: &File, info: &mut Info) -> Result<bool, u32> {
    const DEBUG_STRIPPED: u16 = 0x200;
    let pe = file.u32(60).ok_or(BAD)? as u64;
    let header: [u8; 24] = file.read(pe).ok_or(BAD)?;
    if header[..4] != *b"PE\0\0" {
        return Err(BAD);
    }
    let half = |at: usize| u16::from_le_bytes([header[at], header[at + 1]]);
    info.time = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
    info.stripped = (half(22) & DEBUG_STRIPPED != 0) as u32;
    let optional = pe + 24;
    let directories = match file.u16(optional) {
        Some(0x10B) => 96,
        Some(0x20B) => 112,
        _ => return Err(BAD),
    };
    info.image = file.u32(optional + 56).ok_or(BAD)?;
    let rva = file.u32(optional + directories + 6 * 8).ok_or(BAD)?;
    let size = file.u32(optional + directories + 6 * 8 + 4).ok_or(BAD)?;
    let sections = optional + half(20) as u64;
    let mut at = None;
    for i in 0..half(6) as u64 {
        // Its size in memory, its address, its size in the file, its place.
        let s: [u8; 16] = file.read(sections + i * 40 + 8).ok_or(BAD)?;
        let number = |i: usize| u32::from_le_bytes([s[i], s[i + 1], s[i + 2], s[i + 3]]);
        let into = rva.wrapping_sub(number(4));
        let long = number(0).max(number(8));
        if at.is_none() && rva >= number(4) && into < long {
            if size > long - into {
                return Err(BAD);
            }
            at = Some(number(12) as u64 + into as u64);
        }
    }
    let at = at.ok_or(BAD)?;
    if size < 28 { Err(BAD) } else { debug(file, at, size / 28, info) }
}

/// A .DBG file: an image's header and debug directory without the image.
fn separate(file: &File, info: &mut Info) -> Result<bool, u32> {
    info.time = file.u32(8).ok_or(BAD)?;
    info.image = file.u32(20).ok_or(BAD)?;
    let (sections, names) = (file.u32(24).ok_or(BAD)?, file.u32(28).ok_or(BAD)?);
    let size = file.u32(32).ok_or(BAD)?;
    if size < 28 {
        return Err(BAD);
    }
    debug(file, 48 + sections as u64 * 40 + names as u64, size / 28, info)
}

const MSF: &[u8; 32] = b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0";

/// A PDB: streams in blocks, and a directory of them that is in blocks
/// itself. The GUID is in stream 1; the age that an image's has to match is
/// in stream 3.
fn pdb(file: &File, info: &mut Info) -> Result<bool, u32> {
    const VC70: u32 = 20000404;
    let block = file.u32(32).ok_or(BAD)? as u64;
    if !block.is_power_of_two() || !(512..=65536).contains(&block) {
        return Err(BAD);
    }
    let length = file.u32(44).ok_or(BAD)? as u64;
    let map = file.u32(52).ok_or(BAD)? as u64 * block;
    // The directory's number at a place.
    let entry = |i: u64| {
        let at = i * 4;
        if at + 4 > length {
            return None;
        }
        file.u32(file.u32(map + at / block * 4)? as u64 * block + at % block)
    };
    let count = entry(0).ok_or(BAD)? as u64;
    let mut starts = [None; 4];
    let mut before = 1 + count;
    for i in 0..count.min(4) {
        let size = entry(1 + i).ok_or(BAD)?;
        let blocks = if size == u32::MAX { 0 } else { (size as u64).div_ceil(block) };
        if blocks != 0 {
            starts[i as usize] = Some(entry(before).ok_or(BAD)? as u64 * block);
        }
        before += blocks;
    }
    let about: [u8; 28] = file.read(starts[1].ok_or(BAD)?).ok_or(BAD)?;
    let number = |i: usize| u32::from_le_bytes([about[i], about[i + 1], about[i + 2], about[i + 3]]);
    if number(0) < VC70 {
        return Err(BAD);
    }
    info.guid = [number(12), number(16), number(20), number(24)];
    // A PDB of types alone has no stream 3, and its own age.
    info.age = number(8);
    if let Some(at) = starts[3] {
        if file.u32(at) != Some(u32::MAX) {
            return Err(BAD);
        }
        info.age = file.u32(at + 8).ok_or(BAD)?;
    }
    Ok(true)
}

/// The part of a path after its directories.
unsafe fn last_part(path: *const u16, into: &mut [u16; NAME]) {
    let (mut start, mut n) = (0, 0);
    unsafe {
        loop {
            match path.add(n).read_unaligned() {
                0 => break,
                0x5C | 0x2F | 0x3A => start = n + 1,
                _ => {}
            }
            n += 1;
        }
        for (i, to) in into[..NAME - 1].iter_mut().enumerate().take(n - start) {
            *to = path.add(start + i).read_unaligned();
        }
    }
}

/// Fills it all in, as far as the file goes. The error is for a success as
/// well: a name that was cut.
unsafe fn index(path: *const u16, info: &mut Info) -> Result<u32, u32> {
    unsafe {
        last_part(path, &mut info.file);
        let file = File::open(path)?;
        let start: [u8; 32] = {
            let mut start = [0; 32];
            file.some(0, &mut start);
            start
        };
        let whole = match &start {
            [b'M', b'Z', ..] => image(&file, info)?,
            [b'D', b'I', ..] => separate(&file, info)?,
            _ if start == *MSF => pdb(&file, info)?,
            _ => return Err(BAD),
        };
        Ok(if whole { 0 } else { ERROR_INSUFFICIENT_BUFFER })
    }
}

const NOTHING: Info = Info {
    size: size_of::<Info>() as u32, file: [0; NAME], stripped: 0, time: 0, image: 0, dbg: [0; NAME], pdb: [0; NAME],
    guid: [0; 4], signature: 0, age: 0,
};

fn answer(result: Result<u32, u32>) -> i32 {
    let (Ok(code) | Err(code)) = result;
    set_error(code);
    result.is_ok() as i32
}

/// The flags are of nothing documented, and Windows takes any.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn SymSrvGetFileIndexInfoW(path: *const u16, out: *mut Info, _flags: u32) -> i32 {
    unsafe {
        if path.is_null() || out.is_null() || (out as *const u32).read_unaligned() != size_of::<Info>() as u32 {
            return answer(Err(ERROR_INVALID_PARAMETER));
        }
        let mut info = NOTHING;
        let result = index(path, &mut info);
        out.write_unaligned(info);
        answer(result)
    }
}

unsafe fn narrow(from: &[u16; NAME]) -> [u8; NAME] {
    let mut to = [0; NAME];
    unsafe {
        let n = from.iter().position(|&c| c == 0).unwrap_or(NAME - 1) as i32;
        if n != 0 {
            WideCharToMultiByte(0, 0, from.as_ptr(), n, to.as_mut_ptr(), NAME as i32 - 1, core::ptr::null(),
                                core::ptr::null_mut());
        }
    }
    to
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn SymSrvGetFileIndexInfo(path: *const u8, out: *mut InfoA, _flags: u32) -> i32 {
    /// As long as any path may be.
    const LONGEST: usize = 1024;
    unsafe {
        if path.is_null() || out.is_null() || (out as *const u32).read_unaligned() != size_of::<InfoA>() as u32 {
            return answer(Err(ERROR_INVALID_PARAMETER));
        }
        let mut wide = [0u16; LONGEST];
        if MultiByteToWideChar(0, 0, path, -1, wide.as_mut_ptr(), LONGEST as i32) == 0 {
            return answer(Err(ERROR_INVALID_PARAMETER));
        }
        let mut info = NOTHING;
        let result = index(wide.as_ptr(), &mut info);
        out.write_unaligned(InfoA {
            size: size_of::<InfoA>() as u32,
            file: narrow(&info.file),
            stripped: info.stripped,
            time: info.time,
            image: info.image,
            dbg: narrow(&info.dbg),
            pdb: narrow(&info.pdb),
            guid: info.guid,
            signature: info.signature,
            age: info.age,
        });
        answer(result)
    }
}

//! Font files: a loader and a key, and the bytes behind them.
//!
//! DirectWrite never takes a font as bytes. It takes a key - a path, or
//! whatever a program likes - and a loader that turns the key into a
//! stream. A program's own loader is how a font from a web page gets in.

use super::{put, refuse, set, E_INVALIDARG, FILE_ACCESS, FILE_FORMAT, FILE_NOT_FOUND};
use crate::sfnt::{self, FileKind};
use crate::sys::{self, File, Lock, Refused, View};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::ffi::c_void;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Graphics::DirectWrite::*;
use windows_core::{implement, ComObject, Interface, Result, BOOL, PWSTR};

/// A font's bytes: a file mapped, or what a program's stream gave.
pub struct Blob {
    at: *const u8,
    len: usize,
    from: From,
}

enum From {
    View { _view: View, written: u64 },
    Stream { stream: IDWriteFontFileStream, context: *mut c_void },
}

// The bytes do not change, and DirectWrite's contract makes a stream
// callable from any thread.
unsafe impl Send for Blob {}
unsafe impl Sync for Blob {}

impl core::ops::Deref for Blob {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.at, self.len) }
    }
}

/// A share of a font's bytes, as the font code takes them.
#[derive(Clone)]
pub struct Bytes(pub Arc<Blob>);

impl core::ops::Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for Blob {
    fn drop(&mut self) {
        if let From::Stream { stream, context } = &self.from {
            unsafe { stream.ReleaseFileFragment(*context) };
        }
    }
}

/// The local files in use, so that the fonts of one file share it: a
/// browser opens every weight and size of a font again and again.
static MAPPED: Lock<Vec<(Vec<u8>, Weak<Blob>)>> = Lock::new(Vec::new());

fn refusal(r: Refused) -> windows_core::Error {
    match r {
        Refused::Missing => FILE_NOT_FOUND.into(),
        Refused::Denied => FILE_ACCESS.into(),
    }
}

fn map_local(key: &[u8]) -> Result<Arc<Blob>> {
    let mut mapped = MAPPED.lock();
    if let Some(b) = mapped.iter().find(|m| m.0 == key).and_then(|m| m.1.upgrade()) {
        return Ok(b);
    }
    let (_, path) = local_key(key).ok_or(E_INVALIDARG)?;
    let file = File::open(&path).map_err(refusal)?;
    let written = sys::written(&path);
    // An empty file maps to nothing and is no font.
    let view = file.map().ok_or(FILE_ACCESS)?;
    let blob = Arc::new(Blob { at: view.at, len: view.len, from: From::View { _view: view, written } });
    mapped.retain(|m| m.1.strong_count() > 0);
    mapped.push((key.to_vec(), Arc::downgrade(&blob)));
    Ok(blob)
}

/// The bytes of any font file, this library's or a program's own.
pub fn open(file: &IDWriteFontFile) -> Result<Arc<Blob>> {
    if let Ok(own) = file.cast_object_ref::<FontFile>() {
        return own.blob();
    }
    let (mut key, mut size) = (core::ptr::null_mut(), 0);
    let loader = unsafe {
        file.GetReferenceKey(&mut key, &mut size)?;
        file.GetLoader()?
    };
    load(&loader, super::list(key as *const u8, size)?)
}

fn load(loader: &IDWriteFontFileLoader, key: &[u8]) -> Result<Arc<Blob>> {
    if loader.cast_object_ref::<LocalLoader>().is_ok() {
        return map_local(key);
    }
    unsafe {
        let stream = loader.CreateStreamFromKey(key.as_ptr() as *const c_void, key.len() as u32)?;
        let len = stream.GetFileSize()?;
        let (mut at, mut context) = (core::ptr::null_mut(), core::ptr::null_mut());
        // One piece, held as long as the font is: outlines are read from
        // all over the file.
        stream.ReadFileFragment(&mut at, 0, len, &mut context)?;
        if at.is_null() || len > isize::MAX as u64 {
            stream.ReleaseFileFragment(context);
            return refuse(FILE_ACCESS);
        }
        Ok(Arc::new(Blob { at: at as *const u8, len: len as usize, from: From::Stream { stream, context } }))
    }
}

// ---- a file -----------------------------------------------------------------

#[implement(IDWriteFontFile, Agile = false)]
pub struct FontFile {
    pub key: Vec<u8>,
    loader: IDWriteFontFileLoader,
    /// The bytes while some font uses them. A font file listed and not
    /// used holds nothing open.
    used: Lock<Weak<Blob>>,
}

impl FontFile {
    pub fn new(key: &[u8], loader: IDWriteFontFileLoader) -> ComObject<FontFile> {
        ComObject::new(FontFile { key: key.to_vec(), loader, used: Lock::new(Weak::new()) })
    }

    fn blob(&self) -> Result<Arc<Blob>> {
        if let Some(b) = self.used.lock().upgrade() {
            return Ok(b);
        }
        // The loader is a program's code, and is not called under a lock.
        let b = load(&self.loader, &self.key)?;
        *self.used.lock() = Arc::downgrade(&b);
        Ok(b)
    }
}

impl IDWriteFontFile_Impl for FontFile_Impl {
    fn GetReferenceKey(&self, key: *mut *mut c_void, size: *mut u32) -> Result<()> {
        set(key, self.key.as_ptr() as *mut c_void);
        set(size, self.key.len() as u32);
        Ok(())
    }

    fn GetLoader(&self) -> Result<IDWriteFontFileLoader> {
        Ok(self.loader.clone())
    }

    fn Analyze(
        &self, supported: *mut BOOL, filetype: *mut DWRITE_FONT_FILE_TYPE, facetype: *mut DWRITE_FONT_FACE_TYPE,
        faces: *mut u32,
    ) -> Result<()> {
        set(supported, false.into());
        set(filetype, DWRITE_FONT_FILE_TYPE_UNKNOWN);
        set(facetype, DWRITE_FONT_FACE_TYPE_UNKNOWN);
        set(faces, 0);
        let blob = self.blob()?;
        // A file that is no font is an answer, and not a failure.
        let Some((kind, n)) = sfnt::analyze(&sfnt::reader(&blob), blob.len()) else { return Ok(()) };
        let (file, face) = match kind {
            FileKind::TrueType => (DWRITE_FONT_FILE_TYPE_TRUETYPE, DWRITE_FONT_FACE_TYPE_TRUETYPE),
            FileKind::Cff => (DWRITE_FONT_FILE_TYPE_CFF, DWRITE_FONT_FACE_TYPE_CFF),
            FileKind::Collection => {
                (DWRITE_FONT_FILE_TYPE_OPENTYPE_COLLECTION, DWRITE_FONT_FACE_TYPE_OPENTYPE_COLLECTION)
            }
        };
        set(supported, true.into());
        set(filetype, file);
        set(facetype, face);
        set(faces, n);
        Ok(())
    }
}

/// Whether two references name one file: one loader and equal keys.
pub fn same_file(a: &IDWriteFontFile, b: &IDWriteFontFile) -> bool {
    if a == b {
        return true;
    }
    let parts = |f: &IDWriteFontFile| unsafe {
        let (mut key, mut size) = (core::ptr::null_mut(), 0);
        f.GetReferenceKey(&mut key, &mut size).ok()?;
        Some((f.GetLoader().ok()?, super::list(key as *const u8, size).ok()?))
    };
    match (parts(a), parts(b)) {
        (Some(a), Some(b)) => a.0 == b.0 && a.1 == b.1,
        _ => false,
    }
}

/// When a file was last changed, and how long it is. A program's own
/// stream may not know the time.
pub fn facts(file: &IDWriteFontFile) -> Result<(u64, u64)> {
    let blob = open(file)?;
    let written = match &blob.from {
        From::View { written, .. } => *written,
        From::Stream { stream, .. } => unsafe { stream.GetLastWriteTime() }.unwrap_or(0),
    };
    Ok((written, blob.len() as u64))
}

// ---- files on this machine --------------------------------------------------

/// The loader behind CreateFontFileReference: its keys are the time the
/// file was last written, and its path. The time is there so that a font
/// replaced on disk is another font.
#[implement(IDWriteLocalFontFileLoader, Agile = false)]
pub struct LocalLoader;

/// The one local loader. Programs compare loaders by address, so there is
/// never a second.
pub fn local_loader() -> IDWriteFontFileLoader {
    static LOADER: Lock<Option<IDWriteLocalFontFileLoader>> = Lock::new(None);
    let mut loader = LOADER.lock();
    let l: &IDWriteLocalFontFileLoader = loader.get_or_insert_with(|| LocalLoader.into());
    (**l).clone()
}

pub fn make_key(path: &[u16], written: u64) -> Vec<u8> {
    let mut key = written.to_le_bytes().to_vec();
    key.extend(path.iter().take_while(|&&c| c != 0).chain(&[0]).flat_map(|c| c.to_le_bytes()));
    key
}

/// A key's time and path, the path ending with its zero.
fn local_key(key: &[u8]) -> Option<(u64, Vec<u16>)> {
    let (time, path) = key.split_at_checked(8)?;
    let path: Vec<u16> = path.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    if path.last() != Some(&0) || key.len() % 2 != 0 {
        return None;
    }
    Some((u64::from_le_bytes(time.try_into().ok()?), path))
}

fn caller_key(key: *const c_void, size: u32) -> Result<(u64, Vec<u16>)> {
    local_key(super::list(key as *const u8, size)?).ok_or(E_INVALIDARG.into())
}

impl IDWriteFontFileLoader_Impl for LocalLoader_Impl {
    fn CreateStreamFromKey(&self, key: *const c_void, size: u32) -> Result<IDWriteFontFileStream> {
        Ok(LocalStream(map_local(super::list(key as *const u8, size)?)?).into())
    }
}

impl IDWriteLocalFontFileLoader_Impl for LocalLoader_Impl {
    fn GetFilePathLengthFromKey(&self, key: *const c_void, size: u32) -> Result<u32> {
        Ok(caller_key(key, size)?.1.len() as u32 - 1)
    }

    fn GetFilePathFromKey(&self, key: *const c_void, size: u32, filepath: PWSTR, room: u32) -> Result<()> {
        let (_, path) = caller_key(key, size)?;
        put(&alloc::string::String::from_utf16_lossy(&path[..path.len() - 1]), filepath, room)
    }

    fn GetLastWriteTimeFromKey(&self, key: *const c_void, size: u32) -> Result<FILETIME> {
        let (time, _) = caller_key(key, size)?;
        Ok(filetime(time))
    }
}

pub fn filetime(time: u64) -> FILETIME {
    FILETIME { dwLowDateTime: time as u32, dwHighDateTime: (time >> 32) as u32 }
}

#[implement(IDWriteFontFileStream, Agile = false)]
struct LocalStream(Arc<Blob>);

impl IDWriteFontFileStream_Impl for LocalStream_Impl {
    fn ReadFileFragment(
        &self, start: *mut *mut c_void, offset: u64, size: u64, context: *mut *mut c_void,
    ) -> Result<()> {
        set(start, core::ptr::null_mut());
        // The whole file stays mapped while the stream is held, so there
        // is nothing to remember about a piece of it.
        set(context, core::ptr::null_mut());
        if start.is_null() || offset.checked_add(size).is_none_or(|end| end > self.0.len() as u64) {
            return refuse(windows_core::HRESULT(super::E_FAIL.0));
        }
        set(start, self.0[offset as usize..].as_ptr() as *mut c_void);
        Ok(())
    }

    fn ReleaseFileFragment(&self, _context: *mut c_void) {}

    fn GetFileSize(&self) -> Result<u64> {
        Ok(self.0.len() as u64)
    }

    fn GetLastWriteTime(&self) -> Result<u64> {
        match &self.0.from {
            From::View { written, .. } => Ok(*written),
            From::Stream { .. } => refuse(FILE_FORMAT),
        }
    }
}

/// A reference to a file on this machine. The file must be there: its
/// time goes into the key unless the caller gave one.
pub fn local(path: &[u16], written: Option<u64>) -> Result<ComObject<FontFile>> {
    File::open(path).map_err(refusal)?;
    Ok(FontFile::new(&make_key(path, written.unwrap_or_else(|| sys::written(path))), local_loader()))
}

//! The factory: where a program gets everything else from.

use super::collection::{fonts_of, members, system, Builder, Collection};
use super::face::{self, simulations, Face, Reference};
use super::file::{self, FontFile};
use super::render::{analyse, colours, Params, DEFAULTS};
use super::text::{Digits, Fallback, Format, Gdi, Layout};
use super::{list, refuse, set, text, ALREADY_REGISTERED, E_INVALIDARG, E_NOTIMPL, FILE_FORMAT};
use crate::sfnt::{analyze, reader, FileKind};
use crate::sys::Lock;
use alloc::vec::Vec;
use core::ffi::c_void;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows_core::{implement, IUnknownImpl, Interface, OutRef, Ref, Result, BOOL, PCWSTR};

/// The loaders a program has registered with a factory. Each factory has
/// its own, which is what makes one "isolated".
struct Loaders {
    files: Vec<IDWriteFontFileLoader>,
    collections: Vec<IDWriteFontCollectionLoader>,
}

#[implement(IDWriteFactory3, Agile = false)]
pub struct Factory {
    loaders: Lock<Loaders>,
}

impl Factory {
    pub fn interface() -> IDWriteFactory3 {
        let loaders = Loaders { files: Vec::new(), collections: Vec::new() };
        Factory { loaders: Lock::new(loaders) }.into()
    }
}

fn register<T: Interface + PartialEq>(list: &mut Vec<T>, loader: Option<&T>) -> Result<()> {
    let Some(l) = loader else { return refuse(E_INVALIDARG) };
    if list.contains(l) {
        return refuse(ALREADY_REGISTERED);
    }
    list.push(l.clone());
    Ok(())
}

/// The loader comes back to the caller, to be let go once the lock is:
/// its last reference may be this one, and its destructor is the
/// program's code.
fn unregister<T: Interface + PartialEq>(list: &mut Vec<T>, loader: Option<&T>) -> Result<T> {
    let i = loader.and_then(|l| list.iter().position(|o| o == l));
    i.map(|i| list.remove(i)).ok_or(E_INVALIDARG.into())
}

fn wide(p: &PCWSTR) -> Result<Vec<u16>> {
    if p.is_null() {
        return refuse(E_INVALIDARG);
    }
    let mut path = unsafe { p.as_wide() }.to_vec();
    path.push(0);
    Ok(path)
}

/// The reason text is not laid out: `CreateTextLayout` and the analyser
/// are the half of DirectWrite that shapes and breaks lines, which
/// browsers do for themselves.
const NO_LAYOUT: windows_core::HRESULT = E_NOTIMPL;

impl IDWriteFactory_Impl for Factory_Impl {
    fn GetSystemFontCollection(&self, to: OutRef<IDWriteFontCollection>, check: BOOL) -> Result<()> {
        to.write(Some(system(check.as_bool()).to_interface::<IDWriteFontCollection1>().into()))
    }

    fn CreateCustomFontCollection(
        &self, loader: Ref<IDWriteFontCollectionLoader>, key: *const c_void, size: u32,
    ) -> Result<IDWriteFontCollection> {
        let Some(l) = loader.as_ref() else { return refuse(E_INVALIDARG) };
        if !self.loaders.lock().collections.contains(l) {
            return refuse(E_INVALIDARG);
        }
        let this: IDWriteFactory = self.to_interface::<IDWriteFactory3>().into();
        let mut fonts = Vec::new();
        unsafe {
            let files = l.CreateEnumeratorFromKey(&this, key, size)?;
            while files.MoveNext()?.as_bool() {
                // A file that is no font is passed over: one bad file
                // does not cost a program its others.
                let file = files.GetCurrentFontFile()?;
                fonts.extend(fonts_of(&file).unwrap_or_default());
            }
        }
        Ok(Collection::new(fonts, false).to_interface::<IDWriteFontCollection1>().into())
    }

    fn RegisterFontCollectionLoader(&self, loader: Ref<IDWriteFontCollectionLoader>) -> Result<()> {
        register(&mut self.loaders.lock().collections, loader.as_ref())
    }

    fn UnregisterFontCollectionLoader(&self, loader: Ref<IDWriteFontCollectionLoader>) -> Result<()> {
        let gone = unregister(&mut self.loaders.lock().collections, loader.as_ref());
        gone.map(drop)
    }

    fn CreateFontFileReference(&self, path: &PCWSTR, written: *const FILETIME) -> Result<IDWriteFontFile> {
        let written = unsafe { written.as_ref() }
            .map(|t| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64);
        Ok(file::local(&wide(path)?, written)?.to_interface())
    }

    fn CreateCustomFontFileReference(
        &self, key: *const c_void, size: u32, loader: Ref<IDWriteFontFileLoader>,
    ) -> Result<IDWriteFontFile> {
        let Some(l) = loader.as_ref() else { return refuse(E_INVALIDARG) };
        // The local loader is every factory's from the start.
        if key.is_null() || !(self.loaders.lock().files.contains(l) || *l == file::local_loader()) {
            return refuse(E_INVALIDARG);
        }
        Ok(FontFile::new(list(key as *const u8, size)?, l.clone()).to_interface())
    }

    fn CreateFontFace(
        &self, kind: DWRITE_FONT_FACE_TYPE, n: u32, files: *const Option<IDWriteFontFile>, index: u32,
        flags: DWRITE_FONT_SIMULATIONS,
    ) -> Result<IDWriteFontFace> {
        let simulations = simulations(flags)?;
        // Only a PostScript Type 1 font is ever more than one file, and
        // those are not read here, nor by Windows any longer.
        let [Some(file)] = list(files, n)? else { return refuse(E_INVALIDARG) };
        // Of the types there are, Type 1, vectors and bitmaps are not font
        // files DirectWrite makes faces of any more.
        let known = [
            DWRITE_FONT_FACE_TYPE_CFF, DWRITE_FONT_FACE_TYPE_TRUETYPE, DWRITE_FONT_FACE_TYPE_OPENTYPE_COLLECTION,
            DWRITE_FONT_FACE_TYPE_UNKNOWN, DWRITE_FONT_FACE_TYPE_RAW_CFF,
        ];
        let single = kind == DWRITE_FONT_FACE_TYPE_CFF || kind == DWRITE_FONT_FACE_TYPE_TRUETYPE;
        if !known.contains(&kind) || single && index != 0 {
            return refuse(E_INVALIDARG);
        }
        let bytes = file::open(file)?;
        let Some((is, faces)) = analyze(&reader(&bytes), bytes.len()) else { return refuse(FILE_FORMAT) };
        if (kind == DWRITE_FONT_FACE_TYPE_OPENTYPE_COLLECTION) != (is == FileKind::Collection)
            && kind != DWRITE_FONT_FACE_TYPE_UNKNOWN
        {
            return refuse(FILE_FORMAT);
        }
        if index >= faces {
            return refuse(E_INVALIDARG);
        }
        let core = face::load(file, index, simulations, &[], None)?;
        Ok(Face::new(core, file.clone()).to_interface::<IDWriteFontFace5>().into())
    }

    fn CreateRenderingParams(&self) -> Result<IDWriteRenderingParams> {
        Ok(DEFAULTS.checked()?.into())
    }

    fn CreateMonitorRenderingParams(&self, _monitor: HMONITOR) -> Result<IDWriteRenderingParams> {
        // No monitor has settings of its own here.
        Ok(DEFAULTS.checked()?.into())
    }

    fn CreateCustomRenderingParams(
        &self, gamma: f32, contrast: f32, level: f32, geometry: DWRITE_PIXEL_GEOMETRY, mode: DWRITE_RENDERING_MODE,
    ) -> Result<IDWriteRenderingParams> {
        let p = Params { gamma, contrast, level, geometry, mode: DWRITE_RENDERING_MODE1(mode.0), ..DEFAULTS };
        Ok(p.checked()?.into())
    }

    fn RegisterFontFileLoader(&self, loader: Ref<IDWriteFontFileLoader>) -> Result<()> {
        register(&mut self.loaders.lock().files, loader.as_ref())
    }

    fn UnregisterFontFileLoader(&self, loader: Ref<IDWriteFontFileLoader>) -> Result<()> {
        let gone = unregister(&mut self.loaders.lock().files, loader.as_ref());
        gone.map(drop)
    }

    fn CreateTextFormat(
        &self, family: &PCWSTR, collection: Ref<IDWriteFontCollection>, weight: DWRITE_FONT_WEIGHT,
        style: DWRITE_FONT_STYLE, stretch: DWRITE_FONT_STRETCH, size: f32, locale: &PCWSTR,
    ) -> Result<IDWriteTextFormat> {
        let (Some(family), Some(locale)) = (text(family), text(locale)) else { return refuse(E_INVALIDARG) };
        super::collection::wanted(weight, stretch, style)?;
        if !(size > 0.0 && size.is_finite()) {
            return refuse(E_INVALIDARG);
        }
        let collection = collection
            .cloned()
            .unwrap_or_else(|| system(false).to_interface::<IDWriteFontCollection1>().into());
        let now = Lock::new(Layout::new(size));
        Ok(Format { collection, family, locale, style: (weight, stretch, style), size, now }.into())
    }

    fn CreateTypography(&self) -> Result<IDWriteTypography> {
        refuse(NO_LAYOUT)
    }

    fn GetGdiInterop(&self) -> Result<IDWriteGdiInterop> {
        Ok(Gdi.into())
    }

    fn CreateTextLayout(
        &self, _text: &PCWSTR, _n: u32, _format: Ref<IDWriteTextFormat>, _width: f32, _height: f32,
    ) -> Result<IDWriteTextLayout> {
        refuse(NO_LAYOUT)
    }

    fn CreateGdiCompatibleTextLayout(
        &self, _text: &PCWSTR, _n: u32, _format: Ref<IDWriteTextFormat>, _width: f32, _height: f32, _per_dip: f32,
        _transform: *const DWRITE_MATRIX, _natural: BOOL,
    ) -> Result<IDWriteTextLayout> {
        refuse(NO_LAYOUT)
    }

    fn CreateEllipsisTrimmingSign(&self, _format: Ref<IDWriteTextFormat>) -> Result<IDWriteInlineObject> {
        refuse(NO_LAYOUT)
    }

    fn CreateTextAnalyzer(&self) -> Result<IDWriteTextAnalyzer> {
        refuse(NO_LAYOUT)
    }

    fn CreateNumberSubstitution(
        &self, method: DWRITE_NUMBER_SUBSTITUTION_METHOD, _locale: &PCWSTR, _ignore: BOOL,
    ) -> Result<IDWriteNumberSubstitution> {
        if !(0..=4).contains(&method.0) {
            return refuse(E_INVALIDARG);
        }
        Ok(Digits.into())
    }

    fn CreateGlyphRunAnalysis(
        &self, run: *const DWRITE_GLYPH_RUN, per_dip: f32, transform: *const DWRITE_MATRIX,
        mode: DWRITE_RENDERING_MODE, measuring: DWRITE_MEASURING_MODE, x: f32, y: f32,
    ) -> Result<IDWriteGlyphRunAnalysis> {
        analyse(run, per_dip, transform, mode.0, measuring, 0, DWRITE_TEXT_ANTIALIAS_MODE_CLEARTYPE, x, y)
    }
}

impl IDWriteFactory1_Impl for Factory_Impl {
    /// Characters a user drew for themselves, in EUDC.TTE: Muninn has no
    /// editor for them and so never a file.
    fn GetEudcFontCollection(&self, to: OutRef<IDWriteFontCollection>, _check: BOOL) -> Result<()> {
        to.write(Some(Collection::new(Vec::new(), false).to_interface::<IDWriteFontCollection1>().into()))
    }

    fn CreateCustomRenderingParams(
        &self, gamma: f32, contrast: f32, grey_contrast: f32, level: f32, geometry: DWRITE_PIXEL_GEOMETRY,
        mode: DWRITE_RENDERING_MODE,
    ) -> Result<IDWriteRenderingParams1> {
        let mode = DWRITE_RENDERING_MODE1(mode.0);
        let p = Params { gamma, contrast, grey_contrast, level, geometry, mode, ..DEFAULTS };
        Ok(p.checked()?.into())
    }
}

impl IDWriteFactory2_Impl for Factory_Impl {
    fn GetSystemFontFallback(&self) -> Result<IDWriteFontFallback> {
        Ok(Fallback.into())
    }

    fn CreateFontFallbackBuilder(&self) -> Result<IDWriteFontFallbackBuilder> {
        refuse(E_NOTIMPL)
    }

    fn TranslateColorGlyphRun(
        &self, x: f32, y: f32, run: *const DWRITE_GLYPH_RUN, _description: *const DWRITE_GLYPH_RUN_DESCRIPTION,
        _measuring: DWRITE_MEASURING_MODE, _transform: *const DWRITE_MATRIX, palette: u32,
    ) -> Result<IDWriteColorGlyphRunEnumerator> {
        colours(x, y, run, palette)
    }

    fn CreateCustomRenderingParams(
        &self, gamma: f32, contrast: f32, grey_contrast: f32, level: f32, geometry: DWRITE_PIXEL_GEOMETRY,
        mode: DWRITE_RENDERING_MODE, grid: DWRITE_GRID_FIT_MODE,
    ) -> Result<IDWriteRenderingParams2> {
        let mode = DWRITE_RENDERING_MODE1(mode.0);
        Ok(Params { gamma, contrast, grey_contrast, level, geometry, mode, grid }.checked()?.into())
    }

    fn CreateGlyphRunAnalysis(
        &self, run: *const DWRITE_GLYPH_RUN, transform: *const DWRITE_MATRIX, mode: DWRITE_RENDERING_MODE,
        measuring: DWRITE_MEASURING_MODE, grid: DWRITE_GRID_FIT_MODE, antialias: DWRITE_TEXT_ANTIALIAS_MODE,
        x: f32, y: f32,
    ) -> Result<IDWriteGlyphRunAnalysis> {
        analyse(run, 1.0, transform, mode.0, measuring, grid.0, antialias, x, y)
    }
}

impl IDWriteFactory3_Impl for Factory_Impl {
    fn CreateGlyphRunAnalysis(
        &self, run: *const DWRITE_GLYPH_RUN, transform: *const DWRITE_MATRIX, mode: DWRITE_RENDERING_MODE1,
        measuring: DWRITE_MEASURING_MODE, grid: DWRITE_GRID_FIT_MODE, antialias: DWRITE_TEXT_ANTIALIAS_MODE,
        x: f32, y: f32,
    ) -> Result<IDWriteGlyphRunAnalysis> {
        analyse(run, 1.0, transform, mode.0, measuring, grid.0, antialias, x, y)
    }

    fn CreateCustomRenderingParams(
        &self, gamma: f32, contrast: f32, grey_contrast: f32, level: f32, geometry: DWRITE_PIXEL_GEOMETRY,
        mode: DWRITE_RENDERING_MODE1, grid: DWRITE_GRID_FIT_MODE,
    ) -> Result<IDWriteRenderingParams3> {
        Params { gamma, contrast, grey_contrast, level, geometry, mode, grid }.checked()
    }

    /// The font is not looked at until a face is made of it, so a
    /// reference to a face the file does not have is made all the same.
    fn CreateFontFaceReference(
        &self, file: Ref<IDWriteFontFile>, index: u32, flags: DWRITE_FONT_SIMULATIONS,
    ) -> Result<IDWriteFontFaceReference> {
        let Some(f) = file.as_ref() else { return refuse(E_INVALIDARG) };
        Ok(Reference { file: f.clone(), index, simulations: simulations(flags)?, info: None }.into())
    }

    fn CreateFontFaceReference2(
        &self, path: &PCWSTR, written: *const FILETIME, index: u32, flags: DWRITE_FONT_SIMULATIONS,
    ) -> Result<IDWriteFontFaceReference> {
        let file = self.CreateFontFileReference(path, written)?;
        Ok(Reference { file, index, simulations: simulations(flags)?, info: None }.into())
    }

    fn GetSystemFontSet(&self) -> Result<IDWriteFontSet> {
        unsafe { system(false).to_interface::<IDWriteFontCollection1>().GetFontSet() }
    }

    fn CreateFontSetBuilder(&self) -> Result<IDWriteFontSetBuilder> {
        Ok(Builder(Lock::new(Vec::new())).into())
    }

    fn CreateFontCollectionFromFontSet(&self, set: Ref<IDWriteFontSet>) -> Result<IDWriteFontCollection1> {
        let Some(s) = set.as_ref() else { return refuse(E_INVALIDARG) };
        Ok(Collection::new(members(s)?, false).to_interface())
    }

    fn GetSystemFontCollection(
        &self, _downloadable: BOOL, to: OutRef<IDWriteFontCollection1>, check: BOOL,
    ) -> Result<()> {
        to.write(Some(system(check.as_bool()).to_interface()))
    }

    fn GetFontDownloadQueue(&self) -> Result<IDWriteFontDownloadQueue> {
        refuse(E_NOTIMPL)
    }
}

/// The factory every caller asking for the shared one gets.
static SHARED: Lock<Option<IDWriteFactory3>> = Lock::new(None);

/// Makes a factory and gives the interface asked for.
pub fn create(kind: i32, iid: *const windows_core::GUID, to: *mut *mut c_void) -> windows_core::HRESULT {
    if to.is_null() {
        return E_INVALIDARG;
    }
    set(to, core::ptr::null_mut());
    if iid.is_null() {
        return E_INVALIDARG;
    }
    let factory = match kind {
        0 => SHARED.lock().get_or_insert_with(Factory::interface).clone(),
        1 => Factory::interface(),
        _ => return E_INVALIDARG,
    };
    unsafe { factory.query(iid, to) }
}

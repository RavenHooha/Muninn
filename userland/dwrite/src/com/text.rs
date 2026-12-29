//! What stands around text: which font has a character, the format a
//! paragraph is asked for in, and the ways between GDI's fonts and these.

use super::collection::{font, system, Font};
use super::face::own;
use super::{length, put, refuse, set, text, E_FAIL, E_INVALIDARG, E_NOTIMPL};
use crate::family::ITALIC;
use crate::fallback::{families, unseen};
use crate::names::pick;
use crate::sys::Lock;
use alloc::string::String;
use alloc::vec::Vec;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::{HDC, LOGFONTW};
use windows_core::{implement, Interface, OutRef, Ref, Result, BOOL, PCWSTR, PWSTR};

/// Which digits to draw numbers with. It is a token: what it says is read
/// by a text analyser, which this library leaves to the program.
#[implement(IDWriteNumberSubstitution, Agile = false)]
pub struct Digits;

impl IDWriteNumberSubstitution_Impl for Digits_Impl {}

// ---- fallback ---------------------------------------------------------------

#[implement(IDWriteFontFallback, Agile = false)]
pub struct Fallback;

type Style = (DWRITE_FONT_WEIGHT, DWRITE_FONT_STRETCH, DWRITE_FONT_STYLE);

/// The font of a named family nearest to a style, through the interfaces
/// alone: the collection may be the program's own, as a browser's
/// sandboxed page has.
fn of_family(from: &IDWriteFontCollection, name: &str, style: Style) -> Option<IDWriteFont> {
    let mut wide: Vec<u16> = name.encode_utf16().collect();
    wide.push(0);
    let (mut index, mut exists) = (0, BOOL(0));
    unsafe {
        from.FindFamilyName(PCWSTR(wide.as_ptr()), &mut index, &mut exists).ok()?;
        if !exists.as_bool() {
            return None;
        }
        from.GetFontFamily(index).ok()?.GetFirstMatchingFont(style.0, style.1, style.2).ok()
    }
}

fn has(font: &IDWriteFont, c: u32) -> bool {
    unsafe { font.HasCharacter(c) }.is_ok_and(|b| b.as_bool())
}

/// The font for a character by script. Where not one of the families
/// meant for it is installed, any font that has it.
fn by_script(from: &IDWriteFontCollection, c: u32, language: &str, picture: bool, style: Style) -> Option<IDWriteFont> {
    let mut known = false;
    for name in families(c, language, picture) {
        if let Some(f) = of_family(from, name, style) {
            known = true;
            if has(&f, c) {
                return Some(f);
            }
        }
    }
    if known {
        return None;
    }
    for i in 0..unsafe { from.GetFontFamilyCount() } {
        let f = unsafe { from.GetFontFamily(i).and_then(|f| f.GetFirstMatchingFont(style.0, style.1, style.2)) };
        if let Ok(f) = f
            && !unsafe { f.IsSymbolFont() }.as_bool()
            && has(&f, c)
        {
            return Some(f);
        }
    }
    None
}

/// The text a source gives from a place, as far as was asked.
fn read(source: &IDWriteTextAnalysisSource, at: u32, n: u32) -> Result<Vec<u16>> {
    let mut out = Vec::new();
    while (out.len() as u32) < n {
        let (mut p, mut got) = (core::ptr::null_mut(), 0);
        unsafe { source.GetTextAtPosition(at + out.len() as u32, &mut p, &mut got)? };
        if p.is_null() || got == 0 {
            break;
        }
        let take = got.min(n - out.len() as u32) as usize;
        out.extend_from_slice(unsafe { core::slice::from_raw_parts(p, take) });
    }
    Ok(out)
}

impl IDWriteFontFallback_Impl for Fallback_Impl {
    /// The longest start of the text one font can draw, and that font: the
    /// caller's own as long as it can, then one for the script. No font at
    /// all is an answer too, with the length it is true of.
    fn MapCharacters(
        &self, source: Ref<IDWriteTextAnalysisSource>, position: u32, n: u32,
        base: Ref<IDWriteFontCollection>, family: &PCWSTR, weight: DWRITE_FONT_WEIGHT, style: DWRITE_FONT_STYLE,
        stretch: DWRITE_FONT_STRETCH, mapped: *mut u32, to: OutRef<IDWriteFont>, scale: *mut f32,
    ) -> Result<()> {
        set(mapped, 0);
        set(scale, 1.0);
        let Some(source) = source.as_ref() else { return refuse(E_INVALIDARG) };
        let units = read(source, position, n)?;
        let language = unsafe {
            let (mut l, mut name) = (0, core::ptr::null_mut());
            match source.GetLocaleName(position, &mut l, &mut name) {
                Ok(()) => text(&PCWSTR(name)).unwrap_or_default(),
                Err(_) => String::new(),
            }
        };
        let whole: IDWriteFontCollection = system(false).to_interface::<IDWriteFontCollection1>().into();
        let from = base.as_ref().unwrap_or(&whole);
        let style = (weight, stretch, style);
        let first = text(family).filter(|f| !f.is_empty()).and_then(|f| of_family(from, &f, style));
        let chars: Vec<(u32, usize)> = char::decode_utf16(units.iter().copied())
            .map(|c| match c {
                Ok(c) => (c as u32, c.len_utf16()),
                Err(_) => (0xFFFD, 1),
            })
            .collect();
        let picture = |i: usize| chars.get(i + 1).is_some_and(|c| c.0 == 0xFE0F);
        let choose = |i: usize| -> (bool, Option<IDWriteFont>) {
            let c = chars[i].0;
            match &first {
                Some(f) if !picture(i) && has(f, c) => (true, Some(f.clone())),
                _ => (false, by_script(from, c, &language, picture(i), style)),
            }
        };
        let Some(start) = chars.iter().position(|c| !unseen(c.0)) else {
            // Nothing to be seen: any font will do, and the caller's is
            // one.
            set(mapped, units.len() as u32);
            return to.write(first);
        };
        let (own, chosen) = choose(start);
        let mut length: usize = chars[..=start].iter().map(|c| c.1).sum();
        for (i, &(c, l)) in chars.iter().enumerate().skip(start + 1) {
            if !unseen(c) {
                let goes_on = match (&chosen, &first) {
                    (Some(f), _) if own => !picture(i) && has(f, c),
                    // Back to the caller's font as soon as it can; a space
                    // between two words of a script is no reason.
                    (Some(f), Some(b)) => has(f, c) && (c == 0x20 || !has(b, c)),
                    // With no font of the caller's, a change of script is
                    // where another would have been chosen.
                    (Some(f), None) => {
                        has(f, c)
                            && (c == 0x20
                                || core::ptr::eq(
                                    families(c, &language, picture(i)),
                                    families(chars[start].0, &language, picture(start)),
                                ))
                    }
                    (None, _) => choose(i).1.is_none(),
                };
                if !goes_on {
                    break;
                }
            }
            length += l;
        }
        set(mapped, length as u32);
        to.write(chosen)
    }
}

// ---- text format ------------------------------------------------------------

/// What a paragraph is asked for in. It holds what it is given; there is
/// no layout here to act on it (see `CreateTextLayout`).
#[implement(IDWriteTextFormat, Agile = false)]
pub struct Format {
    pub collection: IDWriteFontCollection,
    pub family: String,
    pub locale: String,
    pub style: Style,
    pub size: f32,
    pub now: Lock<Layout>,
}

pub struct Layout {
    align: DWRITE_TEXT_ALIGNMENT,
    paragraph: DWRITE_PARAGRAPH_ALIGNMENT,
    wrap: DWRITE_WORD_WRAPPING,
    reading: DWRITE_READING_DIRECTION,
    flow: DWRITE_FLOW_DIRECTION,
    tab: f32,
    trimming: DWRITE_TRIMMING,
    sign: Option<IDWriteInlineObject>,
    spacing: (DWRITE_LINE_SPACING_METHOD, f32, f32),
}

impl Layout {
    pub fn new(size: f32) -> Layout {
        Layout {
            align: DWRITE_TEXT_ALIGNMENT_LEADING,
            paragraph: DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            wrap: DWRITE_WORD_WRAPPING_WRAP,
            reading: DWRITE_READING_DIRECTION_LEFT_TO_RIGHT,
            flow: DWRITE_FLOW_DIRECTION_TOP_TO_BOTTOM,
            tab: size * 4.0,
            trimming: DWRITE_TRIMMING::default(),
            sign: None,
            spacing: (DWRITE_LINE_SPACING_METHOD_DEFAULT, 0.0, 0.0),
        }
    }
}

impl Format {
    fn choose(&self, value: i32, most: i32, f: impl FnOnce(&mut Layout)) -> Result<()> {
        if !(0..=most).contains(&value) {
            return refuse(E_INVALIDARG);
        }
        f(&mut self.now.lock());
        Ok(())
    }
}

impl IDWriteTextFormat_Impl for Format_Impl {
    fn SetTextAlignment(&self, v: DWRITE_TEXT_ALIGNMENT) -> Result<()> {
        self.choose(v.0, 3, |l| l.align = v)
    }

    fn SetParagraphAlignment(&self, v: DWRITE_PARAGRAPH_ALIGNMENT) -> Result<()> {
        self.choose(v.0, 2, |l| l.paragraph = v)
    }

    fn SetWordWrapping(&self, v: DWRITE_WORD_WRAPPING) -> Result<()> {
        self.choose(v.0, 4, |l| l.wrap = v)
    }

    fn SetReadingDirection(&self, v: DWRITE_READING_DIRECTION) -> Result<()> {
        self.choose(v.0, 3, |l| l.reading = v)
    }

    fn SetFlowDirection(&self, v: DWRITE_FLOW_DIRECTION) -> Result<()> {
        self.choose(v.0, 3, |l| l.flow = v)
    }

    fn SetIncrementalTabStop(&self, v: f32) -> Result<()> {
        if !(v > 0.0 && v.is_finite()) {
            return refuse(E_INVALIDARG);
        }
        self.now.lock().tab = v;
        Ok(())
    }

    fn SetTrimming(&self, options: *const DWRITE_TRIMMING, sign: Ref<IDWriteInlineObject>) -> Result<()> {
        let Some(o) = (unsafe { options.as_ref() }) else { return refuse(E_INVALIDARG) };
        let mut l = self.now.lock();
        l.trimming = *o;
        l.sign = sign.cloned();
        Ok(())
    }

    fn SetLineSpacing(&self, method: DWRITE_LINE_SPACING_METHOD, spacing: f32, baseline: f32) -> Result<()> {
        if spacing.is_nan() || spacing < 0.0 || baseline.is_nan() {
            return refuse(E_INVALIDARG);
        }
        self.choose(method.0, 2, |l| l.spacing = (method, spacing, baseline))
    }

    fn GetTextAlignment(&self) -> DWRITE_TEXT_ALIGNMENT {
        self.now.lock().align
    }

    fn GetParagraphAlignment(&self) -> DWRITE_PARAGRAPH_ALIGNMENT {
        self.now.lock().paragraph
    }

    fn GetWordWrapping(&self) -> DWRITE_WORD_WRAPPING {
        self.now.lock().wrap
    }

    fn GetReadingDirection(&self) -> DWRITE_READING_DIRECTION {
        self.now.lock().reading
    }

    fn GetFlowDirection(&self) -> DWRITE_FLOW_DIRECTION {
        self.now.lock().flow
    }

    fn GetIncrementalTabStop(&self) -> f32 {
        self.now.lock().tab
    }

    fn GetTrimming(&self, options: *mut DWRITE_TRIMMING, sign: OutRef<IDWriteInlineObject>) -> Result<()> {
        let l = self.now.lock();
        set(options, l.trimming);
        sign.write(l.sign.clone())
    }

    fn GetLineSpacing(
        &self, method: *mut DWRITE_LINE_SPACING_METHOD, spacing: *mut f32, baseline: *mut f32,
    ) -> Result<()> {
        let l = self.now.lock();
        set(method, l.spacing.0);
        set(spacing, l.spacing.1);
        set(baseline, l.spacing.2);
        Ok(())
    }

    fn GetFontCollection(&self) -> Result<IDWriteFontCollection> {
        Ok(self.collection.clone())
    }

    fn GetFontFamilyNameLength(&self) -> u32 {
        length(&self.family)
    }

    fn GetFontFamilyName(&self, to: PWSTR, room: u32) -> Result<()> {
        put(&self.family, to, room)
    }

    fn GetFontWeight(&self) -> DWRITE_FONT_WEIGHT {
        self.style.0
    }

    fn GetFontStyle(&self) -> DWRITE_FONT_STYLE {
        self.style.2
    }

    fn GetFontStretch(&self) -> DWRITE_FONT_STRETCH {
        self.style.1
    }

    fn GetFontSize(&self) -> f32 {
        self.size
    }

    fn GetLocaleNameLength(&self) -> u32 {
        length(&self.locale)
    }

    fn GetLocaleName(&self, to: PWSTR, room: u32) -> Result<()> {
        put(&self.locale, to, room)
    }
}

// ---- GDI --------------------------------------------------------------------

#[implement(IDWriteGdiInterop, Agile = false)]
pub struct Gdi;

/// GDI's description of a font: the name of its four-font family, a
/// weight and whether it leans.
fn log_font(face: &super::face::Face) -> LOGFONTW {
    let info = &face.core.info;
    let names = if info.gdi.0.is_empty() { &info.family } else { &info.gdi.0 };
    let mut out = LOGFONTW {
        lfWeight: info.weight as i32,
        lfItalic: (info.style != 0) as u8,
        lfCharSet: windows::Win32::Graphics::Gdi::DEFAULT_CHARSET,
        ..LOGFONTW::default()
    };
    let n = out.lfFaceName.len() - 1;
    for (to, u) in out.lfFaceName[..n].iter_mut().zip(pick(names, "en-us").unwrap_or("").encode_utf16()) {
        *to = u;
    }
    out
}

impl IDWriteGdiInterop_Impl for Gdi_Impl {
    fn CreateFontFromLOGFONT(&self, from: *const LOGFONTW) -> Result<IDWriteFont> {
        let Some(l) = (unsafe { from.as_ref() }) else { return refuse(E_INVALIDARG) };
        let end = l.lfFaceName.iter().position(|&c| c == 0).unwrap_or(l.lfFaceName.len());
        let name = String::from_utf16_lossy(&l.lfFaceName[..end]);
        let all = system(false);
        let Some((family, exact)) = all.find_gdi(&name) else { return refuse(super::NOT_IN_COLLECTION) };
        let weight = if l.lfWeight == 0 { 400 } else { l.lfWeight.clamp(1, 999) as u16 };
        let mut wanted = (weight, 5, if l.lfItalic != 0 { ITALIC } else { 0 });
        if let Some(i) = exact {
            // A name for one weight of a family, "Segoe UI Light", asked
            // for as regular or bold: as regular, it is itself.
            let f = &all.entry(family, i).info;
            wanted.1 = f.stretch;
            if weight <= 500 {
                wanted.0 = f.weight;
            }
        }
        let i = all.best(family, wanted).ok_or(E_FAIL)?;
        Ok(font(&all, family, i).to_interface::<IDWriteFont3>().into())
    }

    fn ConvertFontToLOGFONT(&self, font: Ref<IDWriteFont>, to: *mut LOGFONTW, is_system: *mut BOOL) -> Result<()> {
        set(is_system, false.into());
        let Some(f) = font.as_ref() else { return refuse(E_INVALIDARG) };
        let face = unsafe { f.CreateFontFace()? };
        set(to, log_font(own(&face)?));
        set(is_system, f.cast_object_ref::<Font>().is_ok_and(|f| f.of_system()).into());
        Ok(())
    }

    fn ConvertFontFaceToLOGFONT(&self, face: Ref<IDWriteFontFace>, to: *mut LOGFONTW) -> Result<()> {
        let Some(f) = face.as_ref() else { return refuse(E_INVALIDARG) };
        set(to, log_font(own(f)?));
        Ok(())
    }

    /// Muninn's GDI draws with fonts of its own making and has no
    /// DirectWrite font to tell of.
    fn CreateFontFaceFromHdc(&self, _hdc: HDC) -> Result<IDWriteFontFace> {
        refuse(E_NOTIMPL)
    }

    fn CreateBitmapRenderTarget(&self, _hdc: HDC, _w: u32, _h: u32) -> Result<IDWriteBitmapRenderTarget> {
        refuse(E_NOTIMPL)
    }
}

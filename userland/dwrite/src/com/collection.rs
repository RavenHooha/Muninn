//! Collections: families of fonts, fonts of a family, and font sets.
//!
//! A collection is made from the small tables of each file, read once.
//! The files themselves are opened when a font of theirs is used.

use super::face::{self, font_metrics, font_metrics1, give_strings, informational, own, panose, ranges, Reference, Shared};
use super::file::{self, make_key, same_file, Bytes, FontFile};
use super::strings::{List, Strings};
use super::{list, refuse, same, set, text, E_FAIL, E_INVALIDARG, E_NOTIMPL, NOT_IN_COLLECTION};
use crate::fontnames::STAND_INS;
use crate::family::{self, complete, describe, distance, BOLD};
use crate::names::Names;
use crate::one::Core;
use crate::sfnt::{analyze, reader};
use crate::sys::{self, File, Listed, Lock};
use alloc::string::{String, ToString};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use windows::Win32::Graphics::DirectWrite::*;
use windows_core::{implement, ComObject, OutRef, Ref, Result, BOOL, PCWSTR};

/// A font listed: what it is, and the file it is in.
pub struct Entry {
    pub info: family::Face,
    pub file: IDWriteFontFile,
    /// The font opened, while something uses it.
    core: Lock<Weak<Core<Bytes>>>,
}

impl Entry {
    fn new(info: family::Face, file: IDWriteFontFile) -> Arc<Entry> {
        Arc::new(Entry { info, file, core: Lock::new(Weak::new()) })
    }

    pub fn open(&self) -> Result<Shared> {
        if let Some(c) = self.core.lock().upgrade() {
            return Ok(c);
        }
        let c = face::load(&self.file, self.info.index, self.info.simulations, &[], Some(&self.info))?;
        *self.core.lock() = Arc::downgrade(&c);
        Ok(c)
    }

    fn reference(&self) -> IDWriteFontFaceReference {
        Reference {
            file: self.file.clone(),
            index: self.info.index,
            simulations: self.info.simulations,
            info: Some(self.info.clone()),
        }
        .into()
    }

    fn is(&self, index: u32, simulations: u8, at: Option<&[f32]>, file: &IDWriteFontFile) -> bool {
        self.info.index == index
            && self.info.simulations == simulations
            && at.is_none_or(|a| self.info.at == a)
            && same_file(&self.file, file)
    }
}

pub struct FamilyData {
    names: Names,
    fonts: Vec<Arc<Entry>>,
}

/// Fonts sorted into families, in the order each family is first met.
fn group(fonts: &[Arc<Entry>]) -> Vec<FamilyData> {
    let mut families: Vec<(Names, Vec<Arc<Entry>>)> = Vec::new();
    let key = |n: &Names| crate::names::pick(n, "en-us").unwrap_or("").to_lowercase();
    // Looked up by name, so that a thousand fonts are not each compared
    // with every family.
    let mut index: alloc::collections::BTreeMap<String, usize> = Default::default();
    for f in fonts {
        let i = *index.entry(key(&f.info.family)).or_insert_with(|| {
            families.push((f.info.family.clone(), Vec::new()));
            families.len() - 1
        });
        let (names, list) = &mut families[i];
        // One font of a family may name it in a language the others
        // do not.
        for n in &f.info.family {
            if let Err(at) = names.binary_search_by(|m| m.0.cmp(&n.0)) {
                names.insert(at, n.clone());
            }
        }
        list.push(f.clone());
    }
    families
        .into_iter()
        .map(|(names, list)| {
            let mut infos: Vec<family::Face> = list.iter().map(|e| e.info.clone()).collect();
            for (i, f) in infos.iter_mut().enumerate() {
                f.source = i;
            }
            complete(&mut infos);
            let fonts = infos
                .into_iter()
                .map(|info| {
                    // A made-up font is in the file of the one it is made
                    // from.
                    let from = &list[info.source];
                    if from.info.simulations == info.simulations {
                        from.clone()
                    } else {
                        Entry::new(info, from.file.clone())
                    }
                })
                .collect();
            FamilyData { names, fonts }
        })
        .collect()
}

// ---- building ---------------------------------------------------------------

/// The fonts of one file. Nothing for a file that is not a font.
pub fn fonts_of(file: &IDWriteFontFile) -> Result<Vec<Arc<Entry>>> {
    let bytes = Bytes(file::open(file)?);
    Ok(entries(&reader(&bytes), bytes.len(), file))
}

fn entries(read: crate::sfnt::Read, size: usize, file: &IDWriteFontFile) -> Vec<Arc<Entry>> {
    let mut out = Vec::new();
    if let Some((_, n)) = analyze(read, size) {
        // A collection file's faces share tables, but a hostile one could
        // list the same face a million times.
        for index in 0..n.min(1024) {
            for info in describe(read, size, index).unwrap_or_default() {
                out.push(Entry::new(info, file.clone()));
            }
        }
    }
    out
}

/// The system's collection, and the folder listing it was made from.
static SYSTEM: Lock<Option<(Vec<Listed>, ComObject<Collection>)>> = Lock::new(None);

/// Every font in Windows' fonts folder. It is made once for the process;
/// `check` looks whether the folder has changed since. Without a folder,
/// or without fonts in it, the collection is empty, and a program finds
/// no family - as on a Windows with its fonts deleted.
pub fn system(check: bool) -> ComObject<Collection> {
    let mut system = SYSTEM.lock();
    if let Some((_, c)) = &*system
        && !check
    {
        return c.clone();
    }
    let files = sys::system_fonts();
    if let Some((old, c)) = &*system
        && *old == files
    {
        return c.clone();
    }
    let mut fonts = Vec::new();
    for l in &files {
        let Ok(open) = File::open(&l.path) else { continue };
        let key = make_key(&l.path, l.written);
        let file: IDWriteFontFile = FontFile::new(&key, file::local_loader()).to_interface();
        fonts.extend(entries(&|at, len| open.read(at, len), open.size(), &file));
    }
    let c = Collection::new(fonts, true);
    *system = Some((files, c.clone()));
    c
}

// ---- the objects ------------------------------------------------------------

#[implement(IDWriteFontCollection1, Agile = false)]
pub struct Collection {
    fonts: Vec<Arc<Entry>>,
    families: Vec<FamilyData>,
    pub system: bool,
}

impl Collection {
    pub fn new(fonts: Vec<Arc<Entry>>, system: bool) -> ComObject<Collection> {
        let mut c = Collection { families: group(&fonts), fonts, system };
        if system {
            c.stand_in();
        }
        ComObject::new(c)
    }

    /// Gives a family the names of those it stands in for, where they are
    /// not installed. Each is a family of its own under that name, with
    /// the same fonts in it: a program that asks for Arial looks whether
    /// what it was given is called Arial, and Chromium takes a font that
    /// is not for no font.
    fn stand_in(&mut self) {
        for (name, from) in STAND_INS {
            if self.find(name).is_none()
                && let Some(i) = self.find(from)
            {
                let names = [("en-us".to_string(), name.to_string())].into_iter().collect();
                let fonts = self.families[i].fonts.clone();
                self.families.push(FamilyData { names, fonts });
            }
        }
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        self.families.iter().position(|f| f.names.iter().any(|n| same(&n.1, name)))
    }

    /// The font GDI would mean by a name: a family as DirectWrite has it,
    /// or one of the four-font families the files also name.
    pub fn find_gdi(&self, name: &str) -> Option<(usize, Option<usize>)> {
        if let Some(i) = self.find(name) {
            return Some((i, None));
        }
        for (i, f) in self.families.iter().enumerate() {
            for (j, e) in f.fonts.iter().enumerate() {
                if e.info.gdi.0.iter().any(|n| same(&n.1, name)) {
                    return Some((i, Some(j)));
                }
            }
        }
        None
    }

    pub fn best(&self, family: usize, wanted: (u16, u8, u8)) -> Option<usize> {
        nearest(&self.families[family].fonts, wanted).first().copied()
    }

    pub fn entry(&self, family: usize, font: usize) -> &Arc<Entry> {
        &self.families[family].fonts[font]
    }
}

/// The fonts of a family, nearest to the wanted one first.
fn nearest(fonts: &[Arc<Entry>], wanted: (u16, u8, u8)) -> Vec<usize> {
    let mut order: Vec<usize> = (0..fonts.len()).collect();
    order.sort_by_key(|&i| {
        let f = &fonts[i].info;
        let (apart, turned) = distance(wanted, (f.weight, f.stretch, f.style));
        // Of two as near, a design before one made bold.
        (apart, f.simulations & BOLD, turned)
    });
    order
}

pub fn wanted(weight: DWRITE_FONT_WEIGHT, stretch: DWRITE_FONT_STRETCH, style: DWRITE_FONT_STYLE) -> Result<(u16, u8, u8)> {
    // A stretch of 0 is "undefined", and means normal.
    let stretch = if stretch.0 == 0 { 5 } else { stretch.0 };
    if !(1..=999).contains(&weight.0) || !(1..=9).contains(&stretch) || !(0..=2).contains(&style.0) {
        return refuse(E_INVALIDARG);
    }
    Ok((weight.0 as u16, stretch as u8, style.0 as u8))
}

pub fn font(collection: &ComObject<Collection>, family: usize, font: usize) -> ComObject<Font> {
    let entry = collection.entry(family, font).clone();
    ComObject::new(Font { collection: collection.clone(), family, entry, core: Lock::new(None) })
}

impl IDWriteFontCollection_Impl for Collection_Impl {
    fn GetFontFamilyCount(&self) -> u32 {
        self.families.len() as u32
    }

    fn GetFontFamily(&self, index: u32) -> Result<IDWriteFontFamily> {
        use windows_core::Interface;
        IDWriteFontCollection1_Impl::GetFontFamily(self, index)?.cast()
    }

    fn FindFamilyName(&self, name: &PCWSTR, index: *mut u32, exists: *mut BOOL) -> Result<()> {
        let Some(name) = text(name) else { return refuse(E_INVALIDARG) };
        let found = self.find(&name);
        set(index, found.map_or(u32::MAX, |i| i as u32));
        set(exists, found.is_some().into());
        Ok(())
    }

    fn GetFontFromFontFace(&self, face: Ref<IDWriteFontFace>) -> Result<IDWriteFont> {
        let Some(face) = face.as_ref() else { return refuse(E_INVALIDARG) };
        let Ok(face) = own(face) else { return refuse(NOT_IN_COLLECTION) };
        let c = &face.core;
        for (i, f) in self.families.iter().enumerate() {
            let is = |e: &Arc<Entry>| e.is(c.index, c.simulations, Some(&c.user), &face.file);
            if let Some(j) = f.fonts.iter().position(is) {
                use windows_core::IUnknownImpl;
                return Ok(font(&self.to_object(), i, j).to_interface::<IDWriteFont3>().into());
            }
        }
        refuse(NOT_IN_COLLECTION)
    }
}

impl IDWriteFontCollection1_Impl for Collection_Impl {
    fn GetFontSet(&self) -> Result<IDWriteFontSet> {
        Ok(Set(self.fonts.clone()).into())
    }

    fn GetFontFamily(&self, index: u32) -> Result<IDWriteFontFamily1> {
        use windows_core::IUnknownImpl;
        if index as usize >= self.families.len() {
            return refuse(E_FAIL);
        }
        Ok(Family { collection: self.to_object(), index: index as usize }.into())
    }
}

#[implement(IDWriteFontFamily1, Agile = false)]
struct Family {
    collection: ComObject<Collection>,
    index: usize,
}

impl Family {
    fn data(&self) -> &FamilyData {
        &self.collection.families[self.index]
    }

    fn font(&self, i: u32) -> Result<ComObject<Font>> {
        if i as usize >= self.data().fonts.len() {
            return refuse(E_FAIL);
        }
        Ok(font(&self.collection, self.index, i as usize))
    }
}

impl IDWriteFontList_Impl for Family_Impl {
    fn GetFontCollection(&self) -> Result<IDWriteFontCollection> {
        Ok(self.collection.to_interface::<IDWriteFontCollection1>().into())
    }

    fn GetFontCount(&self) -> u32 {
        self.data().fonts.len() as u32
    }

    fn GetFont(&self, index: u32) -> Result<IDWriteFont> {
        Ok(self.font(index)?.to_interface::<IDWriteFont3>().into())
    }
}

impl IDWriteFontFamily_Impl for Family_Impl {
    fn GetFamilyNames(&self) -> Result<IDWriteLocalizedStrings> {
        Ok(Strings::interface(self.data().names.clone()))
    }

    fn GetFirstMatchingFont(
        &self, weight: DWRITE_FONT_WEIGHT, stretch: DWRITE_FONT_STRETCH, style: DWRITE_FONT_STYLE,
    ) -> Result<IDWriteFont> {
        let i = self.collection.best(self.index, wanted(weight, stretch, style)?).ok_or(E_FAIL)?;
        Ok(self.font(i as u32)?.to_interface::<IDWriteFont3>().into())
    }

    fn GetMatchingFonts(
        &self, weight: DWRITE_FONT_WEIGHT, stretch: DWRITE_FONT_STRETCH, style: DWRITE_FONT_STYLE,
    ) -> Result<IDWriteFontList> {
        let order = nearest(&self.data().fonts, wanted(weight, stretch, style)?);
        let list: IDWriteFontList1 =
            Matches { collection: self.collection.clone(), family: self.index, order }.into();
        Ok(list.into())
    }
}

impl IDWriteFontFamily1_Impl for Family_Impl {
    fn GetFontLocality(&self, _index: u32) -> DWRITE_LOCALITY {
        DWRITE_LOCALITY_LOCAL
    }

    fn GetFont(&self, index: u32) -> Result<IDWriteFont3> {
        Ok(self.font(index)?.to_interface())
    }

    fn GetFontFaceReference(&self, index: u32) -> Result<IDWriteFontFaceReference> {
        self.data().fonts.get(index as usize).map(|e| e.reference()).ok_or(E_FAIL.into())
    }
}

/// A family's fonts in the order of their likeness to one asked for.
#[implement(IDWriteFontList1, Agile = false)]
struct Matches {
    collection: ComObject<Collection>,
    family: usize,
    order: Vec<usize>,
}

impl Matches {
    fn font(&self, i: u32) -> Result<ComObject<Font>> {
        self.order.get(i as usize).map(|&f| font(&self.collection, self.family, f)).ok_or(E_FAIL.into())
    }
}

impl IDWriteFontList_Impl for Matches_Impl {
    fn GetFontCollection(&self) -> Result<IDWriteFontCollection> {
        Ok(self.collection.to_interface::<IDWriteFontCollection1>().into())
    }

    fn GetFontCount(&self) -> u32 {
        self.order.len() as u32
    }

    fn GetFont(&self, index: u32) -> Result<IDWriteFont> {
        Ok(self.font(index)?.to_interface::<IDWriteFont3>().into())
    }
}

impl IDWriteFontList1_Impl for Matches_Impl {
    fn GetFontLocality(&self, _index: u32) -> DWRITE_LOCALITY {
        DWRITE_LOCALITY_LOCAL
    }

    fn GetFont(&self, index: u32) -> Result<IDWriteFont3> {
        Ok(self.font(index)?.to_interface())
    }

    fn GetFontFaceReference(&self, index: u32) -> Result<IDWriteFontFaceReference> {
        Ok(self.font(index)?.entry.reference())
    }
}

#[implement(IDWriteFont3, Agile = false)]
pub struct Font {
    collection: ComObject<Collection>,
    family: usize,
    pub entry: Arc<Entry>,
    /// The font opened, once something has asked this object for more
    /// than its name.
    core: Lock<Option<Shared>>,
}

impl Font {
    fn core(&self) -> Result<Shared> {
        let mut core = self.core.lock();
        if let Some(c) = &*core {
            return Ok(c.clone());
        }
        let c = self.entry.open()?;
        *core = Some(c.clone());
        Ok(c)
    }

    pub fn of_system(&self) -> bool {
        self.collection.system
    }

    fn face(&self) -> Result<ComObject<face::Face>> {
        Ok(face::Face::new(self.core()?, self.entry.file.clone()))
    }
}

impl IDWriteFont_Impl for Font_Impl {
    fn GetFontFamily(&self) -> Result<IDWriteFontFamily> {
        let f: IDWriteFontFamily1 = Family { collection: self.collection.clone(), index: self.family }.into();
        Ok(f.into())
    }

    fn GetWeight(&self) -> DWRITE_FONT_WEIGHT {
        DWRITE_FONT_WEIGHT(self.entry.info.weight as i32)
    }

    fn GetStretch(&self) -> DWRITE_FONT_STRETCH {
        DWRITE_FONT_STRETCH(self.entry.info.stretch as i32)
    }

    fn GetStyle(&self) -> DWRITE_FONT_STYLE {
        DWRITE_FONT_STYLE(self.entry.info.style as i32)
    }

    fn IsSymbolFont(&self) -> BOOL {
        self.core().is_ok_and(|c| c.font.symbol).into()
    }

    fn GetFaceNames(&self) -> Result<IDWriteLocalizedStrings> {
        Ok(Strings::interface(self.entry.info.face.clone()))
    }

    fn GetInformationalStrings(
        &self, id: DWRITE_INFORMATIONAL_STRING_ID, to: OutRef<IDWriteLocalizedStrings>, exists: *mut BOOL,
    ) -> Result<()> {
        give_strings(informational(&*self.core()?, id), to, exists)
    }

    fn GetSimulations(&self) -> DWRITE_FONT_SIMULATIONS {
        DWRITE_FONT_SIMULATIONS(self.entry.info.simulations as i32)
    }

    /// The method cannot fail, so a font whose file has gone since it was
    /// listed measures nothing.
    fn GetMetrics(&self, to: *mut DWRITE_FONT_METRICS) {
        set(to, self.core().map(|c| font_metrics(&c.metrics)).unwrap_or_default());
    }

    fn HasCharacter(&self, c: u32) -> Result<BOOL> {
        Ok((self.core()?.glyph(c) != 0).into())
    }

    fn CreateFontFace(&self) -> Result<IDWriteFontFace> {
        Ok(self.face()?.to_interface::<IDWriteFontFace5>().into())
    }
}

impl IDWriteFont1_Impl for Font_Impl {
    fn GetMetrics(&self, to: *mut DWRITE_FONT_METRICS1) {
        set(to, self.core().map(|c| font_metrics1(&c.metrics)).unwrap_or_default());
    }

    fn GetPanose(&self, to: *mut DWRITE_PANOSE) {
        panose(&self.entry.info.panose, to);
    }

    fn GetUnicodeRanges(&self, room: u32, to: *mut DWRITE_UNICODE_RANGE, n: *mut u32) -> Result<()> {
        ranges(&*self.core()?, room, to, n)
    }

    fn IsMonospacedFont(&self) -> BOOL {
        self.core().is_ok_and(|c| c.font.fixed_pitch).into()
    }
}

impl IDWriteFont2_Impl for Font_Impl {
    fn IsColorFont(&self) -> BOOL {
        self.core().is_ok_and(|c| c.colours).into()
    }
}

impl IDWriteFont3_Impl for Font_Impl {
    fn CreateFontFace(&self) -> Result<IDWriteFontFace3> {
        Ok(self.face()?.to_interface::<IDWriteFontFace5>().into())
    }

    fn Equals(&self, other: Ref<IDWriteFont>) -> BOOL {
        use windows_core::Interface;
        let Some(o) = other.as_ref().and_then(|f| f.cast_object_ref::<Font>().ok()) else { return false.into() };
        let i = &o.entry.info;
        self.entry.is(i.index, i.simulations, Some(&i.at), &o.entry.file).into()
    }

    fn GetFontFaceReference(&self) -> Result<IDWriteFontFaceReference> {
        Ok(self.entry.reference())
    }

    fn HasCharacter(&self, c: u32) -> BOOL {
        self.core().is_ok_and(|f| f.glyph(c) != 0).into()
    }

    fn GetLocality(&self) -> DWRITE_LOCALITY {
        DWRITE_LOCALITY_LOCAL
    }
}

// ---- font sets --------------------------------------------------------------

/// Fonts as a plain list, to be searched by property.
#[implement(IDWriteFontSet, Agile = false)]
pub struct Set(pub Vec<Arc<Entry>>);

/// A font's values for a property, or `None` for a property that is not
/// kept: the scripts and tags of a font are read from its file by
/// GetInformationalStrings, and not searched for here.
fn property(e: &Entry, id: DWRITE_FONT_PROPERTY_ID) -> Option<Names> {
    let i = &e.info;
    let number = |v: u16| Some(alloc::vec![(String::new(), v.to_string())]);
    match id.0 {
        1 => Some(i.family.clone()),
        3 => Some(i.face.clone()),
        4 => Some(i.full.clone()),
        5 => Some(i.gdi.0.clone()),
        6 => Some(i.postscript.clone()),
        10 => number(i.weight),
        11 => number(i.stretch as u16),
        12 => number(i.style as u16),
        _ => None,
    }
}

impl Set {
    /// Whether a font has this value for this property, in this language
    /// if one is named.
    fn has(e: &Entry, p: &DWRITE_FONT_PROPERTY) -> Result<bool> {
        let (Some(value), locale) = (text(&p.propertyValue), text(&p.localeName).unwrap_or_default()) else {
            return refuse(E_INVALIDARG);
        };
        let Some(names) = property(e, p.propertyId) else { return refuse(E_NOTIMPL) };
        Ok(names.iter().any(|n| same(&n.1, &value) && (locale.is_empty() || same(&n.0, &locale))))
    }

    fn values(&self, id: DWRITE_FONT_PROPERTY_ID, keep: impl Fn(&Names) -> Vec<(String, String)>) -> Result<IDWriteStringList> {
        let mut seen: alloc::collections::BTreeSet<(String, String)> = Default::default();
        let mut out = Names::new();
        for e in &self.0 {
            let Some(names) = property(e, id) else { return refuse(E_NOTIMPL) };
            for n in keep(&names) {
                if seen.insert(n.clone()) {
                    out.push(n);
                }
            }
        }
        Ok(List(out).into())
    }
}

impl IDWriteFontSet_Impl for Set_Impl {
    fn GetFontCount(&self) -> u32 {
        self.0.len() as u32
    }

    fn GetFontFaceReference(&self, index: u32) -> Result<IDWriteFontFaceReference> {
        self.0.get(index as usize).map(|e| e.reference()).ok_or(E_INVALIDARG.into())
    }

    fn FindFontFaceReference(
        &self, wanted: Ref<IDWriteFontFaceReference>, index: *mut u32, exists: *mut BOOL,
    ) -> Result<()> {
        let Some(r) = wanted.as_ref() else { return refuse(E_INVALIDARG) };
        let (i, s, f) = unsafe { (r.GetFontFaceIndex(), r.GetSimulations().0 as u8, r.GetFontFile()?) };
        let found = self.0.iter().position(|e| e.is(i, s, None, &f));
        set(index, found.map_or(u32::MAX, |i| i as u32));
        set(exists, found.is_some().into());
        Ok(())
    }

    fn FindFontFace(&self, face: Ref<IDWriteFontFace>, index: *mut u32, exists: *mut BOOL) -> Result<()> {
        let Some(f) = face.as_ref() else { return refuse(E_INVALIDARG) };
        let f = own(f)?;
        let c = &f.core;
        let found = self.0.iter().position(|e| e.is(c.index, c.simulations, Some(&c.user), &f.file));
        set(index, found.map_or(u32::MAX, |i| i as u32));
        set(exists, found.is_some().into());
        Ok(())
    }

    fn GetPropertyValues(&self, id: DWRITE_FONT_PROPERTY_ID) -> Result<IDWriteStringList> {
        self.values(id, |n| n.clone())
    }

    fn GetPropertyValues2(&self, id: DWRITE_FONT_PROPERTY_ID, preferred: &PCWSTR) -> Result<IDWriteStringList> {
        let preferred = text(preferred).unwrap_or_default();
        // Each font once: in the first language of the caller's list it
        // has, or English, or whatever there is.
        self.values(id, |names| {
            let choice = preferred.split(';').chain(["en-us"]);
            let found = choice.filter_map(|l| names.iter().find(|n| same(&n.0, l))).next();
            found.or(names.first()).cloned().into_iter().collect()
        })
    }

    fn GetPropertyValues3(
        &self, index: u32, id: DWRITE_FONT_PROPERTY_ID, exists: *mut BOOL, to: OutRef<IDWriteLocalizedStrings>,
    ) -> Result<()> {
        let Some(e) = self.0.get(index as usize) else { return refuse(E_INVALIDARG) };
        let Some(names) = property(e, id) else { return refuse(E_NOTIMPL) };
        give_strings(Some(names).filter(|n| !n.is_empty()), to, exists)
    }

    fn GetPropertyOccurrenceCount(&self, p: *const DWRITE_FONT_PROPERTY) -> Result<u32> {
        let Some(p) = (unsafe { p.as_ref() }) else { return refuse(E_INVALIDARG) };
        let mut n = 0;
        for e in &self.0 {
            n += Set::has(e, p)? as u32;
        }
        Ok(n)
    }

    fn GetMatchingFonts(
        &self, family: &PCWSTR, weight: DWRITE_FONT_WEIGHT, stretch: DWRITE_FONT_STRETCH, style: DWRITE_FONT_STYLE,
    ) -> Result<IDWriteFontSet> {
        let Some(name) = text(family) else { return refuse(E_INVALIDARG) };
        let wanted = wanted(weight, stretch, style)?;
        let fonts: Vec<Arc<Entry>> =
            self.0.iter().filter(|e| e.info.family.iter().any(|n| same(&n.1, &name))).cloned().collect();
        Ok(Set(nearest(&fonts, wanted).into_iter().map(|i| fonts[i].clone()).collect()).into())
    }

    fn GetMatchingFonts2(&self, properties: *const DWRITE_FONT_PROPERTY, n: u32) -> Result<IDWriteFontSet> {
        let properties = list(properties, n)?;
        let mut out = Vec::new();
        'font: for e in &self.0 {
            for p in properties {
                if !Set::has(e, p)? {
                    continue 'font;
                }
            }
            out.push(e.clone());
        }
        Ok(Set(out).into())
    }
}

/// The fonts of any font set: this library's, or by asking.
pub fn members(set: &IDWriteFontSet) -> Result<Vec<Arc<Entry>>> {
    use windows_core::Interface;
    if let Ok(own) = set.cast_object_ref::<Set>() {
        return Ok(own.0.clone());
    }
    let mut out = Vec::new();
    for i in 0..unsafe { set.GetFontCount() } {
        out.push(from_reference(&unsafe { set.GetFontFaceReference(i)? })?);
    }
    Ok(out)
}

fn from_reference(r: &IDWriteFontFaceReference) -> Result<Arc<Entry>> {
    use windows_core::Interface;
    let (index, simulations, file) =
        unsafe { (r.GetFontFaceIndex(), r.GetSimulations().0 as u8, r.GetFontFile()?) };
    let known = r.cast_object_ref::<Reference>().ok().and_then(|r| r.info.clone());
    let info = match known {
        Some(i) => i,
        // Opened, to learn what it is.
        None => face::load(&file, index, simulations, &[], None)?.info.clone(),
    };
    Ok(Entry::new(info, file))
}

#[implement(IDWriteFontSetBuilder, Agile = false)]
pub struct Builder(pub Lock<Vec<Arc<Entry>>>);

impl IDWriteFontSetBuilder_Impl for Builder_Impl {
    /// Properties given by the caller, to stand in for the font's own,
    /// are not kept, so a font that comes with them is not taken.
    fn AddFontFaceReference(
        &self, reference: Ref<IDWriteFontFaceReference>, _properties: *const DWRITE_FONT_PROPERTY, n: u32,
    ) -> Result<()> {
        if n != 0 {
            return refuse(E_NOTIMPL);
        }
        self.AddFontFaceReference2(reference)
    }

    fn AddFontFaceReference2(&self, reference: Ref<IDWriteFontFaceReference>) -> Result<()> {
        let Some(r) = reference.as_ref() else { return refuse(E_INVALIDARG) };
        let e = from_reference(r)?;
        self.0.lock().push(e);
        Ok(())
    }

    fn AddFontSet(&self, set: Ref<IDWriteFontSet>) -> Result<()> {
        let Some(s) = set.as_ref() else { return refuse(E_INVALIDARG) };
        let mut more = members(s)?;
        self.0.lock().append(&mut more);
        Ok(())
    }

    fn CreateFontSet(&self) -> Result<IDWriteFontSet> {
        Ok(Set(self.0.lock().clone()).into())
    }
}

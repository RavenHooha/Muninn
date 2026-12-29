//! What a font is called and which family it goes in, and which font of a
//! family is nearest to one asked for.
//!
//! Windows' older programs know at most four fonts to a family, so font
//! files carry names cut to fit: "Segoe UI Light, Regular". DirectWrite
//! puts every weight, stretch and slope of a design in one family and
//! moves the words for those - and no others - from the family's name to
//! the face's: "Segoe UI, Light". A word for anything else ("Display")
//! stays in the family's name, since a program choosing by weight,
//! stretch and style alone could not reach it. How the words are moved
//! was held to DirectWrite over the fonts of a Windows machine.

use crate::names::{names, pick, Names};
use crate::sfnt::{axes, directory, find, fixed, instances, u16at, u32at, u8at, Axis, Read, Tag, MOST_AXES};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const NORMAL: u8 = 0;
pub const OBLIQUE: u8 = 1;
pub const ITALIC: u8 = 2;

/// DWRITE_FONT_SIMULATIONS.
pub const BOLD: u8 = 1;
pub const SLANT: u8 = 2;

/// One font to be listed: a face of a file, or one named design of a
/// variable face. It is read from the small tables alone.
#[derive(Clone, Debug, Default)]
pub struct Face {
    pub index: u32,
    pub family: Names,
    pub face: Names,
    pub full: Names,
    pub postscript: Names,
    /// What programs that know four fonts to a family call it: names 1
    /// and 2 of the table, made up for a design of a variable font.
    pub gdi: (Names, Names),
    pub slope: f32,
    /// The weight and face name of the font itself, where `weight` and
    /// `face` are of a bold or slant made up from it.
    /// For a variable font this name has every word of the design.
    pub own: (u16, Names),
    pub weight: u16,
    pub stretch: u8,
    pub style: u8,
    pub simulations: u8,
    /// The place on the axes, in the font's own units; empty when the
    /// font has none.
    pub at: Vec<f32>,
    /// OS/2's bits for the blocks of Unicode the font means to cover.
    pub blocks: [u32; 4],
    pub panose: [u8; 10],
    /// Which of the family's files this is in, for `complete`'s caller.
    pub source: usize,
}

/// Weight, stretch and style as the font's OS/2 table gives them.
pub fn design(os2: &[u8], head: &[u8]) -> (u16, u8, u8) {
    let weight = match u16at(os2, 4) {
        None | Some(0) => 400,
        // Some old fonts count in hundreds.
        Some(w @ 1..=9) => w * 100,
        Some(w) => w.min(999),
    };
    let stretch = match u16at(os2, 6) {
        Some(s @ 1..=9) => s as u8,
        _ => 5,
    };
    let style = match u16at(os2, 62) {
        Some(s) if s & 0x200 != 0 => OBLIQUE,
        Some(s) if s & 1 != 0 => ITALIC,
        Some(_) => NORMAL,
        None if u16at(head, 44).unwrap_or(0) & 2 != 0 => ITALIC,
        None => NORMAL,
    };
    (weight, stretch, style)
}

/// The width axis is a percentage; DWRITE_FONT_STRETCH is nine names.
pub fn stretch_of(percent: f32) -> u8 {
    const AT: [f32; 9] = [50.0, 62.5, 75.0, 87.5, 100.0, 112.5, 125.0, 150.0, 200.0];
    let mut best = 0;
    for (i, a) in AT.iter().enumerate() {
        if (percent - a).abs() < (percent - AT[best]).abs() {
            best = i;
        }
    }
    best as u8 + 1
}

pub fn percent_of(stretch: u8) -> f32 {
    [100.0, 50.0, 62.5, 75.0, 87.5, 100.0, 112.5, 125.0, 150.0, 200.0][stretch.min(9) as usize]
}

/// Weight, stretch and style with a place on the axes in charge of those
/// it has.
pub fn design_at(base: (u16, u8, u8), axes: &[Axis], at: &[f32]) -> (u16, u8, u8) {
    let (mut weight, mut stretch, mut style) = base;
    for (a, &v) in axes.iter().zip(at) {
        match &a.tag {
            b"wght" => weight = (v as u16).clamp(1, 999),
            b"wdth" => stretch = stretch_of(v),
            b"ital" if v >= 0.5 => style = ITALIC,
            b"slnt" if v != 0.0 && style == NORMAL => style = OBLIQUE,
            _ => {}
        }
    }
    (weight, stretch, style)
}

/// The fonts in one face of a file: one, or for a variable face the
/// designs it names.
pub fn describe(read: Read, size: usize, index: u32) -> Option<Vec<Face>> {
    let tables = directory(read, size, index)?;
    let get = |tag: &Tag, most: usize| {
        let t = find(&tables, tag)?;
        read(t.at, t.len.min(most))
    };
    let head = get(b"head", 54)?;
    let os2 = get(b"OS/2", 96).unwrap_or_default();
    let name = get(b"name", 1 << 24)?;
    let fvar = get(b"fvar", 1 << 16).unwrap_or_default();
    let base = design(&os2, &head);
    let mut face = Face {
        index,
        weight: base.0,
        stretch: base.1,
        style: base.2,
        full: names(&name, 4).unwrap_or_default(),
        postscript: names(&name, 6).unwrap_or_default(),
        gdi: (names(&name, 1).unwrap_or_default(), names(&name, 2).unwrap_or_default()),
        slope: get(b"post", 16).and_then(|p| fixed(&p, 4)).unwrap_or(0.0),
        ..Face::default()
    };
    for (i, b) in face.blocks.iter_mut().enumerate() {
        *b = u32at(&os2, 42 + i * 4).unwrap_or(0);
    }
    for (i, p) in face.panose.iter_mut().enumerate() {
        *p = u8at(&os2, 32 + i).unwrap_or(0);
    }
    let family = names(&name, 16).or_else(|| names(&name, 1))?;
    let sub = names(&name, 17).or_else(|| names(&name, 2)).unwrap_or_default();
    // A font may give the answer itself, in names 21 and 22, or say that
    // its ordinary names already are the answer.
    let (own_family, own_sub) = (names(&name, 21), names(&name, 22));
    let settled = own_family.is_some()
        || own_sub.is_some()
        || (u16at(&os2, 0).unwrap_or(0) >= 4 && u16at(&os2, 62).unwrap_or(0) & 0x100 != 0);
    let axes = axes(&fvar);
    let designs = instances(&fvar, axes.len());
    if axes.is_empty() || designs.is_empty() {
        (face.family, face.face) = if settled {
            (own_family.unwrap_or(family), own_sub.unwrap_or(sub))
        } else {
            split(&family, &sub)
        };
        if face.face.is_empty() {
            face.face = english(plain_name(face.weight, face.stretch, face.style));
        }
        if face.weight == 400 {
            face.weight = pick(&face.face, "en-us").and_then(told).unwrap_or(400);
        }
        face.at = axes.iter().map(|a| a.default).collect();
        face.own = (face.weight, face.face.clone());
        return Some(alloc::vec![face]);
    }
    let family = own_family.unwrap_or(family);
    let stat = get(b"STAT", 1 << 16).unwrap_or_default();
    let mut out = Vec::new();
    for d in designs {
        let mut f = face.clone();
        (f.weight, f.stretch, f.style) = design_at(base, &axes, &d.at);
        let sub = names(&name, d.name)
            .unwrap_or_else(|| english(plain_name(f.weight, f.stretch, f.style)));
        let extra = beyond(&stat, &name, &axes, &d.at);
        (f.family, f.face) = split_by(&family, &sub, &extra);
        let called = pick(&f.face, "en-us").unwrap_or("");
        let whole = pick(&f.family, "en-us").unwrap_or("");
        let full = if called == "Regular" { String::from(whole) } else { format!("{whole} {called}") };
        f.postscript = names(&name, d.postscript)
            .filter(|_| d.postscript != 0xFFFF)
            .unwrap_or_else(|| english(full.replace(' ', "-")));
        let mut words: Vec<&str> = extra.iter().map(String::as_str).collect();
        words.extend(called.split(' ').filter(|w| *w != "Regular" || extra.is_empty()));
        f.own = (f.weight, english(words.join(" ")));
        f.gdi = four(whole, called);
        f.full = english(full);
        f.at = d.at;
        // Two names for one design would be two equal fonts.
        if !out.iter().any(|o: &Face| o.at == f.at) {
            out.push(f);
        }
    }
    Some(out)
}

/// A font's place in a family of regular, bold, italic and bold italic:
/// any other word goes to the family's name.
fn four(family: &str, face: &str) -> (Names, Names) {
    let (mut name, mut sub) = (String::from(family), String::new());
    for w in face.split(' ') {
        let to = match w {
            "Regular" => continue,
            "Bold" | "Italic" => &mut sub,
            _ => &mut name,
        };
        if !to.is_empty() {
            to.push(' ');
        }
        to.push_str(w);
    }
    if sub.is_empty() {
        sub.push_str("Regular");
    }
    (english(name), english(sub))
}

/// The axes a font's `STAT` table lists, in its order. It may have some
/// the font does not vary along.
pub fn listed(stat: &[u8]) -> Vec<Tag> {
    let read = |i: usize| {
        let at = u32at(stat, 8)? as usize + i * u16at(stat, 4)? as usize;
        stat.get(at..at.checked_add(4)?)?.try_into().ok()
    };
    (0..(u16at(stat, 6).unwrap_or(0) as usize).min(MOST_AXES)).map_while(read).collect()
}

/// What a design is called on the axes that are not weight, stretch or
/// slope - the size it is drawn for, usually - from the `STAT` table.
/// The name of a design may leave this out where it is the common one.
fn beyond(stat: &[u8], name: &[u8], axes: &[Axis], at: &[f32]) -> Vec<String> {
    let read = || -> Option<Vec<String>> {
        let values = u32at(stat, 14)? as usize;
        let mut out = Vec::new();
        for (i, tag) in listed(stat).iter().enumerate() {
            if matches!(tag, b"wght" | b"wdth" | b"ital" | b"slnt") {
                continue;
            }
            let Some(v) = axes.iter().position(|a| a.tag == *tag).and_then(|a| at.get(a)) else { continue };
            for k in 0..u16at(stat, 12)? as usize {
                let e = values + u16at(stat, values + k * 2)? as usize;
                // Formats 1 and 3 name a point, 2 a stretch of the axis.
                let hit = match u16at(stat, e)? {
                    1 | 3 => (fixed(stat, e + 8)? - v).abs() < 0.01,
                    2 => fixed(stat, e + 12)? <= *v && *v < fixed(stat, e + 16)?,
                    _ => false,
                };
                if hit && u16at(stat, e + 2)? as usize == i {
                    out.push(String::from(pick(&names(name, u16at(stat, e + 6)?)?, "en-us")?));
                    break;
                }
            }
        }
        Some(out)
    };
    read().unwrap_or_default()
}

pub fn english(text: String) -> Names {
    alloc::vec![(String::from("en-us"), text)]
}

/// A face's name made from what it is, for a font that has none.
pub fn plain_name(weight: u16, stretch: u8, style: u8) -> String {
    let weight = match weight {
        0..=149 => "Thin",
        150..=249 => "ExtraLight",
        250..=324 => "Light",
        325..=374 => "SemiLight",
        375..=449 => "",
        450..=549 => "Medium",
        550..=649 => "SemiBold",
        650..=749 => "Bold",
        750..=849 => "ExtraBold",
        850..=924 => "Black",
        _ => "ExtraBlack",
    };
    let stretch = match stretch {
        1 => "UltraCondensed",
        2 => "ExtraCondensed",
        3 => "Condensed",
        4 => "SemiCondensed",
        6 => "SemiExpanded",
        7 => "Expanded",
        8 => "ExtraExpanded",
        9 => "UltraExpanded",
        _ => "",
    };
    let style = ["", "Oblique", "Italic"][style.min(2) as usize];
    let mut out = String::new();
    for w in [weight, stretch, style] {
        if !w.is_empty() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(w);
        }
    }
    if out.is_empty() { String::from("Regular") } else { out }
}

/// What a word in a font's name is about.
#[derive(Clone, Copy, PartialEq)]
enum Word {
    /// Weight, stretch or slope.
    Design,
    Weight,
    /// "Extra" and its like, which mean something in front of one.
    More,
    /// "Regular", which says there is nothing to say.
    Plain,
    Other,
}

fn word(w: &str) -> Word {
    const WEIGHTS: &[&str] = &[
        "thin", "hairline", "light", "book", "medium", "bold", "black", "heavy", "nord", "extralight",
        "ultralight", "semilight", "demilight", "semibold", "demibold", "demi", "extrabold", "ultrabold",
        "extrablack", "ultrablack", "extra-light", "semi-light", "semi-bold", "extra-bold", "demi-bold",
    ];
    const OTHERS: &[&str] = &[
        "condensed", "cond", "narrow", "compressed", "expanded", "extended", "wide", "ultracondensed",
        "extracondensed", "semicondensed", "semiexpanded", "extraexpanded", "ultraexpanded", "italic",
        "oblique", "slanted",
    ];
    let is = |list: &[&str]| list.iter().any(|l| l.eq_ignore_ascii_case(w));
    if is(WEIGHTS) {
        Word::Weight
    } else if is(OTHERS) {
        Word::Design
    } else if is(&["extra", "ultra", "semi"]) {
        Word::More
    } else if is(&["regular", "normal"]) {
        Word::Plain
    } else {
        Word::Other
    }
}

/// The weight a face's name tells of, for a font whose number says
/// regular and whose name does not: Candara Light is one. "Medium" and
/// "Book" are too near to regular to go against the number.
fn told(face: &str) -> Option<u16> {
    let of = |w: &str| match w.to_ascii_lowercase().replace('-', "").as_str() {
        "thin" | "hairline" => Some(100),
        "extralight" | "ultralight" => Some(200),
        "light" => Some(300),
        "semilight" | "demilight" => Some(350),
        "semibold" | "demibold" | "demi" => Some(600),
        "bold" => Some(700),
        "extrabold" | "ultrabold" => Some(800),
        "black" | "heavy" => Some(900),
        "extrablack" | "ultrablack" => Some(950),
        _ => None,
    };
    let words: Vec<&str> = face.split(' ').collect();
    // "Extra Light" is said in two words as often as in one.
    let pairs = words.windows(2).map(|w| format!("{}{}", w[0], w[1]));
    pairs.filter_map(|w| of(&w)).next().or_else(|| words.iter().filter_map(|w| of(w)).next())
}

/// Moves words between a family's name and a face's so that the family
/// is every weight, stretch and style of one design and nothing else.
fn split(family: &Names, sub: &Names) -> (Names, Names) {
    split_by(family, sub, &[])
}

/// The same, with words the family's name must have whatever the face's
/// says.
fn split_by(family: &Names, sub: &Names, must: &[String]) -> (Names, Names) {
    let (Some(f), Some(s)) = (pick(family, "en-us"), pick(sub, "en-us").or(Some(""))) else {
        return (family.clone(), sub.clone());
    };
    let moved = tail(f);
    // Words of the face's name that a family must be told apart by.
    let words: Vec<&str> = s.split(' ').filter(|w| !w.is_empty()).collect();
    let mut extra: Vec<&str> = words.iter().copied().filter(|w| word(w) == Word::Other).collect();
    for m in must {
        if !m.split(' ').all(|w| extra.contains(&w)) {
            extra.push(m);
        }
    }
    if moved == 0 && extra.is_empty() {
        return (family.clone(), sub.clone());
    }
    // Only an English face name can be taken apart, so the other
    // languages' are dropped where it was.
    let mut families = Names::new();
    let mut faces = Names::new();
    for (locale, name) in family {
        let list: Vec<&str> = name.split(' ').filter(|w| !w.is_empty()).collect();
        let keep = list.len() - tail(name);
        let mut kept = list[..keep].join(" ");
        for w in &extra {
            kept.push(' ');
            kept.push_str(w);
        }
        let mut face: Vec<&str> = list[keep..].to_vec();
        face.extend(words.iter().filter(|w| word(w) != Word::Other));
        face.retain(|w| word(w) != Word::Plain);
        families.push((locale.clone(), kept));
        faces.push((locale.clone(), if face.is_empty() { String::from("Regular") } else { face.join(" ") }));
    }
    (families, faces)
}

/// How many words at the end of a family's name are about weight, stretch
/// or style. Never all of them.
fn tail(name: &str) -> usize {
    let list: Vec<&str> = name.split(' ').filter(|w| !w.is_empty()).collect();
    let mut n = 0;
    while n + 1 < list.len() {
        match word(list[list.len() - 1 - n]) {
            Word::Weight | Word::Design | Word::Plain => n += 1,
            Word::More if n > 0 => n += 1,
            _ => break,
        }
    }
    n
}

// ---- simulations ------------------------------------------------------------

/// Orders a family's fonts as they are listed, and adds those DirectWrite
/// makes up: a slanted one for every upright font, and a bold one for
/// each stretch and style that has nothing heavier than medium.
pub fn complete(fonts: &mut Vec<Face>) {
    // Each weight in turn, its normal stretch before the others.
    let order = |f: &Face| (f.weight, f.stretch != 5, f.stretch, f.style);
    fonts.sort_by_key(order);
    let mut more = Vec::new();
    let made = |f: &Face, simulations: u8| {
        let mut out = f.clone();
        simulate(&mut out, simulations);
        out
    };
    for f in fonts.iter() {
        if f.style == NORMAL {
            more.push(made(f, SLANT));
        }
    }
    for f in fonts.iter() {
        let alike = |o: &&Face| o.stretch == f.stretch && o.style == f.style;
        // The font to thicken is the one nearest to regular; of two files
        // with the same design, each is.
        let away = |f: &Face| (f.weight as i32 - 400).abs();
        let nearest = fonts.iter().filter(alike).min_by_key(|o| away(o)).map(|o| o.weight);
        if fonts.iter().filter(alike).any(|o| o.weight >= 550) || nearest != Some(f.weight) {
            continue;
        }
        more.push(made(f, BOLD));
        if f.style == NORMAL {
            more.push(made(f, BOLD | SLANT));
        }
    }
    more.sort_by_key(order);
    fonts.append(&mut more);
}

/// Makes a font's description that of its bold or slanted simulation.
pub fn simulate(f: &mut Face, simulations: u8) {
    let name = pick(&f.face, "en-us").unwrap_or("");
    let mut words: Vec<&str> = name.split(' ').filter(|w| word(w) != Word::Plain && !w.is_empty()).collect();
    f.simulations = simulations;
    if simulations & BOLD != 0 {
        words.retain(|w| !matches!(word(w), Word::Weight | Word::More));
        words.push("Bold");
        f.weight = f.weight.max(700);
    }
    if simulations & SLANT != 0 && f.style == NORMAL {
        words.push("Oblique");
        f.style = OBLIQUE;
    }
    f.face = english(if words.is_empty() { String::from("Regular") } else { words.join(" ") });
}

// ---- matching ---------------------------------------------------------------

/// How far a font is from the one wanted; less is nearer. The three
/// attributes are taken as a direction in space, weighted as Microsoft's
/// published font selection model does: stretch 11, style 7, weight 5.
/// Equal distances go to the font that errs the same way as the request.
pub fn distance(wanted: (u16, u8, u8), has: (u16, u8, u8)) -> (i64, i64) {
    let vector = |(w, stretch, style): (u16, u8, u8)| {
        let slope = match style {
            NORMAL => 0,
            OBLIQUE => 1,
            _ => 2,
        };
        // In hundredths, so that a weight of 350 is itself.
        [(stretch as i64 - 5) * 1100, slope * 700, (w as i64 - 400) * 5]
    };
    let (a, b) = (vector(wanted), vector(has));
    let apart = (0..3).map(|i| (a[i] - b[i]) * (a[i] - b[i])).sum();
    let dot: i64 = (0..3).map(|i| a[i] * b[i]).sum();
    (apart, -dot)
}

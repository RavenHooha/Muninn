//! Which families to try for a character the font in hand has not got.
//!
//! These are the families Windows ships for each script, so on a machine
//! with Windows' fonts the choice is the one a reader is used to.

/// The families for a character, best first. The language settles which
/// country's shapes a Chinese character is drawn in; `picture` is whether
/// the text asked for an emoji by a mark after the character.
pub fn families(c: u32, language: &str, picture: bool) -> &'static [&'static str] {
    const PICTURES: &[&str] = &["Segoe UI Emoji", "Segoe UI Symbol"];
    if picture {
        return PICTURES;
    }
    let is = |l: &str| language.get(..2).is_some_and(|p| p.eq_ignore_ascii_case(l));
    let traditional = || {
        ["tw", "hk", "mo", "hant"].iter().any(|r| {
            language.split('-').skip(1).any(|part| part.eq_ignore_ascii_case(r))
        })
    };
    const JAPANESE: &[&str] =
        &["Yu Gothic UI", "Yu Gothic", "Meiryo UI", "Meiryo", "MS UI Gothic", "MS Gothic", "Microsoft YaHei UI",
            "Microsoft JhengHei UI", "Malgun Gothic", "SimSun-ExtB", "SimSun-ExtG", "MingLiU-ExtB"];
    const KOREAN: &[&str] =
        &["Malgun Gothic", "Gulim", "Microsoft YaHei UI", "Yu Gothic UI", "Microsoft JhengHei UI", "SimSun-ExtB",
            "SimSun-ExtG", "MingLiU-ExtB"];
    const TRADITIONAL: &[&str] =
        &["Microsoft JhengHei UI", "Microsoft JhengHei", "PMingLiU", "Microsoft YaHei UI", "Yu Gothic UI",
            "Malgun Gothic", "MingLiU-ExtB", "SimSun-ExtB", "SimSun-ExtG"];
    const SIMPLIFIED: &[&str] =
        &["Microsoft YaHei UI", "Microsoft YaHei", "SimSun", "Microsoft JhengHei UI", "Yu Gothic UI",
            "Malgun Gothic", "SimSun-ExtB", "SimSun-ExtG", "MingLiU-ExtB"];
    let chinese = || {
        if is("ja") {
            JAPANESE
        } else if is("ko") {
            KOREAN
        } else if is("zh") && traditional() {
            TRADITIONAL
        } else {
            SIMPLIFIED
        }
    };
    match c {
        0x0590..=0x06FF | 0x0750..=0x077F | 0x0870..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFE => {
            &["Segoe UI", "Arial", "Tahoma", "Times New Roman"]
        }
        0x0700..=0x074F | 0x0860..=0x086F => &["Estrangelo Edessa", "Segoe UI Historic"],
        0x0780..=0x07BF => &["MV Boli"],
        0x07C0..=0x07FF | 0x1200..=0x139F | 0x2D30..=0x2DDF | 0xA500..=0xA63F | 0xAB00..=0xAB2F
        | 0x10480..=0x104AF | 0x1E900..=0x1E95F => &["Ebrima", "Nyala"],
        0x0900..=0x0DFF | 0x1C50..=0x1C7F | 0x1CD0..=0x1CFF | 0xA830..=0xA83F | 0xA8E0..=0xA8FF
        | 0xAAE0..=0xAAFF | 0xABC0..=0xABFF | 0x110D0..=0x110FF | 0x11100..=0x1114F => &["Nirmala UI", "Mangal"],
        0x0E00..=0x0EFF | 0x1780..=0x17FF | 0x19E0..=0x1A1F => &["Leelawadee UI", "Tahoma"],
        0x0F00..=0x0FFF => &["Microsoft Himalaya"],
        0x1000..=0x109F | 0xA9E0..=0xA9FF | 0xAA60..=0xAA7F => &["Myanmar Text"],
        0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7FF => KOREAN,
        0x13A0..=0x167F | 0x18B0..=0x18FF | 0xAB70..=0xABBF | 0x104B0..=0x104FF => &["Gadugi", "Euphemia"],
        0x1680..=0x16FF | 0x2C00..=0x2C5F | 0x10280..=0x1047F | 0x10800..=0x10FFF | 0x12000..=0x1342F => {
            &["Segoe UI Historic", "Segoe UI Symbol"]
        }
        0x1800..=0x18AF => &["Mongolian Baiti"],
        0x1950..=0x197F => &["Microsoft Tai Le"],
        0x1980..=0x19DF => &["Microsoft New Tai Lue"],
        0x2C80..=0x2CFF => &["Segoe UI Historic", "Segoe UI Symbol"],
        // Kana is Japanese whatever the text around it is said to be.
        0x3040..=0x30FF | 0x31F0..=0x31FF => JAPANESE,
        0x3100..=0x312F | 0x31A0..=0x31BF => TRADITIONAL,
        0x2E80..=0x303F | 0x3190..=0x31EF | 0x3200..=0x9FFF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F
        | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF => chinese(),
        0xA000..=0xA4CF => &["Microsoft Yi Baiti"],
        0xA840..=0xA87F => &["Microsoft PhagsPa"],
        0xA980..=0xA9DF => &["Javanese Text"],
        0x1D400..=0x1D7FF => &["Cambria Math", "Segoe UI Symbol"],
        0x1F000..=0x1FAFF => PICTURES,
        // Arrows, signs, shapes and dingbats: a text font's if it has
        // one, then the symbol font's.
        0x2000..=0x2BFF => {
            &["Segoe UI", "Segoe UI Symbol", "Segoe UI Emoji", "Cambria Math", "Arial Unicode MS"]
        }
        _ => &["Segoe UI", "Arial", "Tahoma", "Times New Roman", "Sylfaen", "Segoe UI Historic", "Segoe UI Symbol"],
    }
}

/// Characters that are drawn as nothing, and so never need another font:
/// controls, joiners, marks of direction, variation selectors.
pub fn unseen(c: u32) -> bool {
    matches!(c,
        0..=0x1F | 0x7F..=0x9F | 0xAD | 0x034F | 0x061C | 0x115F..=0x1160 | 0x17B4..=0x17B5 | 0x180B..=0x180F
        | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF | 0xFFA0
        | 0xFFF0..=0xFFF8 | 0xE0000..=0xE0FFF)
}

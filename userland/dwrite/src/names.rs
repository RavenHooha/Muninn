//! The `name` table: a font's names in every language it gives them in,
//! and the language tags DirectWrite hands them out under.

use crate::sfnt::{u16at, from};
use alloc::string::String;
use alloc::vec::Vec;

/// One string in several languages, sorted by locale name, which is the
/// order DirectWrite lists them in and so the order "index 0" means.
pub type Names = Vec<(String, String)>;

/// The names with this id, `None` when the font has none. A font for
/// Windows gives them in UTF-16 under platform 3; only one that has none
/// there is asked for its Macintosh or bare-Unicode English.
pub fn names(table: &[u8], id: u16) -> Option<Names> {
    let mut out: Names = Vec::new();
    let mut other: Option<String> = None;
    let count = u16at(table, 2)? as usize;
    let strings = u16at(table, 4)? as usize;
    for i in 0..count {
        let e = 6 + i * 12;
        let Some(size) = u16at(table, e + 8) else { break };
        if u16at(table, e + 6) != Some(id) {
            continue;
        }
        let (Some(platform), Some(encoding), Some(language), Some(at)) =
            (u16at(table, e), u16at(table, e + 2), u16at(table, e + 4), u16at(table, e + 10))
        else {
            break;
        };
        let Some(bytes) = from(table, strings + at as usize).get(..size as usize) else { continue };
        match (platform, encoding) {
            (3, 0 | 1 | 10) => {
                let Some(locale) = locale(table, count, strings, language) else { continue };
                let text = utf16(bytes);
                if text.is_empty() {
                    continue;
                }
                // Two for one language: the first, as the table is sorted
                // and the second is a mistake.
                if let Err(slot) = out.binary_search_by(|n| n.0.as_str().cmp(&locale)) {
                    out.insert(slot, (locale, text));
                }
            }
            (0, _) if other.is_none() => other = Some(utf16(bytes)),
            (1, 0) if language == 0 && other.is_none() => other = Some(mac_roman(bytes)),
            _ => {}
        }
    }
    if out.is_empty() {
        let text = other.filter(|t| !t.is_empty())?;
        out.push((String::from("en-us"), text));
    }
    Some(out)
}

/// The string for a language, or the first there is.
pub fn pick<'a>(names: &'a Names, locale: &str) -> Option<&'a str> {
    names.iter().find(|n| n.0 == locale).or(names.first()).map(|n| n.1.as_str())
}

fn utf16(bytes: &[u8]) -> String {
    let units = bytes.chunks_exact(2).map(|b| u16::from_be_bytes([b[0], b[1]])).take_while(|&u| u != 0);
    char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
}

/// Macintosh names are read as far as they are ASCII, which English font
/// names are but for a trademark sign; the rest of that character set is
/// one table for no reader.
fn mac_roman(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| if b < 0x80 { b as char } else { char::REPLACEMENT_CHARACTER }).collect()
}

/// The locale name of a language number. One from 0x8000 up is an index
/// into tags the table carries itself (version 1).
fn locale(table: &[u8], count: usize, strings: usize, language: u16) -> Option<String> {
    if language >= 0x8000 {
        if u16at(table, 0)? != 1 {
            return None;
        }
        let e = 6 + count * 12;
        let i = (language - 0x8000) as usize;
        if i >= u16at(table, e)? as usize {
            return None;
        }
        let (size, at) = (u16at(table, e + 2 + i * 4)?, u16at(table, e + 4 + i * 4)?);
        let mut tag = utf16(from(table, strings + at as usize).get(..size as usize)?);
        tag.make_ascii_lowercase();
        return Some(tag);
    }
    LANGUAGES.binary_search_by_key(&language, |l| l.0).ok().map(|i| String::from(LANGUAGES[i].1))
}

/// Windows' language numbers and the names it gives them, in lower case
/// as DirectWrite does: what LCIDToLocaleName answers for each.
#[rustfmt::skip]
static LANGUAGES: &[(u16, &str)] = &[
    (0x0401, "ar-sa"), (0x0402, "bg-bg"), (0x0403, "ca-es"), (0x0404, "zh-tw"), (0x0405, "cs-cz"),
    (0x0406, "da-dk"), (0x0407, "de-de"), (0x0408, "el-gr"), (0x0409, "en-us"),
    (0x040a, "es-es_tradnl"), (0x040b, "fi-fi"), (0x040c, "fr-fr"), (0x040d, "he-il"),
    (0x040e, "hu-hu"), (0x040f, "is-is"), (0x0410, "it-it"), (0x0411, "ja-jp"), (0x0412, "ko-kr"),
    (0x0413, "nl-nl"), (0x0414, "nb-no"), (0x0415, "pl-pl"), (0x0416, "pt-br"), (0x0417, "rm-ch"),
    (0x0418, "ro-ro"), (0x0419, "ru-ru"), (0x041a, "hr-hr"), (0x041b, "sk-sk"), (0x041c, "sq-al"),
    (0x041d, "sv-se"), (0x041e, "th-th"), (0x041f, "tr-tr"), (0x0420, "ur-pk"), (0x0421, "id-id"),
    (0x0422, "uk-ua"), (0x0423, "be-by"), (0x0424, "sl-si"), (0x0425, "et-ee"), (0x0426, "lv-lv"),
    (0x0427, "lt-lt"), (0x0428, "tg-cyrl-tj"), (0x0429, "fa-ir"), (0x042a, "vi-vn"),
    (0x042b, "hy-am"), (0x042c, "az-latn-az"), (0x042d, "eu-es"), (0x042e, "hsb-de"),
    (0x042f, "mk-mk"), (0x0430, "st-za"), (0x0431, "ts-za"), (0x0432, "tn-za"), (0x0433, "ve-za"),
    (0x0434, "xh-za"), (0x0435, "zu-za"), (0x0436, "af-za"), (0x0437, "ka-ge"), (0x0438, "fo-fo"),
    (0x0439, "hi-in"), (0x043a, "mt-mt"), (0x043b, "se-no"), (0x043d, "yi-001"), (0x043e, "ms-my"),
    (0x043f, "kk-kz"), (0x0440, "ky-kg"), (0x0441, "sw-ke"), (0x0442, "tk-tm"),
    (0x0443, "uz-latn-uz"), (0x0444, "tt-ru"), (0x0445, "bn-in"), (0x0446, "pa-in"),
    (0x0447, "gu-in"), (0x0448, "or-in"), (0x0449, "ta-in"), (0x044a, "te-in"), (0x044b, "kn-in"),
    (0x044c, "ml-in"), (0x044d, "as-in"), (0x044e, "mr-in"), (0x044f, "sa-in"), (0x0450, "mn-mn"),
    (0x0451, "bo-cn"), (0x0452, "cy-gb"), (0x0453, "km-kh"), (0x0454, "lo-la"), (0x0455, "my-mm"),
    (0x0456, "gl-es"), (0x0457, "kok-in"), (0x0458, "mni-in"), (0x0459, "sd-deva-in"),
    (0x045a, "syr-sy"), (0x045b, "si-lk"), (0x045c, "chr-cher-us"), (0x045d, "iu-cans-ca"),
    (0x045e, "am-et"), (0x045f, "tzm-arab-ma"), (0x0461, "ne-np"), (0x0462, "fy-nl"),
    (0x0463, "ps-af"), (0x0464, "fil-ph"), (0x0465, "dv-mv"), (0x0466, "bin-ng"),
    (0x0467, "ff-latn-ng"), (0x0468, "ha-latn-ng"), (0x0469, "ibb-ng"), (0x046a, "yo-ng"),
    (0x046b, "quz-bo"), (0x046c, "nso-za"), (0x046d, "ba-ru"), (0x046e, "lb-lu"), (0x046f, "kl-gl"),
    (0x0470, "ig-ng"), (0x0471, "kr-latn-ng"), (0x0472, "om-et"), (0x0473, "ti-et"),
    (0x0474, "gn-py"), (0x0475, "haw-us"), (0x0476, "la-va"), (0x0477, "so-so"), (0x0478, "ii-cn"),
    (0x0479, "pap-029"), (0x047a, "arn-cl"), (0x047c, "moh-ca"), (0x047e, "br-fr"),
    (0x0480, "ug-cn"), (0x0481, "mi-nz"), (0x0482, "oc-fr"), (0x0483, "co-fr"), (0x0484, "gsw-fr"),
    (0x0485, "sah-ru"), (0x0486, "quc-latn-gt"), (0x0487, "rw-rw"), (0x0488, "wo-sn"),
    (0x048c, "fa-af"), (0x0491, "gd-gb"), (0x0492, "ku-arab-iq"), (0x0801, "ar-iq"),
    (0x0803, "ca-es-valencia"), (0x0804, "zh-cn"), (0x0807, "de-ch"), (0x0809, "en-gb"),
    (0x080a, "es-mx"), (0x080c, "fr-be"), (0x0810, "it-ch"), (0x0813, "nl-be"), (0x0814, "nn-no"),
    (0x0816, "pt-pt"), (0x0818, "ro-md"), (0x0819, "ru-md"), (0x081a, "sr-latn-cs"),
    (0x081d, "sv-fi"), (0x0820, "ur-in"), (0x082c, "az-cyrl-az"), (0x082e, "dsb-de"),
    (0x0832, "tn-bw"), (0x083b, "se-se"), (0x083c, "ga-ie"), (0x083e, "ms-bn"),
    (0x0843, "uz-cyrl-uz"), (0x0845, "bn-bd"), (0x0846, "pa-arab-pk"), (0x0849, "ta-lk"),
    (0x0850, "mn-mong-cn"), (0x0859, "sd-arab-pk"), (0x085d, "iu-latn-ca"), (0x085f, "tzm-latn-dz"),
    (0x0860, "ks-deva-in"), (0x0861, "ne-in"), (0x0867, "ff-latn-sn"), (0x086b, "quz-ec"),
    (0x0873, "ti-er"), (0x0c01, "ar-eg"), (0x0c04, "zh-hk"), (0x0c07, "de-at"), (0x0c09, "en-au"),
    (0x0c0a, "es-es"), (0x0c0c, "fr-ca"), (0x0c1a, "sr-cyrl-cs"), (0x0c3b, "se-fi"),
    (0x0c50, "mn-mong-mn"), (0x0c51, "dz-bt"), (0x0c6b, "quz-pe"), (0x1001, "ar-ly"),
    (0x1004, "zh-sg"), (0x1007, "de-lu"), (0x1009, "en-ca"), (0x100a, "es-gt"), (0x100c, "fr-ch"),
    (0x101a, "hr-ba"), (0x103b, "smj-no"), (0x105f, "tzm-tfng-ma"), (0x1401, "ar-dz"),
    (0x1404, "zh-mo"), (0x1407, "de-li"), (0x1409, "en-nz"), (0x140a, "es-cr"), (0x140c, "fr-lu"),
    (0x141a, "bs-latn-ba"), (0x143b, "smj-se"), (0x1801, "ar-ma"), (0x1809, "en-ie"),
    (0x180a, "es-pa"), (0x180c, "fr-mc"), (0x181a, "sr-latn-ba"), (0x183b, "sma-no"),
    (0x1c01, "ar-tn"), (0x1c09, "en-za"), (0x1c0a, "es-do"), (0x1c0c, "fr-029"),
    (0x1c1a, "sr-cyrl-ba"), (0x1c3b, "sma-se"), (0x2001, "ar-om"), (0x2009, "en-jm"),
    (0x200a, "es-ve"), (0x200c, "fr-re"), (0x201a, "bs-cyrl-ba"), (0x203b, "sms-fi"),
    (0x2401, "ar-ye"), (0x2409, "en-029"), (0x240a, "es-co"), (0x240c, "fr-cd"),
    (0x241a, "sr-latn-rs"), (0x243b, "smn-fi"), (0x2801, "ar-sy"), (0x2809, "en-bz"),
    (0x280a, "es-pe"), (0x280c, "fr-sn"), (0x281a, "sr-cyrl-rs"), (0x2c01, "ar-jo"),
    (0x2c09, "en-tt"), (0x2c0a, "es-ar"), (0x2c0c, "fr-cm"), (0x2c1a, "sr-latn-me"),
    (0x3001, "ar-lb"), (0x3009, "en-zw"), (0x300a, "es-ec"), (0x300c, "fr-ci"),
    (0x301a, "sr-cyrl-me"), (0x3401, "ar-kw"), (0x3409, "en-ph"), (0x340a, "es-cl"),
    (0x340c, "fr-ml"), (0x3801, "ar-ae"), (0x3809, "en-id"), (0x380a, "es-uy"), (0x380c, "fr-ma"),
    (0x3c01, "ar-bh"), (0x3c09, "en-hk"), (0x3c0a, "es-py"), (0x3c0c, "fr-ht"), (0x4001, "ar-qa"),
    (0x4009, "en-in"), (0x400a, "es-bo"), (0x4409, "en-my"), (0x440a, "es-sv"), (0x4809, "en-sg"),
    (0x480a, "es-hn"), (0x4c09, "en-ae"), (0x4c0a, "es-ni"), (0x500a, "es-pr"), (0x540a, "es-us"),
    (0x580a, "es-419"), (0x5c0a, "es-cu"),
];

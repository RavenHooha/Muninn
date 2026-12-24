//! Addresses written as text, read strictly: the parsing behind
//! `inet_pton`, `InetPtonW` and the numeric half of `GetAddrInfoExW`.
//!
//! Strict because that is what `inet_pton` promises and `inet_addr` does
//! not. An IPv4 address is exactly four decimal numbers from 0 to 255
//! with dots between - no octal, no hex, no "127.1" shorthand, no
//! leading zeros that an older parser would have read as octal. An IPv6
//! address is up to eight groups of one to four hex digits with colons
//! between, where one `::` stands for the run of zero groups that makes
//! eight, and the last 32 bits may be written as an IPv4 address. A zone
//! (`%3`) is not part of an address and is refused, as `inet_pton`
//! refuses it.
//!
//! Over UTF-16 units so the narrow and wide spellings share it; the
//! narrow callers widen first. Nothing here touches memory it was not
//! handed, so the file builds on the host and is checked there against
//! Windows' own `inet_pton`.

fn digit(c: u16) -> Option<u32> {
    (b'0' as u16..=b'9' as u16).contains(&c).then(|| (c - b'0' as u16) as u32)
}

fn hex_digit(c: u16) -> Option<u32> {
    let c = c as u32;
    match c {
        0x30..=0x39 => Some(c - 0x30),
        0x41..=0x46 => Some(c - 0x41 + 10),
        0x61..=0x66 => Some(c - 0x61 + 10),
        _ => None,
    }
}

pub fn ipv4(text: &[u16]) -> Option<[u8; 4]> {
    let mut out = [0u8; 4];
    let mut part = 0;
    let mut i = 0;
    while part < 4 {
        let start = i;
        let mut value = 0u32;
        while i < text.len() {
            let Some(d) = digit(text[i]) else { break };
            value = value * 10 + d;
            if value > 255 || i - start >= 3 {
                return None;
            }
            i += 1;
        }
        let digits = i - start;
        if digits == 0 || (digits > 1 && text[start] == b'0' as u16) {
            return None;
        }
        out[part] = value as u8;
        part += 1;
        if part < 4 {
            if i >= text.len() || text[i] != b'.' as u16 {
                return None;
            }
            i += 1;
        }
    }
    (i == text.len()).then_some(out)
}

pub fn ipv6(text: &[u16]) -> Option<[u8; 16]> {
    let colon = b':' as u16;
    let mut head = [0u16; 8];
    let mut tail = [0u16; 8];
    let (mut heads, mut tails) = (0usize, 0usize);
    let mut gap = false;
    let mut i = 0;
    if text.len() >= 2 && text[0] == colon && text[1] == colon {
        gap = true;
        i = 2;
    } else if text.first() == Some(&colon) {
        return None;
    }
    while i < text.len() {
        // An IPv4 address where the last two groups would be: a dot
        // before the next colon says so.
        let rest = &text[i..];
        let next_colon = rest.iter().position(|&c| c == colon).unwrap_or(rest.len());
        if rest[..next_colon].contains(&(b'.' as u16)) {
            if next_colon != rest.len() {
                return None;
            }
            let v4 = ipv4(rest)?;
            for pair in [[v4[0], v4[1]], [v4[2], v4[3]]] {
                let g = u16::from_be_bytes(pair);
                let (list, n) = if gap { (&mut tail, &mut tails) } else { (&mut head, &mut heads) };
                if *n >= 8 {
                    return None;
                }
                list[*n] = g;
                *n += 1;
            }
            break;
        }
        let mut value = 0u32;
        let start = i;
        while i < text.len() && i - start < 5 {
            let Some(d) = hex_digit(text[i]) else { break };
            value = value * 16 + d;
            i += 1;
        }
        let digits = i - start;
        if digits == 0 || digits > 4 {
            return None;
        }
        let (list, n) = if gap { (&mut tail, &mut tails) } else { (&mut head, &mut heads) };
        if *n >= 8 {
            return None;
        }
        list[*n] = value as u16;
        *n += 1;
        if i == text.len() {
            break;
        }
        if text[i] != colon {
            return None;
        }
        i += 1;
        if i < text.len() && text[i] == colon {
            if gap {
                return None;
            }
            gap = true;
            i += 1;
        } else if i == text.len() {
            // A single colon at the end.
            return None;
        }
    }
    let total = heads + tails;
    if (gap && total > 7) || (!gap && total != 8) {
        return None;
    }
    let mut groups = [0u16; 8];
    groups[..heads].copy_from_slice(&head[..heads]);
    groups[8 - tails..].copy_from_slice(&tail[..tails]);
    let mut out = [0u8; 16];
    for (k, g) in groups.iter().enumerate() {
        out[2 * k..2 * k + 2].copy_from_slice(&g.to_be_bytes());
    }
    Some(out)
}

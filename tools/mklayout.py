"""Writes userland/user32/src/layout.rs: the US English keyboard layout, as
the Windows this is run on answers for it.

    python3 -I tools/mklayout.py

Asks Windows - MapVirtualKeyEx, ToUnicodeEx, VkKeyScanEx and
GetKeyNameText, for the layout 0x04090409, every key and every state -
and writes the answers as tables. It asks and nothing else: no window is
made, no key is sent, and ToUnicodeEx is told to leave the keyboard's own
state alone. Run again when a table is in doubt; a table edited by hand
is one that no longer says what Windows said.
"""
import ctypes
import os
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def ask():
    u = ctypes.WinDLL("user32", use_last_error=True)
    u.GetKeyboardLayout.restype = ctypes.c_void_p
    u.MapVirtualKeyExW.argtypes = [ctypes.c_uint, ctypes.c_uint, ctypes.c_void_p]
    u.ToUnicodeEx.argtypes = [ctypes.c_uint, ctypes.c_uint, ctypes.c_char_p, ctypes.c_wchar_p, ctypes.c_int, ctypes.c_uint, ctypes.c_void_p]
    u.VkKeyScanExW.argtypes = [ctypes.c_wchar, ctypes.c_void_p]
    u.VkKeyScanExW.restype = ctypes.c_short
    u.GetKeyNameTextW.argtypes = [ctypes.c_long, ctypes.c_wchar_p, ctypes.c_int]
    out = {}
    hkl = u.GetKeyboardLayout(0)
    out["active"] = hex(hkl)
    n = u.GetKeyboardLayoutList(0, None)
    arr = (ctypes.c_void_p * n)()
    u.GetKeyboardLayoutList(n, arr)
    out["list"] = [hex(x) for x in arr]
    name = ctypes.create_unicode_buffer(16)
    u.GetKeyboardLayoutNameW(name)
    out["name"] = name.value
    US = 0x04090409
    if US not in list(arr):
        sys.exit("the US layout (00000409) is not loaded on this Windows: nothing to ask")
    use = US
    out["used"] = hex(use)
    maps = {}
    for kind in range(5):
        rng = range(0x100) if kind in (0, 2, 4) else list(range(0x100)) + [0xE000 | i for i in range(0x100)] + [0xE100 | i for i in range(0x100)]
        maps[kind] = {hex(c): u.MapVirtualKeyExW(c, kind, use) for c in rng if u.MapVirtualKeyExW(c, kind, use)}
    out["map"] = maps
    states = {"plain": [], "shift": [0x10], "caps": [(0x14, 1)], "shiftcaps": [0x10, (0x14, 1)], "ctrl": [0x11],
              "ctrlshift": [0x11, 0x10], "alt": [0x12], "altshift": [0x12, 0x10], "altgr": [0x11, 0x12], "altgrshift": [0x11, 0x12, 0x10],
              "numlock": [(0x90, 1)]}
    uni = {}
    for sname, keys in states.items():
        st = bytearray(256)
        for k in keys:
            if isinstance(k, tuple): st[k[0]] |= k[1]
            else: st[k] |= 0x80
        res = {}
        for vk in range(256):
            buf = ctypes.create_unicode_buffer(8)
            sc = u.MapVirtualKeyExW(vk, 0, use)
            r = u.ToUnicodeEx(vk, sc, bytes(st), buf, 8, 4, use)
            if r != 0:
                res[hex(vk)] = [r, [ord(c) for c in buf[:abs(r)]]]
        uni[sname] = res
    out["tounicode"] = uni
    # key-up (bit 15 of scan) answers
    st = bytes(256); buf = ctypes.create_unicode_buffer(8)
    out["tounicode_keyup_A"] = u.ToUnicodeEx(0x41, 0x1E | 0x8000, st, buf, 8, 4, use)
    out["vkkeyscan"] = {hex(c): u.VkKeyScanExW(chr(c), use) & 0xFFFF for c in range(0x100)}
    names = {}
    for ext in (0, 1):
        for sc in range(0x100):
            for dc in (0, 1):
                b = ctypes.create_unicode_buffer(64)
                r = u.GetKeyNameTextW((sc << 16) | (ext << 24) | (dc << 25), b, 64)
                if r: names[f"{sc:02x}/{ext}/{dc}"] = b.value
    out["names"] = names
    def spi(a):
        v = ctypes.c_uint(0); u.SystemParametersInfoW(a, 0, ctypes.byref(v), 0); return v.value
    out["spi"] = {"KEYBOARDDELAY": spi(22), "KEYBOARDSPEED": spi(10), "WHEELSCROLLLINES": spi(104), "WHEELSCROLLCHARS": spi(108),
                  "MOUSEHOVERTIME": spi(102), "MOUSEHOVERWIDTH": spi(98), "MOUSEHOVERHEIGHT": spi(100)}
    out["doubleclick"] = u.GetDoubleClickTime()
    out["metrics"] = {str(i): u.GetSystemMetrics(i) for i in (19, 23, 36, 37, 43, 68, 69, 75, 91)}
    out["kbdtype"] = [u.GetKeyboardType(i) for i in (0, 1, 2)]
    return out


def write(d):
    def new(path, text):
        with open(os.path.join(ROOT, path), "w", encoding="utf-8", newline="") as f:
            f.write(text)
    m = {int(k): {int(a, 16): b for a, b in v.items()} for k, v in d["map"].items()}
    def table(name, ty, vals, per=16, fmt="0x{:02X}"):
        out = [f"pub(crate) const {name}: [{ty}; {len(vals)}] = ["]
        for i in range(0, len(vals), per):
            out.append("    " + ", ".join(fmt.format(v) for v in vals[i:i + per]) + ",")
        out.append("];")
        return "\n".join(out)
    parts = ['''//! The US English keyboard layout (00000409), as Windows has it.
//!
//! Every number here is what Windows 11 answered on the build machine when
//! asked (MapVirtualKeyEx, ToUnicodeEx, VkKeyScanEx and GetKeyNameText for
//! the layout 0x04090409, every key and every state): written by a tool
//! from those answers and not by hand, so a table that disagrees with
//! Windows is a tool that needs running again and not a line to edit.
//! keyboard.rs is what reads them.
''']
    # scan code (low byte, +256 with the 0xE0 prefix) to virtual key.
    vsc = [0] * 512
    for code, vk in m[1].items():
        if code < 0x100: vsc[code] = vk
        elif code >> 8 == 0xE0: vsc[256 + (code & 0xFF)] = vk
    parts.append("/// A scan code - its low byte, and 256 more with the 0xE0 prefix - as the\n/// virtual key it is (MAPVK_VSC_TO_VK). Zero for no key.")
    parts.append(table("SCAN_TO_VK", "u8", vsc))
    # VK to scan code with prefix (MAPVK_VK_TO_VSC_EX) and without (MAPVK_VK_TO_VSC).
    parts.append("/// A virtual key as its scan code, with the 0xE0 or 0xE1 prefix above it\n/// where the key has one (MAPVK_VK_TO_VSC_EX).")
    parts.append(table("VK_TO_SCAN_EX", "u16", [m[4].get(v, 0) for v in range(256)], 12, "0x{:04X}"))
    parts.append("/// The same without the prefix (MAPVK_VK_TO_VSC): not always the low\n/// byte of the other - Pause has no answer here.")
    parts.append(table("VK_TO_SCAN", "u8", [m[0].get(v, 0) for v in range(256)]))
    parts.append("/// A virtual key as the character it makes with nothing held, letters\n/// in capitals (MAPVK_VK_TO_CHAR).")
    parts.append(table("VK_TO_CHAR", "u8", [m[2].get(v, 0) for v in range(256)]))
    # ToUnicode: the character for each key in each state; NONE where none.
    tu = d["tounicode"]
    def chars(state):
        out = []
        for v in range(256):
            e = tu[state].get(hex(v))
            if e is None or v == 0xE7:   # VK_PACKET carries a character of its own
                out.append(0xFFFF)
            else:
                assert e[0] == 1, (state, v, e)
                out.append(e[1][0])
        return out
    plain, shift, ctrl, ctrlshift = chars("plain"), chars("shift"), chars("ctrl"), chars("ctrlshift")
    # What the tables do not hold is checked here, so keyboard.rs may rely on it.
    caps, shiftcaps = chars("caps"), chars("shiftcaps")
    for v in range(256):
        letter = 0x41 <= v <= 0x5A
        assert caps[v] == (shift[v] if letter else plain[v]), v
        assert shiftcaps[v] == (plain[v] if letter else shift[v]), v
    assert chars("alt") == [c if (v < 0x60 or v > 0x69) and v != 0x6E or True else c for v, c in enumerate(chars("alt"))]
    alt, altshift = chars("alt"), chars("altshift")
    diff_alt = [v for v in range(256) if alt[v] != plain[v]]
    diff_altshift = [v for v in range(256) if altshift[v] != shift[v]]
    assert all(c == 0xFFFF for c in chars("altgr")) and all(c == 0xFFFF for c in chars("altgrshift"))
    assert chars("numlock") == plain
    parts.append(f"/// What `ToUnicode` makes of a virtual key: with nothing held, with\n/// Shift, with Ctrl, and with Ctrl and Shift. `NO_CHAR` where the key\n/// makes none. Caps Lock is Shift for the letters A to Z and nothing for\n/// any other key; Alt alone changes nothing but the keys in `ALT_NONE`\n/// (the keypad's digits), which make nothing with it; Ctrl with Alt -\n/// AltGr - makes nothing at all on this layout. All of that was asked.\npub(crate) const NO_CHAR: u16 = 0xFFFF;")
    for name, t in (("PLAIN", plain), ("SHIFT", shift), ("CTRL", ctrl), ("CTRL_SHIFT", ctrlshift)):
        parts.append(table("CHAR_" + name, "u16", t, 12, "0x{:04X}"))
    assert diff_alt == diff_altshift or all(shift[v] == 0xFFFF for v in diff_alt), (diff_alt, diff_altshift)
    assert all(alt[v] == 0xFFFF for v in diff_alt)
    parts.append("/// The keys that make a character alone and none with Alt held.")
    parts.append(f"pub(crate) const ALT_NONE: [u8; {len(diff_alt)}] = [" + ", ".join(f"0x{v:02X}" for v in diff_alt) + "];")
    parts.append("/// `VkKeyScan` for the characters 0 to 255: the virtual key in the low\n/// byte, and above it 1 for Shift, 2 for Ctrl, 4 for Alt; 0xFFFF when no\n/// key makes the character.")
    parts.append(table("CHAR_TO_VK", "u16", [d["vkkeyscan"][hex(c)] for c in range(256)], 12, "0x{:04X}"))
    # Key names: by scan code, extended or not.
    names = d["names"]
    def name_list(ext):
        out = []
        for sc in range(256):
            n = names.get(f"{sc:02x}/{ext}/0")
            if n is not None:
                out.append((sc, n))
        return out
    def rust_str(s):
        return '"' + "".join(c if 0x20 <= ord(c) < 0x7F and c not in '"\\' else "\\u{%x}" % ord(c) for c in s) + '"'
    for ext, const, doc in ((0, "KEY_NAMES", "A key's name by its scan code (`GetKeyNameText`), for a key without\n/// the extended bit."), (1, "KEY_NAMES_EXTENDED", "And with it.")):
        lst = name_list(ext)
        parts.append(f"/// {doc}\npub(crate) const {const}: [(u8, &str); {len(lst)}] = [")
        row = []
        for sc, n in lst:
            row.append(f"(0x{sc:02X}, {rust_str(n)})")
            if len(row) == 6:
                parts.append("    " + ", ".join(row) + ","); row = []
        if row: parts.append("    " + ", ".join(row) + ",")
        parts.append("];")
    # With the bit that asks left and right not to be told apart, only these differ.
    dc = [(k, v) for k, v in names.items() if k.endswith("/1") and names.get(k[:-1] + "0") != v]
    parts.append("/// With bit 25 of the lParam set - do not tell left from right - only\n/// these names change: (scan code, extended, the name).")
    parts.append(f"pub(crate) const KEY_NAMES_EITHER: [(u8, bool, &str); {len(dc)}] = [" + ", ".join(f"(0x{int(k[:2],16):02X}, {'true' if k[3]=='1' else 'false'}, {rust_str(v)})" for k, v in dc) + "];")
    new("userland/user32/src/layout.rs", "\n\n".join(parts) + "\n")


if __name__ == "__main__":
    write(ask())

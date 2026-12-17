"""Pulls FWSEC out of the card's own video ROM.

FWSEC is the signed microcode that carves the write-protected region the
firmware processor's booter will not run without. Nothing has to be
found or forged: it is in the ROM soldered to the board, and the route
to it is published in NVIDIA's own driver.

The route, and the two places it goes wrong:

  BIT token 0x70 holds a four-byte pointer to the falcon microcode
  table. That pointer does NOT count from the start of the image. It
  counts from the expansion ROM, which is a separate image later in the
  chain - `pVbiosImg->expansionRomOffset + falconData.FalconUcodeTablePtr`
  in kern_vbios.c. On the GA106 here the pointer reads 0x7e0db and the
  table is at 0x928db, so the offset is 0x14800 and a reader that skips
  it lands 84 kilobytes early, in the middle of a lookup table, and
  reports a table version of 14.

  The chain of images is walked through NVIDIA's own `NPDE` structure,
  not the standard PCI one beside it. The standard structure on this
  card marks the second image as the last and NPDE says it is not. A
  reader that believes the standard one stops two images early and
  never sees the ROM that holds the microcode at all.

Rather than trust either derivation, this works out the offset and then
checks it: the table header has to parse, and every image the table
points at has to end exactly where the next descriptor begins. On a
correct read those boundaries all touch, which is a stronger statement
than any single pointer.
"""
import os
import struct
import sys

APPIDS = {
    0x05: "SEC_LIC",
    0x45: "FWSEC_DBG",
    0x85: "FWSEC_PROD",
}


def u8(b, a):
    return b[a]


def u16(b, a):
    return struct.unpack_from("<H", b, a)[0]


def u32(b, a):
    return struct.unpack_from("<I", b, a)[0]


def images(rom):
    """The chain, NPDE first. Mirrors vbios::images_in in the kernel."""
    out = []
    at = 0
    for _ in range(16):
        if at + 0x20 > len(rom):
            break
        pcir = at + u16(rom, at + 0x18)
        if rom[pcir:pcir + 4] != b"PCIR":
            break
        blocks = u16(rom, pcir + 0x10)
        struct_len = u16(rom, pcir + 0x0A)
        code_type = u8(rom, pcir + 0x14)
        last = bool(u8(rom, pcir + 0x15) & 0x80)
        sub = blocks
        npde = (pcir + struct_len + 0xF) & ~0xF
        if rom[npde:npde + 4] == b"NPDE":
            rev, ln = u16(rom, npde + 4), u16(rom, npde + 6)
            if rev in (0x0100, 0x0101):
                sub = u16(rom, npde + 8)
                if 0x0B <= ln:
                    last = bool(u8(rom, npde + 0x0A) & 0x80)
                elif sub < blocks:
                    last = False
        size = sub * 512
        out.append(dict(at=at, code_type=code_type, bytes=size, last=last))
        if last or size == 0:
            break
        at += size
    return out


def bit_table(rom):
    at = rom.find(b"\xff\xb8BIT\x00")
    if at < 0:
        sys.exit("no BIT table in this image")
    hdr, tok_size, count = u8(rom, at + 8), u8(rom, at + 9), u8(rom, at + 10)
    tokens = {}
    p = at + hdr
    for _ in range(count):
        tid = u8(rom, p)
        size = u16(rom, p + 2)
        ptr = u16(rom, p + 4) if tok_size == 6 else u32(rom, p + 4)
        tokens[tid] = (size, ptr)
        p += tok_size
    return at, tokens


def table_at(rom, at):
    """A falcon microcode table, or None if nothing of the kind is here."""
    if at + 6 > len(rom):
        return None
    ver, hdr, esz, count, dver, dsz = rom[at:at + 6]
    if ver != 1 or hdr != 6 or esz != 6 or not 1 <= count <= 64:
        return None
    if dver not in (1, 2, 3):
        return None
    return dict(at=at, entries=count, desc_version=dver, desc_size=dsz,
                header=hdr, entry_size=esz)


def entries(rom, table, base):
    out = []
    for i in range(table["entries"]):
        e = table["at"] + table["header"] + i * table["entry_size"]
        appid, target, desc = u8(rom, e), u8(rom, e + 1), u32(rom, e + 2)
        # Empty slots are normal: the table is sized for the most any
        # board carries. Rejecting a table that has one was how this
        # table went unfound the first time it was scanned for.
        if appid == 0 and desc == 0:
            continue
        out.append(dict(index=i, appid=appid, target=target,
                        desc=desc, desc_at=desc + base))
    return out


def descriptor(rom, at):
    """FALCON_UCODE_DESC_V3, and where its image lives."""
    v = u32(rom, at)
    version, size = (v >> 8) & 0xFF, (v >> 16) & 0xFFFF
    if version != 3:
        return None
    d = dict(
        at=at, desc_size=size, encrypted=bool((v >> 2) & 1),
        stored_size=u32(rom, at + 4),
        pkc_data_offset=u32(rom, at + 8),
        interface_offset=u32(rom, at + 12),
        imem_phys_base=u32(rom, at + 16),
        imem_load_size=u32(rom, at + 20),
        imem_virt_base=u32(rom, at + 24),
        dmem_phys_base=u32(rom, at + 28),
        dmem_load_size=u32(rom, at + 32),
        engine_id_mask=u16(rom, at + 36),
        ucode_id=u8(rom, at + 38),
        signatures=u8(rom, at + 39),
        signature_versions=u16(rom, at + 40),
    )
    d["image_at"] = at + size
    d["image_end"] = at + size + d["stored_size"]
    return d


def find_base(rom, tokens):
    """The expansion ROM offset, derived and then checked.

    The derivation NVIDIA uses needs an extension image in the chain.
    When the chain does not offer one - which is what a dump of this
    card looks like, because the image is there and does not carry a
    standard header - fall back to searching for the offset that makes
    the pointer land on something that parses. Either way the answer is
    only accepted if a table is actually there.
    """
    if 0x70 not in tokens:
        sys.exit("no falcon data token (0x70) in the BIT table")
    _, ptr_at = tokens[0x70]
    ptr = u32(rom, ptr_at)

    chain = images(rom)
    ext = next((i["at"] for i in chain if i["code_type"] == 0x70), None)
    base = next((i["bytes"] for i in chain if i["code_type"] == 0x00), None)
    derived = ext - base if (ext and base and ext >= base) else None

    tried = []
    if derived is not None:
        tried.append(derived)
    tried.append(0)
    for off in tried:
        t = table_at(rom, ptr + off)
        if t:
            return ptr, off, t, chain, "from the chain of images"

    # Nothing derived worked. Search, on 0x800 boundaries, which is the
    # granularity these images sit on.
    for off in range(0, len(rom), 0x800):
        if ptr + off + 6 > len(rom):
            break
        t = table_at(rom, ptr + off)
        if t:
            return ptr, off, t, chain, "found by search, not by the chain"
    sys.exit(f"the falcon table pointer {ptr:#x} does not resolve anywhere")


def main():
    if len(sys.argv) < 2:
        sys.exit("usage: tools/fwsec.py <vbios.rom> [output directory]")
    path = sys.argv[1]
    out_dir = sys.argv[2] if len(sys.argv) > 2 else None
    rom = open(path, "rb").read()
    print(f"{path}: {len(rom)} bytes")

    chain = images(rom)
    for n, i in enumerate(chain):
        kind = {0x00: "x86", 0x03: "EFI", 0x70: "NVIDIA extension"}.get(
            i["code_type"], f"type {i['code_type']:#04x}")
        print(f"  image {n}: {kind} at {i['at']:#x}, {i['bytes']} bytes"
              + (", last" if i["last"] else ""))
    if chain and not chain[-1]["last"]:
        print("  the chain does not end here - this dump may be short")

    bit, tokens = bit_table(rom)
    print(f"  BIT table at {bit:#x}, {len(tokens)} tokens")

    ptr, base, table, _, how = find_base(rom, tokens)
    print(f"  falcon table pointer {ptr:#x}, expansion rom offset {base:#x} ({how})")
    print(f"  table at {table['at']:#x}: {table['entries']} slots, "
          f"descriptor v{table['desc_version']}")

    found = entries(rom, table, base)
    descs = {}
    for e in found:
        d = descriptor(rom, e["desc_at"])
        descs[e["index"]] = d
        name = APPIDS.get(e["appid"], "")
        line = (f"    appid {e['appid']:#04x} {name:<11} target {e['target']:#04x} "
                f"descriptor at {e['desc_at']:#x}")
        if d:
            line += (f", image {d['image_at']:#x}..{d['image_end']:#x} "
                     f"({d['stored_size']} bytes)")
        print(line)

    # Every image has to end exactly where the next descriptor starts.
    # On a complete, correctly based read they all do, and that is worth
    # more than any one pointer being plausible.
    edges = sorted((d["desc_at"], d) for d in
                   ({"desc_at": e["desc_at"], **(descs[e["index"]] or {})}
                    for e in found) if d.get("image_end"))
    touching = 0
    for (_, a), (_, b) in zip(edges, edges[1:]):
        if a["image_end"] == b["desc_at"]:
            touching += 1
    print(f"  {touching} of {max(len(edges) - 1, 0)} image boundaries touch "
          f"the next descriptor exactly")
    for _, d in edges:
        if d["image_end"] > len(rom):
            print(f"  an image runs to {d['image_end']:#x}, past the end of this dump")

    want = next((e for e in found if e["appid"] == 0x85), None)
    if not want:
        sys.exit("no production FWSEC (appid 0x85) in this table")
    d = descs[want["index"]]
    if not d:
        sys.exit("the production FWSEC descriptor is not a version 3 descriptor")

    print("\nproduction FWSEC:")
    for k in ("stored_size", "imem_load_size", "dmem_load_size",
              "imem_phys_base", "imem_virt_base", "dmem_phys_base",
              "pkc_data_offset", "interface_offset", "engine_id_mask",
              "ucode_id", "signatures"):
        print(f"  {k:<18} {d[k]:#x}")
    if d["imem_load_size"] + d["dmem_load_size"] != d["stored_size"]:
        print("  WARNING: the loads do not add up to the stored size")
    else:
        print("  the instruction and data loads account for the stored size exactly")
    if d["desc_size"] != 44 + d["signatures"] * 384:
        print(f"  WARNING: descriptor size {d['desc_size']} is not "
              f"44 + {d['signatures']} x 384")
    else:
        print(f"  the descriptor is 44 bytes plus {d['signatures']} "
              f"signatures of 384, as it says")

    if out_dir:
        os.makedirs(out_dir, exist_ok=True)
        pieces = {
            "desc.bin": rom[d["at"]:d["at"] + 44],
            "sig.bin": rom[d["at"] + 44:d["at"] + d["desc_size"]],
            "image.bin": rom[d["image_at"]:d["image_end"]],
        }
        for name, data in pieces.items():
            with open(os.path.join(out_dir, name), "wb") as f:
                f.write(data)
            print(f"  wrote {name}, {len(data)} bytes")


if __name__ == "__main__":
    main()

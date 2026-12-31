"""Stages the card's firmware onto the stick, under the names the kernel asks for.

The kernel reads eleven files through `fetch`, which looks in `FIRMWARE\\`
on the volume and then in its root. They are not named there the way they
are named here: `tools/fwsec.py` writes `image.bin`, `desc.bin` and
`sig.bin`, `tools/booter.py` writes `image_prod.bin` and its siblings, and
the kernel wants `FWSIMG.BIN`, `BTRIMG.BIN` and so on - 8.3 names, because
that is what it reads them with.

That rename used to be done by hand. Nothing recorded it, so when the
stick was wiped the mapping had to be reconstructed out of a boot log -
reading which image was 58,880 bytes to work out that `booter535` was the
right directory and `booter` was the 570 one. That is a bad way to find
out, and it is why this file exists.

Run it directly, or let `tools/stick.py` call it.

    tools/firmware.py D:/
"""
import os, shutil, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# What the kernel asks for -> where it actually is.
#
# The booter is the 535 one because that is the version in
# gsp.rs::DRIVER_VERSION, and a boot log confirms it: "the signed booter
# for 535.113.01 is 58880 bytes", which is the size of
# booter535/image_prod.bin exactly. firmware/booter is 60,928 and belongs
# to 570.
#
# Production signatures rather than debug. The images differ, the headers
# do not, and the signatures differ - so the choice is real, and a retail
# board takes the production set.
PIECES = {
    # FWSEC, pulled from the card's own ROM by tools/fwsec.py.
    "FWSIMG.BIN":   "firmware/fwsec/image.bin",
    "FWSDESC.BIN":  "firmware/fwsec/desc.bin",
    "FWSSIG.BIN":   "firmware/fwsec/sig.bin",
    # The signed booter for 535.113.01.
    "BTRIMG.BIN":   "firmware/booter535/image_prod.bin",
    "BTRHDR.BIN":   "firmware/booter535/header_prod.bin",
    "BTRSIG.BIN":   "firmware/booter535/sig_prod.bin",
    "BTRMETA.BIN":  "firmware/booter535/patch_meta.bin",
    "BTRLOC.BIN":   "firmware/booter535/patch_loc.bin",
    # GSP-RM itself, already staged under the names the kernel uses.
    "GSPIMAGE.BIN": "firmware/stage/GSPIMAGE.BIN",
    "GSPBOOT.BIN":  "firmware/stage/GSPBOOT.BIN",
    "GSPSIG.BIN":   "firmware/stage/GSPSIG.BIN",
}

# What the last hardware boot ran, recovered from runs/. Written here so a
# wiped stick does not take the sequence with it.
AUTORUN = (
    "# Run at the prompt by the shell, one command per line.\r\n"
    "# A program gets two minutes; `limit <seconds> PROGRAM` changes that.\r\n"
    "# One still running at its limit is reported thread by thread,\r\n"
    "# BOOT.LOG is written, and it is stopped - and the next line runs.\r\n"
    "# The log is also written every thirty seconds while one runs.\r\n"
    "# FWSEC carves the write-protected region, the booter brings the\r\n"
    "# processor up through it, and then GSP-RM itself. `booter` also\r\n"
    "# brings up the interrupt tree and tests it with the card's own\r\n"
    "# trigger register, before the firmware runs - which is the order\r\n"
    "# the working driver uses.\r\n"
    "# The network, once before anything touches the GPU and once after\r\n"
    "# the desktop is up: PuTTY's lookups failed on the laptop after the\r\n"
    "# desktop started while the boot's own checks before it passed, and\r\n"
    "# these two lines say whether the GPU work is what stops the card.\r\n"
    "dns github.com\r\n"
    "# The libraries Unity's player imports, every function called and\r\n"
    "# checked (the boot ran it once already; this is the same program\r\n"
    "# under the shell, where its lines are easy to find). Before the\r\n"
    "# GPU work, so nothing there can keep it from running.\r\n"
    "DLLTEST.EXE\r\n"
    "# Another thread's registers, exactly: suspended spinning, asleep in\r\n"
    "# a call and on another core, read and written with Get/Set-\r\n"
    "# ThreadContext, and a garbage collector's stop-the-world of eight\r\n"
    "# threads a thousand times - on real cores, not the emulator's.\r\n"
    "CTXTEST.EXE\r\n"
    "# Files changed the ways a Windows program changes them, on this\r\n"
    "# stick: one handle reading and writing, offsets, SetEndOfFile,\r\n"
    "# share modes, rename over, a mapping that writes back, a Unity\r\n"
    "# player's log - and the stick's own flush. `stick` makes its large\r\n"
    "# file four megabytes rather than fifty. It cleans up after itself.\r\n"
    "FILETEST.EXE stick\r\n"
    "gpu fwsec 2\r\n"
    "# The ACPI tables, written back to this volume, BEFORE the GPU\r\n"
    "# work. The dump holds the USB stack\'s lock in long stretches\r\n"
    "# while it writes, which starves the mouse - and a desktop that\r\n"
    "# stutters the moment it appears reads as a broken desktop. On\r\n"
    "# the plain console nobody minds, and the desktop arrives after\r\n"
    "# it, finished. A dump is committed under acpi-2026-12-19, so\r\n"
    "# this is a re-dump rather than the only copy - worth keeping,\r\n"
    "# because it is the only exercise the bytecode interpreter gets\r\n"
    "# on real firmware.\r\n"
    "# (`acpi dump` used to run here. It writes dozens of files to the\r\n"
    "# stick, which on the 64 GB stick was a long stall with the mouse\r\n"
    "# starved; the tables are committed and the checks run the\r\n"
    "# firmware's bytecode anyway. Run it by hand when it is wanted.)\r\n"
    "# Lean by default: the demonstrations (the interrupt proof, the\r\n"
    "# dance, the ten-second living desktop) run under `gpu booter 0\r\n"
    "# full` when regression wants them; a plain boot goes straight\r\n"
    "# to the resident desktop, about fifteen seconds sooner.\r\n"
    "gpu booter 0\r\n"
    "gpu gsp\r\n"
    "# The resident desktop's witness: by now the compositor thread\r\n"
    "# has carried everything above inside its window. This blits a\r\n"
    "# red square into the console's shadow, waits a few frames, and\r\n"
    "# reads the glass back - recorded as a check.\r\n"
    "desktop\r\n"
    "dns github.com\r\n"
    "# The firmware conversation picked up after boot, while the\r\n"
    "# desktop runs: the first rung of programs using the card.\r\n"
    "gpu ask\r\n"
    "# The card's memory left after boot, as a heap that gives back.\r\n"
    "gpu memory\r\n"
    "# A second channel, built, proved, taken down - twice, so the\r\n"
    "# second run proves the first one gave everything back.\r\n"
    "gpu channel\r\n"
    "gpu channel\r\n"
    "# And a program using the card through the system call: its own\r\n"
    "# channel, memory both sides see, numbers the card writes there.\r\n"
    "GPUTEST.EXE\r\n"
    "# And what a program's channel can no longer do, each thing tried:\r\n"
    "# MEM_OP, the kernel's old fence page, its own ring page, the\r\n"
    "# privileged graphics context, memory freed under held work - each\r\n"
    "# with expected and got, the faults its own channel's alone.\r\n"
    "GPUSAFE.EXE\r\n"
    "# And one that draws with it: the boot's triangle, from a program,\r\n"
    "# into its own memory - then shown in a window for thirty seconds.\r\n"
    "GPUTRI.EXE\r\n"
    "# And a window the card draws directly, a turning triangle at the\r\n"
    "# panel's rate for ten seconds, then its frame rate.\r\n"
    "GPUSPIN.EXE\r\n"
    "# And again in mailbox mode: how fast the program's own loop goes\r\n"
    "# when no present waits for the compositor.\r\n"
    "GPUSPIN.EXE mailbox\r\n"
    "# And a Vulkan program, through Muninn's Vulkan driver: instance,\r\n"
    "# surface, device, swapchain, pipeline, a turning triangle.\r\n"
    "VKTRI.EXE\r\n"
    "# And a textured one: an image filled by the copy engine, two\r\n"
    "# samplers, two descriptor sets - nearest left, linear right.\r\n"
    "VKQUAD.EXE\r\n"
    "# And uniform buffers: two squares turning, each placed by a\r\n"
    "# matrix and tinted by a colour the program writes every frame.\r\n"
    "VKSPIN.EXE\r\n"
    "# And DXVK's own shaders, bound as DXVK binds them: a sampler\r\n"
    "# heap picked by push constant, an image alone, constant buffers.\r\n"
    "VKHEAP.EXE\r\n"
    "# And DXVK's shaders with control flow: an inlined call, an alpha\r\n"
    "# test as a predicated KILL, a fog loop - proved by readback.\r\n"
    "VKLIT.EXE\r\n"
    "# And Direct3D 11 once here as well, before any depth or compute\r\n"
    "# program has run: if this one draws and the one after VKCOMPUT\r\n"
    "# does not, what breaks it is left behind by those, not D3D itself.\r\n"
    "D3DTEST.EXE\r\n"
    "# And depth and stencil: four depth formats, each through five\r\n"
    "# passes read back - order, writes, stencil, clamp - wanted vs got.\r\n"
    "VKDEPTH.EXE\r\n"
    "# And compute: a shared-memory reduction with atomics over storage\r\n"
    "# buffers checked against their ranges, then a palette a compute\r\n"
    "# shader writes and a pixel shader reads - wanted vs got.\r\n"
    "VKCOMPUT.EXE\r\n"
    "# And images: mipped, arrayed, cube, cube-array, 3D, BC1/BC4 and\r\n"
    "# depth textures sampled at chosen levels, layers and faces; a pass\r\n"
    "# into one level and layer; clears and copies of single slices -\r\n"
    "# each case wanted vs got.\r\n"
    "VKTEX.EXE\r\n"
    "# And texel buffers and storage images: typed buffer reads, stores and\r\n"
    "# every atomic; a storage image written at one level and layer, 3D,\r\n"
    "# image atomics, null descriptors - each case wanted vs got.\r\n"
    "VKTEXEL.EXE\r\n"
    "# And events, query pools and indirect commands: events set, reset\r\n"
    "# and waited for by the card and the host, timestamps, occlusion\r\n"
    "# counts read back and copied every way, indirect draws and\r\n"
    "# dispatches from host- and card-written arguments - wanted vs got.\r\n"
    "VKSYNC.EXE\r\n"
    "# And layers: a vertex shader and two geometry shaders choosing the\r\n"
    "# layer of 2D-array and cube targets, layered load-op clears, depth\r\n"
    "# and vkCmdClearAttachments - every layer read back, wanted vs got.\r\n"
    "VKLAYER.EXE\r\n"
    "# And several colour targets and blending: four targets of four\r\n"
    "# formats, write masks, every blend factor and op against values\r\n"
    "# worked out by hand, independent and dual-source blending, clears\r\n"
    "# per attachment, a layered MRT pass, the logic op - wanted vs got.\r\n"
    "VKBLEND.EXE\r\n"
    "# And render targets in the card's own memory, compressed when the\r\n"
    "# firmware allows it: cleared, drawn, blended, read, copied and their\r\n"
    "# memory used again, every texel compared. `gpu compress off` and a\r\n"
    "# second run compare the two; the times at the end say what it saves.\r\n"
    "VKPRESS.EXE\r\n"
    "# And four samples a pixel: a triangle with a slanted edge drawn into\r\n"
    "# four-sample colour and depth, resolved as the pass ends and by\r\n"
    "# vkCmdResolveImage, copied, each sample fetched by a pixel shader,\r\n"
    "# the depth resolved as sample zero - wanted vs got.\r\n"
    "VKMSAA.EXE\r\n"
    "# And a glyph atlas, as Chrome's text asks: R8 and R5G6B5 atlases\r\n"
    "# filled by odd rectangles from buffers and images, quads of shorts\r\n"
    "# sampled from them and blended, the two-colour blend of LCD text,\r\n"
    "# R8 masks drawn and resolved - every texel and pixel compared.\r\n"
    "VKATLAS.EXE\r\n"
    "# And Direct3D 11 through DXVK's d3d11.dll and dxgi.dll onto Muninn's\r\n"
    "# Vulkan driver: each step's HRESULT, then a textured square.\r\n"
    "D3DTEST.EXE\r\n"
    "# And the palette, which is the one place in the boot that uses\r\n"
    "# the escape sequences the console now parses - so a glance says\r\n"
    "# whether colour works.\r\n"
    "colours\r\n"
    "# No automatic poweroff while the desktop is being lived in:\r\n"
    "# type `poweroff` at the prompt when done - that is what takes\r\n"
    "# the desktop down cleanly, settles the firmware's account and\r\n"
    "# writes BOOT.LOG to this volume.\r\n"
)


def stage(stick, quiet=False):
    """Copy the firmware onto `stick`. Returns False if anything is missing."""
    missing = [src for src in PIECES.values()
               if not os.path.exists(os.path.join(ROOT, src))]
    if missing:
        print("firmware is not staged in this tree:")
        for m in missing:
            print(f"  {m}")
        print("run tools/fwsec.py on a ROM dump and tools/booter.py on the "
              "firmware headers first")
        return False

    out = os.path.join(stick, "FIRMWARE")
    os.makedirs(out, exist_ok=True)
    total = copied = 0
    for name, src in sorted(PIECES.items()):
        at = os.path.join(ROOT, src)
        to = os.path.join(out, name)
        size = os.path.getsize(at)
        total += size
        # Compared rather than copied blindly: GSPIMAGE.BIN is 36 MiB and
        # this runs on every stage.
        if os.path.exists(to) and os.path.getsize(to) == size and \
                open(to, "rb").read() == open(at, "rb").read():
            if not quiet:
                print(f"  {name:<14} already current, {size} bytes")
            continue
        shutil.copyfile(at, to)
        copied += 1
        print(f"  {name:<14} copied from {src}, {size} bytes")

    run = os.path.join(stick, "AUTORUN.TXT")
    want = AUTORUN.encode("ascii")
    if not os.path.exists(run) or open(run, "rb").read() != want:
        with open(run, "wb") as f:
            f.write(want)
        print(f"  {'AUTORUN.TXT':<14} written, {len(want)} bytes")

    print(f"  firmware: {copied} of {len(PIECES)} file(s) copied, "
          f"{total / (1 << 20):.1f} MiB in all")
    return True


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("usage: tools/firmware.py <stick>, e.g. tools/firmware.py D:/")
    sys.exit(0 if stage(sys.argv[1]) else 1)

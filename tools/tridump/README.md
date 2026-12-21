# tridump - the one-time Linux side-trip for Muninn's triangle

Muninn's step 12 needs two compiled SM86 shaders and a known-good method
stream to diff against. Both come from NVK (Mesa's open Vulkan driver)
running on the same GA106 this kernel drives. This folder is the whole
trip: boot Linux on the laptop, run one script, bring the stick back.

## What you need

- The laptop (the dump must come from its GPU through nouveau/NVK).
- A Linux that can see the GPU. **Fedora 40 or newer** is known-good
  (`cat /etc/fedora-release` says which one you have). A live USB is
  fine - nothing is installed to disk. Older than Fedora 40: flash a
  current live image instead; NVK was too young before that.
- Network, for a few packages.

## The trip

1. Boot the Linux. If it is a live stick, pick "Try", not "Install".
   Connect to Wi-Fi.
2. Plug in the Muninn stick. It mounts under
   `/run/media/<user>/MUNINN` (or shows up in Files - open it and
   note the path).
3. Open a terminal:
   ```
   cd /run/media/*/MUNINN/TRIDUMP
   sh run.sh
   ```
   It installs a few packages (sudo), compiles the two GLSL shaders to
   SPIR-V, builds the headless triangle program in /tmp, renders
   through NVK with every dump flag on, verifies its own pixels, and
   copies everything into `out/` on the stick.
4. Read the verdict it prints:
   - **TRIANGLE OK** and `wrote tri.vert.nvkbin` / `tri.frag.nvkbin`:
     done. Reboot to Windows, say the word.
   - **TRIANGLE OK** but no `.nvkbin` files and no `HDR[` hex in
     `out/tridump.stderr.log`: the method stream was captured but the
     shader bytes were not - run `sh mesa-build.sh` (20-60 min, builds
     a minimal debug NVK and reruns the capture through it).
   - **FATAL: no NVIDIA device**: nouveau didn't come up. Check
     `dmesg | grep -iE "nouveau|gsp"` and we go from there.
5. Reboot to Windows. Everything that matters is in `TRIDUMP/out/` on
   the stick.

## What comes back in out/

| file | what it is |
|---|---|
| `tridump.stderr.log` | **the gold**: NVK's complete method stream (`push_dump`), the shaders as assembly (`NAK_DEBUG=print`), and - on a debug Mesa - header+code hex (`NV50_PROG_DEBUG`) |
| `tridump.stdout.log` | device identification and the pixel verdict |
| `tri.vert.nvkbin`, `tri.frag.nvkbin` | the compiled shaders as NVK's binary blobs (parsed offline against the Mesa source) |
| `out.ppm` | the triangle itself, as a picture |
| `system.log` | kernel, distro, driver versions - needed to parse the blobs |
| `tri.*.spv` | the SPIR-V, for reproducibility |

Files tagged `-debugmesa` are the same capture rerun through the
locally built Mesa by `mesa-build.sh`.

## Why these shaders

`tri.vert` is a passthrough (one vec3 attribute to gl_Position),
`tri.frag` writes constant orange. Exactly the pair Muninn will run,
with nothing extra: no uniforms, no descriptors, no varyings - so the
captured stream contains no state Muninn does not need.

## Queued for the next trip: the pane chrome

`pane.vert` / `pane.frag` draw a whole skinned window frame - rounded
corners, soft shadow, title tint, focus accent - in one blended quad,
with every parameter riding as a vertex attribute because Muninn's
pipeline passes no uniforms. `run.sh` compiles them to SPIR-V already;
**capturing their SM86 bytes still needs a pane pipeline added to
`tridump.c`** (vertex layout: vec2, vec2, vec2, float, float, vec3,
float - stride 48 - plus a blended draw), the same shape as the quad
pipeline but with the extra attributes. Add that before the trip, or
the trip brings back SPIR-V and no `.nvkbin`.

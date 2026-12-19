# Capturing an mmiotrace of nouveau booting the GSP

What this is for: our driver gets the GSP firmware running, exchanges
messages with it both ways, and then stops at the first operation of
the program the firmware sends us — a poll on `NV_PGSP_FALCON_MAILBOX0`
waiting for bit 31, `LIBOS_INTERRUPT_PROCESSOR_SUSPENDED`, which never
arrives. The firmware has not crashed; its crash wayfinder is clear.
So it is parked waiting for something we do not do, and several boots
of narrowing by inference have not found what.

`mmiotrace` records every memory-mapped register read and write a
driver makes. nouveau boots this same firmware on this same silicon
successfully. A trace of it is not a hint about what the missing step
might be — it is the list, in order, with values.

**Nothing is installed and nothing on the internal disks is written.**
This runs entirely from a live USB and writes its output to RAM and
then to a second USB stick.

## Doing it with one stick

The procedure below assumes two USB sticks - one to boot Linux from,
one to carry the trace back. Ventoy collapses that into one: it
installs a bootloader plus a large writable data partition, boots ISO
and raw image files placed on that partition, and the partition stays
writable from inside the live session, so the trace can be written
straight back to the stick it booted from.

**Installing Ventoy erases the stick.** On this machine the Muninn
stick is a Windows installation USB with Muninn's UEFI loader dropped
in place of Windows' - `efi/boot/bootx64.efi`, with the original kept
beside it as `bootx64.efi.windows` - and 6.4 GB of Windows installer
in `sources/`. Muninn is reproducible from this repo; the Windows
installer is not, and rebuilding it means the Media Creation Tool and
a download.

1. Get **Ventoy** from ventoy.net, and a **Fedora Workstation Live**
   ISO. Any distro will do if its kernel is 6.9 or newer; Fedora's is
   well past that.
2. Run `Ventoy2Disk.exe`, choose the stick, Install. This erases it.
3. Copy onto the big Ventoy partition:
   - the Fedora ISO
   - `target/muninn-stick.img` from this repo, so the material to put
     Muninn back is on the stick itself
   A 2.5 GB ISO and a 257 MB image leave about 4.5 GB for the trace,
   which is several times what it needs.
4. Boot the stick, pick Fedora from the Ventoy menu, then follow the
   steps below - including the `modprobe.blacklist=nouveau` edit,
   which is the one that decides whether the capture is worth
   anything.
5. Write the trace to the Ventoy partition rather than to a second
   stick. In a Fedora live session it mounts at something like
   `/run/media/liveuser/Ventoy`; `lsblk -o NAME,SIZE,MOUNTPOINT` will
   say.

**Putting Muninn back afterwards.** This is written out here because
getting it wrong cost an evening.

`target/muninn-stick.img` is **not** a bootable Muninn stick. It is the
emulator's data volume, built by `tools/mkstick.py` as a deliberately
awkward FAT32 fixture, and `cargo run -p xtask run` rewrites it on every
emulator run. An earlier version of this file said it was the image that
puts Muninn back; it was flashed on that advice, and what came up was a
255 MB volume holding the emulator's own `BOOT.LOG` and no loader at
all.

The stick needs four things:

1. **A FAT32 volume.** Flashing `muninn-stick.img` happens to produce
   one of the right size, which is the only reason that step is not
   wasted.
2. **The UEFI loader at `EFI/BOOT/BOOTX64.EFI`.** It lives inside
   `target/muninn-uefi.img`, which `cargo run -p xtask` builds - a GPT
   disk with one FAT12 partition holding `efi/boot/bootx64.efi` and the
   kernel. Extract that one file; 168,448 bytes, a PE image.
3. **`tools/stick.py D:/`**, for the kernel, the programs and the
   libraries. It refuses if the build is not current, which is what you
   want.
4. **`tools/firmware.py`**, which `stick.py` now calls, for the eleven
   firmware files under `FIRMWARE\` and for `AUTORUN.TXT`.

The firmware is the part that was nearly lost. The kernel reads it under
8.3 names - `FWSIMG.BIN`, `BTRIMG.BIN`, `GSPIMAGE.BIN` and the rest -
which are not the names anything in this tree writes, and the rename had
only ever been done by hand with nothing recording it. Reconstructing it
meant reading an old boot log to find that the signed booter was 58,880
bytes, which is the size of `firmware/booter535/image_prod.bin` and not
of `firmware/booter/image_prod.bin`. `tools/firmware.py` now holds that
mapping, with the reasoning next to it.

`AUTORUN.TXT` went the same way - four lines, on the stick only, and
recovered from the prompts echoed in `runs/20261218-162633-hardware.log`.
It is in `tools/firmware.py` now too.

Still gone, and only recoverable from the machine: `DSDT0.AML` and the
twenty `SSDT*.AML` files, which `acpi dump` writes back to whatever
volume it booted from. They are not needed for the GPU work, and
`tools/amlcheck` has nothing to chew on until they are re-dumped.

## Running it from a script instead

`tools/capture-trace.sh` does steps 2 through 10 below in one go, and
`tools/trace-stick-readme.txt` is the short version to copy onto the
stick as `READ-ME-FIRST.txt`. Copy the script onto the Ventoy partition
too, then in the live session:

```
sudo -i
bash /run/media/liveuser/Ventoy/capture-trace.sh
```

It refuses to start if nouveau is already loaded, which is the one
mistake that quietly ruins the capture; checks the kernel version and
that mmiotrace is compiled in; sizes the trace buffer against this
machine's RAM and cpu count rather than a flat number; and keeps a log
of its own run beside the trace, so a capture still completes if the
display drops when nouveau takes over the framebuffer.

It collects more than the three files the manual steps do - the kernel
command line, the loaded modules, nouveau's parameters, `/proc/iomem`,
`/proc/interrupts`, the full `lspci` for every device, and the
contents of the GSP firmware directory. None of it is needed to answer
today's question. It costs nothing to take while the machine is
already booted and sitting there.

### What it writes to, and what it will not

Everything it writes goes to the Ventoy partition on the USB stick, or
to `/tmp`, which in a live session is RAM.

A live session can auto-mount the computer's internal Windows
partitions, so the script will not accept a directory unless the disk
underneath it reports itself removable - it reads
`/sys/block/<disk>/removable` and refuses otherwise, with the message
saying why. There is no `dd`, `mkfs`, `fdisk`, `parted` or `wipefs`
anywhere in it. The only `mount` it performs is the Ventoy partition,
found by its label, plus debugfs. The only disk it touches is the
stick.

Installing Ventoy earlier is the one step that does erase something,
and it erases the USB stick only.

## What you need

- A Linux live USB with **kernel 6.9 or newer**. Ampere's GSP path was
  broken before 6.8 and fixed in 6.9. On **6.18 and newer** nouveau
  uses GSP by default; before that it is opt-in. Fedora Workstation
  Live is a good choice.
- That kernel must have been **built with `CONFIG_MMIOTRACE`**, which
  is not a given and is the one thing that cannot be fixed from inside
  the live session. Fedora's stock x86_64 kernel has it:
  `redhat/configs/fedora/generic/x86/CONFIG_MMIOTRACE` in kernel-ark
  reads `CONFIG_MMIOTRACE=y`, and no `debug/` or `x86_64/` file
  overrides it, so it applies to the ordinary kernel and not only to
  `kernel-debug`.

  Worth writing down because the searchable history says the opposite.
  Fedora turned the option on for x86 in March 2009 and then removed it
  from the non-debug configs that April, and a Fedora users thread from
  2014 still says "the standard fedora kernels aren't built with
  mmiotrace configured". Both were true when written. Neither is true
  now, and taking either at face value would have meant going looking
  for a different distribution for no reason.

  The check is one line on any running system:

  ```
  grep MMIOTRACE /boot/config-$(uname -r)
  ```
- A second USB stick with a few hundred megabytes free, to carry the
  trace back.

## The one thing that ruins the capture

`mmiotrace` only sees registers that are `ioremap`ped **while it is
already running**. nouveau normally loads during boot, so if you let
that happen the trace comes back nearly empty. nouveau has to be kept
out at boot and loaded by hand afterwards.

## Steps

**1. Boot the live USB with nouveau held back.** At the boot menu press
`e` to edit the kernel command line and add:

```
modprobe.blacklist=nouveau
```

The screen will still work — the firmware already set up a mode and the
kernel's simple framebuffer driver takes it over.

**2. Open a terminal and become root.**

```
sudo -i
```

**3. Check the tracer is in this kernel.** If this prints nothing,
stop — this live image cannot do the capture and another distro is
needed.

```
grep MMIOTRACE /boot/config-$(uname -r)
```

**4. Check the firmware this card needs is present.** nouveau cannot
boot the GSP without it.

```
ls /lib/firmware/nvidia/ga102/gsp/
```

**5. Confirm the card is there and note its addresses.**

```
lspci -nn | grep -i nvidia
lspci -vvv -s $(lspci -nn | grep -i 'VGA\|3D' | grep -i nvidia | cut -d' ' -f1) > /tmp/lspci.txt
```

**6. Start the tracer and begin streaming to RAM.**

```
mount -t debugfs none /sys/kernel/debug 2>/dev/null
cd /sys/kernel/debug/tracing
echo mmiotrace > current_tracer
cat trace_pipe > /tmp/gsp-trace.txt &
echo "about to load nouveau" > trace_marker
```

**7. Load nouveau, asking for the GSP path.** On 6.18 and newer the
option is already the default and passing it changes nothing; on 6.9
through 6.17 it is required.

```
modprobe nouveau config=NvGspRm=1
```

**8. Give it time, then look at what happened.**

```
sleep 20
dmesg | tail -40
```

You are looking for nouveau binding the card and **no** GSP timeout
errors. If dmesg shows GSP failing to boot, the trace is still worth
keeping but say so — a trace of a failed boot answers a different
question.

**9. Stop tracing and save everything.**

```
echo "nouveau loaded" > trace_marker
echo nop > current_tracer
kill %1
dmesg > /tmp/dmesg.txt
ls -la /tmp/gsp-trace.txt
```

**10. Copy the three files to the second USB stick.** Plug it in, find
where it mounted, and copy:

```
lsblk -o NAME,SIZE,MOUNTPOINT
cp /tmp/gsp-trace.txt /tmp/dmesg.txt /tmp/lspci.txt /run/media/*/*/
sync
```

## What comes back

Three files. `gsp-trace.txt` is the one that matters;
`dmesg.txt` says whether the boot actually succeeded, and `lspci.txt`
gives the BAR addresses needed to turn the trace's addresses into
register offsets.

`tools/mmiotrace.py` reads the trace and prints the register accesses
in order, as offsets into BAR0 with the block each one falls in — the
same naming our own boot log uses, so the two can be read side by side.

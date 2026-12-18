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

## What you need

- A Linux live USB with **kernel 6.9 or newer**. Ampere's GSP path was
  broken before 6.8 and fixed in 6.9. On **6.18 and newer** nouveau
  uses GSP by default; before that it is opt-in. Fedora Workstation
  Live is a good choice.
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

#!/bin/bash
# Capture an mmiotrace of nouveau booting the GSP firmware on this card.
#
# Run as root from a Linux live session that was booted with nouveau
# held back:  modprobe.blacklist=nouveau
#
# Writes everything it collects to the Ventoy partition it booted from,
# or to /tmp if that cannot be found.  Nothing on the internal disks is
# touched.

set -u

say()  { printf '\n=== %s\n' "$*"; }
note() { printf '    %s\n' "$*"; }
die()  { printf '\nSTOP: %s\n\n' "$*" >&2; exit 1; }

# True only if the given path sits on a disk the kernel calls removable.
# Used to keep every write on the USB stick and off the computer's own SSD.
#
# A loop device has to be followed to whatever backs it. Ventoy keeps the
# USB partition claimed through its own device-mapper node, so the only
# way to mount that partition is through a loop - and a loop device has no
# parent disk of its own, which made an earlier version of this check call
# the stick "fixed" and refuse to write to it.
removable() {
    local src back disk
    src="$(findmnt -no SOURCE --target "$1" 2>/dev/null)" || return 1
    [ -n "$src" ] || return 1

    if [ "${src#/dev/loop}" != "$src" ]; then
        back="$(losetup -nO BACK-FILE "$src" 2>/dev/null)"
        [ -n "$back" ] || return 1
        [ -b "$back" ] || return 1      # loop over a plain file, not a disk
        src="$back"
        note "$1 is on $src by way of a loop device"
    fi

    case "$src" in
        /dev/*) ;;
        *) return 1 ;;                  # tmpfs, overlay, anything not a disk
    esac
    disk="$(lsblk -no PKNAME "$src" 2>/dev/null | head -1)"
    [ -n "$disk" ] || disk="$(basename "$src" | sed 's/p\?[0-9]*$//')"
    [ -n "$disk" ] || return 1
    [ "$(cat "/sys/block/$disk/removable" 2>/dev/null || echo 0)" = 1 ]
}

[ "$(id -u)" = 0 ] || die "must run as root - try: sudo -i, then run this again"

# ---------------------------------------------------------------- output

say "finding somewhere to write the results"
OUT=""
VENTOY="$(blkid -L Ventoy 2>/dev/null || true)"
if [ -n "$VENTOY" ]; then
    note "Ventoy partition is $VENTOY"
    MP="$(lsblk -no MOUNTPOINT "$VENTOY" 2>/dev/null | head -1)"
    if [ -n "$MP" ]; then
        note "already mounted at $MP"
    else
        mkdir -p /mnt/trace
        if mount "$VENTOY" /mnt/trace 2>/dev/null; then
            MP=/mnt/trace
            note "mounted it at /mnt/trace"
        else
            # Ventoy holds the partition open, so a second claim on it is
            # refused outright. A loop device opens the same partition
            # without claiming it exclusively, and mounts.
            note "a direct mount was refused - the partition is held open"
            LOOP="$(losetup -f --show "$VENTOY" 2>/dev/null || true)"
            if [ -n "$LOOP" ] && mount "$LOOP" /mnt/trace 2>/dev/null; then
                MP=/mnt/trace
                note "mounted it at /mnt/trace through $LOOP"
            else
                note "could not mount it, by either route"
            fi
        fi
    fi
    [ -n "$MP" ] && [ -w "$MP" ] && OUT="$MP/gsp-trace"
fi

# Fall back to anything else already mounted - but only if it sits on a
# REMOVABLE disk. A live session can auto-mount the computer's internal
# Windows partitions, and this must never write to one of those.
if [ -z "$OUT" ]; then
    for d in /run/media/*/* /mnt/*; do
        [ -d "$d" ] && [ -w "$d" ] || continue
        case "$d" in /mnt/trace) continue ;; esac
        if removable "$d"; then
            OUT="$d/gsp-trace"
            note "using $d (removable)"
            break
        fi
        note "skipping $d - it is on a fixed disk, not a removable one"
    done
fi

if [ -z "$OUT" ]; then
    OUT=/tmp/gsp-trace
    note "NOTHING WRITABLE FOUND - writing to $OUT, which is RAM."
    note "Copy it off before shutting down or the capture is lost."
fi

# Check before creating anything. A wrong answer here must leave nothing
# behind on a disk we were told not to touch, so this cannot come after
# the mkdir - which is the mistake the first version of this script made.
case "$OUT" in
    /tmp/*) ;;                         # RAM in a live session, fine
    *) removable "$OUT" || removable "$(dirname "$OUT")" \
        || die "$OUT is on a fixed disk, not the USB stick.
     Refusing to write there. Nothing on the computer's own drive should
     be touched by this. Plug the Ventoy stick in and run this again." ;;
esac

mkdir -p "$OUT" || die "cannot create $OUT"
note "results go to $OUT"

# Keep our own log beside the trace, from here on. If nouveau takes over
# the framebuffer and the terminal goes with it, the script carries on and
# the log on the stick says what happened.
exec > >(tee -p -i "$OUT/capture-log.txt") 2>&1
trap '' PIPE

# ------------------------------------------------------------- preflight

say "checking this kernel can do it"
KVER="$(uname -r)"
note "kernel $KVER"
case "$KVER" in
    [0-5].*) die "kernel $KVER is far too old - the GSP path needs 6.9 or newer" ;;
    6.[0-8].*) die "kernel $KVER is older than 6.9 - nouveau's GSP path was broken before 6.9" ;;
esac

CFG=""
for c in "/boot/config-$KVER" /proc/config.gz; do
    [ -r "$c" ] && CFG="$c" && break
done
if [ -n "$CFG" ]; then
    if [ "$CFG" = /proc/config.gz ]; then HIT="$(zgrep MMIOTRACE "$CFG" || true)"
    else HIT="$(grep MMIOTRACE "$CFG" || true)"; fi
    if [ -z "$HIT" ]; then
        die "this kernel has no mmiotrace - another distro is needed"
    fi
    note "mmiotrace: $(printf '%s' "$HIT" | tr '\n' ' ')"
else
    note "no kernel config to check - carrying on, the tracer test below decides"
fi

say "checking nouveau is NOT loaded yet"
if lsmod | grep -q '^nouveau'; then
    die "nouveau is already loaded.  mmiotrace only sees registers that are
     mapped while it is running, so a trace taken now would be nearly
     empty.  Reboot and add  modprobe.blacklist=nouveau  to the kernel
     command line (press e at the boot menu), then run this again."
fi
note "not loaded - good"

say "checking the GSP firmware is present"
FWDIR=/lib/firmware/nvidia/ga102/gsp
if [ -d "$FWDIR" ]; then
    ls -la "$FWDIR" | tee "$OUT/firmware.txt"
else
    note "$FWDIR is missing - nouveau cannot boot the GSP without it."
    note "The trace will still be taken, but it will show a failed boot."
    ls -la /lib/firmware/nvidia/ 2>/dev/null > "$OUT/firmware.txt"
fi

say "looking at the card"
lspci -nn | grep -i nvidia | tee "$OUT/nvidia-devices.txt"
SLOT="$(lspci -nn | grep -iE 'VGA|3D controller' | grep -i nvidia | cut -d' ' -f1 | head -1)"
[ -n "$SLOT" ] || die "no NVIDIA display device found on the PCI bus"
note "using $SLOT"
lspci -vvv -s "$SLOT" > "$OUT/lspci.txt" 2>&1
note "BARs:"
grep -E 'Region [0-9]' "$OUT/lspci.txt" | sed 's/^/        /'

# ----------------------------------------------------------------- trace

say "starting the tracer"
TR=/sys/kernel/tracing
if [ ! -d "$TR/available_tracers" ] && [ ! -f "$TR/current_tracer" ]; then
    mount -t debugfs none /sys/kernel/debug 2>/dev/null || true
    TR=/sys/kernel/debug/tracing
fi
[ -f "$TR/current_tracer" ] || die "no tracing filesystem at /sys/kernel/tracing or $TR"
note "tracing filesystem: $TR"

grep -q mmiotrace "$TR/available_tracers" \
    || die "mmiotrace is not among this kernel's tracers: $(cat "$TR/available_tracers")"

# The buffer is per-cpu, so a flat number is a trap: 256 MB on a 16-thread
# machine asks for 4 GB.  We stream with trace_pipe anyway, so this only has
# to cover bursts.  Budget an eighth of RAM across all cpus, 16 MB each at
# most and 4 MB each at least.
CPUS="$(nproc 2>/dev/null || echo 4)"
RAMKB="$(awk '/^MemTotal:/{print $2}' /proc/meminfo 2>/dev/null || echo 4194304)"
PERCPU=$(( RAMKB / 8 / CPUS ))
[ "$PERCPU" -gt 16384 ] && PERCPU=16384
[ "$PERCPU" -lt 4096 ] && PERCPU=4096
note "$CPUS cpus, $(( RAMKB / 1024 )) MB of ram - asking for $PERCPU kb per cpu"
if echo "$PERCPU" > "$TR/buffer_size_kb" 2>/dev/null; then
    note "trace buffer: $(cat "$TR/buffer_size_kb") kb per cpu"
else
    note "could not enlarge the trace buffer - using the default"
fi

echo nop > "$TR/current_tracer"
echo > "$TR/trace"
echo mmiotrace > "$TR/current_tracer" || die "could not select mmiotrace"
note "tracer is now: $(cat "$TR/current_tracer")"

cat "$TR/trace_pipe" > "$OUT/gsp-trace.txt" &
PIPE=$!
sleep 1
echo "MUNINN about to load nouveau" > "$TR/trace_marker"

say "loading nouveau with the GSP path asked for"
modprobe nouveau config=NvGspRm=1 2>&1 | tee "$OUT/modprobe.txt"
RC=${PIPESTATUS[0]}
note "modprobe returned $RC"

say "giving it 30 seconds to boot the firmware"
for i in $(seq 30); do printf '.'; sleep 1; done; printf '\n'

echo "MUNINN nouveau settled" > "$TR/trace_marker"

say "stopping the tracer"
# Order matters. Setting the tracer back to nop while trace_pipe is
# still open fails with EBUSY - the first run printed "echo: write error:
# Device or resource busy" here - and it would also throw away whatever
# is still sitting in the buffer. Stop recording, let the reader drain,
# then close it, then release the tracer.
echo 0 > "$TR/tracing_on" 2>/dev/null || true
sleep 2
kill "$PIPE" 2>/dev/null
wait "$PIPE" 2>/dev/null
echo nop > "$TR/current_tracer" 2>/dev/null || true
echo 1 > "$TR/tracing_on" 2>/dev/null || true
note "trace is $(wc -l < "$OUT/gsp-trace.txt") lines, $(du -h "$OUT/gsp-trace.txt" | cut -f1)"

LOST="$(grep -c 'LOST' "$OUT/gsp-trace.txt" || true)"
[ "${LOST:-0}" != 0 ] && note "WARNING: $LOST lines mention lost events - the buffer overflowed"

# --------------------------------------------------------------- the rest

say "collecting everything else worth having"
dmesg > "$OUT/dmesg.txt"
uname -a > "$OUT/uname.txt"
cat /proc/cmdline > "$OUT/cmdline.txt"
lsmod > "$OUT/lsmod.txt"
lspci -nnvvv > "$OUT/lspci-all.txt" 2>&1
for p in /sys/module/nouveau/parameters/*; do
    [ -r "$p" ] && printf '%s = %s\n' "$(basename "$p")" "$(cat "$p" 2>/dev/null)"
done > "$OUT/nouveau-parameters.txt" 2>/dev/null
cp /proc/iomem "$OUT/iomem.txt" 2>/dev/null
cat /proc/interrupts > "$OUT/interrupts.txt" 2>/dev/null

say "did the firmware actually boot?"
grep -iE 'nouveau|gsp' "$OUT/dmesg.txt" | tail -40 | tee "$OUT/nouveau-dmesg.txt"
if grep -qiE 'gsp.*(timeout|fail|error)|failed to boot' "$OUT/nouveau-dmesg.txt"; then
    note ""
    note "dmesg mentions the GSP failing.  The trace is still worth keeping,"
    note "but it answers a different question - say so when handing it over."
elif grep -qi nouveau "$OUT/nouveau-dmesg.txt"; then
    note ""
    note "nouveau bound the card and said nothing about a GSP failure."
else
    note ""
    note "dmesg says nothing about nouveau at all - check modprobe.txt."
fi

sync
say "done"
note "everything is in $OUT"
ls -la "$OUT" | sed 's/^/        /'
note ""
note "If that path is under /tmp it is in RAM and will vanish on shutdown."

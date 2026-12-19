# nouveau booting the GSP on this card, 2026-12-18

A capture of nouveau booting the GSP firmware on the same GA106 this
project is driving, taken because our own driver gets the firmware
running and then stops at the first command the firmware will not read.
nouveau succeeds on this silicon, so a trace of it is not a hint about
the missing step - it is the list, in order, with values.

Taken from a Fedora 45 live session (kernel 7.2.11-300.fc45.x86_64) with
`modprobe.blacklist=nouveau` on the command line and the module loaded by
hand under `mmiotrace`, by `tools/capture-trace.sh`. Nothing was
installed and nothing on the internal disk was written.

## The capture

| | |
|---|---|
| register accesses | 1,125,216 |
| inside BAR0 (`0xfb000000`, 16 MiB) | 425,850 |
| writes / reads | 735,533 / 389,683 |
| mappings | 146 |
| markers | 2, bracketing the `modprobe` |
| GSP boot | **succeeded** - `RM version: 570.144`, VRAM sized, framebuffer up |

`gsp-trace.txt.gz` expands to 44.8 MB. `tools/mmiotrace.py` reads the
uncompressed file:

    gunzip -k trace-2026-12-18/gsp-trace.txt.gz
    python tools/mmiotrace.py trace-2026-12-18/gsp-trace.txt --summary
    python tools/mmiotrace.py trace-2026-12-18/gsp-trace.txt --around 0x110c00

The other files are the machine around it: `dmesg.txt` says the boot
succeeded, `lspci.txt` gives the BARs that turn addresses into offsets,
and the rest - `iomem`, `interrupts`, `lsmod`, nouveau's module
parameters, the firmware directory - cost nothing to take while the
machine was already sitting there.

## What it is good for, and what it is not

It answers register questions. The queues themselves live in system
memory, which `mmiotrace` does not see, so it cannot say what nouveau
put in them.

nouveau ran `gsp-570.144`; this driver runs `535.113.01`. Register
sequences compare across that gap. RPC struct layouts and function
numbers do not.

Findings are written up in `OBSERVED.md`, under "What an mmiotrace of
nouveau says". The short version: it confirms our doorbell is correct,
and it rules out the explanation we were chasing.

# Containers and guests (design, 2026-12-20)

Sean's idea: containers for other OSes, switchable on the fly. Two
tiers, very different costs.

## Tier 1: containers - a generalization, not an addition

Muninn already runs two userspace dialects on one kernel. A
container is a personality plus isolation: its own filesystem root
(an Alpine rootfs in a directory is a Linux container; a Windows
file tree likewise), its own process family, its own view of the
namespace. No second kernel, no VM boundary, no partitioned RAM.
Switching on the fly is the compositor giving each container a
workspace. Cost: a namespace layer over the VFS and process tree -
weeks-scale, after the compositor exists. (Subsumes the parked
Nix-flavoured isolation note in PLAN.md.)

## Tier 2: real foreign OSes - the hypervisor chapter

Actual Windows 11 or actual Arch, kernel and all, under Muninn:
AMD-V/SVM on this Ryzen, nested page tables, virtio disk/net.

**No reboots, ever - that is the charter (Sean, 2026-12-20).**
Guests are permanent residents: always running, scheduled like big
processes, idle vCPUs halted and costing nothing. Switching is the
page-flip machinery pointed at a guest's framebuffer plus input
routing - sub-second, both directions, everything stays alive.
Dual-boot is the disease this cures.

Honest resource edges: RAM is the one thing a parked guest keeps
(ballooning shrinks them under pressure; a resident Win11 squeezes
a 16 GB laptop and is trivial on the big build). The GPU's 3D
engine does not share - guests get a paravirtual display, fine for
apps and tools, not for native gaming; the game runs on Muninn
itself, which is the whole project.

Strategic value: the escape hatch for the compatibility long tail -
the one app that defeats the win32 floor runs in a real-Windows box
while Muninn remains the floor. A real multi-month chapter,
sensibly after the game milestone.

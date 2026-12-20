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

Actual Windows 11 or actual Ubuntu, kernel and all, under Muninn:
AMD-V/SVM on this Ryzen, nested page tables, virtio disk/net, and
the hard part - display and input handoff. "Switch on the fly" is
literally the page-flip machinery pointed at a guest's framebuffer.
Strategic value: the escape hatch for the compatibility long tail -
the one app that defeats the win32 floor runs in a real-Windows box
while Muninn remains the floor. A real multi-month chapter,
sensibly after the game milestone.

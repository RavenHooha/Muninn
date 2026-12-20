# Muninn's face - design notes, 2026-12-20

Begun the night the 3D engine first signed its name. A mockup from
that conversation sits beside this file; these are the decisions
worth keeping from it, and from the riff that led to it.

## The idea: the legible desktop

The kernel's voice - lowercase sentences, plain verdicts, nothing
hidden - is already a design language. The GUI grows from it. Most
desktops conceal the machine; Muninn's shows it, by glance, in prose.

## Decisions

- **Chrome is grayscale; only content gets colour.** The shell is
  ink. Saturation belongs to what the user is looking at, never to
  what frames it.
- **Tiling first, floating on demand.** Keyboard-driven tiles, no
  decorations to draw, fullscreen takeover for games. Also the
  cheapest compositor to build - the honest v1.
- **Tile titles are `role (truth)`.** What the user calls it, then
  what it really is: `editor (nvim)`, `game (mnm.exe - pe)`. The
  parenthetical is the legibility promise in six characters.
- **The verdict bar.** One strip: raven glyph, `muninn`, the build
  hash the boot log already prints, GPU frame time in ms, the last
  system event as a sentence with its time, the clock, and a history
  count. Events are prose, never bubbles.
- **History is architecture, not decoration.** Muninn means memory:
  the bar carries the tail, a summonable tile carries the scrollback,
  and the order is strictly append - a memory-themed OS with
  scrambled timestamps is self-parody.
- **One house, no badges.** PE and ELF windows look identical by
  default; the dialect shows in the legibility overlay (held hotkey),
  not as a daily border colour.
- **No icon grid, no mimicry.** One glyph in the whole shell.

## The road there

triangle -> textured quad -> two quads blended -> the console drawn
as a texture -> a compositor seed speaking the Wayland protocol
(adopt the contract, own the implementation - the FAT32 rule, one
layer up). Plus a USB mouse driver, which nobody remembers until it
is missing.

## Open questions

- When a game takes the screen: does Muninn vanish entirely, or keep
  one reachable thread back to the system?
- Is the boot log's narrated voice the UI's voice too, or does the
  desktop speak more plainly than the kernel?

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

## The face at rest (revised 2026-12-20)

The record is the memory, not the face. The default screen is a
wallpaper and terminal windows - calm, mostly empty, chrome thin and
grayscale, the wallpaper providing all the colour. The record is
summoned by a key when wanted and dismissed when not; events surface
as one quiet line on the now-line and then retreat into history.
Like the raven: it remembers everything and says nothing until asked.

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

## Taught words (settled 2026-12-20)

The shell learns vocabulary: `teach <word> <command...>` makes any
word a shortcut - `teach mnm run games/mnm.exe`, then `mnm` does it.
`words` lists everything taught and when; `forget <word>` takes one
back. Teaching and forgetting are events in the record, which is the
thematic lock: taught words are Muninn remembering how its user
speaks. Later, with the compositor, a word can summon an arrangement
of windows, not just a program - words as scenes.

Implementation notes: the in-session version fits the shell as it
stands. Persistence across boots waits on the known FAT write bug
(the two "files can be changed" FAILs every hardware verdict table
carries) - this feature is the reason to finally fix it.

## Focus (settled 2026-12-20)

A verb first, a window second. `focus <name>` declares what matters
now: that process's CPU priority rises, its GPU channel gets the
heavy timeslice on the runlist, and everything else yields -
background windows can drop to a crawl of frames without apology.
`focus` alone returns the system to even-handed.

The pane behind it manages processes and the GPU in one place:
every process with its dialect (pe/elf), measured CPU share, memory,
GPU channel state and frame time - measured numbers only, in the
house style; a performance claim without a measurement is not made.
Muninn owns both schedulers, so focus is real mechanism, not a
priority checkbox over someone else's kernel: runlist timeslices and
channel priority on the GPU side, scheduler weight on the CPU side,
and later the clock/power controls the firmware exposes.

Both land in the record: "focused on mnm. 14:02." is exactly the
kind of sentence the scrollback exists for.

## The prompt with a map (settled 2026-12-21)

Sean's diagnosis: the command line is right, but you work it blind -
where you are, what is around you, what a command will touch, all
invisible until after you act. The cure is a hybrid: the shell stays
primary, and beside it lives a map pane that always shows the
current context - parent chain, contents of here, processes when
you are in process-land, the record when you are in history. It
follows the shell; nobody manages it.

The Muninn-only part, possible because the shell is ours: the
command line is parsed live, and the map lights up what the command
would touch before Enter - a delete glows red on its target, a
glob brightens its matches, a taught word shows what it expands to.
Consequences shown one second before the act instead of one second
after: the verdict culture moved upstream of the verdict.

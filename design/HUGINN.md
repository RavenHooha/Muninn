# Huginn - the browser (design notes, 2026-12-20)

Odin's other raven: Muninn remembers, Huginn flies out and brings
back what it sees. Sean's charter, verbatim in spirit: the most
minimal browser ever made - literally a bar to enter addresses -
made useful by being radically moddable.

## The core

An address bar and a document. Nothing else ships: no tabs, no
bookmarks, no menus, no settings. The core's jobs, complete list:
fetch (Muninn's TLS/HTTP already works today - the `https` command
is the embryo), parse, lay out text, draw into a surface on the
compositor, and expose what it knows.

## Memory is the OS's job

Visited pages land in Muninn's record like every other event.
History is a query over the record, not a browser feature. The
browser named for thought gets remembering free from the OS named
for memory.

## Extensions are programs

The Acme/Plan 9 move: the browser exposes its state - address,
document structure, selection, fetch pipeline - as a
readable/writable surface over IPC, and extensions are ordinary
Muninn programs in any language. An ad-blocker filters fetches; a
bookmark keeper is a program and a file; tabs, if anyone wants
them, are somebody's window-manager extension. Taught words compose
from day one (`teach wiki huginn <url>`). When QuickJS is ported,
in-page scripting arrives as one more extension host, not a core
rewrite.

## Honest flags

- Minimal UI is not minimal engine: HTML parsing, text layout and
  fonts are irreducible even for a pure reader. That work is the
  browser ladder's rung 2, after the compositor exists.
- The modern web (JS apps, video) stays on the ported-engine path
  (Ladybird someday, or Linux Firefox on the personality). Huginn
  is for reading the honest web, and for being the browser Muninn
  deserves rather than the one the web demands.
- Precedent that this genre works: Ladybird began as one person's
  browser for their own from-scratch OS.

## Open questions

- The exact extension surface: a filesystem-like tree, a socket
  protocol, or the record itself as the bus?
- Rendering: text-first with images later, or images at rung one?
- How a page names an extension it wants (protocol handlers,
  content types) without growing a permission swamp.

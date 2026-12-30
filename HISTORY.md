# How operating systems got here, and where Muninn fits

Every piece of a modern operating system is there because something went
wrong without it. This is that story in five parts, in plain words, with
the place each idea has in Muninn.

## 1. No operating system at all (1940s-50s)

The first computers had none. You booked the machine by the hour, loaded
your program by hand, and had it to yourself. When you were done, the next
person started setting up, and a very expensive machine waited.

Around 1956, people at General Motors and North American Aviation wrote a
small program that stayed in memory and, when one job ended, loaded the
next. It is usually called the first operating system.

**In Muninn:** `AUTORUN.TXT`, a list of jobs run in order.

It had two problems. A job that got stuck held up everybody behind it, and
a job that crashed badly took the machine with it. Fixing those two is most
of what came next.

## 2. Sharing one computer (1960s)

At MIT, Fernando Corbató's team built CTSS, first shown in 1961. It gave
each person's program a short slice of time, in turns, so that everybody
seemed to have the machine to themselves. It took three ideas:

- **A timer that interrupts.** The hardware's clock hands control back to
  the operating system whatever the program is doing.
- **Walls between programs.** Each has its own memory. One that reaches
  outside it is ended, and the others go on.
- **Two levels of power.** The core of the system, the *kernel*, can do
  anything. A program cannot, and asks the kernel for what it needs. That
  is a *system call*.

**In Muninn:** all three, on every core. A program that crashes is ended.
A mistake in the kernel itself still stops the machine, because nothing is
above the kernel to catch it.

## 3. Unix (1969 and the 70s)

Multics was to be the successor to CTSS and do everything for everybody. It
was full of good ideas, late, and huge, and Bell Labs left it in 1969. Ken
Thompson, who worked there, moved his game *Space Travel* to a small
computer that was hardly used, and built the start of an operating system
around it in a few weeks. The name Unix is a joke on Multics.

- **Small tools that each do one thing**, put together.
- **Pipes**: what comes out of one program goes into the next.
- **An operating system in a language not tied to one machine.** Dennis
  Ritchie made C, and by 1973 most of Unix was written in it.

C lets a program write past the end of its own memory and says nothing.
A large share of security holes since come from that.

**In Muninn:** pipes, which Chromium's processes use to talk. And the
kernel is written in Rust, which was made to catch that kind of mistake
before the program ever runs.

## 4. DOS and Windows (1980s-2001)

IBM needed an operating system for its personal computer. Microsoft bought
one from a small company in Seattle, where Tim Paterson had called it QDOS,
for "Quick and Dirty Operating System". It had no walls and no levels of
power: any program could write over anything.

Windows began as a face on top of DOS, and to keep old programs working it
kept many of the holes. Windows NT, by Dave Cutler's team, was built anew
with real walls and came out in 1993. Windows XP brought it to everybody in
2001, and Windows 11 is the same line.

**In Muninn:** it runs Windows programs, so it answers their questions as
Windows would. "File not found" is error 2, as it was in DOS.

## 5. Linux, phones, and now

In 1991 Linus Torvalds, a student in Finland, wrote a free kernel in the
manner of Unix. It runs most of the internet, and Android. Since then the
work has changed in three ways:

- **More cores.** The kernel runs on all of them at once, and has to keep
  them from tripping over each other.
- **The graphics card is a computer of its own**, with its own memory,
  processors, and a small operating system.
- **Programs are not trusted.** Phones ask before an app uses the camera.
  Browsers are split into pieces with few rights each.

**In Muninn:** it runs on every core and drives the graphics card itself,
with the card's signed firmware carried as it comes. Chromium runs split
into pieces, and locking those pieces down is still to be done.

## On one page

| Idea | When | In Muninn |
|---|---|---|
| Run a list of jobs | 1956 | `AUTORUN.TXT` |
| Timer, walls, kernel | 1961 | every core, every program |
| Pipes | 1970s | Chromium's processes |
| Windows' answers | 1993 | the Windows libraries |
| Many cores | 2000s | the scheduler |
| Pieces with few rights | 2008 on | not yet |

`ARCHITECTURE.md` has the same things in detail.

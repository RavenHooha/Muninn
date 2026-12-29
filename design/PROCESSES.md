# Programs that start programs, and the handles they share (2026-12-29)

Chromium is several programs: a browser, one for the card, one for the
network, one for each site. They are started with `CreateProcessW`, talk
over named pipes, and pass each other handles - shared memory, events,
pipes, files, processes. A Unity game starts `UnityCrashHandler64.exe`
beside itself. This is the plan for doing that as Windows does.

Lines are of main at 3e2b4ad. **[probe]** is something to ask the real
Windows before writing the code that depends on it.

## What there is, and what is wrong with it

- `CreateProcessW` narrows its line to the ANSI page, which the kernel
  reads as UTF-8; a line stops at 4096 bytes; the environment, the
  directory, the flags and the attribute list are ignored.
- A child is given its parent's whole table of sections and descriptors,
  whatever the inherit flags say.
- `DuplicateHandle` refuses any process but this one. Events, mutexes,
  semaphores, timers and completion ports are kernel32's own (sync.rs,
  iocp.rs) and nobody else's.
- A process is its first thread's number, which has eight bits to tell a
  slot's second use from its first. Its exit code is in the thread's slot
  and goes when the slot is used again.
- PIPETEST passed while its child said "the read failed": the parent did
  not look at the child's exit code.
- An event whose number is odd broke overlapped calls. The low bit of
  `hEvent` means "no packet to the port" on Windows, where handles are
  multiples of four. Muninn's were not.

## The model

**One table of handles in the kernel for each process**, by number:
object, access, and the two flags (inherit, protect). An object is a
file, a section, an end of a pipe, a socket, a process, a thread, a job,
or an event, mutex or semaphore that more than one process can reach.

**Numbers** keep the mark in the high byte that says what kind they are,
which kernel32 dispatches on, and count in fours below it. The low two
bits are ignored on the way in. An inherited handle has the same number
in the child.

**Events, mutexes and semaphores stay in the process until they are
shared.** A wait that is satisfied at once costs no system call now, and
games do little else. All of them in the kernel would cost one each time.
State in memory both processes can write would let either forge it, so a
handle with only the right to wait could not be held to it. So an object
is *promoted*: when it is first duplicated into another process, or
inherited, the kernel makes an object of its own from it, and the
process's own copy says "moved". A named one is the kernel's from the
start.

The kernel does the promoting, without the owner's help. Chromium's
browser takes handles out of a child by numbers the child sends it, and
the child may be doing anything at that moment. The tables in sync.rs
therefore move to pages the kernel gives the process and can reach
itself. What it reads there is the program's word, and is checked.

The object's state word decides every race. `MOVED` is a value it takes
once:

1. The kernel makes its object, locked, and swaps `MOVED` into the word.
   What came out is the state, and goes into the kernel's object, which is
   then unlocked.
2. It wakes whoever sleeps on the word. They look again, see `MOVED`, and
   wait in the kernel.
3. Every write to the word in kernel32 becomes a compare-and-exchange, so
   that none can put a state over `MOVED`. A mutex's owner and depth go in
   one 64-bit word, so they move together.
4. A slot stays `MOVED` until its last handle in the process closes, so
   its numbers stay good.

Completion ports and waitable timers are not shared: a duplicate into
another process is refused, and says so in the log.

**Rights.** A duplicate never has more than its source, but where the
object itself grants it, as sections do now. Taking a handle out of a
process or putting one in needs PROCESS_DUP_HANDLE on it. Opening a
process by its number goes through one function in the kernel,
`may_open(opener, target, access)`. It says yes to everything at first,
which is what Windows says between programs of one user, and is where a
sandbox will say no.

**Death.** A process's object outlives it, for its exit code and times.
Its handles close first, then it signals. A mutex it held is abandoned.

**Offline** follows a child from its creator, and from the parent named in
an attribute list if there is one: either being offline makes the child
offline.

## The kernel's calls

Errors are `vm::FAILED | code`, as `SYS_SECTION`'s are.

| No. | Call | What |
|---|---|---|
| 111 | create process | one record: image (UTF-8 path); line, environment, directory (UTF-16, with lengths); flags; three standard handles; handle list; parent; job list; title and lpReserved2; answers |
| 112 | handle | close, flags, set flags, duplicate, describe, same object, count |
| 113 | process | open, terminate, about, read memory, write memory, open thread, list |
| 114 | sync | create, open by name, signal, reset, try to take, last close of a promoted slot |
| 115 | wait | a list of words and handles, one sleep |
| 116 | job | create, assign, limits, about, is in, terminate |

112 takes over `SYS_UNSHARE`, `SYS_CLONE`, op 3 of `SYS_FCTL`, op 2 of
`SYS_SECTION` and op 12 of `SYS_PIPES`; 111 takes over `SYS_RUN`, and
`SYS_DESCRIPTOR` goes when msvcrt uses lpReserved2.

## The order

0. **Honest tests, and numbers in fours.** PIPETEST looks at its child.
   Sync, thread, console and port handles count in fours. Overlapped I/O
   is tested with several events at once.
1. **CreateProcess.** (a) The line whole and in Unicode, environment,
   startup record, suspended, in memory of the size it needs. (b) Exact
   inheritance, by the flag on the handle or by the list, with msvcrt's
   pipes and `_spawn` in the same step: busybox's pipelines rely on the
   kernel ignoring the flag (msvcrt/src/lib.rs:4044, 4130). (c) A current
   directory for each process.
2. **Process and thread objects**, `OpenProcess` that refuses numbers
   nobody has, `TerminateProcess`, another process's memory, real times.
   This is what the crash handler needs.
3. **Files, sections and pipes in the table**, and `DuplicateHandle`
   between processes, both ways. Sockets after the network's branch. No
   two tables are locked at once.
4. **Promotion and names.** Events and semaphores, then mutexes, then
   names. Held to a timing before and after, and to a run where one thread
   signals while another process duplicates.
5. **Jobs.**
6. **One wait for many objects**, instead of looking every millisecond.

Limits that will be met: 64 threads in a process, and 64 on a core.

## What leans on today's behaviour

| What | On | Where |
|---|---|---|
| busybox pipelines | descriptors copied whatever the flag | user.rs:3558; msvcrt:4044, 4130 |
| busybox's shell state (`--fs`) | sections copied whatever the flag | user.rs:3551; mem.rs `create_mapping` |
| busybox `waitpid` | `OpenProcess` of a child that has ended | kernel32 main.rs:2251 |
| GSPIPE | a pipe not marked reaches the child as its output | gspipe:244 |
| FILETEST | a file not marked given as a standard handle | filetest:636 |
| PIPETEST | the write end is the read end plus one | pipetest:184 |
| apitest | `OpenProcess(0x7777)` works | apitest handles.rs:425 |

## To ask Windows first **[probe]**

1. A handle not marked in the handle list; a list with bInheritHandles
   FALSE.
2. bInheritHandles FALSE and no standard handles given, the parent's own
   output a pipe: what the child writes to.
3. A standard handle given that is not marked: what `GetStdHandle` says
   there, and how a write fails.
4. `C:\a b\c.exe x` with no quotes; a directory that is not there; a line
   too long.
5. `OpenProcess` of an ended process, with a handle to it open and
   without.
6. Whether a dead process's pipe is broken by the time its handle signals.
7. A duplicate asking for more than its source has, of an event with no
   name.
8. DUPLICATE_CLOSE_SOURCE on another process's protected handle.
9. A process made suspended and terminated: its code.
10. What `UnityCrashHandler64.exe` is started with, and calls.

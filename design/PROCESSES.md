# Programs that start programs, and the handles they share (2026-12-29)

Chromium is several programs: a browser, one for the card, one for the
network, one for each site. They are started with `CreateProcessW`, talk
over named pipes, and pass each other handles - shared memory, events,
pipes, files, processes. A Unity game starts `UnityCrashHandler64.exe`
beside itself. This is the plan for doing that as Windows does.

Lines are of main at 3e2b4ad. What Windows itself does was asked first and
is at the end.

Done (2026-12-29): all six stages. Chromium's headless shell runs as several
programs and draws a page, which was the test of it (`CHROMIUM.md`).

- A program finds what it was started with where Windows puts it
  (`kernel/src/start.rs`), and kernel32's env.rs and process.rs read and
  change it there. apitest's `start` group holds them to Windows.
- A child has the handles its parent marked for it, or those in the list,
  and no others; `Given` in start.rs says which three are its standard
  ones. The flags of files, sections, pipes, sockets and the console are
  kept in the kernel, by process and number (`kernel/src/handles.rs`), and
  so is closing and duplicating them. apitest's `family` group starts a
  child and asks it what it has, on both systems.
- msvcrt keeps descriptors in a table of its own and tells a child of them
  in lpReserved2, as Microsoft's runtimes do (msvcrt/src/descriptors.rs).
  The kernel's table of descriptors is gone.
- A process and a thread are objects that outlive what they name
  (`kernel/src/life.rs`), by handles of the kernel's. A program ends with
  its last thread, not its first. apitest's `tasks` group.
- One sleep waits for any number of the kernel's handles and of words of
  the program's own at once (`kernel/src/wait.rs`, `SYS_WAIT`), which is
  stage 6. Locks, `WaitOnAddress` and the thread pool sleep by it too, for
  as long as there is nothing to do: each woke a thousand times a second to
  look before. A wait satisfied at once makes no call for an event, a
  semaphore, a mutex or a timer, and one for a process or a thread.
- `DuplicateHandle` works between processes, both ways, for everything
  the kernel keeps. The other process does not take part, so it may be
  suspended or not have run yet.
- Events, semaphores and mutexes are shared by moving them to the kernel,
  as the model below says, and have their names there
  (`kernel/src/signals.rs`, kernel32's sync.rs). apitest's `shared` group
  has two programs use each other's, and one that takes them from another
  while two of its threads pass a turn by them 12,000 times.
- What a handle on one of these allows is held to, and a mutex whose thread
  has ended is had with WAIT_ABANDONED.

- Jobs (`kernel/src/job.rs`, kernel32's jobs.rs), one inside another, by
  handle, by name and from the attribute list. Ending what is left when the
  last handle closes, the most processes there may be, and breaking away are
  held to. apitest's `jobs` group.

Not as on Windows, and known:

- A job's other limits - memory, time, priority, processors, what is on the
  screen - are kept and told, and not held to; the log says so where one is
  set. A job tells no completion port what happens in it: error 50.
- Writing a changed file mapping back to its file is done by kernel32 in
  the process that made the mapping. What another process writes through a
  section it was given reaches the file only if the maker still has its
  own view or handle when it is written back.
- kernel32 keeps, by number, the port that a file or a pipe completes to.
  If another process closes such a handle with DUPLICATE_CLOSE_SOURCE and
  the number is used again, the new handle has the old one's port.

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

**Each process's handles are its own, and the kernel's to keep**: object,
access, and the two flags (inherit, protect). An object is a file, a
section, an end of a pipe, a socket, a process, a thread, a job, or an
event, mutex or semaphore that more than one process can reach.

This was to be one table. Files, sections, pipes and sockets had one each
by then, with their own locks and with calls that find their object
straight from the number, so those stay, and `handles.rs` is what they have
in common: closing, the flags, duplicating, and what a child is given.
Everything newer goes in one table there. No two are locked at once.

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

A handle that came from another process is never in those tables, where the
program could give itself more rights by it. It is in the kernel's, under a
mark of its own. A child's inherited handle has its parent's number, so
there the child's table keeps the place and says that the kernel has it.

Taking all of several is done at one stroke for the kernel's own, after
the program's own have been taken. There is no call that gives back what a
wait took of something shared: a program that may only wait for an event
could set it with that.

A wait that sleeps holds what it waits for, because a program may take a
handle with DUPLICATE_CLOSE_SOURCE while another's thread sleeps on it. So
it stays in the kernel until there is news, and does not go back to its
program to look again. Two things end it besides: the thread being ended,
and its registers being set. A suspended thread takes nothing.

Completion ports and waitable timers are not shared: a duplicate into
another process is refused with error 50, and one that is marked for a
child is not given to it. The log says so in both cases. A timer's name is
its own process's too.

**Rights.** A duplicate has more than its source only where the object
itself grants it, as sections do now. Taking a handle out of a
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
| 111 | create process | one record: image (UTF-8 path); line, environment, directory, title, desktop (UTF-16, with lengths); lpReserved2; STARTUPINFO's numbers; three standard handles; flags; handle list, parent, job list |
| 112 | handle | close, flags, set flags, duplicate, describe, same object, count |
| 113 | process | open, terminate, about, path, read memory, write memory, suspend, resume, registers, pages, how soon a thread is to run (from 121 when sound was merged) |
| 114 | sync | create, open by name, signal, reset, try to take, take all, last close of a promoted slot |
| 115 | wait | a list of words and handles, one sleep |
| 116 | job | create, assign, limits, about, is in, terminate |

112 took over `SYS_UNSHARE`, `SYS_CLONE`, op 3 of `SYS_FCTL`, op 2 of
`SYS_SECTION` and op 12 of `SYS_PIPES`; 111 took over `SYS_RUN`.
`SYS_DESCRIPTOR` and `SYS_STD` went when msvcrt used lpReserved2.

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
| PIPETEST | the write end is the read end plus one | pipetest:184 |

## What Windows said

Asked of Windows 11 on 2026-12-29, with a child that wrote down what it
was given.

**Inheriting.**
- A handle in the list that is not marked for inheriting, one listed
  twice, one that is not a handle, or a list with bInheritHandles FALSE:
  error 87, and no process.
- With a list, only what is in it goes over, standard handles included.
- An inherited handle has the same number and is itself marked.
- A standard handle given but not inherited: the child's `GetStdHandle`
  still says the number, and writing to it fails with error 6. With
  bInheritHandles FALSE a child with a console gets the console instead,
  whatever was given and marked.
- A standard handle given as null is null in the child, but the console's
  where the child has a console of its own.
- The console's own three handles are marked for inheriting from the start.
- With nothing given and bInheritHandles FALSE, a parent's own output that
  is a pipe is not passed on by `CreateProcessW` to a child with a new
  console of its own (CREATE_NO_WINDOW). One that shares the parent's
  console was not asked about.

**Standard handles, where STARTUPINFO gives none.**
- A child on the same console, bInheritHandles FALSE: the parent's three
  are duplicated into it, marked or not, under new numbers, and keep
  their flags. TRUE: the
  parent's numbers, good only where they are marked.
- CREATE_NO_WINDOW or a new console: that console's. DETACHED_PROCESS:
  NULL.
- `GetStdHandle` with a number that is none of the three: -1 and error 6.
  Setting one to NULL and asking for it gives NULL.

**The rest of the record.**
- No STARTUPINFO, or no place for the answer: error 87. What `cb` says is
  not looked at.
- The child's title is the path of its file where none is given, its
  desktop `Winsta0\Default`.
- dwX to wShowWindow, and lpReserved2, go over as they are, whatever
  dwFlags says. `GetStartupInfo` gives the handles only where dwFlags has
  STARTF_USESTDHANDLES.

**The line.**
- 32,766 characters and the zero is the most; one more is error 206.
- `C:\a b\c.exe x` with no quotes finds `C:\a b\c.exe`. `.exe` is added
  where the name has no extension; a quoted file without one is found as it
  is. A quote never closed is closed at the end. Forward slashes will do.
- An empty line, or one that begins with a space: error 87. Not there: 2.
  A directory: 5. A file that is no program: 193.
- The application's name gets no `.exe` and is not looked for on the path.
- The parent's current directory is searched for a bare name, unless its
  environment has NoDefaultCurrentDirectoryInExePath.
- The child's directory given is not searched. Not there, or a file: 267.
- An ANSI environment is turned to Unicode. A given environment is all the
  child has.

**Duplicating.**
- A duplicate may have more than its source, named or not, where the
  object grants it. A new event of one's own grants everything.
- Both ways work with a process made suspended that has not run at all.
- Source 0, one that is not there, or a process handle that is none: 6. No
  PROCESS_DUP_HANDLE on it, or the process has ended: 5.
- -1 from another process is that process; -2 is error-free too.
- No place for the answer: it succeeds, and the handle is made.
- DUPLICATE_CLOSE_SOURCE with no target process closes the source, in
  another process as well. A protected source is duplicated and stays.
- The copy has neither flag, but inherit where that was asked for.

**Sockets and kinds.**
- A socket is marked for inheriting from the start, unless it was made with
  WSA_FLAG_NO_HANDLE_INHERIT. One from `accept` is as its listener was made,
  whatever the listener is marked since.
- `GetFileType` of an event, of a closed handle and of 0 is 0, with error 6.

**Ending.**
- A process made suspended ends when told to, with the code given.
- `OpenProcess` finds an ended process while someone has a handle to it;
  after that 87. Number 0: 87. The low two bits of a number are ignored.
  No access asked for: 5.
- Ending one that has ended: 5. Its code stays what it was.
- PROCESS_QUERY_LIMITED_INFORMATION gives the exit code but no waiting (5).
- Suspending a thread that has ended: 5. Resuming one: 0, and no error.
- Writing to another process's page that may only be read: 998, and the
  count is left as it was.
- A dead process's pipes are broken by the time its handle signals, 8 of 8.

**Events, semaphores and mutexes.**
- `Local\` in front of a name changes nothing, `Global\` is another place.
  Case matters. Any length. A backslash in the rest: 3; in front: 161;
  nothing after the prefix: 123.
- A name of another kind, sections among them: 6, made or opened.
- Opened for no access: 5. SYNCHRONIZE alone cannot set one (5), and
  EVENT_MODIFY_STATE alone cannot be waited on, by itself or among others.
  Letting a mutex go asks for no right.
- A mutex whose thread ended or was ended: WAIT_ABANDONED once, plus its
  place among several; for all of several, WAIT_ABANDONED.
- All of several with one of them twice: 87.
- A thread asleep on a handle that another process takes with
  DUPLICATE_CLOSE_SOURCE sleeps on, and is woken by what was taken.

- A thread suspended in a wait takes nothing: an event set meanwhile is
  there for others, and the thread waits on when it is resumed. Setting its
  registers ends the wait.

**Jobs.**
- A handle that may not put a process in it can still be asked about it.
- What a process in a job starts is in it, and in all around it.
- Told to end, a job is signalled, with nothing in it as well. The job
  around it is not.
- The last handle of one with KILL_ON_JOB_CLOSE: its processes end with 0.
- The basic limits, asked for, come with the flags of all; setting them
  leaves the extended ones.
- One process too many: starting it is refused with 1816, whether by one
  inside or into the job by its starter. Put in by handle, it is refused
  and goes on.
- CREATE_BREAKAWAY_FROM_JOB where the job does not allow it: 5.
- In the attribute list something that is no job: 6.
- A child with a console of its own brings that console's host into the job.

Still to ask: what `UnityCrashHandler64.exe` is started with, and calls.

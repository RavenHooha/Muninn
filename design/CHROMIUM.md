# Chromium on Muninn: what it asks for (2026-12-29)

Status: the headless shell (`chrome-headless-shell.exe`, 216 MiB, in
several processes, no sandbox, no card) runs in QEMU from start to end:
`--dump-dom about:blank` prints `<html><head></head><body></body></html>`
and it exits with 0, as it does on Windows. `--screenshot` of a page with
text, script, gradients, shadows and SVG gives the picture Windows gives,
but for the fonts, which are Muninn's, and a page over https is drawn too.
It starts five children for one page: for the card, the network, storage
and the pages. Everything it hands them goes over as on Windows
(`PROCESSES.md`), and all of them end with 0. JavaScript is compiled; with
`--single-process` that crashes, here and on Windows, and needs
`--js-flags=--jitless`. What it took to get there is under "What running it has found".

The survey below came first: the import tables of a Chrome 159 for
Windows (`chrome_elf.dll`, and `chrome.dll`, 304 MiB) were read with
`tools/importgaps.py`; nothing in them was changed.

**[seen]** is read from a file. **[inferred]** is what is known of
Chromium's design, to be settled by running it.

## Why

A browser is the program people need most, and it leans on the parts of
Windows a game does not: processes that talk to each other, text, and a
great many files. Monsters & Memories stays the main goal. Its startup
imports are all answered already (`importgaps.py` on `mnm.exe`,
`UnityPlayer.dll`, `GameAssembly.dll`, `baselib.dll`, `dstorage.dll`: only
three Direct3D 12 names, loaded on demand) **[seen]**.

## What is missing before the first instruction

680 names are missing in all, and all but 185 are in libraries loaded
only when used: Bluetooth, printing, USB, smart cards. The 185 **[seen]**:

| Library | Missing | What they are |
|---|---|---|
| kernel32 (chrome_elf) | 25 | nearly all also wanted by chrome.dll |
| ntdll (chrome_elf) | 7 | registry calls by their Nt names |
| kernel32 (chrome.dll) | 93 | job objects, named pipes, priorities, process lists, power requests, language |
| crypt32 | 21 | certificate stores, CryptProtectData |
| winmm | 20 | MIDI, all but two |
| ws2_32 | 11 | WSARecvFrom, WSASendTo, protocol lists |
| ntdll (chrome.dll) | 7 | as above, and NtQueryObject |
| DWrite.dll | 1 | DWriteCreateFactory: a library of its own, see below |

## What is more than a missing name

1. **DirectWrite.** Chromium on Windows finds its fonts through it: one
   export, with a family of COM interfaces behind it (factory, font
   collection, family, font, face, file loaders, glyph outlines). It has
   to be written here. This is the largest new piece. **[inferred]**
   Written the same day: `userland/dwrite`, from what Skia's and
   Chromium's sources ask of it, and tested against Microsoft's
   (`tools/dwritecheck`). Chromium itself has not run on it. The test
   disk has no fonts folder, so it needs one before text can appear.
2. **Processes.** Chromium runs a browser, a card process and one per
   site, joined by named pipes and shared sections, with handles passed
   between them. `--single-process --no-sandbox` puts it all in one for a
   first run; the real thing needs `CreateNamedPipeW`, handles duplicated
   into another process, and job objects. **[seen]** Done.
3. **Room.** A program image has a four-megabyte window (`PE_WINDOW`) and
   the headless shell is one large executable, so it has to be placed
   elsewhere. Libraries have a gigabyte (`PE_DLL_WINDOW`), enough. **[seen]**
4. **Threads.** Sixty-four at once (`PE_MAX_THREADS`, a mask in one
   word) **[seen]**. One process holding all of Chromium comes near it.
   **[inferred]**
5. **The sandbox.** Its launcher patches ntdll in the child it starts.
   `--no-sandbox` until Muninn's own isolation stands in for it, and no
   browsing of strangers' pages as an everyday thing before then.
   **[inferred]**

## The order

1. The headless shell (Chromium's engine with no window), one process, no
   sandbox, no card: `--dump-dom` of a local file.
2. The same with `--screenshot`: text and pictures drawn, which needs
   DirectWrite. Done, drawn by the processor
   (`--disable-software-rasterizer --disable-gpu-compositing`).
3. A page over https. Done.
4. Several processes. Done.
5. The window, the keyboard and mouse, the card.
6. Video, and its sound.

## What running it has found

In the order it was met, by the headless shell in QEMU (2026-12-29):

1. **The loader read 256 imports of one library and stopped**, without
   saying so. Chromium asks kernel32 for 354. The first call past the end
   jumped to the import's name.
2. **It needs message-only windows, on several threads.** user32 had eight
   windows, one queue and no thread of its own for a window. Its core is
   new: wm.rs, queue.rs and station.rs, held to 161 answers Windows gave.
3. **It splits its command line with shcore's `CommandLineToArgvW`**, by
   way of `api-ms-win-downlevel-shell32-l1-1-0`. Without it the program
   saw no arguments, so not `--no-sandbox`, and stopped at a check of its
   own.
4. **Its checks stop with `int3`**, which arrived as a general protection
   fault and was reported as a privileged instruction. It is a breakpoint
   now, and `int 0x29` ends a program with STATUS_STACK_BUFFER_OVERRUN.
5. **It loads libraries on first use and stops at the first name missing
   from one** (0xc06d007f), so a gap that no import table check at load
   would show ends it later. user32's were met first: suspend notices,
   event hooks, hot keys, the clipboard's listeners. They are written in
   clip.rs, notice.rs, points.rs and letters.rs, held to 79 answers from
   Windows.
6. **The ANSI code page was 437**, which is a console's, and letter case
   stopped at Z. Testing the clipboard showed both. The page is 1252 now,
   with 22 others by number, and case is Windows' own for every unit
   (`tools/mknls.py` asks it; codepage.rs, convert.rs; 52 answers).
7. **It starts OLE before anything else on its main thread**, and first
   loads every function it imports from oleaut32, used or not. ole32 now
   counts its initialisations for each thread as Windows does.
8. **It is told when the machine's address changes** (`NotifyAddrChange`),
   which here is a thread that looks once a second while somebody waits.
9. **Its shared memory depends on what a handle allows.** It makes a
   region with an empty access list, gives away a handle that reads, and
   checks that no handle that writes can be made from it. Handles on
   sections had no rights of their own. The kernel keeps them now
   (`SYS_SECTION`), and holds every view to them, so this will still be
   true between processes. `NtQuerySection` gives it a region's size; it
   calls that without looking whether it was found.
10. **It reads kernel32.dll's version from its file**, and stops if there
   is none. version.dll said it could not read any. It reads version
   resources now, held to Windows' own reader over 5,954 files, and
   Muninn's libraries have one (`tools/stamp.py`).

11. **It asks the screen how large its letters are** (`GetDC(NULL)`),
   which had no drawing context. gdi32 draws into bitmaps of its own now,
   compared with Windows' pixel by pixel.
12. **V8 describes the code it makes to the unwinder** in a table that
   grows (`RtlAddGrowableFunctionTable`), one for each region of code.
13. **It brings its own `vulkan-1.dll`**, Khronos' loader, which was found
   before Muninn's. DXVK, which is `dxgi.dll` here, took that one, and it
   asks `dxgi.dll` which cards there are: the page was printed, and then
   the program waited for itself. The driver is `winevulkan.dll` now,
   which DXVK looks for first for this very reason, and Muninn's
   `vulkan-1.dll` forwards to it. The loader read forwarded exports and
   never followed one; it does now, at load and in `GetProcAddress`.
14. **Vulkan offered a card where there was none**, and every start of it
   failed. The driver asks the kernel first and lists no device.
15. **A push onto a lock-free list never ended**: MISTAKES.md has it.
16. **It asks what type of thing a handle is** (`NtQueryObject`) before a
   child maps the memory its command line names, and stops if the answer is
   not "Section" (exe+0x5545b3). It was the last thing between the plan in
   `PROCESSES.md` and a page.
17. **Laying the program out took 1.2 s with interrupts off**, five times:
   the timer, the sound and other cores' shootdowns waited for all of it.
   The kernel lets others have the core each millisecond now
   (`thread::give_way`). It still takes 1.2 s in QEMU, half of it for
   clearing 230 MB that the file then covers, and each child has a copy of
   its own of what all of them only read.

Its copies of a read-only section's handle are refused with access denied,
and should be: it asks for writing to learn that it cannot have it.

Still to come for drawing with the card: ANGLE, its OpenGL over Direct3D,
compiles shaders with `D3DCompiler_47.dll`. Chrome ships that file and the
headless shell does not. It is Microsoft's, so it goes on the stick beside
the program and not in this repository.

16. **It plays** (design/SOUND.md): a page's oscillator comes out of the
    sound chip as it should, and its clock keeps time. It asks for
    `avrt.dll` as `%SystemRoot%\system32\avrt.dll`, so a path in there
    means Muninn's own library now.

What it asks for, does without and says so in its log: Media Foundation
(`mf.dll`), for decoding with the card, and a watch on `drivers\etc\hosts` in the system directory,
which is `C:\` here and has no such folder.

## The browser itself (2026-12-30)

`chrome.exe`, version 162, with its window. On the emulator, four
processors and 4 GB: a page of ours after about half a minute, and
Wikipedia's article on ravens over the internet, laid out and complete.

    chrome-win\chrome.exe --no-sandbox --no-first-run --user-data-dir=C:\chrome-data
        --in-process-gpu --disable-gpu https://en.wikipedia.org/wiki/Raven

It is eleven processes and more than two hundred threads. What stood in its
way, in the order it was met:

1. **Every process had its own `chrome.dll`,** 363 MB laid out and relocated
   afresh, and the machine ran out of memory. A library is laid out once now
   (`imgcache.rs`): a template in the kernel's frames, relocated for one
   base, that every process maps. Pages that are only read are the template's
   own. A page that can be written, or that holds imports, is copied when
   the library is mapped, and any other the moment `VirtualProtect` makes it
   writable - so there is no fault to take later. What one process writes
   there no other sees; APITEST starts another to be sure. A template nobody
   uses is kept, up to an eighth of memory in all, and goes when a file is
   changed or memory is short.
2. **Sixty-four threads on a core.** The rest were refused, which Chromium
   takes for having no memory. The slots come in blocks now, up to 512 a
   core. A block is never moved or freed, so a waker still walks them without
   a lock; finished ones at the end are let go of, or every wake would look
   through the most there ever were (`Threads::trim`).
3. **Sixty-four threads starting at once**, a table in kernel32. A thread's
   start is a record on the heap now.
4. **The crash handler** wants `NtSuspendProcess`, and `MiniDumpWriteDump`
   to be there, which says that it cannot.
5. **A black window.** Chromium draws from its graphics process onto the
   browser process' window. A window here is known to its own process alone,
   so `GetDC` said there is none. `--in-process-gpu` draws from the browser
   process.
6. **Labels twice the size.** Its tabs, address bar and bars are written
   in the font Windows says messages are in (`lfMessageFont` of
   `SPI_GETNONCLIENTMETRICS`): it makes that font, selects it into the
   screen's context, takes the name from `GetObject` and for the size
   `tmHeight - tmInternalLeading`. user32 named no face and no height, and
   gdi32 had one font, the console's, so the size was that font's cell.
   GDI draws with the machine's font files now and user32 answers what
   Windows answers, -12, with a face that is there: twelve pixels.

What is wrong still:

- **It hears neither keys nor the mouse.** A program is given characters and
  not keys going down and up, and no window is ever told that it has the
  focus or is active. A game needs the same.
- **Windows are one process' own.** They have to be the machine's, for the
  graphics process to have its own again, and for anything that looks for
  another program's window.
- `PEB->Ldr`, the list of libraries that crashpad reads from outside, is
  empty.

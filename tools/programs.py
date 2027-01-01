"""Every program and library a boot carries, in one place.

There were five copies of this list - xtask to build each piece, this
image packer to put it on the volume, the stick tool to copy it to the
USB stick, the artifact table to report how old each one is, and the
pre-commit hook to compile them. Adding a program meant remembering all
five, and the first time one was missed the program was built, reported
as current, and absent from the disk, which reads as the loader being
broken rather than the file being absent.

The hook now finds the crates by looking, and the two Python tools read
this. xtask keeps its own copy because it is Rust; that is one list to
keep in step rather than four.

Each entry: the crate under `userland`, its target triple (None where
the crate builds for the host), the file the build produces, and the
name it is known by on the volume.
"""

PROGRAMS = [
    ("nettest", "x86_64-pc-windows-msvc", "nettest.exe", "NETTEST.EXE"),
    # HTTPS the way the game does it: TLS in the program, crypt32
    # deciding whom to believe (userland/httpstest).
    ("httpstest", "x86_64-pc-windows-msvc", "httpstest.exe", "HTTPSTEST.EXE"),
    ("regtest", "x86_64-pc-windows-msvc", "regtest.exe", "REGTEST.EXE"),
    # A Windows binary built by a toolchain that has never heard of this
    # kernel.
    ("win", "x86_64-pc-windows-msvc", "winhello.exe", "WINHELLO.EXE"),
    ("realwin", None, "realwin.exe", "REALWIN.EXE"),
    # A Linux one, built by a toolchain that has never heard of this
    # kernel either - but which asks for nothing except system calls.
    ("linux", "x86_64-unknown-none", "linuxhello", "LINUX.ELF"),
    ("linuxnet", "x86_64-unknown-none", "linuxnet", "LINUXNET.ELF"),
    # And one built by a real Linux toolchain, which knows nothing of
    # this kernel and brings a whole C runtime with it.
    ("muslhello", "x86_64-unknown-linux-musl", "muslhello", "MUSL.ELF"),
    # A real DLL, whose export directory was laid out by MSVC rather
    # than by a tool of ours that agrees with our reader by
    # construction.
    ("testdll", "x86_64-pc-windows-msvc", "muninn.dll", "MUNINN.DLL"),
    # And the program that imports from it, whose import table names two
    # libraries rather than one.
    ("dlluser", "x86_64-pc-windows-msvc", "dlluser.exe", "DLLUSER.EXE"),
    # And one with two threads in it.
    ("threads", "x86_64-pc-windows-msvc", "threads.exe", "THREADS.EXE"),
    # And one whose threads each have state of their own - thread blocks,
    # TlsAlloc slots, implicit thread-local storage in the program and in
    # its libraries - and whose libraries must start in dependency order.
    # The library is on the volume twice, under two names: once imported
    # by the program, once loaded by it at run time, so that one source
    # makes two modules with an index each.
    ("tlsdll", "x86_64-pc-windows-msvc", "tlsdll.dll", "TLSDLL.DLL"),
    ("tlsdll", "x86_64-pc-windows-msvc", "tlsdll.dll", "TLSLATE.DLL"),
    # And a library of nothing but forwards to others, for dlltest.
    ("forwards", "x86_64-pc-windows-msvc", "forwards.dll", "FORWARDS.DLL"),
    ("tlstest", "x86_64-pc-windows-msvc", "tlstest.exe", "TLSTEST.EXE"),
    # And one that starts another program.
    ("launcher", "x86_64-pc-windows-msvc", "launcher.exe", "LAUNCHER.EXE"),
    # And one that opens the sound device and streams a tone into it,
    # which is the first program here to make a noise.
    ("beep", "x86_64-pc-windows-msvc", "beep.exe", "BEEP.EXE"),
    ("playtest", "x86_64-pc-windows-msvc", "playtest.exe", "PLAYTEST.EXE"),
    # And one that reads its command line and its input.
    ("args", "x86_64-pc-windows-msvc", "args.exe", "ARGS.EXE"),
    # And one that churns the heap harder than a bump allocator
    # survives, and asks the system for pages directly.
    ("heaptest", "x86_64-pc-windows-msvc", "heaptest.exe", "HEAPTEST.EXE"),
    # And one that checks the C runtime against the standard rather than
    # against itself.
    ("crttest", "x86_64-pc-windows-msvc", "crttest.exe", "CRTTEST.EXE"),
    # And one that does nothing but enumerate a directory, which is how
    # a failing directory search gets separated from the program that
    # was failing to do one.
    ("finddir", "x86_64-pc-windows-msvc", "finddir.exe", "FINDDIR.EXE"),
    # And one that makes a region of memory, starts a copy of itself, and
    # checks that what the copy wrote came back - which is only true if
    # both were looking at the same physical frames.
    ("shared", "x86_64-pc-windows-msvc", "shared.exe", "SHARED.EXE"),
    # And one that writes down a pipe in one process and reads it in
    # another.
    ("pipetest", "x86_64-pc-windows-msvc", "pipetest.exe", "PIPETEST.EXE"),
    # And one whose parent starts a copy of itself with a pipe as the
    # copy's standard output, and both check that GS still names their
    # own thread block after every call that can give up the core.
    ("gspipe", "x86_64-pc-windows-msvc", "gspipe.exe", "GSPIPE.EXE"),
    # And one that asks for its C runtime the way a binary built in the
    # last decade does - from ucrtbase and the api-ms-win-crt-* pieces
    # rather than from msvcrt by name.
    ("modern", "x86_64-pc-windows-msvc", "modern.exe", "MODERN.EXE"),
    # And one whose threads fight over critical sections, SRW locks and
    # condition variables, and count what got through - the locks DXVK
    # is built on, checked by arithmetic rather than by trust.
    ("synctest", "x86_64-pc-windows-msvc", "synctest.exe", "SYNCTEST.EXE"),
    # And one that stops answering on purpose - four threads stuck four
    # ways - so the hang report has a known answer to give and the end of
    # a process has every kind of thread to end; and the rest of a
    # thread's life: created suspended, suspended, closed, refused.
    ("hangtest", "x86_64-pc-windows-msvc", "hangtest.exe", "HANGTEST.EXE"),
    # And one that suspends threads and reads and writes their registers
    # - spinning, asleep in a call, on another core, eight at once a
    # thousand times - and checks every value exactly, because a garbage
    # collector scanning from a wrong stack pointer frees live objects.
    ("ctxtest", "x86_64-pc-windows-msvc", "ctxtest.exe", "CTXTEST.EXE"),
    # And one that fills every thread's YMM registers and checks every
    # byte through switches, GetThreadContext/SetThreadContext with
    # XSTATE, an exception handler and RtlRestoreContext - the state the
    # kernel saves now that it enables AVX.
    ("avxtest", "x86_64-pc-windows-msvc", "avxtest.exe", "AVXTEST.EXE"),
    # And one that puts a window on the screen with a pattern in it a
    # check can read back - the first program here to draw anything.
    ("windowtest", "x86_64-pc-windows-msvc", "windowtest.exe", "WINDOWT.EXE"),
    # And one that puts up windows that are seen through - a frame
    # extended over all of one, layered ones with a picture, a weight and
    # a key - and a window that owns another, for the check that reads
    # every pixel of them back.
    ("glasstest", "x86_64-pc-windows-msvc", "glasstest.exe", "GLASST.EXE"),
    # And one that writes down every message the keyboard, the pointer
    # and the front bring a window, for the check that plays them.
    ("inputtest", "x86_64-pc-windows-msvc", "inputtest.exe", "INPUTT.EXE"),
    # And one that asks GDI to measure and draw, then reads the pixels
    # back to see whether it did - the half of the window story that is
    # arithmetic rather than a bitmap.
    ("gditest", "x86_64-pc-windows-msvc", "gditest.exe", "GDITEST.EXE"),
    # And one that builds a dialog template by hand, hands it to the
    # dialog manager, and asks the controls that come back whether
    # they are who the template said they were.
    ("dlgtest", "x86_64-pc-windows-msvc", "dlgtest.exe", "DLGTEST.EXE"),
    # And the file picker: the one window every program's "open" and
    # "save as" is, started by whichever library was asked for one.
    ("picker", "x86_64-pc-windows-msvc", "picker.exe", "PICKER.EXE"),
    # And one that asks for a file every way a Windows program can,
    # while the kernel's check plays the person choosing.
    ("pickertest", "x86_64-pc-windows-msvc", "pickertest.exe", "PICKT.EXE"),
    # And one that moves, copies, renames and deletes through the shell,
    # both ways a Windows program asks, and says what came of each.
    ("fileoptest", "x86_64-pc-windows-msvc", "fileoptest.exe", "FILEOPT.EXE"),
    # And the first program to use the graphics card: a channel of its
    # own, memory both sides see, and numbers the card writes into it.
    ("gputest", "x86_64-pc-windows-msvc", "gputest.exe", "GPUTEST.EXE"),
    # And what a program's channel must no longer do: privileged host
    # methods, the kernel's old fence page, the shared graphics context,
    # and memory freed under work still in flight - each one tried.
    ("gpusafe", "x86_64-pc-windows-msvc", "gpusafe.exe", "GPUSAFE.EXE"),
    # And the first to draw with it: a triangle into its own memory,
    # read back, then shown in a window.
    ("gputri", "x86_64-pc-windows-msvc", "gputri.exe", "GPUTRI.EXE"),
    # And one the card draws a window for directly, every frame, at the
    # panel's rate.
    ("gpuspin", "x86_64-pc-windows-msvc", "gpuspin.exe", "GPUSPIN.EXE"),
    # Muninn's Vulkan driver, the name every Vulkan program loads it
    # through, and a Vulkan program that knows nothing else.
    ("vulkan", "x86_64-pc-windows-msvc", "winevulkan.dll", "WINEVULKAN.DLL"),
    ("vulkan1", "x86_64-pc-windows-msvc", "vulkan_1.dll", "VULKAN-1.DLL"),
    ("vktri", "x86_64-pc-windows-msvc", "vktri.exe", "VKTRI.EXE"),
    ("vkquad", "x86_64-pc-windows-msvc", "vkquad.exe", "VKQUAD.EXE"),
    ("vkspin", "x86_64-pc-windows-msvc", "vkspin.exe", "VKSPIN.EXE"),
    ("vkheap", "x86_64-pc-windows-msvc", "vkheap.exe", "VKHEAP.EXE"),
    ("vklit", "x86_64-pc-windows-msvc", "vklit.exe", "VKLIT.EXE"),
    ("vkdepth", "x86_64-pc-windows-msvc", "vkdepth.exe", "VKDEPTH.EXE"),
    ("vkcompute", "x86_64-pc-windows-msvc", "vkcompute.exe", "VKCOMPUT.EXE"),
    ("vktex", "x86_64-pc-windows-msvc", "vktex.exe", "VKTEX.EXE"),
    ("vktexel", "x86_64-pc-windows-msvc", "vktexel.exe", "VKTEXEL.EXE"),
    ("vksync", "x86_64-pc-windows-msvc", "vksync.exe", "VKSYNC.EXE"),
    ("vklayer", "x86_64-pc-windows-msvc", "vklayer.exe", "VKLAYER.EXE"),
    ("vkblend", "x86_64-pc-windows-msvc", "vkblend.exe", "VKBLEND.EXE"),
    ("vkpress", "x86_64-pc-windows-msvc", "vkpress.exe", "VKPRESS.EXE"),
    ("vkmsaa", "x86_64-pc-windows-msvc", "vkmsaa.exe", "VKMSAA.EXE"),
    ("vkatlas", "x86_64-pc-windows-msvc", "vkatlas.exe", "VKATLAS.EXE"),
    # And one that faults four calls deep on purpose, so the stack walk
    # has something with a known shape to walk.
    ("faulter", "x86_64-pc-windows-msvc", "faulter.exe", "FAULTER.EXE"),
    # And one that imports by ordinal, imports a function nobody
    # provides and calls it, and uses what DXVK looks up at start.
    ("imptest", "x86_64-pc-windows-msvc", "imptest.exe", "IMPTEST.EXE"),
    # And one that makes, finds, reads, renames and deletes a file with a
    # 200-character name four directories down a `\\?\` path over 400
    # characters long, through names in three alphabets.
    ("pathtest", "x86_64-pc-windows-msvc", "pathtest.exe", "PATHTEST.EXE"),
    # And one that calls what a Unity player imports and Muninn lacked -
    # time, versions, locale, lists, timers, windows, DPI, keys - and
    # checks each answer against one worked out by hand, or that the
    # refusal is the documented one.
    ("apitest", "x86_64-pc-windows-msvc", "apitest.exe", "APITEST.EXE"),
    # And one that changes files the ways a Windows program does - one
    # handle reading and writing, offsets, SetEndOfFile, share modes,
    # rename over, a mapping that writes back, a large file at random
    # offsets, and a Unity player's log opened as its runtime opens it.
    ("filetest", "x86_64-pc-windows-msvc", "filetest.exe", "FILETEST.EXE"),
    # And one that loads each of those libraries and calls every function
    # in them, checking what comes back.
    ("dlltest", "x86_64-pc-windows-msvc", "dlltest.exe", "DLLTEST.EXE"),
    # And one that asks Winsock everything a browser relies on of its
    # sockets, between two of its own over 127.0.0.1.
    ("socktest", "x86_64-pc-windows-msvc", "socktest.exe", "SOCKTEST.EXE"),
    # And one that says how fast the network is.
    ("netspeed", "x86_64-pc-windows-msvc", "netspeed.exe", "NETSPEED.EXE"),
    # And one that says what a system call and a wake cost.
    ("sysbench", "x86_64-pc-windows-msvc", "sysbench.exe", "SYSBENCH.EXE"),
    # And one that uses DirectWrite as Skia does, on a font it makes
    # itself: glyphs, measurements, outlines and pixels, each known.
    ("dwtest", "x86_64-pc-windows-msvc", "dwtest.exe", "DWTEST.EXE"),
    # And one that reads the Windows drive through Win32: a large file at
    # an offset, every change refused write-protected, a library found
    # beside the program and one loaded by full path.
    ("winread", "x86_64-pc-windows-msvc", "winread.exe", "WINREAD.EXE"),
    # And one that reserves four gigabytes, commits, touches, protects,
    # walks the address space, churns the heap and maps files.
    ("memtest", "x86_64-pc-windows-msvc", "memtest.exe", "MEMTEST.EXE"),
]

# The one program that is not a cargo crate, because what it tests is
# something Rust cannot express: `__try`/`__except` is a Microsoft C
# extension, and the table the compiler emits for it is what
# `__C_specific_handler` reads. A hand-forged table would test this
# project's idea of the format rather than the compiler's.
#
# Built by `userland/trytest/build.sh`, which xtask runs.
C_PROGRAMS = [
    ("trytest", "trytest.exe", "TRYTEST.EXE"),
    ("throwtest", "throwtest.exe", "THROWTST.EXE"),
    ("throwtest", "throw4test.exe", "THROW4.EXE"),
    ("stltest", "stltest.exe", "STLTEST.EXE"),
    # C++ exceptions from GCC rather than the Microsoft compiler, across
    # a DLL, built the way DXVK is. Committed prebuilt in out/, because
    # not every machine has MinGW-w64 - see userland/gcctest/build.sh.
    ("gcctest", "gcctest.exe", "GCCTEST.EXE"),
    ("gcctest", "gccthrow.dll", "GCCTHROW.DLL"),
    # The Microsoft C++ runtime linked statically (/MT) into a DLL and a
    # program, so its own _CxxThrowException, __CxxFrameHandler4 and
    # longjmp run against the shim - GameAssembly.dll's arrangement.
    ("ehtest", "ehtest.exe", "EHTEST.EXE"),
    ("ehtest", "ehdll.dll", "EHDLL.DLL"),
    # Direct3D 11 through DXVK (tools/dxvk/fetch.py puts DXVK's
    # D3D11.DLL and DXGI.DLL beside it) onto WINEVULKAN.DLL.
    ("d3dtest", "d3dtest.exe", "D3DTEST.EXE"),
]


def c_built_path(root, crate, built):
    import os
    return os.path.join(root, "userland", crate, "out", built)


# The libraries, which are built the same way and are not programs: the
# loader finds them by name when something imports from them.
LIBRARIES = [
    ("msvcrt", "x86_64-pc-windows-msvc", "msvcrt.dll", "MSVCRT.DLL"),
    ("advapi32", "x86_64-pc-windows-msvc", "advapi32.dll", "ADVAPI32.DLL"),
    ("user32", "x86_64-pc-windows-msvc", "user32.dll", "USER32.DLL"),
    ("gdi32", "x86_64-pc-windows-msvc", "gdi32.dll", "GDI32.DLL"),
    ("ws2_32", "x86_64-pc-windows-msvc", "ws2_32.dll", "WS2_32.DLL"),
    # Four libraries a real Windows program names and this machine has
    # nothing behind: input methods, COM, the shell and the common
    # dialogs. Each answers with a state that is true here rather than
    # with a failure - see the files themselves.
    ("imm32", "x86_64-pc-windows-msvc", "imm32.dll", "IMM32.DLL"),
    ("comctl32", "x86_64-pc-windows-msvc", "comctl32.dll", "COMCTL32.DLL"),
    # A spooler with no printers, under the name Windows gives it.
    ("winspool", "x86_64-pc-windows-msvc", "winspool.dll", "WINSPOOL.DRV"),
    ("ole32", "x86_64-pc-windows-msvc", "ole32.dll", "OLE32.DLL"),
    ("shell32", "x86_64-pc-windows-msvc", "shell32.dll", "SHELL32.DLL"),
    ("comdlg32", "x86_64-pc-windows-msvc", "comdlg32.dll",
     "COMDLG32.DLL"),
    # What DXVK imports from the device installer and the version
    # library: an empty device class, and version resources refused.
    ("setupapi", "x86_64-pc-windows-msvc", "setupapi.dll", "SETUPAPI.DLL"),
    ("version", "x86_64-pc-windows-msvc", "version.dll", "VERSION.DLL"),
    # What Unity's player imports from libraries this system did not have
    # (2026-12-23): the multimedia timer, HID, UI Automation, OLE
    # Automation, certificates, WGL, WinHTTP, the IP helper, DWM, the
    # shell's helpers, random bytes, scaling, SSPI, and the Windows
    # Runtime's strings and activation. Each answers with what is true
    # here - see the files themselves. UIAutomationCore.dll is the one
    # name that is not 8.3; tools/mkfat32.py gives it a long name.
    ("winmm", "x86_64-pc-windows-msvc", "winmm.dll", "WINMM.DLL"),
    ("hid", "x86_64-pc-windows-msvc", "hid.dll", "HID.DLL"),
    ("uiautomationcore", "x86_64-pc-windows-msvc", "uiautomationcore.dll", "UIAutomationCore.dll"),
    ("oleaut32", "x86_64-pc-windows-msvc", "oleaut32.dll", "OLEAUT32.DLL"),
    ("crypt32", "x86_64-pc-windows-msvc", "crypt32.dll", "CRYPT32.DLL"),
    ("opengl32", "x86_64-pc-windows-msvc", "opengl32.dll", "OPENGL32.DLL"),
    ("winhttp", "x86_64-pc-windows-msvc", "winhttp.dll", "WINHTTP.DLL"),
    ("iphlpapi", "x86_64-pc-windows-msvc", "iphlpapi.dll", "IPHLPAPI.DLL"),
    ("dwmapi", "x86_64-pc-windows-msvc", "dwmapi.dll", "DWMAPI.DLL"),
    ("uxtheme", "x86_64-pc-windows-msvc", "uxtheme.dll", "UXTHEME.DLL"),
    # DirectWrite, for Chromium (2026-12-29): fonts, and glyphs drawn.
    ("dwrite", "x86_64-pc-windows-msvc", "dwrite.dll", "DWRITE.DLL"),
    ("shlwapi", "x86_64-pc-windows-msvc", "shlwapi.dll", "SHLWAPI.DLL"),
    ("bcrypt", "x86_64-pc-windows-msvc", "bcrypt.dll", "BCRYPT.DLL"),
    ("bcryptprimitives", "x86_64-pc-windows-msvc", "bcryptprimitives.dll", "BCRYPTPRIMITIVES.DLL"),
    ("userenv", "x86_64-pc-windows-msvc", "userenv.dll", "USERENV.DLL"),
    ("powrprof", "x86_64-pc-windows-msvc", "powrprof.dll", "POWRPROF.DLL"),
    ("propsys", "x86_64-pc-windows-msvc", "propsys.dll", "PROPSYS.DLL"),
    ("oleacc", "x86_64-pc-windows-msvc", "oleacc.dll", "OLEACC.DLL"),
    ("dxcore", "x86_64-pc-windows-msvc", "dxcore.dll", "DXCORE.DLL"),
    # Sound (2026-12-29): the devices and WASAPI, and the threads that play.
    ("mmdevapi", "x86_64-pc-windows-msvc", "mmdevapi.dll", "MMDEVAPI.DLL"),
    ("avrt", "x86_64-pc-windows-msvc", "avrt.dll", "AVRT.DLL"),
    # What VLC asks for by name as it starts (2026-12-31): UUIDs.
    ("rpcrt4", "x86_64-pc-windows-msvc", "rpcrt4.dll", "RPCRT4.DLL"),
    # And Winsock under its old name, which one of its plugins imports.
    ("wsock32", "x86_64-pc-windows-msvc", "wsock32.dll", "WSOCK32.DLL"),
    ("wtsapi32", "x86_64-pc-windows-msvc", "wtsapi32.dll", "WTSAPI32.DLL"),
    ("cfgmgr32", "x86_64-pc-windows-msvc", "cfgmgr32.dll", "CFGMGR32.DLL"),
    ("urlmon", "x86_64-pc-windows-msvc", "urlmon.dll", "URLMON.DLL"),
    ("dhcpcsvc", "x86_64-pc-windows-msvc", "dhcpcsvc.dll", "DHCPCSVC.DLL"),
    ("tbs", "x86_64-pc-windows-msvc", "tbs.dll", "TBS.DLL"),
    ("wevtapi", "x86_64-pc-windows-msvc", "wevtapi.dll", "WEVTAPI.DLL"),
    ("wintrust", "x86_64-pc-windows-msvc", "wintrust.dll", "WINTRUST.DLL"),
    ("netapi32", "x86_64-pc-windows-msvc", "netapi32.dll", "NETAPI32.DLL"),
    ("ncrypt", "x86_64-pc-windows-msvc", "ncrypt.dll", "NCRYPT.DLL"),
    ("winusb", "x86_64-pc-windows-msvc", "winusb.dll", "WINUSB.DLL"),
    ("pdh", "x86_64-pc-windows-msvc", "pdh.dll", "PDH.DLL"),
    ("bthprops", "x86_64-pc-windows-msvc", "bthprops.dll", "BTHPROPS.CPL"),
    ("shcore", "x86_64-pc-windows-msvc", "shcore.dll", "SHCORE.DLL"),
    ("secur32", "x86_64-pc-windows-msvc", "secur32.dll", "SECUR32.DLL"),
    ("combase", "x86_64-pc-windows-msvc", "combase.dll", "COMBASE.DLL"),
    # Symbols from export tables and stack walks for IL2CPP's and the
    # player's crash traces, and the process-status names that on Windows
    # forward to kernel32's K32 functions.
    ("dbghelp", "x86_64-pc-windows-msvc", "dbghelp.dll", "DBGHELP.DLL"),
    ("psapi", "x86_64-pc-windows-msvc", "psapi.dll", "PSAPI.DLL"),
    # XInput, under the three names a game looks for it by, each saying
    # that no controller is connected (userland/xinput1_4/src/xinput.rs).
    # Not 8.3 names; tools/mkfat32.py gives them long ones, spelled as
    # Windows' System32 spells them.
    ("xinput1_4", "x86_64-pc-windows-msvc", "xinput1_4.dll", "XInput1_4.dll"),
    ("xinput1_3", "x86_64-pc-windows-msvc", "xinput1_3.dll", "xinput1_3.dll"),
    ("xinput9_1_0", "x86_64-pc-windows-msvc", "xinput9_1_0.dll", "XInput9_1_0.dll"),
]


def built_path(root, crate, triple, built):
    """Where a crate's output lands, relative to the repository root."""
    parts = ["userland", crate, "target"]
    if triple:
        parts.append(triple)
    parts += ["release", built]
    import os
    return os.path.join(root, *parts)


# DXVK's configuration, read from `dxvk.conf` in the program's current
# directory - the root, on Muninn - by every program that runs Direct3D 11
# through it.
#
# By default DXVK makes an NVIDIA card claim to be AMD (vendor 0x1002),
# so that games do not take paths that need NVIDIA's own driver library,
# NVAPI, which Wine usually lacks. That is a spoof, and Muninn answers
# what a program asks truthfully - the game is told the card is the
# NVIDIA GA106 it is. NVAPI is not here: `nvapi64.dll` does not exist, and
# a program that loads it is told so, which is the truth and what NVIDIA's
# own loader already handles. `hideNvkGpu` too, so DXVK cannot hide the
# card under its rule for Mesa's NVIDIA driver either.
DXVK_CONF = (
    b"# Muninn: the GPU is reported as what it is (tools/programs.py).\r\n"
    b"dxgi.hideNvidiaGpu = False\r\n"
    b"dxgi.hideNvkGpu = False\r\n"
)

# What `HELLO.TXT` holds, in one place because two tools write it: the
# image packer and the stick tool. It was only in the packer, so the copy
# on the USB stick was whatever had been written there last - which was
# three evenings old and still said "Heka", and made a check that hashed
# it fail on hardware and pass in the emulator.
HELLO_TEXT = (
    b"Muninn read this off the disk.\n"
    b"Written by tools/mkfat32.py, read by kernel/src/fat.rs.\n"
)

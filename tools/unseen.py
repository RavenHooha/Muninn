"""Runs a program on the build machine's Windows on a desktop of its own that is never shown, and keeps
what it printed.

    python3 -I tools/unseen.py SECONDS OUT.txt PROGRAM [arguments...]

How Windows is asked what it answers when the question may bring a window up. A window the program opens
there is on no screen: the person at the machine sees their own desktop, and nothing switches to this one.
Nothing is typed or pressed anywhere. The program is given SECONDS and then stopped, with everything it
started, whatever it is doing.

    tools/unseen.py 60 out.txt userland/apitest/target/x86_64-pc-windows-msvc/release/apitest.exe only dialogs nowrite
    tools/unseen.py 90 out.txt userland/fileoptest/target/x86_64-pc-windows-msvc/release/fileoptest.exe windows

and, for the file dialogs themselves, with tools/pickdrive.py as the program.
"""
import ctypes, os, subprocess, sys, time
from ctypes import wintypes


class STARTUPINFOW(ctypes.Structure):
    _fields_ = [("cb", wintypes.DWORD), ("lpReserved", wintypes.LPWSTR), ("lpDesktop", wintypes.LPWSTR),
                ("lpTitle", wintypes.LPWSTR), ("dwX", wintypes.DWORD), ("dwY", wintypes.DWORD),
                ("dwXSize", wintypes.DWORD), ("dwYSize", wintypes.DWORD), ("dwXCountChars", wintypes.DWORD),
                ("dwYCountChars", wintypes.DWORD), ("dwFillAttribute", wintypes.DWORD), ("dwFlags", wintypes.DWORD),
                ("wShowWindow", wintypes.WORD), ("cbReserved2", wintypes.WORD), ("lpReserved2", ctypes.c_void_p),
                ("hStdInput", wintypes.HANDLE), ("hStdOutput", wintypes.HANDLE), ("hStdError", wintypes.HANDLE)]


class PROCESS_INFORMATION(ctypes.Structure):
    _fields_ = [("hProcess", wintypes.HANDLE), ("hThread", wintypes.HANDLE),
                ("dwProcessId", wintypes.DWORD), ("dwThreadId", wintypes.DWORD)]


def main():
    seconds, out, args = float(sys.argv[1]), sys.argv[2], sys.argv[3:]
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    name = "muninn-unseen-%d" % os.getpid()
    user32.CreateDesktopW.restype = wintypes.HANDLE
    user32.CreateDesktopW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR, ctypes.c_void_p, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p]
    desk = user32.CreateDesktopW(name, None, None, 0, 0x10000000, None)
    if not desk:
        raise OSError("no desktop: %d" % ctypes.get_last_error())
    si = STARTUPINFOW()
    si.cb = ctypes.sizeof(si)
    si.lpDesktop = "WinSta0\\" + name
    pi = PROCESS_INFORMATION()
    # Through cmd, so that what the program prints goes to the file. No console window: CREATE_NO_WINDOW.
    line = ctypes.create_unicode_buffer('cmd.exe /c "%s > "%s" 2>&1"' % (subprocess.list2cmdline(args), out))
    kernel32.CreateProcessW.argtypes = [wintypes.LPCWSTR, wintypes.LPWSTR, ctypes.c_void_p, ctypes.c_void_p, wintypes.BOOL,
                                        wintypes.DWORD, ctypes.c_void_p, wintypes.LPCWSTR, ctypes.c_void_p, ctypes.c_void_p]
    kernel32.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    try:
        if not kernel32.CreateProcessW(None, line, None, None, False, 0x08000000, None, None, ctypes.byref(si), ctypes.byref(pi)):
            raise OSError("it did not start: %d" % ctypes.get_last_error())
        ended = kernel32.WaitForSingleObject(pi.hProcess, int(seconds * 1000)) == 0
        if not ended:
            # It and what it started, by the number of the process this script made.
            subprocess.run(["taskkill", "/F", "/T", "/PID", str(pi.dwProcessId)], capture_output=True)
            print("stopped after %.0f seconds: it had not ended" % seconds)
        code = wintypes.DWORD()
        kernel32.GetExitCodeProcess(pi.hProcess, ctypes.byref(code))
        print("ended with", code.value if ended else "(stopped)")
        kernel32.CloseHandle(pi.hThread)
        kernel32.CloseHandle(pi.hProcess)
    finally:
        user32.CloseDesktop(wintypes.HANDLE(desk))


if __name__ == "__main__":
    main()

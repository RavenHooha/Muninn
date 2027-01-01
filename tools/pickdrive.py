"""Plays a person at Windows' own file dialogs for PICKT.EXE, by messages, on whatever desktop this runs on.

    python3 -I tools/unseen.py 200 out.txt PYTHON -I tools/pickdrive.py PICKERTEST.EXE LINES.txt LOG.txt

Started by tools/unseen.py, so on a desktop that is never shown: the dialogs PICKT.EXE asks Windows for come
up there, where nobody sees them, and are given a name and told OK or Cancel by window messages - nothing is
typed and no pointer moves. What PICKT.EXE prints for each dialog goes to LINES.txt, and is what
userland/pickertest expects of Muninn's picker for the same dialog; what this did, to LOG.txt.

It does at each dialog what the kernel's check does at Muninn's picker (kernel/src/pickcheck.rs), as nearly as
messages can: where that moves through the list, this puts the name in the box. Three dialogs are not the same
and their lines are not comparable: the two below that would bring up a box of Windows' own, and the folder,
which is chosen here by typing its name.
"""
import ctypes, subprocess, sys, time
from ctypes import wintypes

user32 = ctypes.WinDLL("user32", use_last_error=True)
WNDENUMPROC = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
user32.SendMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, ctypes.c_void_p]
user32.SendMessageW.restype = ctypes.c_ssize_t
user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, ctypes.c_void_p]
user32.GetParent.restype = wintypes.HWND
user32.GetParent.argtypes = [wintypes.HWND]
user32.GetWindow.restype = wintypes.HWND
user32.GetWindow.argtypes = [wintypes.HWND, wintypes.UINT]
user32.EnumChildWindows.argtypes = [wintypes.HWND, WNDENUMPROC, wintypes.LPARAM]
user32.IsWindow.argtypes = [wintypes.HWND]
user32.IsWindowVisible.argtypes = [wintypes.HWND]
user32.GetDlgItem.restype = wintypes.HWND
user32.GetDlgItem.argtypes = [wintypes.HWND, ctypes.c_int]

WM_SETTEXT, WM_COMMAND, WM_GETTEXT = 0x000C, 0x0111, 0x000D
log = None


def say(*words):
    log.write(" ".join(str(w) for w in words) + "\n")
    log.flush()


def class_of(h):
    b = ctypes.create_unicode_buffer(256)
    user32.GetClassNameW(h, b, 256)
    return b.value


def text_of(h):
    b = ctypes.create_unicode_buffer(512)
    user32.SendMessageW(h, WM_GETTEXT, 512, ctypes.cast(b, ctypes.c_void_p))
    return b.value


def dialogs(pid):
    """The dialog windows of the process that can be seen, in the order Windows lists them (the top one first)."""
    found = []

    def each(h, _):
        p = wintypes.DWORD()
        user32.GetWindowThreadProcessId(h, ctypes.byref(p))
        if p.value == pid and class_of(h) == "#32770" and user32.IsWindowVisible(h):
            found.append(h)
        return True

    user32.EnumWindows(WNDENUMPROC(each), 0)
    return found


def children(h):
    found = []

    def each(c, _):
        found.append(c)
        return True

    user32.EnumChildWindows(h, WNDENUMPROC(each), 0)
    return found


def name_box(dialog):
    """The box the file's name is typed in: the edit inside a combo box that is not the address bar's."""
    for c in children(dialog):
        if class_of(c) == "Edit" and class_of(user32.GetParent(c)) == "ComboBox":
            up = class_of(user32.GetParent(user32.GetParent(c)))
            if up in ("ComboBoxEx32", "FloatNotifySink"):
                return c
    for c in children(dialog):
        if class_of(c) == "Edit":
            return c
    return None


def wait_for(what, seconds, every=0.1):
    end = time.time() + seconds
    while time.time() < end:
        got = what()
        if got:
            return got
        time.sleep(every)
    return None


# Each dialog PICKT.EXE asks for, and what is done at it: a name put in the box, OK (1) or Cancel (2) sent to the
# dialog, or a button of the box that comes up over it pressed (1 OK, 6 Yes, 7 No).
STEPS = [
    ("open-pick", [("name", "alpha.txt"), ("ok",)]),
    ("open-cancel", [("cancel",)]),
    # (A name that is not there, and a file replaced, each bring up a box of Windows' own - which makes a sound on
    # this machine's speakers. Neither is asked for: the first is given a name that is there, the second cancelled.)
    ("open-typed", [("name", "gamma.log"), ("ok",)]),
    ("open-many", [("name", '"alpha.txt" "beta.txt"'), ("ok",)]),
    ("save-new", [("ok",)]),
    ("save-over", [("cancel",)]),
    ("save-small", [("name", "longname"), ("ok",)]),
    ("open-ansi", [("name", "alpha.txt"), ("ok",)]),
    ("open-mouse", [("name", "beta.txt"), ("ok",)]),
    ("com-open", [("name", "sub"), ("ok",), ("name", "inner.txt"), ("ok",)]),
    ("com-many", [("name", '"alpha.txt" "beta.txt"'), ("ok",)]),
    ("com-folder", [("name", "sub"), ("ok",)]),
    ("com-save", [("ok",)]),
    ("com-cancel", [("cancel",)]),
    ("com-refuse", [("name", "alpha.txt"), ("ok",), ("ok",)]),
    ("com-close", []),
]


def main():
    global log
    program, lines, logname = sys.argv[1], sys.argv[2], sys.argv[3]
    log = open(logname, "w", encoding="utf-8")
    out = open(lines, "wb")
    proc = subprocess.Popen([program, "windows"], stdout=out, stderr=subprocess.STDOUT)
    say("started", proc.pid)
    try:
        for n, (name, actions) in enumerate(STEPS):
            if not actions:
                say(name, ": nothing to do")
                continue
            dialog = wait_for(lambda: (dialogs(proc.pid) or [None])[0], 20)
            if not dialog:
                say(name, ": no dialog came up")
                break
            time.sleep(1.5)
            if n == 0 or name in ("com-open", "com-folder"):
                for c in children(dialog):
                    say("   child", hex(c), class_of(c), repr(text_of(c))[:40], "id", user32.GetDlgCtrlID(c),
                        "parent", class_of(user32.GetParent(c)))
            say(name, ": dialog", hex(dialog), repr(text_of(dialog)))
            for action in actions:
                if not user32.IsWindow(dialog):
                    say("  the dialog is gone before", action)
                    break
                if action[0] == "name":
                    box = name_box(dialog)
                    r = user32.SendMessageW(box, WM_SETTEXT, 0, ctypes.cast(ctypes.c_wchar_p(action[1]), ctypes.c_void_p))
                    say("  name", repr(action[1]), "into", hex(box or 0), class_of(box) if box else "-", "->", r, "now", repr(text_of(box)))
                elif action[0] == "ok":
                    button = user32.GetDlgItem(dialog, 1)
                    user32.PostMessageW(dialog, WM_COMMAND, 1, button)
                    say("  ok, button", hex(button or 0))
                elif action[0] == "cancel":
                    user32.PostMessageW(dialog, WM_COMMAND, 2, user32.GetDlgItem(dialog, 2))
                    say("  cancel")
                elif action[0] == "box":
                    box = wait_for(lambda: next((d for d in dialogs(proc.pid) if d != dialog), None), 8)
                    if not box:
                        say("  no box came up over it")
                        continue
                    texts = [text_of(c) for c in children(box)]
                    say("  box", hex(box), repr(text_of(box)), texts[:6])
                    user32.PostMessageW(box, WM_COMMAND, action[1], user32.GetDlgItem(box, action[1]))
                    wait_for(lambda: not user32.IsWindow(box), 5)
                time.sleep(1.0)
            if wait_for(lambda: not user32.IsWindow(dialog), 10) is None:
                say(name, ": the dialog is still up; cancelling it")
                for d in dialogs(proc.pid):
                    user32.PostMessageW(d, WM_COMMAND, 2, 0)
                wait_for(lambda: not user32.IsWindow(dialog), 5)
            time.sleep(0.3)
        proc.wait(timeout=30)
        say("ended with", proc.returncode)
    except Exception as e:
        say("failed:", repr(e))
    finally:
        if proc.poll() is None:
            proc.kill()
            say("killed")
        out.close()
        log.close()


if __name__ == "__main__":
    main()
